//! Block emission: turning a finished [`Frame`] into a [`Block`] and
//! restoring document order.

use std::ops::Range;

use tide_document::{Block, BlockKind, QuoteKind};
use tide_markdown_api::{ByteOffset, Document, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

use crate::frame::Frame;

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

/// Builds the leaf [`Block`] for a finished frame ending at `end_byte`.
///
/// Constructed via [`Block::new`] plus the coherence setters
/// (`set_list_depth`/`set_task`/`set_table_cell`/`set_footnote_label`)
/// rather than a struct literal with direct field writes: the setters
/// gate metadata that does not belong on the kind (and raise a list
/// item's defensive depth 0 to the 1-based minimum), so an emitted
/// block always satisfies [`Block::validate`] metadata invariants.
/// `text`/`grapheme_sources`/`inlines` have no setters and are assigned
/// directly (after the alert-marker strip above).
pub(crate) fn block_from_frame(frame: Frame, end_byte: ByteOffset) -> Option<Block> {
    let kind = frame.leaf_kind?;
    // Quote context for the emitted block: blockquote-paragraph kinds
    // carry (and mirror) their own level/kind; every other leaf uses
    // the ancestry stamped onto its frame at creation.
    let (quote_level, quote_kind) = match &kind {
        BlockKind::BlockQuote { level, kind } => (*level, *kind),
        _ => (frame.quote_level, frame.quote_kind),
    };
    // The defensive `[!KIND]` text strip applies only to
    // blockquote-paragraph leaves, never to e.g. a heading that
    // merely sits inside an alert quote.
    let strip_kind = if matches!(kind, BlockKind::BlockQuote { .. }) {
        quote_kind
    } else {
        QuoteKind::Plain
    };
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
    Some(block)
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
/// blocks nested inside them, so emission order is not document order
/// for nested lists. A stable sort by source start restores it; sibling
/// blocks are already ascending and unaffected.
pub(crate) fn sort_document_order(document: &mut Document) {
    document.blocks.sort_by_key(|block| block.source.start);
}
