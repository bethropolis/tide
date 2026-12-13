//! Block emission: turning a finished [`Frame`] into [`Block`]s and
//! restoring document order.
//!
//! `<details>` handling lives here because classification happens at
//! leaf emission: pulldown-cmark's HTML-block segmentation glues the
//! `<details>` open and following `<summary>` into one raw leaf (and,
//! without blank lines, swallows body/close lines into it too), so a
//! details-starting leaf is split into Open/Summary/Body/Close
//! segments over its verbatim text. The [`DetailsState`] stack is
//! advanced in emission order, which for sibling leaves is document
//! order.

use std::ops::Range;

use tide_document::{Block, BlockKind, DetailsPart, InlineKind, InlineSpan, QuoteKind};
use tide_markdown_api::{ByteOffset, Document, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

use crate::frame::Frame;
use crate::inline;

/// Open-`<details>` state for one parse: ids of currently open
/// elements (innermost last) and the next parse-local ordinal.
/// Ids start at 1 and increment per `<details>` open; they are
/// deterministic per parse and never persistent.
#[derive(Debug, Clone)]
pub(crate) struct DetailsState {
    pub(crate) open: Vec<u64>,
    pub(crate) next_id: u64,
    /// Next `table_id` to assign, shared by Markdown tables
    /// (`events`) and rectangular HTML tables (`html`) so ids stay
    /// unique and sequential in document order; seeded for
    /// windowed parses exactly like the former events-local counter.
    pub(crate) next_table_id: u32,
}

impl Default for DetailsState {
    fn default() -> Self {
        Self {
            open: Vec::new(),
            next_id: 1,
            next_table_id: 0,
        }
    }
}

impl DetailsState {
    /// Innermost open details id, if any.
    pub(crate) fn innermost(&self) -> Option<u64> {
        self.open.last().copied()
    }

    fn fresh_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    /// `(details_id, details_part)` stamp for an ordinary leaf: Body
    /// membership in the innermost open details, or no stamp.
    fn body_stamp(&self) -> (Option<u64>, Option<DetailsPart>) {
        match self.innermost() {
            Some(id) => (Some(id), Some(DetailsPart::Body)),
            None => (None, None),
        }
    }
}

/// Canonical `[!KIND]` marker text for an alert kind, if any.
fn alert_marker(kind: QuoteKind) -> Option<&'static str> {
    match kind {
        QuoteKind::Plain => None,
        QuoteKind::Note => Some("[!NOTE]"),
        QuoteKind::Tip => Some("[!TIP]"),
        QuoteKind::Important => Some("[!IMPORTANT]"),
        QuoteKind::Warning => Some("[!WARNING]"),
        QuoteKind::Caution => Some("[!CAUTION]"),
    }
}

/// Strips a leading `[!KIND]` marker line from a blockquote leaf's
/// plain text and grapheme sources, if the parser surfaced it.
///
/// pulldown-cmark 0.13.6 consumes the marker line itself
/// (`scan_blockquote_tag` eats `[!NOTE]` plus the blank-line EOL in
/// firstpass), so no text event for it normally reaches the
/// adapter and this is a no-op guard. If a marker ever does appear
/// as leading text, remove it (and following space/newline
/// separator graphemes) from both `text` and `grapheme_sources`;
/// the remaining sources stay a valid monotonic subset, and the
/// count invariant (`len == grapheme_count(text)`) is preserved
/// whenever it held before.
fn strip_alert_marker(text: &mut String, grapheme_sources: &mut Vec<SourceRange>, kind: QuoteKind) {
    let Some(marker) = alert_marker(kind) else {
        return;
    };
    let Some(prefix) = text.get(..marker.len()) else {
        return;
    };
    if !prefix.eq_ignore_ascii_case(marker) {
        return;
    }
    let graphemes: Vec<&str> = text.graphemes(true).collect();
    let mut remove = marker.graphemes(true).count();
    while remove < graphemes.len() && matches!(graphemes[remove], " " | "\n" | "\r\n" | "\r") {
        remove += 1;
    }
    let byte_remove: usize = graphemes[..remove].iter().map(|g| g.len()).sum();
    text.drain(..byte_remove);
    grapheme_sources.drain(..remove.min(grapheme_sources.len()));
}

/// The `(quote_level, quote_kind)` a finished frame's block(s) carry:
/// blockquote-paragraph kinds carry (and mirror) their own
/// level/kind; every other leaf uses the ancestry stamped onto its
/// frame at creation.
fn frame_quote_context(frame: &Frame) -> (u8, QuoteKind) {
    match &frame.leaf_kind {
        Some(BlockKind::BlockQuote { level, kind }) => (*level, *kind),
        _ => (frame.quote_level, frame.quote_kind),
    }
}

/// Builds the leaf [`Block`] for a finished frame ending at `end_byte`
/// (the common path for non-HTML leaves), stamping details Body
/// membership from `details`.
///
/// Constructed via [`Block::new`] plus the coherence setters
/// (`set_list_depth`/`set_task`/`set_table_cell`/`set_footnote_label`/
/// `set_details`) rather than a struct literal with direct field
/// writes: the setters gate metadata that does not belong on the kind
/// (and raise a list item's defensive depth 0 to the 1-based
/// minimum), so an emitted block always satisfies
/// [`Block::validate`] metadata invariants.
/// `text`/`grapheme_sources`/`inlines` have no setters and are
/// assigned directly (after the alert-marker strip above).
///
/// Still-open inline spans (only reachable via unclosed inline HTML
/// such as `<b>x`) are flushed innermost-first with the leaf's end
/// byte, so they close at the leaf end instead of being dropped;
/// markdown spans are always closed by their `End` events first, so
/// the flush is a no-op for them.
fn leaf_block(frame: Frame, end_byte: ByteOffset, details: &DetailsState) -> Option<Block> {
    let kind = frame.leaf_kind.clone()?;
    let (quote_level, quote_kind) = frame_quote_context(&frame);
    // The defensive `[!KIND]` text strip applies only to
    // blockquote-paragraph leaves, never to e.g. a heading that
    // merely sits inside an alert quote.
    let strip_kind = if matches!(kind, BlockKind::BlockQuote { .. }) {
        quote_kind
    } else {
        QuoteKind::Plain
    };
    let mut frame = frame;
    while let Some(open) = frame.inline_stack.pop() {
        frame.inlines.push(InlineSpan {
            kind: open.kind,
            source: SourceRange {
                start: open.start,
                end: end_byte,
            },
            text: open.text,
            destination: open.destination,
            title: open.title,
            label: open.label,
        });
    }
    let mut block = Block::new(
        kind,
        SourceRange {
            start: frame.start,
            end: end_byte,
        },
    );
    let mut text = frame.text;
    let mut grapheme_sources = frame.grapheme_sources;
    strip_alert_marker(&mut text, &mut grapheme_sources, strip_kind);
    block.text = text;
    block.grapheme_sources = grapheme_sources;
    block.inlines = frame.inlines;
    let _ = block.set_list_depth(frame.list_depth);
    let _ = block.set_task(frame.task);
    let _ = block.set_table_cell(frame.table_cell);
    let _ = block.set_footnote_label(frame.footnote_label);
    let _ = block.set_quote_context(quote_level, quote_kind);
    let (details_id, details_part) = details.body_stamp();
    let _ = block.set_details(details_id, details_part);
    Some(block)
}

/// Whether `bytes` starts with `<name` (or `</name` when `closing`),
/// case-insensitively, with the tag name followed by whitespace,
/// `>`, `/`, or end of input.
fn starts_tag(bytes: &[u8], closing: bool, name: &str) -> bool {
    if bytes.first() != Some(&b'<') {
        return false;
    }
    let name_bytes = name.as_bytes();
    let start = if closing {
        if bytes.get(1) != Some(&b'/') {
            return false;
        }
        2
    } else {
        1
    };
    let Some(tag_name) = bytes.get(start..start + name_bytes.len()) else {
        return false;
    };
    if !tag_name.eq_ignore_ascii_case(name_bytes) {
        return false;
    }
    match bytes.get(start + name_bytes.len()) {
        None => true,
        Some(&b) => b.is_ascii_whitespace() || b == b'>' || b == b'/',
    }
}

/// First byte position at or after `from` holding an ASCII
/// case-insensitive occurrence of `needle` (lowercase ASCII).
/// ASCII bytes never appear inside multibyte UTF-8 sequences, so
/// byte scanning is char-boundary safe for ASCII needles.
fn find_ascii_ci(bytes: &[u8], needle: &str, from: usize) -> Option<usize> {
    let needle = needle.as_bytes();
    if needle.is_empty() || bytes.len() < needle.len() {
        return None;
    }
    (from..=bytes.len() - needle.len())
        .find(|&i| bytes[i..i + needle.len()].eq_ignore_ascii_case(needle))
}

/// Byte position of the next `<details` open or `</details` close
/// tag at or after `from`, if any. Tag-looking text inside quoted
/// attribute values is not distinguished (documented limitation of
/// the raw-text segmentation).
fn next_details_tag(bytes: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && (starts_tag(&bytes[i..], false, "details")
                || starts_tag(&bytes[i..], true, "details"))
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Grapheme index where byte offset `byte` in `text` starts: the
/// grapheme whose cumulative byte start equals `byte`, or (fallback
/// for a non-boundary byte) the first grapheme starting after it;
/// `grapheme_count` when `byte` is at/past the text end.
fn grapheme_index_at_byte(text: &str, byte: usize) -> usize {
    let mut offset = 0usize;
    for (index, grapheme) in text.graphemes(true).enumerate() {
        if offset >= byte {
            return index;
        }
        offset += grapheme.len();
    }
    text.graphemes(true).count()
}

/// The single tag occupying all of `text` (modulo surrounding
/// whitespace), parsed with [`inline::parse_html_tag`].
fn sole_tag(text: &str) -> Option<inline::HtmlTag> {
    let tag = inline::parse_html_tag(text.trim())?;
    if text.trim()[tag.len..].trim().is_empty() {
        Some(tag)
    } else {
        None
    }
}

/// Builds one split segment block from an HTML leaf: verbatim text
/// slice `[byte_start, byte_end)` of the leaf text (which equals the
/// leaf source slice for raw HTML), the matching grapheme-source
/// slice, and quote/details stamps.
fn segment_block(
    frame: &Frame,
    byte_start: usize,
    byte_end: usize,
    first_grapheme: usize,
    end_grapheme: usize,
    details_id: Option<u64>,
    details_part: Option<DetailsPart>,
) -> Block {
    let text: String = frame.text[byte_start..byte_end].to_string();
    let grapheme_sources: Vec<SourceRange> =
        frame.grapheme_sources[first_grapheme..end_grapheme].to_vec();
    let source = SourceRange {
        start: grapheme_sources
            .first()
            .map_or(frame.start.saturating_add(byte_start), |r| r.start),
        end: grapheme_sources
            .last()
            .map_or(frame.start.saturating_add(byte_end), |r| r.end),
    };
    let mut block = Block::new(BlockKind::HtmlBlock, source);
    block.text = text;
    block.grapheme_sources = grapheme_sources;
    let (quote_level, quote_kind) = frame_quote_context(frame);
    let _ = block.set_quote_context(quote_level, quote_kind);
    let _ = block.set_details(details_id, details_part);
    block
}

/// Splits a `<details>`-starting HTML leaf into Open / Summary /
/// Body / Close segment blocks over its verbatim text, advancing
/// `details`. pulldown glues `<details>` + `<summary>` into one leaf
/// when no blank line intervenes, and (with no blank lines at all)
/// swallows body text, `</details>`, and trailing lines into the
/// same leaf; segmentation at tag boundaries recovers the parts the
/// source declares. Segments are cut at `<details`/`</details` tag
/// starts and immediately after a following summary element; raw
/// text between structural tags becomes Body (or an unstamped HTML
/// segment after the close).
fn details_leaf_blocks(frame: Frame, details: &mut DetailsState) -> Vec<Block> {
    let text = frame.text.clone();
    let bytes = text.as_bytes();
    // Phase 1: structural segments as (trimmed_start, trimmed_end,
    // id, part). `trimmed` ranges exclude surrounding whitespace.
    let mut segments: Vec<(usize, usize, Option<u64>, Option<DetailsPart>)> = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let rest = &text[pos..];
        let lead = rest.len() - rest.trim_start().len();
        let seg_start = pos + lead;
        if seg_start >= bytes.len() {
            break;
        }
        let trimmed = &bytes[seg_start..];
        let (seg_end, details_id, details_part) = if starts_tag(trimmed, false, "details") {
            let tag_len =
                inline::parse_html_tag(&text[seg_start..]).map_or(trimmed.len(), |tag| tag.len);
            let id = details.fresh_id();
            details.open.push(id);
            (seg_start + tag_len, Some(id), Some(DetailsPart::Open))
        } else if starts_tag(trimmed, true, "details") {
            let tag_len =
                inline::parse_html_tag(&text[seg_start..]).map_or(trimmed.len(), |tag| tag.len);
            // Pop the innermost open details (None for an orphan close).
            let id = details.open.pop();
            (seg_start + tag_len, id, Some(DetailsPart::Close))
        } else if starts_tag(trimmed, false, "summary")
            && let Some(close) = find_ascii_ci(trimmed, "</summary", 0)
        {
            let tag_len = inline::parse_html_tag(&text[seg_start + close..])
                .map_or(trimmed.len() - close, |tag| tag.len);
            (
                seg_start + close + tag_len,
                details.innermost(),
                Some(DetailsPart::Summary),
            )
        } else {
            let next = next_details_tag(bytes, seg_start)
                .filter(|&n| n > seg_start)
                .unwrap_or(bytes.len());
            let (id, part) = details.body_stamp();
            (next, id, part)
        };
        // Guarantee progress even if a boundary scan ever lands on
        // `seg_start` itself (defensive; structural starts are
        // handled by the branches above).
        let seg_end = if seg_end > seg_start {
            seg_end
        } else {
            bytes.len()
        };
        segments.push((seg_start, seg_end, details_id, details_part));
        pos = seg_end;
    }
    // Phase 2: actual ranges partition the leaf text exactly —
    // whitespace between segments attaches to the preceding segment,
    // and any leading/trailing whitespace to the first/last segment.
    let mut blocks = Vec::with_capacity(segments.len());
    for (i, &(_, _, details_id, details_part)) in segments.iter().enumerate() {
        let actual_start = if i == 0 { 0 } else { segments[i].0 };
        let actual_end = segments.get(i + 1).map_or(bytes.len(), |next| next.0);
        let actual_end = actual_end.max(actual_start);
        blocks.push(segment_block(
            &frame,
            actual_start,
            actual_end,
            grapheme_index_at_byte(&text, actual_start),
            grapheme_index_at_byte(&text, actual_end),
            details_id,
            details_part,
        ));
    }
    if let Some(first) = blocks.first_mut() {
        first.inlines = frame.inlines.clone();
    }
    blocks
}

/// Converts a sole-`<img>` HTML leaf to a Paragraph carrying one
/// Image inline (destination from `src`, text from `alt`). Grapheme
/// sources use the whole leaf range per grapheme, matching
/// `append_mapped`'s fallback when the rendered text differs from
/// the source slice.
fn standalone_image_block(
    frame: &Frame,
    end_byte: ByteOffset,
    tag: &inline::HtmlTag,
    details: &DetailsState,
    badge_endpoint_host: &str,
) -> Block {
    let alt = tag.attr("alt").unwrap_or("");
    let mut block = Block::new(
        BlockKind::Paragraph,
        SourceRange {
            start: frame.start,
            end: end_byte,
        },
    );
    block.text = alt.to_owned();
    let whole = SourceRange {
        start: frame.start,
        end: end_byte,
    };
    block.grapheme_sources = alt.graphemes(true).map(|_| whole).collect();
    // Badge recognition mirrors `inline::finish_inline`: a badge
    // URL moves from `destination` into `label` (the resolver key),
    // unlinked here because a sole `<img>` leaf has no enclosing
    // `<a>` (a linked standalone badge goes through the structured
    // HTML path instead).
    let src = tag.attr("src").and_then(inline::non_empty);
    let (kind, destination, label) = if src
        .as_deref()
        .is_some_and(|url| tide_badge::parse_badge_url(url, badge_endpoint_host).is_some())
    {
        (InlineKind::Badge, None, src)
    } else {
        (InlineKind::Image, src, None)
    };
    block.inlines = vec![InlineSpan {
        kind,
        source: whole,
        text: alt.to_owned(),
        destination,
        title: tag.attr("title").and_then(inline::non_empty),
        label,
    }];
    let (quote_level, quote_kind) = frame_quote_context(frame);
    let _ = block.set_quote_context(quote_level, quote_kind);
    let (details_id, details_part) = details.body_stamp();
    let _ = block.set_details(details_id, details_part);
    block
}

/// Emits the block(s) for a finished frame: one block for ordinary
/// leaves, and the classified/split form for HTML leaves:
///
/// - sole `<hr>` content becomes [`BlockKind::ThematicBreak`]
///   (source and text kept verbatim);
/// - sole `<img>` content becomes a Paragraph with one Image inline;
/// - a leaf starting with `<details` is split into Open/Summary/
///   Body/Close segments (see [`details_leaf_blocks`]);
/// - a standalone `<summary>…</summary>` leaf is stamped Summary
///   (innermost id, `None` when orphaned), a `</details>` leaf is
///   stamped Close and pops the stack;
/// - every other leaf is structured by the HTML-subset tokenizer
///   ([`crate::html`]): supported containers/inlines become
///   ordinary blocks (with `align`), unknown tags degrade per the
///   plan's partial-rendering rules, and hidden content
///   (`script`/`style`/comments/…) emits nothing. A leaf whose
///   content is entirely hidden emits no blocks at all.
///
/// Unclosed details at EOF simply leave the stack non-empty; the
/// blocks stay Body-stamped.
pub(crate) fn blocks_from_frame(
    frame: Frame,
    end_byte: ByteOffset,
    details: &mut DetailsState,
    source: &str,
    badge_endpoint_host: &str,
) -> Vec<Block> {
    if frame.leaf_kind != Some(BlockKind::HtmlBlock) {
        return leaf_block(frame, end_byte, details).into_iter().collect();
    }
    let trimmed = frame.text.trim();
    // Sole `<hr>` / `<img>` conversions (checked on the raw leaf).
    if let Some(tag) = sole_tag(&frame.text)
        && !tag.closing
    {
        if tag.name == "hr" {
            let mut block = leaf_block(frame, end_byte, details).expect("html leaf has a kind");
            block.kind = BlockKind::ThematicBreak;
            return vec![block];
        }
        if tag.name == "img" {
            return vec![standalone_image_block(
                &frame,
                end_byte,
                &tag,
                details,
                badge_endpoint_host,
            )];
        }
    }
    if starts_tag(trimmed.as_bytes(), false, "details") {
        return details_leaf_blocks(frame, details);
    }
    if starts_tag(trimmed.as_bytes(), true, "details") {
        let id = details.open.pop();
        let mut block = leaf_block(frame, end_byte, details).expect("html leaf has a kind");
        let _ = block.set_details(id, Some(DetailsPart::Close));
        return vec![block];
    }
    if starts_tag(trimmed.as_bytes(), false, "summary")
        && find_ascii_ci(trimmed.as_bytes(), "</summary", 0).is_some()
    {
        let id = details.innermost();
        let mut block = leaf_block(frame, end_byte, details).expect("html leaf has a kind");
        let _ = block.set_details(id, Some(DetailsPart::Summary));
        return vec![block];
    }
    // Structured HTML subset (Phase A2): a pure function of the
    // leaf text plus its stamped quote/details context and the
    // shared table-id counter (see `crate::html`).
    let (quote_level, quote_kind) = frame_quote_context(&frame);
    // The structurizer offsets are relative to `frame.text`, but
    // `frame.start` is the HtmlBlock *tag* offset, which skips a
    // leading indent (up to three spaces) that the first Html event
    // text still carries — using it as the text base would shift
    // every block range of an indented HTML leaf by the indent
    // width, making the last block overlap the next block. Back
    // the base up over the text's leading indent bytes (zero for
    // the usual unindented leaf).
    let indent = frame
        .text
        .bytes()
        .take_while(|byte| *byte == b' ' || *byte == b'\t')
        .count();
    let text_base = ByteOffset(frame.start.get().saturating_sub(indent));
    // `frame.text` is pulldown's CRLF-folded concatenation of the
    // leaf's Html events, so structurizer offsets into it are not
    // source offsets after any CRLF. Hand the structurizer the
    // original source slice for the same span (`text_base..
    // end_byte`) so it can convert every normalized offset back
    // to its true source offset (see `html::OffsetMap`); the
    // indent backing above composes because the slice starts at
    // the same backed-up base the offsets are relative to.
    let source_slice = source.get(text_base.get()..end_byte.get()).unwrap_or("");
    let (blocks, next_table_id) = crate::html::blocks_from_html(
        &frame.text,
        text_base,
        source_slice,
        crate::html::LeafContext {
            quote_level,
            quote_kind,
            details_stamp: details.body_stamp(),
            next_table_id: details.next_table_id,
            badge_endpoint_host,
        },
    );
    details.next_table_id = next_table_id;
    blocks
}

/// Builds a thematic-break block for an `Event::Rule` range.
///
/// pulldown ranges are plain `Range<usize>`; that is the genuine
/// provider boundary where raw offsets become [`ByteOffset`]s.
pub(crate) fn thematic_break(
    range: &Range<usize>,
    quote_level: u8,
    quote_kind: QuoteKind,
) -> Block {
    let mut block = Block::new(
        BlockKind::ThematicBreak,
        SourceRange {
            start: ByteOffset(range.start),
            end: ByteOffset(range.end),
        },
    );
    let _ = block.set_quote_context(quote_level, quote_kind);
    block
}

/// Container blocks (list items, footnote definitions) end *after*
/// blocks nested inside them, so emission order is not document
/// order for nested lists. A stable sort by source start restores
/// it; sibling blocks are already ascending and unaffected.
pub(crate) fn sort_document_order(document: &mut Document) {
    document.blocks.sort_by_key(|block| block.source.start);
}
