//! HTML-subset structuring of one `HtmlBlock` leaf (Phase A2).
//!
//! A tolerant tokenizer over the leaf's verbatim text (built on
//! [`crate::inline::parse_html_tag`]) feeds a small state machine
//! that emits ordinary [`Block`]s: supported containers become
//! paragraphs/headings (with a [`BlockAlign`] from `align`), inline
//! tags become inline spans, `<img>` becomes an image/badge span,
//! `<picture>` becomes a theme-free `Picture` span, and everything
//! else degrades per the plan's partial-rendering rules (§3):
//!
//! - unknown/presentational inline tags: tag dropped, text kept
//!   (`s`/`del`/`strike` → strikethrough, which has a theme style;
//!   `mark`/`ins`/`sub`/`sup` → plain text — no highlight, insert,
//!   or super/subscript style or inline kind exists; `u` keeps the
//!   existing `Underline` kind);
//! - unknown block containers (`section`, `article`, …): paragraph
//!   breaks, inner content rendered;
//! - `ul`/`ol`/`li`, `blockquote`, `pre`: existing list/quote/code
//!   blocks;
//! - `table`: rectangular tables become table cells (first-row
//!   `th` cells are header cells, `rowspan`/`colspan` ignored),
//!   non-rectangular rows become `a | b` paragraph lines;
//! - `script`/`style`/`head`/`title`/`template` and comments:
//!   hidden entirely (content never shown);
//! - `iframe`/`video`/`audio`/`object`/`embed`/`canvas` and inline
//!   `<svg>`: a synthetic muted placeholder (`[video]`,
//!   `[iframe: src]`, `[svg]`; inner content hidden, `src`
//!   sanitised and truncated, no other attributes leak).
//!
//! Tolerance rules: mis-nested tags auto-close (innermost first) at
//! the enclosing close or block end, stray closers are ignored, and
//! visible text is never dropped outside the hidden-content list
//! above (`<picture>` fallback *text nodes* are the one documented
//! exception: browsers do not show them when the `<img>` loads).
//! Nothing here may panic on malformed input.
//!
//! Incremental-parse invariant: everything emitted is a pure
//! function of this leaf's text plus the stamped quote/details
//! context and the running table-id counter (seeded exactly like
//! Markdown tables — see `WindowSeed`), so a windowed parse of the
//! same leaf produces byte-identical blocks. A leaf consisting
//! solely of hidden content emits **no** blocks (the pulldown
//! convention for contentless leaves; a windowed parse over such a
//! leaf simply falls back to a whole-document parse).
//!
//! Source fidelity: block sources span whole elements (tags
//! included, so Insert-mode reveal shows the original HTML);
//! grapheme sources are exact for text (a decoded entity's grapheme
//! maps to the entity's full source range) and whole-tag for
//! synthetic content (image/badge/picture alt text, placeholders).
//! Refined rule: a block resumed in a container after a nested
//! block was already emitted inside it does **not** inherit the
//! container's whole-element start (later blocks from a container
//! start at their first content token) — whole-element sources are
//! kept only where they cannot overlap an earlier block.

use tide_document::{
    Block, BlockAlign, BlockKind, DetailsPart, InlineKind, InlineSpan, QuoteKind, TableAlign,
    TableCellInfo,
};
use tide_markdown_api::{ByteOffset, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

use crate::frame::OpenInline;
use crate::inline::{HtmlTag, non_empty, parse_html_tag};

/// Maps byte offsets in the normalized leaf text to true source
/// byte offsets.
///
/// pulldown-cmark normalizes `\r\n` to `\n` in `Event::Html` text,
/// so after any CRLF a normalized offset is one byte behind the
/// source offset per stripped `\r` — adding normalized offsets to
/// the leaf base (the previous arithmetic) shifts every later
/// grapheme, inline span, and block range. `raw` is the original
/// source slice for the same leaf span; aligning the two
/// byte-wise (the only permitted divergence is a normalized `\n`
/// against a raw `\r\n` — pulldown folds exactly that and leaves
/// lone `\r` alone) gives, for each normalized offset, the raw
/// offset it came from: a `\n` produced from `\r\n` maps its start
/// to the `\r` position and its end past the `\n`, so a grapheme
/// or span covering that `\n` covers the full CRLF in source.
/// Entity-decoded grapheme ranges are computed in normalized
/// coordinates and converted through this map, so they compose
/// with CRLF shifts instead of bypassing them.
///
/// When the two texts do not align under that single folding
/// (defensive fallback — pulldown's concatenated Html text is
/// exactly the CRLF-folded raw slice), the identity map
/// reproduces the previous `base + offset` behaviour rather than
/// panicking or guessing.
struct OffsetMap {
    base: usize,
    /// `offsets[i]` = raw-slice byte offset for normalized byte
    /// offset `i`; length `normalized.len() + 1`.
    offsets: Vec<usize>,
}

impl OffsetMap {
    fn new(base: usize, normalized: &str, raw: &str) -> Self {
        let offsets =
            align_offsets(normalized, raw).unwrap_or_else(|| (0..=normalized.len()).collect());
        Self { base, offsets }
    }

    fn abs(&self, rel: usize) -> usize {
        let rel = rel.min(self.offsets.len() - 1);
        self.base + self.offsets[rel]
    }

    fn byte_offset(&self, rel: usize) -> ByteOffset {
        ByteOffset(self.abs(rel))
    }

    fn range(&self, start: usize, end: usize) -> SourceRange {
        SourceRange {
            start: self.byte_offset(start),
            end: self.byte_offset(end),
        }
    }
}

/// Byte-wise alignment of normalized text against its raw source
/// slice: `Some(offsets)` (normalized offset → raw offset, length
/// `normalized.len() + 1`) when the texts are identical except
/// that each raw `\r\n` appears as one normalized `\n`; `None` on
/// any other divergence.
fn align_offsets(normalized: &str, raw: &str) -> Option<Vec<usize>> {
    let norm = normalized.as_bytes();
    let raw = raw.as_bytes();
    let mut offsets = vec![0usize; norm.len() + 1];
    let (mut i, mut j) = (0usize, 0usize);
    while i < norm.len() {
        if norm[i] == b'\n' && raw.get(j) == Some(&b'\r') && raw.get(j + 1) == Some(&b'\n') {
            offsets[i] = j;
            i += 1;
            j += 2;
        } else if raw.get(j) == Some(&norm[i]) {
            offsets[i] = j;
            i += 1;
            j += 1;
        } else {
            return None;
        }
    }
    if j != raw.len() {
        return None;
    }
    offsets[norm.len()] = raw.len();
    Some(offsets)
}

/// Structures one HTML leaf starting at absolute byte `base`.
/// `html` is the leaf's normalized text (CRLF folded to LF by
/// pulldown); `source_slice` is the original source slice for the
/// same span, used only to convert normalized offsets back to
/// true source offsets (see [`OffsetMap`]). Returns the blocks in
/// document order and the next table id (allocated only by
/// rectangular HTML tables, in emission order).
/// Leaf context for [`blocks_from_html`]: the stamped
/// quote/details context, the shared table-id counter seed, and
/// the parser's badge-endpoint host.
pub(crate) struct LeafContext<'a> {
    pub(crate) quote_level: u8,
    pub(crate) quote_kind: QuoteKind,
    pub(crate) details_stamp: (Option<u64>, Option<DetailsPart>),
    pub(crate) next_table_id: u32,
    pub(crate) badge_endpoint_host: &'a str,
}

pub(crate) fn blocks_from_html(
    html: &str,
    base: ByteOffset,
    source_slice: &str,
    context: LeafContext<'_>,
) -> (Vec<Block>, u32) {
    let mut structurizer = Structurer {
        html,
        map: OffsetMap::new(base.get(), html, source_slice),
        quote_level0: context.quote_level,
        quote_kind0: context.quote_kind,
        details_stamp: context.details_stamp,
        next_table_id: context.next_table_id,
        badge_endpoint_host: context.badge_endpoint_host,
        builder: None,
        stack: Vec::new(),
        out: Vec::new(),
    };
    structurizer.run();
    (structurizer.out, structurizer.next_table_id)
}

// ---------------------------------------------------------------------
// Tokenizer
// ---------------------------------------------------------------------

enum Token {
    Text {
        start: usize,
        end: usize,
    },
    Open {
        tag: HtmlTag,
        start: usize,
        end: usize,
    },
    Close {
        tag: HtmlTag,
        end: usize,
    },
    /// Comments, markup declarations (`<!…>`), and processing
    /// instructions (`<?…>`): never rendered.
    Skip,
}

fn is_tag_start(bytes: &[u8], i: usize) -> bool {
    match bytes.get(i + 1) {
        Some(&b) if b.is_ascii_alphabetic() || b == b'!' || b == b'?' => true,
        Some(&b'/') => bytes.get(i + 2).is_some_and(|b| b.is_ascii_alphabetic()),
        _ => false,
    }
}

fn tokenize(html: &str) -> Vec<Token> {
    let bytes = html.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    let mut text_start = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' && is_tag_start(bytes, i) {
            if text_start < i {
                tokens.push(Token::Text {
                    start: text_start,
                    end: i,
                });
            }
            if html[i..].starts_with("<!--") {
                let end =
                    find_subslice(&bytes[i + 4..], b"-->").map_or(bytes.len(), |at| i + 4 + at + 3);
                tokens.push(Token::Skip);
                i = end;
            } else if matches!(bytes.get(i + 1), Some(b'!') | Some(b'?')) {
                let end = bytes[i..]
                    .iter()
                    .position(|&b| b == b'>')
                    .map_or(bytes.len(), |at| i + at + 1);
                tokens.push(Token::Skip);
                i = end;
            } else {
                match parse_html_tag(&html[i..]) {
                    Some(tag) => {
                        let end = (i + tag.len).min(bytes.len());
                        if tag.closing {
                            tokens.push(Token::Close { tag, end });
                        } else {
                            tokens.push(Token::Open { tag, start: i, end });
                        }
                        i = end;
                    }
                    None => {
                        // Unreachable given is_tag_start, but never
                        // stall: treat the '<' as text.
                        i += 1;
                    }
                }
            }
            text_start = i;
        } else {
            i += 1;
        }
    }
    if text_start < bytes.len() {
        tokens.push(Token::Text {
            start: text_start,
            end: bytes.len(),
        });
    }
    tokens
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

// ---------------------------------------------------------------------
// Entities
// ---------------------------------------------------------------------

/// Whether a decoded char must never reach model text: C0/C1
/// controls (except tab/newline, which HTML collapsing handles)
/// and Unicode bidi/format controls that can spoof displayed text
/// order. Numeric entities naming such chars decode to U+FFFD.
fn is_forbidden_text_char(c: char) -> bool {
    if c.is_control() && !matches!(c, '\t' | '\n' | '\r') {
        return true;
    }
    matches!(c,
        '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2066}'..='\u{2069}' | '\u{feff}' | '\u{2060}' | '\u{200b}')
}

/// Decodes one entity at the start of `input` (which begins with
/// `&`), returning the decoded char and bytes consumed.
fn parse_entity(input: &str) -> Option<(char, usize)> {
    let semi = input.find(';')?;
    if !(2..=11).contains(&semi) {
        return None;
    }
    let body = &input[1..semi];
    if body.is_empty() || body.chars().any(|c| c.is_whitespace() || c == '&') {
        return None;
    }
    let decoded = match body {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        _ => {
            let digits = body.strip_prefix('#')?;
            let code = if let Some(hex) = digits.strip_prefix(['x', 'X']) {
                u32::from_str_radix(hex, 16).ok()?
            } else {
                digits.parse::<u32>().ok()?
            };
            char::from_u32(code).unwrap_or('\u{fffd}')
        }
    };
    let decoded = if is_forbidden_text_char(decoded) {
        '\u{fffd}'
    } else {
        decoded
    };
    Some((decoded, semi + 1))
}

/// Decodes a text slice into `(grapheme, start, end)` triples with
/// ranges relative to the leaf start (`base` is the slice's leaf
/// offset). A decoded entity's grapheme maps to the entity's full
/// source range.
fn decode_text(input: &str, base: usize) -> Vec<(String, usize, usize)> {
    let mut decoded = String::with_capacity(input.len());
    // Per decoded char: (byte offset in `decoded`, leaf range).
    let mut char_ranges: Vec<(usize, usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i < input.len() {
        let rest = &input[i..];
        let ch = rest.chars().next().expect("non-empty rest");
        if ch == '&'
            && let Some((decoded_char, consumed)) = parse_entity(rest)
        {
            char_ranges.push((decoded.len(), base + i, base + i + consumed));
            decoded.push(decoded_char);
            i += consumed;
        } else {
            char_ranges.push((decoded.len(), base + i, base + i + ch.len_utf8()));
            decoded.push(if is_forbidden_text_char(ch) {
                '\u{fffd}'
            } else {
                ch
            });
            i += ch.len_utf8();
        }
    }
    // Linear scan: grapheme boundaries are monotonic in decoded
    // byte order, so a single forward pointer over `char_ranges`
    // replaces the former from-start/from-end linear searches per
    // grapheme (O(n^2) on a long single text token).
    let mut out = Vec::new();
    let mut char_index = 0usize;
    for (byte_start, grapheme) in decoded.grapheme_indices(true) {
        let byte_end = byte_start + grapheme.len();
        while char_index + 1 < char_ranges.len() && char_ranges[char_index + 1].0 < byte_end {
            char_index += 1;
        }
        // `char_ranges[char_index]` is the last char starting before
        // `byte_end`; walk back to the char starting at `byte_start`
        // only within this grapheme (bounded by its char count).
        let mut first = char_index;
        while first > 0 && char_ranges[first].0 > byte_start {
            first -= 1;
        }
        debug_assert_eq!(char_ranges[first].0, byte_start);
        out.push((
            grapheme.to_owned(),
            char_ranges[first].1,
            char_ranges[char_index].2,
        ));
    }
    out
}

/// Entity-decodes an attribute value (no source mapping needed).
fn decode_attr(value: &str) -> String {
    decode_text(value, 0)
        .into_iter()
        .map(|(grapheme, _, _)| grapheme)
        .collect()
}

fn attr_decoded(tag: &HtmlTag, name: &str) -> Option<String> {
    tag.attr(name).map(decode_attr)
}

fn attr_non_empty(tag: &HtmlTag, name: &str) -> Option<String> {
    attr_decoded(tag, name).and_then(|s| non_empty(&s))
}

// ---------------------------------------------------------------------
// Builder: one block under construction
// ---------------------------------------------------------------------

fn is_collapsible_ws(grapheme: &str) -> bool {
    matches!(grapheme, " " | "\n" | "\r\n" | "\r" | "\t")
}

struct Builder {
    kind: BlockKind,
    align: BlockAlign,
    start: usize,
    quote_level: u8,
    quote_kind: QuoteKind,
    list_depth: u8,
    text: String,
    sources: Vec<SourceRange>,
    inlines: Vec<InlineSpan>,
    inline_stack: Vec<OpenInline>,
}

impl Builder {
    fn range(&self, start: usize, end: usize, map: &OffsetMap) -> SourceRange {
        map.range(start, end)
    }

    fn push_grapheme(&mut self, grapheme: &str, range: SourceRange) {
        self.text.push_str(grapheme);
        self.sources.push(range);
        // Bound the copy-into-every-open-inline amplification:
        // only the innermost opens still receive text once nesting
        // is deep. Outer spans beyond the cap lose their text copy
        // (pathological nesting only; normal nesting is far below
        // the cap and unaffected). New opens past the cap are
        // dropped entirely at their push sites.
        let skip = self
            .inline_stack
            .len()
            .saturating_sub(MAX_COPIED_INLINE_OPENS);
        for open in self.inline_stack.iter_mut().skip(skip) {
            open.text.push_str(grapheme);
        }
    }

    /// Appends decoded graphemes. With `collapse`, whitespace runs
    /// become one synthetic `" "` (mapped to the run's first
    /// grapheme — HTML folding, like markdown soft breaks) and
    /// leading whitespace on an empty builder is dropped.
    fn append_decoded(
        &mut self,
        segments: &[(String, usize, usize)],
        map: &OffsetMap,
        collapse: bool,
    ) {
        for (grapheme, start, end) in segments {
            let range = self.range(*start, *end, map);
            if collapse && is_collapsible_ws(grapheme) {
                if self.text.is_empty() || self.text.ends_with(' ') {
                    continue;
                }
                self.push_grapheme(" ", range);
            } else {
                self.push_grapheme(grapheme, range);
            }
        }
    }

    /// Appends synthetic text (alt text, placeholders): every
    /// grapheme maps to the whole `range`.
    fn append_synthetic(&mut self, text: &str, start: usize, end: usize, map: &OffsetMap) {
        let range = self.range(start, end, map);
        for grapheme in text.graphemes(true) {
            self.push_grapheme(grapheme, range);
        }
    }

    fn finish_up_to(&mut self, kind: InlineKind, end: usize, map: &OffsetMap) {
        let Some(pos) = self.inline_stack.iter().rposition(|o| o.kind == kind) else {
            return;
        };
        while self.inline_stack.len() > pos {
            let Some(open) = self.inline_stack.pop() else {
                break;
            };
            self.inlines.push(InlineSpan {
                kind: open.kind,
                source: SourceRange {
                    start: open.start,
                    end: map.byte_offset(end),
                },
                text: open.text,
                destination: open.destination,
                title: open.title,
                label: open.label,
            });
        }
    }

    fn finish_all(&mut self, end: usize, map: &OffsetMap) {
        while let Some(open) = self.inline_stack.pop() {
            self.inlines.push(InlineSpan {
                kind: open.kind,
                source: SourceRange {
                    start: open.start,
                    end: map.byte_offset(end),
                },
                text: open.text,
                destination: open.destination,
                title: open.title,
                label: open.label,
            });
        }
    }

    fn trim_trailing_ws(&mut self) {
        loop {
            let last_start = self
                .text
                .grapheme_indices(true)
                .next_back()
                .map(|(at, _)| at);
            match last_start {
                Some(at) if is_collapsible_ws(&self.text[at..]) => {
                    self.text.truncate(at);
                    self.sources.pop();
                }
                _ => break,
            }
        }
    }

    fn enclosing_link_destination(&self) -> Option<String> {
        self.inline_stack
            .iter()
            .rev()
            .find(|open| open.kind == InlineKind::Link)
            .and_then(|open| open.destination.clone())
    }
}

/// Inline kind for a mapped HTML inline tag name.
fn inline_kind(name: &str) -> Option<InlineKind> {
    match name {
        "b" | "strong" => Some(InlineKind::Strong),
        "i" | "em" => Some(InlineKind::Emphasis),
        "u" => Some(InlineKind::Underline),
        "s" | "del" | "strike" => Some(InlineKind::Strikethrough),
        "code" => Some(InlineKind::Code),
        "kbd" => Some(InlineKind::Kbd),
        "a" => Some(InlineKind::Link),
        _ => None,
    }
}

fn builder_open_inline(builder: &mut Builder, tag: &HtmlTag, start: usize, map: &OffsetMap) {
    let Some(kind) = inline_kind(&tag.name) else {
        return;
    };
    let (destination, title) = if kind == InlineKind::Link {
        (attr_non_empty(tag, "href"), attr_non_empty(tag, "title"))
    } else {
        (None, None)
    };
    builder.inline_stack.push(OpenInline {
        kind,
        start: map.byte_offset(start),
        text: String::new(),
        destination,
        title,
        label: None,
    });
    if tag.self_closing {
        builder.finish_up_to(kind, start + tag.len, map);
    }
}

// `start`/`end` are leaf-relative; `tag` supplies attrs.
// `width`/`height` attributes are intentionally ignored: layout
// has no per-image upper-bound sizing option to feed them into
// (sole images slot by destination/alt exactly as Markdown
// images do), and Phase A2 adds no sizing machinery.
fn builder_emit_img(
    builder: &mut Builder,
    tag: &HtmlTag,
    start: usize,
    end: usize,
    map: &OffsetMap,
    badge_endpoint_host: &str,
) {
    let src = attr_non_empty(tag, "src");
    let alt = attr_decoded(tag, "alt").unwrap_or_default();
    let title = attr_non_empty(tag, "title");
    let is_badge = src
        .as_deref()
        .is_some_and(|url| tide_badge::parse_badge_url(url, badge_endpoint_host).is_some());
    let (kind, destination, label) = if is_badge {
        (
            InlineKind::Badge,
            builder.enclosing_link_destination(),
            src.clone(),
        )
    } else {
        (InlineKind::Image, src, None)
    };
    builder.inline_stack.push(OpenInline {
        kind,
        start: map.byte_offset(start),
        text: String::new(),
        destination,
        title,
        label,
    });
    builder.append_synthetic(&alt, start, end, map);
    builder.finish_up_to(kind, end, map);
}

/// Maximum inline opens that still receive per-grapheme text
/// copies (see `Builder::push_grapheme`).
const MAX_COPIED_INLINE_OPENS: usize = 32;

fn sanitise_placeholder_src(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| {
            !is_forbidden_text_char(*c)
                && !c.is_control()
                && *c != '['
                && *c != ']'
                && *c != '\u{1f}'
        })
        .collect();
    let mut truncated: Vec<char> = cleaned.chars().take(48).collect();
    if cleaned.chars().count() > 48 {
        truncated.push('…');
    }
    truncated.into_iter().collect()
}

fn placeholder_text(name: &str, tag: &HtmlTag) -> String {
    if name == "svg" {
        return "[svg]".to_owned();
    }
    let label = match name {
        "video" => "[video]",
        "audio" => "[audio]",
        "canvas" => "[canvas]",
        _ => "",
    };
    if !label.is_empty() {
        return label.to_owned();
    }
    let src = attr_decoded(tag, "src")
        .or_else(|| attr_decoded(tag, "data"))
        .map(|s| sanitise_placeholder_src(&s))
        .unwrap_or_default();
    if src.is_empty() {
        format!("[{name}]")
    } else {
        format!("[{name}: {src}]")
    }
}

// ---------------------------------------------------------------------
// Context stack
// ---------------------------------------------------------------------

struct ImgInfo {
    src: Option<String>,
    alt: String,
    title: Option<String>,
}

struct PictureState {
    start: usize,
    dark: Option<String>,
    light: Option<String>,
    any: Option<String>,
    fallback: Option<ImgInfo>,
}

struct CellDone {
    header: bool,
    align: TableAlign,
    start: usize,
    end: usize,
    text: String,
    sources: Vec<SourceRange>,
    inlines: Vec<InlineSpan>,
}

struct CellState {
    header: bool,
    align: TableAlign,
    builder: Builder,
}

struct RowState {
    start: usize,
    end: usize,
    cells: Vec<CellDone>,
}

struct TableState {
    quote_level: u8,
    quote_kind: QuoteKind,
    rows: Vec<RowState>,
    row: Option<RowState>,
    cell: Option<CellState>,
}

enum Ctx {
    Para {
        name: String,
        start: usize,
        align: BlockAlign,
        heading: Option<u8>,
        /// Whether a builder already started from this container
        /// (only the first may inherit the container's start
        /// offset, and only while no emitted block overlaps it;
        /// later ones start at their first content token so block
        /// sources never overlap).
        started: bool,
    },
    UnknownBlock {
        name: String,
        align: Option<BlockAlign>,
    },
    BlockQuote,
    List {
        name: String,
        ordered: bool,
        next: u64,
    },
    ListItem {
        start: usize,
        prefix: String,
        depth: u8,
        started: bool,
    },
    Pre {
        started: bool,
    },
    Table(Box<TableState>),
    Picture(Box<PictureState>),
    Hidden {
        name: String,
        depth: usize,
    },
    Media {
        name: String,
        start: usize,
        placeholder: String,
        depth: usize,
    },
}

const HIDDEN_TAGS: &[&str] = &["script", "style", "head", "title", "template"];
const MEDIA_TAGS: &[&str] = &[
    "iframe", "video", "audio", "object", "embed", "canvas", "svg",
];
const UNKNOWN_BLOCK_TAGS: &[&str] = &[
    "section",
    "article",
    "header",
    "footer",
    "main",
    "nav",
    "aside",
    "figure",
    "figcaption",
    "address",
    "fieldset",
    "form",
    "hgroup",
    "search",
    "html",
    "body",
    "listing",
    "dialog",
    "dl",
    "dt",
    "dd",
    "details",
    "summary",
];

fn parse_block_align(value: Option<&str>) -> Option<BlockAlign> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "left" => Some(BlockAlign::Left),
        "center" | "centre" => Some(BlockAlign::Center),
        "right" => Some(BlockAlign::Right),
        _ => None,
    }
}

fn parse_table_align(value: Option<&str>) -> TableAlign {
    match parse_block_align(value) {
        Some(BlockAlign::Left) => TableAlign::Left,
        Some(BlockAlign::Center) => TableAlign::Center,
        Some(BlockAlign::Right) => TableAlign::Right,
        None => TableAlign::None,
    }
}

// ---------------------------------------------------------------------
// Structurer
// ---------------------------------------------------------------------

struct Structurer<'a> {
    html: &'a str,
    map: OffsetMap,
    quote_level0: u8,
    quote_kind0: QuoteKind,
    details_stamp: (Option<u64>, Option<DetailsPart>),
    next_table_id: u32,
    /// The parser's configured badge-endpoint host, for `<img>`
    /// badge recognition in `builder_emit_img`.
    badge_endpoint_host: &'a str,
    builder: Option<Builder>,
    stack: Vec<Ctx>,
    out: Vec<Block>,
}

impl Structurer<'_> {
    fn range(&self, start: usize, end: usize) -> SourceRange {
        self.map.range(start, end)
    }

    fn html_quote_count(&self) -> u8 {
        u8::try_from(
            self.stack
                .iter()
                .filter(|ctx| matches!(ctx, Ctx::BlockQuote))
                .count(),
        )
        .unwrap_or(u8::MAX)
    }

    /// `(level, kind)` quote context inside the current HTML
    /// blockquotes, layered on the leaf's stamped markdown context.
    fn quote_now(&self) -> (u8, QuoteKind) {
        let extra = self.html_quote_count();
        if extra > 0 {
            (self.quote_level0.saturating_add(extra), QuoteKind::Plain)
        } else {
            (self.quote_level0, self.quote_kind0)
        }
    }

    fn paragraph_kind(&self, heading: Option<u8>) -> BlockKind {
        if let Some(level) = heading {
            return BlockKind::Heading { level };
        }
        let (level, kind) = self.quote_now();
        if level > 0 {
            BlockKind::BlockQuote { level, kind }
        } else {
            BlockKind::Paragraph
        }
    }

    fn inherited_align(&self) -> BlockAlign {
        for ctx in self.stack.iter().rev() {
            match ctx {
                Ctx::Para { align, .. } => return *align,
                Ctx::UnknownBlock {
                    align: Some(align), ..
                } => return *align,
                _ => {}
            }
        }
        BlockAlign::Left
    }

    /// Whether inheriting a container's whole-element start is
    /// still safe: no block emitted so far may end after it.
    ///
    /// A nested container flushes the outer builder when it opens,
    /// but that flush is a no-op when no builder exists yet —
    /// whitespace-only pre-text is dropped without creating one, so
    /// the ancestor's `started` flag is still false when the nested
    /// block is emitted and text later resumes in the ancestor.
    /// Inheriting the ancestor start then would emit a block that
    /// overlaps the nested one and is out of source order. Blocks
    /// emitted without going through `ensure_builder` (thematic
    /// breaks, tables, eagerly-created list-item/pre builders
    /// nested in a paragraph) make the same check necessary.
    fn container_start_available(&self, container_start: usize) -> bool {
        let abs_start = self.map.abs(container_start);
        self.out
            .iter()
            .all(|block| block.source.end.get() <= abs_start)
    }

    fn ensure_builder(&mut self, token_start: usize) {
        if self.builder.is_some() {
            return;
        }
        let align = self.inherited_align();
        let (quote_level, quote_kind) = self.quote_now();
        let mut kind = self.paragraph_kind(None);
        let mut start = token_start;
        let mut list_depth = 0u8;
        let mut mark_pos: Option<usize> = None;
        for (index, ctx) in self.stack.iter().enumerate().rev() {
            match ctx {
                Ctx::Para {
                    start: para_start,
                    heading,
                    started,
                    ..
                } => {
                    kind = self.paragraph_kind(*heading);
                    // Only the first builder from a container may
                    // inherit its start, and only while no emitted
                    // block overlaps it (later ones would overlap
                    // earlier blocks' sources and break ordering).
                    // This builder counts as started either way.
                    if !started {
                        mark_pos = Some(index);
                        if self.container_start_available(*para_start) {
                            start = *para_start;
                        }
                    }
                    break;
                }
                Ctx::ListItem {
                    start: li_start,
                    prefix,
                    depth,
                    started,
                } => {
                    kind = BlockKind::ListItem {
                        prefix: prefix.clone(),
                    };
                    if !started {
                        mark_pos = Some(index);
                        if self.container_start_available(*li_start) {
                            start = *li_start;
                        }
                    }
                    list_depth = *depth;
                    break;
                }
                Ctx::BlockQuote | Ctx::UnknownBlock { .. } | Ctx::List { .. } => {
                    // Implicit paragraph inside the container: the
                    // source starts at the first content token.
                    break;
                }
                _ => {}
            }
        }
        if let Some(pos) = mark_pos {
            match &mut self.stack[pos] {
                Ctx::Para { started, .. } | Ctx::ListItem { started, .. } => {
                    *started = true;
                }
                _ => {}
            }
        }
        self.builder = Some(Builder {
            kind,
            align,
            start,
            quote_level,
            quote_kind,
            list_depth,
            text: String::new(),
            sources: Vec::new(),
            inlines: Vec::new(),
            inline_stack: Vec::new(),
        });
    }

    fn flush_builder(&mut self, end_rel: usize) {
        let Some(mut builder) = self.builder.take() else {
            return;
        };
        builder.finish_all(end_rel, &self.map);
        let is_code = matches!(builder.kind, BlockKind::CodeBlock { .. });
        if !is_code {
            builder.trim_trailing_ws();
        }
        let meaningful = !builder.text.is_empty()
            || builder.inlines.iter().any(|span| {
                matches!(
                    span.kind,
                    InlineKind::Image | InlineKind::Badge | InlineKind::Picture
                )
            });
        if !meaningful {
            return;
        }
        let mut block = Block::new(builder.kind, self.range(builder.start, end_rel));
        block.text = builder.text;
        block.grapheme_sources = builder.sources;
        block.inlines = builder.inlines;
        let _ = block.set_align(builder.align);
        let _ = block.set_list_depth(builder.list_depth);
        let _ = block.set_quote_context(builder.quote_level, builder.quote_kind);
        let (details_id, details_part) = self.details_stamp;
        let _ = block.set_details(details_id, details_part);
        if block.validate().is_ok() {
            self.out.push(block);
        }
    }

    fn emit_thematic_break(&mut self, start: usize, end: usize) {
        let (quote_level, quote_kind) = self.quote_now();
        let mut block = Block::new(BlockKind::ThematicBreak, self.range(start, end));
        let _ = block.set_quote_context(quote_level, quote_kind);
        let (details_id, details_part) = self.details_stamp;
        let _ = block.set_details(details_id, details_part);
        self.out.push(block);
    }

    // -- target helpers (main builder vs. active table cell) ------

    fn table_pos(&self) -> Option<usize> {
        self.stack
            .iter()
            .rposition(|ctx| matches!(ctx, Ctx::Table(_)))
    }

    fn cell_active(&self) -> bool {
        match self.table_pos() {
            Some(pos) => match &self.stack[pos] {
                Ctx::Table(state) => state.cell.is_some(),
                _ => false,
            },
            None => false,
        }
    }

    fn append_placeholder_to_target(&mut self, text: &str, start: usize, end: usize) {
        if self.cell_active()
            && let Some(pos) = self.table_pos()
        {
            if let Ctx::Table(state) = &mut self.stack[pos]
                && let Some(cell) = &mut state.cell
            {
                cell.builder.append_synthetic(text, start, end, &self.map);
            }
            return;
        }
        self.ensure_builder(start);
        if let Some(builder) = &mut self.builder {
            builder.append_synthetic(text, start, end, &self.map);
        }
    }

    fn emit_picture_to_target(&mut self, picture: PictureState, end_rel: usize) {
        // Resolve the enclosing link from whichever builder the
        // picture lands in, then emit through that builder.
        let make_label = |link: Option<String>| -> Option<String> {
            let mut segments: Vec<String> = Vec::new();
            if let Some(url) = &picture.dark {
                segments.push(format!("dark={url}"));
            }
            if let Some(url) = &picture.light {
                segments.push(format!("light={url}"));
            }
            if let Some(url) = &picture.any {
                segments.push(format!("any={url}"));
            }
            if let Some(url) = link {
                segments.push(format!("link={url}"));
            }
            if segments.is_empty() {
                None
            } else {
                Some(segments.join("\u{1f}"))
            }
        };
        let fallback = picture.fallback.as_ref();
        let fallback_src = fallback.and_then(|img| img.src.clone());
        let destination_owned = fallback_src.clone().or_else(|| {
            picture
                .dark
                .clone()
                .or_else(|| picture.light.clone())
                .or_else(|| picture.any.clone())
        });
        if destination_owned.is_none()
            && picture.dark.is_none()
            && picture.light.is_none()
            && picture.any.is_none()
        {
            return;
        }
        let alt = fallback.map_or_else(String::new, |img| img.alt.clone());
        let title = fallback.and_then(|img| img.title.clone());
        let start = picture.start;
        let emit = |builder: &mut Builder, map: &OffsetMap| {
            let link = builder.enclosing_link_destination();
            builder.inline_stack.push(OpenInline {
                kind: InlineKind::Picture,
                start: map.byte_offset(start),
                text: String::new(),
                destination: destination_owned.clone(),
                title: title.clone(),
                label: make_label(link),
            });
            builder.append_synthetic(&alt, start, end_rel, map);
            builder.finish_up_to(InlineKind::Picture, end_rel, map);
        };
        if self.cell_active()
            && let Some(pos) = self.table_pos()
        {
            if let Ctx::Table(state) = &mut self.stack[pos]
                && let Some(cell) = &mut state.cell
            {
                emit(&mut cell.builder, &self.map);
            }
            return;
        }
        self.ensure_builder(start);
        if let Some(builder) = &mut self.builder {
            emit(builder, &self.map);
        }
    }

    // -- main loop ---------------------------------------------------

    fn run(&mut self) {
        let tokens = tokenize(self.html);
        for token in tokens {
            match self.stack.last() {
                Some(Ctx::Hidden { .. } | Ctx::Media { .. }) => {
                    self.handle_skip_token(token);
                    continue;
                }
                Some(Ctx::Picture(_)) => {
                    self.handle_picture_token(token);
                    continue;
                }
                _ => {}
            }
            if self.table_pos().is_some() {
                self.handle_table_token(token);
                continue;
            }
            if self.stack.iter().any(|ctx| matches!(ctx, Ctx::Pre { .. })) {
                self.handle_pre_token(token);
                continue;
            }
            self.handle_general_token(token);
        }
        // Auto-close everything still open, innermost first.
        while let Some(ctx) = self.stack.pop() {
            self.pop_ctx(ctx, self.html.len(), true);
        }
        self.flush_builder(self.html.len());
    }

    fn handle_skip_token(&mut self, token: Token) {
        match token {
            Token::Open { tag, .. } => match self.stack.last_mut() {
                Some(Ctx::Hidden { name, depth }) if *name == tag.name && !tag.self_closing => {
                    *depth += 1;
                }
                Some(Ctx::Media { name, depth, .. }) if *name == tag.name && !tag.self_closing => {
                    *depth += 1;
                }
                _ => {}
            },
            Token::Close { tag, end, .. } => {
                enum Action {
                    None,
                    PopHidden,
                    PopMedia(String, usize),
                }
                let action = match self.stack.last_mut() {
                    Some(Ctx::Hidden { name, depth }) if *name == tag.name => {
                        *depth -= 1;
                        if *depth == 0 {
                            Action::PopHidden
                        } else {
                            Action::None
                        }
                    }
                    Some(Ctx::Media {
                        name,
                        start,
                        placeholder,
                        depth,
                    }) if *name == tag.name => {
                        *depth -= 1;
                        if *depth == 0 {
                            Action::PopMedia(placeholder.clone(), *start)
                        } else {
                            Action::None
                        }
                    }
                    _ => Action::None,
                };
                match action {
                    Action::PopHidden => {
                        self.stack.pop();
                    }
                    Action::PopMedia(placeholder, start) => {
                        self.stack.pop();
                        self.append_placeholder_to_target(&placeholder, start, end);
                    }
                    Action::None => {}
                }
            }
            _ => {}
        }
    }

    fn handle_picture_token(&mut self, token: Token) {
        match token {
            Token::Open { tag, .. } if tag.name == "source" => {
                if let Some(Ctx::Picture(picture)) = self.stack.last_mut() {
                    let url = first_srcset_url(&tag);
                    let scheme = source_scheme(tag.attr("media"));
                    match scheme {
                        Some(Scheme::Dark) => {
                            if picture.dark.is_none() {
                                picture.dark = url;
                            }
                        }
                        Some(Scheme::Light) => {
                            if picture.light.is_none() {
                                picture.light = url;
                            }
                        }
                        None => {
                            if picture.any.is_none() {
                                picture.any = url;
                            }
                        }
                    }
                }
            }
            Token::Open { tag, .. } if tag.name == "img" => {
                if let Some(Ctx::Picture(picture)) = self.stack.last_mut() {
                    picture.fallback = Some(ImgInfo {
                        src: attr_non_empty(&tag, "src"),
                        alt: attr_decoded(&tag, "alt").unwrap_or_default(),
                        title: attr_non_empty(&tag, "title"),
                    });
                }
            }
            Token::Close { tag, end, .. } if tag.name == "picture" => {
                if let Some(Ctx::Picture(picture)) = self.stack.pop() {
                    let picture = *picture;
                    self.emit_picture_to_target(picture, end);
                }
            }
            _ => {}
        }
    }

    fn handle_pre_token(&mut self, token: Token) {
        match token {
            Token::Text { start, end } => {
                // Strip the single newline immediately following
                // `<pre>` (HTML rule), then keep text verbatim.
                let mut segments = decode_text(&self.html[start..end], start);
                let pre_started = match self
                    .stack
                    .iter()
                    .rposition(|ctx| matches!(ctx, Ctx::Pre { .. }))
                {
                    Some(pos) => match &mut self.stack[pos] {
                        Ctx::Pre { started, .. } => {
                            let was = *started;
                            *started = true;
                            was
                        }
                        _ => true,
                    },
                    None => true,
                };
                if !pre_started
                    && let Some(first) = segments.first()
                    && is_collapsible_ws(&first.0)
                {
                    segments.remove(0);
                }
                if let Some(builder) = &mut self.builder {
                    builder.append_decoded(&segments, &self.map, false);
                }
            }
            Token::Open { tag, start, end } if tag.name == "br" => {
                if let Some(builder) = &mut self.builder {
                    builder.append_synthetic("\n", start, end, &self.map);
                }
            }
            Token::Open { tag, .. } if tag.name == "code" => {
                let language = tag.attr("class").and_then(|class| {
                    class.split_whitespace().find_map(|token| {
                        token
                            .strip_prefix("language-")
                            .or_else(|| token.strip_prefix("lang-"))
                            .map(str::to_owned)
                    })
                });
                if let (Some(builder), Some(language)) = (&mut self.builder, language)
                    && let BlockKind::CodeBlock { language: slot, .. } = &mut builder.kind
                {
                    *slot = Some(language);
                }
            }
            Token::Close { tag, end, .. } if tag.name == "pre" => {
                self.flush_builder(end);
                self.remove_ctx_where(|ctx| matches!(ctx, Ctx::Pre { .. }));
            }
            _ => {}
        }
    }

    fn remove_ctx_where<F: Fn(&Ctx) -> bool>(&mut self, pred: F) {
        if let Some(pos) = self.stack.iter().rposition(pred) {
            self.stack.remove(pos);
        }
    }

    // -- tables ------------------------------------------------------

    fn table_state_mut(&mut self) -> Option<&mut TableState> {
        let pos = self.table_pos()?;
        match &mut self.stack[pos] {
            Ctx::Table(state) => Some(state),
            _ => None,
        }
    }

    fn finish_cell(&mut self, end_rel: usize) {
        // Take the cell out first so finishing it with the offset
        // map does not fight the table-state borrow.
        let Some(pos) = self.table_pos() else {
            return;
        };
        let cell = match &mut self.stack[pos] {
            Ctx::Table(state) => state.cell.take(),
            _ => None,
        };
        let Some(mut cell) = cell else {
            return;
        };
        cell.builder.finish_all(end_rel, &self.map);
        cell.builder.trim_trailing_ws();
        let done = CellDone {
            header: cell.header,
            align: cell.align,
            start: cell.builder.start,
            end: end_rel.max(cell.builder.start),
            text: cell.builder.text,
            sources: cell.builder.sources,
            inlines: cell.builder.inlines,
        };
        if let Ctx::Table(state) = &mut self.stack[pos] {
            match &mut state.row {
                Some(row) => row.cells.push(done),
                None => {
                    state.row = Some(RowState {
                        start: done.start,
                        end: done.end,
                        cells: vec![done],
                    });
                }
            }
        }
    }

    fn finish_row(&mut self, end_rel: usize) {
        let Some(state) = self.table_state_mut() else {
            return;
        };
        if let Some(mut row) = state.row.take() {
            if row.end < end_rel {
                row.end = end_rel;
            }
            state.rows.push(row);
        }
    }

    fn flush_table(&mut self, mut state: TableState, _end_rel: usize) {
        // `state.cell`/`state.row` were finished by the caller path.
        let rows: Vec<RowState> = std::mem::take(&mut state.rows);
        if rows.is_empty() {
            return;
        }
        let cols = rows[0].cells.len();
        let rectangular = cols > 0 && rows.iter().all(|row| row.cells.len() == cols);
        let (quote_level, quote_kind) = (state.quote_level, state.quote_kind);
        if rectangular {
            let table_id = self.next_table_id;
            self.next_table_id = self.next_table_id.saturating_add(1);
            for (row_index, row) in rows.into_iter().enumerate() {
                for (column, cell) in row.cells.into_iter().enumerate() {
                    let mut block =
                        Block::new(BlockKind::TableCell, self.range(cell.start, cell.end));
                    block.text = cell.text;
                    block.grapheme_sources = cell.sources;
                    block.inlines = cell.inlines;
                    let _ = block.set_quote_context(quote_level, quote_kind);
                    let (details_id, details_part) = self.details_stamp;
                    let _ = block.set_details(details_id, details_part);
                    let _ = block.set_table_cell(Some(TableCellInfo {
                        header: cell.header,
                        align: cell.align,
                        column,
                        table_id,
                        row: u32::try_from(row_index).unwrap_or(u32::MAX),
                    }));
                    if block.validate().is_ok() {
                        self.out.push(block);
                    }
                }
            }
        } else {
            // `a | b` paragraph lines, one per row.
            for row in rows {
                if row.cells.is_empty() {
                    continue;
                }
                let mut text = String::new();
                let mut sources: Vec<SourceRange> = Vec::new();
                let mut inlines: Vec<InlineSpan> = Vec::new();
                for (index, cell) in row.cells.into_iter().enumerate() {
                    if index > 0 {
                        text.push_str(" | ");
                        let at = ByteOffset(
                            cell.sources
                                .first()
                                .map_or(self.map.abs(cell.start), |r| r.start.get()),
                        );
                        for _ in 0..3 {
                            sources.push(SourceRange::point(at));
                        }
                    }
                    text.push_str(&cell.text);
                    sources.extend(cell.sources);
                    inlines.extend(cell.inlines);
                }
                if text.trim().is_empty() {
                    continue;
                }
                let mut block = Block::new(
                    BlockKind::Paragraph,
                    self.range(row.start, row.end.max(row.start)),
                );
                block.text = text;
                block.grapheme_sources = sources;
                block.inlines = inlines;
                let _ = block.set_quote_context(quote_level, quote_kind);
                let (details_id, details_part) = self.details_stamp;
                let _ = block.set_details(details_id, details_part);
                if block.validate().is_ok() {
                    self.out.push(block);
                }
            }
        }
    }

    fn handle_table_token(&mut self, token: Token) {
        match token {
            Token::Text { start, end } => {
                let segments = decode_text(&self.html[start..end], start);
                if self.cell_active() {
                    if let Some(pos) = self.table_pos()
                        && let Ctx::Table(state) = &mut self.stack[pos]
                        && let Some(cell) = &mut state.cell
                    {
                        cell.builder.append_decoded(&segments, &self.map, true);
                    }
                } else if segments.iter().any(|(g, _, _)| !is_collapsible_ws(g)) {
                    // Stray text directly in a table: implicit cell.
                    self.start_cell(start, false, TableAlign::None);
                    if let Some(pos) = self.table_pos()
                        && let Ctx::Table(state) = &mut self.stack[pos]
                        && let Some(cell) = &mut state.cell
                    {
                        cell.builder.append_decoded(&segments, &self.map, true);
                    }
                }
            }
            Token::Open { tag, start, .. } => match tag.name.as_str() {
                "tr" => {
                    self.finish_cell(start);
                    self.finish_row(start);
                    if let Some(state) = self.table_state_mut() {
                        state.row = Some(RowState {
                            start,
                            end: start,
                            cells: Vec::new(),
                        });
                    }
                }
                "th" | "td" => {
                    self.finish_cell(start);
                    if let Some(state) = self.table_state_mut()
                        && state.row.is_none()
                    {
                        state.row = Some(RowState {
                            start,
                            end: start,
                            cells: Vec::new(),
                        });
                    }
                    self.start_cell(
                        start,
                        tag.name == "th",
                        parse_table_align(tag.attr("align")),
                    );
                }
                "table" => {
                    self.cell_space(start);
                }
                _ => self.handle_cell_inline_token(&tag, start, true),
            },
            Token::Close { tag, end, .. } => match tag.name.as_str() {
                "th" | "td" => self.finish_cell(end),
                "tr" => {
                    self.finish_cell(end);
                    self.finish_row(end);
                }
                "table" => {
                    self.finish_cell(end);
                    self.finish_row(end);
                    if let Some(pos) = self.table_pos()
                        && let Some(state) = self.stack.remove(pos).table_box()
                    {
                        self.flush_table(*state, end);
                    }
                }
                _ => self.handle_cell_inline_token(&tag, end, false),
            },
            Token::Skip => {}
        }
    }

    fn start_cell(&mut self, start: usize, header: bool, align: TableAlign) {
        let (quote_level, quote_kind) = self.quote_now();
        if let Some(state) = self.table_state_mut() {
            state.cell = Some(CellState {
                header,
                align,
                builder: Builder {
                    kind: BlockKind::TableCell,
                    align: BlockAlign::Left,
                    start,
                    quote_level,
                    quote_kind,
                    list_depth: 0,
                    text: String::new(),
                    sources: Vec::new(),
                    inlines: Vec::new(),
                    inline_stack: Vec::new(),
                },
            });
        }
    }

    /// A single synthetic space in a cell (block tags inside cells
    /// degrade to a word separator).
    fn cell_space(&mut self, at: usize) {
        if let Some(pos) = self.table_pos()
            && let Ctx::Table(state) = &mut self.stack[pos]
            && let Some(cell) = &mut state.cell
            && !cell.builder.text.is_empty()
            && !cell.builder.text.ends_with(' ')
        {
            cell.builder.append_synthetic(" ", at, at, &self.map);
        }
    }

    /// Inline-level token inside a table cell. `is_open` tokens are
    /// [`HtmlTag`] opens; closes arrive with their end offset in
    /// `at_end` (the builder finish end for opens either way).
    fn handle_cell_inline_token(&mut self, tag: &HtmlTag, at: usize, is_open: bool) {
        // Hidden/media/picture/special tokens inside a cell behave
        // as outside one, targeting the cell at emission time.
        if is_open {
            if HIDDEN_TAGS.contains(&tag.name.as_str()) {
                if !tag.self_closing {
                    self.stack.push(Ctx::Hidden {
                        name: tag.name.clone(),
                        depth: 1,
                    });
                }
                return;
            }
            if MEDIA_TAGS.contains(&tag.name.as_str()) {
                let placeholder = placeholder_text(&tag.name, tag);
                if tag.name == "embed" || tag.self_closing {
                    self.append_placeholder_to_target(&placeholder, at, at + tag.len);
                } else {
                    self.stack.push(Ctx::Media {
                        name: tag.name.clone(),
                        start: at,
                        placeholder,
                        depth: 1,
                    });
                }
                return;
            }
            if tag.name == "picture" {
                if !tag.self_closing {
                    self.stack.push(Ctx::Picture(Box::new(PictureState {
                        start: at,
                        dark: None,
                        light: None,
                        any: None,
                        fallback: None,
                    })));
                }
                return;
            }
            if tag.name == "img" {
                if let Some(pos) = self.table_pos()
                    && let Ctx::Table(state) = &mut self.stack[pos]
                    && let Some(cell) = &mut state.cell
                {
                    builder_emit_img(
                        &mut cell.builder,
                        tag,
                        at,
                        at + tag.len,
                        &self.map,
                        self.badge_endpoint_host,
                    );
                }
                return;
            }
            if tag.name == "br" {
                if let Some(pos) = self.table_pos()
                    && let Ctx::Table(state) = &mut self.stack[pos]
                    && let Some(cell) = &mut state.cell
                {
                    cell.builder
                        .append_synthetic("\n", at, at + tag.len, &self.map);
                }
                return;
            }
            if inline_kind(&tag.name).is_some() {
                if let Some(pos) = self.table_pos()
                    && let Ctx::Table(state) = &mut self.stack[pos]
                    && let Some(cell) = &mut state.cell
                {
                    builder_open_inline(&mut cell.builder, tag, at, &self.map);
                }
                return;
            }
            // Any other open tag inside a cell: word separator.
            self.cell_space(at);
        } else if inline_kind(&tag.name).is_some()
            && let Some(pos) = self.table_pos()
            && let Ctx::Table(state) = &mut self.stack[pos]
            && let Some(cell) = &mut state.cell
        {
            let kind = inline_kind(&tag.name).expect("checked above");
            cell.builder.finish_up_to(kind, at, &self.map);
        }
    }

    // -- general tokens ------------------------------------------------

    fn handle_general_token(&mut self, token: Token) {
        match token {
            Token::Text { start, end } => {
                let segments = decode_text(&self.html[start..end], start);
                if self.builder.is_none() && segments.iter().all(|(g, _, _)| is_collapsible_ws(g)) {
                    return;
                }
                self.ensure_builder(start);
                if let Some(builder) = &mut self.builder {
                    builder.append_decoded(&segments, &self.map, true);
                }
            }
            Token::Open { tag, start, end } => self.handle_general_open(tag, start, end),
            Token::Close { tag, end, .. } => self.handle_general_close(&tag, end),
            Token::Skip => {}
        }
    }

    fn handle_general_open(&mut self, tag: HtmlTag, start: usize, end: usize) {
        let name = tag.name.as_str();
        if HIDDEN_TAGS.contains(&name) {
            if !tag.self_closing {
                self.stack.push(Ctx::Hidden {
                    name: tag.name.clone(),
                    depth: 1,
                });
            }
            return;
        }
        if MEDIA_TAGS.contains(&name) {
            let placeholder = placeholder_text(name, &tag);
            if name == "embed" || tag.self_closing {
                self.ensure_builder(start);
                if let Some(builder) = &mut self.builder {
                    builder.append_synthetic(&placeholder, start, end, &self.map);
                }
            } else {
                self.stack.push(Ctx::Media {
                    name: tag.name.clone(),
                    start,
                    placeholder,
                    depth: 1,
                });
            }
            return;
        }
        match name {
            "picture" => {
                if !tag.self_closing {
                    self.stack.push(Ctx::Picture(Box::new(PictureState {
                        start,
                        dark: None,
                        light: None,
                        any: None,
                        fallback: None,
                    })));
                }
            }
            "source" | "wbr" => {}
            "hr" => {
                self.flush_builder(start);
                self.emit_thematic_break(start, end);
            }
            "br" => {
                self.ensure_builder(start);
                if let Some(builder) = &mut self.builder {
                    builder.append_synthetic("\n", start, end, &self.map);
                }
            }
            "img" => {
                self.ensure_builder(start);
                if let Some(builder) = &mut self.builder {
                    builder_emit_img(
                        builder,
                        &tag,
                        start,
                        end,
                        &self.map,
                        self.badge_endpoint_host,
                    );
                }
            }
            "p" | "div" | "center" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush_builder(start);
                if !tag.self_closing {
                    let heading = if name.starts_with('h') && name.len() == 2 {
                        name[1..].parse::<u8>().ok()
                    } else {
                        None
                    };
                    let align =
                        parse_block_align(tag.attr("align")).unwrap_or(if name == "center" {
                            BlockAlign::Center
                        } else {
                            BlockAlign::Left
                        });
                    self.stack.push(Ctx::Para {
                        name: tag.name.clone(),
                        start,
                        align,
                        heading,
                        started: false,
                    });
                }
            }
            "ul" | "ol" => {
                self.flush_builder(start);
                if !tag.self_closing {
                    let ordered = name == "ol";
                    let next = if ordered {
                        attr_decoded(&tag, "start")
                            .and_then(|s| s.trim().parse::<u64>().ok())
                            .unwrap_or(1)
                    } else {
                        1
                    };
                    self.stack.push(Ctx::List {
                        name: tag.name.clone(),
                        ordered,
                        next,
                    });
                }
            }
            "li" => {
                self.flush_builder(start);
                let depth = self
                    .stack
                    .iter()
                    .filter(|ctx| matches!(ctx, Ctx::List { .. }))
                    .count()
                    .max(1);
                let indent = "  ".repeat(depth - 1);
                let marker = match self.stack.iter_mut().rev().find_map(|ctx| match ctx {
                    Ctx::List { ordered, next, .. } => {
                        let number = *next;
                        *next = next.saturating_add(1);
                        Some((*ordered, number))
                    }
                    _ => None,
                }) {
                    Some((true, number)) => format!("{number}. "),
                    _ => "- ".to_owned(),
                };
                let prefix = format!("{indent}{marker}");
                let depth_u8 = u8::try_from(depth).unwrap_or(u8::MAX);
                self.stack.push(Ctx::ListItem {
                    start,
                    prefix: prefix.clone(),
                    depth: depth_u8,
                    started: true,
                });
                let (quote_level, quote_kind) = self.quote_now();
                self.builder = Some(Builder {
                    kind: BlockKind::ListItem { prefix },
                    align: self.inherited_align(),
                    start,
                    quote_level,
                    quote_kind,
                    list_depth: depth_u8,
                    text: String::new(),
                    sources: Vec::new(),
                    inlines: Vec::new(),
                    inline_stack: Vec::new(),
                });
                if tag.self_closing {
                    self.flush_builder(end);
                    self.stack.pop();
                }
            }
            "blockquote" => {
                self.flush_builder(start);
                if !tag.self_closing {
                    self.stack.push(Ctx::BlockQuote);
                }
            }
            "pre" => {
                self.flush_builder(start);
                self.stack.push(Ctx::Pre { started: false });
                let (quote_level, quote_kind) = self.quote_now();
                self.builder = Some(Builder {
                    kind: BlockKind::CodeBlock {
                        language: None,
                        fenced: false,
                    },
                    align: BlockAlign::Left,
                    start,
                    quote_level,
                    quote_kind,
                    list_depth: 0,
                    text: String::new(),
                    sources: Vec::new(),
                    inlines: Vec::new(),
                    inline_stack: Vec::new(),
                });
                if tag.self_closing {
                    self.flush_builder(end);
                    self.stack.pop();
                }
            }
            "table" => {
                self.flush_builder(start);
                let (quote_level, quote_kind) = self.quote_now();
                self.stack.push(Ctx::Table(Box::new(TableState {
                    quote_level,
                    quote_kind,
                    rows: Vec::new(),
                    row: None,
                    cell: None,
                })));
                if tag.self_closing {
                    self.finish_table_ctx(end);
                }
            }
            _ if inline_kind(name).is_some() => {
                self.ensure_builder(start);
                if let Some(builder) = &mut self.builder {
                    builder_open_inline(builder, &tag, start, &self.map);
                }
            }
            _ if UNKNOWN_BLOCK_TAGS.contains(&name) => {
                self.flush_builder(start);
                if !tag.self_closing {
                    self.stack.push(Ctx::UnknownBlock {
                        name: tag.name.clone(),
                        align: parse_block_align(tag.attr("align")),
                    });
                }
            }
            _ => {
                // Unknown/presentational inline tag: dropped, inner
                // text kept as ordinary text/inline content.
            }
        }
    }

    fn finish_table_ctx(&mut self, end_rel: usize) {
        self.finish_cell(end_rel);
        self.finish_row(end_rel);
        if let Some(pos) = self.table_pos()
            && let Some(state) = self.stack.remove(pos).table_box()
        {
            self.flush_table(*state, end_rel);
        }
    }

    fn handle_general_close(&mut self, tag: &HtmlTag, end: usize) {
        let name = tag.name.as_str();
        if let Some(kind) = inline_kind(name) {
            if let Some(builder) = &mut self.builder {
                builder.finish_up_to(kind, end, &self.map);
            }
            return;
        }
        // Find the matching container context, if any.
        let pos = self.stack.iter().rposition(|ctx| match ctx {
            Ctx::Para {
                name: para_name, ..
            } => para_name == name,
            Ctx::UnknownBlock {
                name: block_name, ..
            } => block_name == name,
            Ctx::List {
                name: list_name, ..
            } => list_name == name,
            Ctx::ListItem { .. } => name == "li",
            Ctx::BlockQuote => name == "blockquote",
            Ctx::Pre { .. } => name == "pre",
            Ctx::Table(_) => name == "table",
            Ctx::Picture(_) => name == "picture",
            Ctx::Hidden { name: hidden, .. } => hidden == name,
            Ctx::Media { name: media, .. } => media == name,
        });
        let Some(pos) = pos else {
            return; // stray closer: ignore
        };
        // Unwind innermost-first; auto-closed inner contexts end at
        // this closer's start, the matched one at its end.
        while self.stack.len() > pos {
            let matched = self.stack.len() - 1 == pos;
            let ctx = self.stack.pop().expect("len checked");
            let ctx_end = if matched {
                end
            } else {
                tag_start_of_close(self, end)
            };
            self.pop_ctx(ctx, ctx_end, matched);
        }
    }

    /// Pops one context at `end_rel`, flushing whatever it owned.
    fn pop_ctx(&mut self, ctx: Ctx, end_rel: usize, _matched: bool) {
        match ctx {
            Ctx::Para { .. }
            | Ctx::UnknownBlock { .. }
            | Ctx::BlockQuote
            | Ctx::List { .. }
            | Ctx::ListItem { .. }
            | Ctx::Pre { .. } => {
                self.flush_builder(end_rel);
            }
            Ctx::Table(mut state) => {
                // Finish any open cell/row into this state first.
                let cell = state.cell.take();
                if let Some(mut cell) = cell {
                    cell.builder.finish_all(end_rel, &self.map);
                    cell.builder.trim_trailing_ws();
                    let done = CellDone {
                        header: cell.header,
                        align: cell.align,
                        start: cell.builder.start,
                        end: end_rel.max(cell.builder.start),
                        text: cell.builder.text,
                        sources: cell.builder.sources,
                        inlines: cell.builder.inlines,
                    };
                    match &mut state.row {
                        Some(row) => row.cells.push(done),
                        None => {
                            state.row = Some(RowState {
                                start: done.start,
                                end: done.end,
                                cells: vec![done],
                            });
                        }
                    }
                }
                if let Some(mut row) = state.row.take() {
                    if row.end < end_rel {
                        row.end = end_rel;
                    }
                    state.rows.push(row);
                }
                self.flush_table(*state, end_rel);
            }
            Ctx::Picture(picture) => {
                self.emit_picture_to_target(*picture, end_rel);
            }
            Ctx::Hidden { .. } => {}
            Ctx::Media {
                start, placeholder, ..
            } => {
                self.append_placeholder_to_target(&placeholder, start, end_rel);
            }
        }
    }
}

/// The start offset of a close token whose end is `end` — only used
/// to auto-close mis-nested inner contexts at the closer's start.
/// We approximate with the end of the previous token's content by
/// scanning back to the `<` of this close tag in the leaf text.
fn tag_start_of_close(structurer: &Structurer<'_>, end: usize) -> usize {
    let slice = &structurer.html[..end.min(structurer.html.len())];
    slice.rfind('<').unwrap_or(end)
}

impl Ctx {
    fn table_box(self) -> Option<Box<TableState>> {
        match self {
            Ctx::Table(state) => Some(state),
            _ => None,
        }
    }
}

pub(crate) enum Scheme {
    Dark,
    Light,
}

pub(crate) fn source_scheme(media: Option<&str>) -> Option<Scheme> {
    let normalized: String = media
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    if normalized.contains("(prefers-color-scheme:dark)") {
        Some(Scheme::Dark)
    } else if normalized.contains("(prefers-color-scheme:light)") {
        Some(Scheme::Light)
    } else {
        None
    }
}

/// First URL of a `srcset` candidate list (descriptors ignored —
/// best-effort), or the `src` attribute when no `srcset` is given.
pub(crate) fn first_srcset_url(tag: &HtmlTag) -> Option<String> {
    if let Some(srcset) = attr_decoded(tag, "srcset") {
        let first_candidate = srcset.split(',').next()?;
        let url = first_candidate.split_whitespace().next()?;
        return non_empty(url);
    }
    attr_non_empty(tag, "src")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizer_splits_tags_text_and_comments() {
        let tokens = tokenize("<p align=\"center\">a <!--x--> <br/> b</p>");
        let kinds: Vec<&str> = tokens
            .iter()
            .map(|token| match token {
                Token::Text { .. } => "text",
                Token::Open { .. } => "open",
                Token::Close { .. } => "close",
                Token::Skip => "skip",
            })
            .collect();
        assert_eq!(
            kinds,
            ["open", "text", "skip", "text", "open", "text", "close"]
        );
    }

    #[test]
    fn tokenizer_literal_less_than_and_unterminated_tag() {
        // Must not panic; the stray '<' stays text and the
        // unterminated tag consumes the rest of the input.
        let source = "a < b <a href=\"x\"";
        let tokens = tokenize(source);
        let text: String = tokens
            .iter()
            .filter_map(|token| match token {
                Token::Text { start, end } => Some(&source[*start..*end]),
                _ => None,
            })
            .collect();
        assert!(text.contains("a < b"), "literal text kept");
    }

    #[test]
    fn entity_decoding_maps_ranges() {
        let segs = decode_text("a &amp; &#233;&#x41; &nbsp;", 10);
        let texts: Vec<&str> = segs.iter().map(|(g, _, _)| g.as_str()).collect();
        assert_eq!(texts, ["a", " ", "&", " ", "é", "A", " ", "\u{a0}"]);
        let amp = segs.iter().find(|(g, _, _)| g == "&").expect("amp");
        assert_eq!((amp.1, amp.2), (12, 17), "&amp; full range");
        let e_acute = segs.iter().find(|(g, _, _)| g == "é").expect("é");
        assert_eq!(
            e_acute.2 - e_acute.1,
            "&#233;".len(),
            "numeric entity range"
        );
    }

    #[test]
    fn forbidden_entity_chars_decode_to_replacement() {
        // ESC (C0 control) and RLO (bidi override) must not enter
        // model text; both become U+FFFD.
        let segs = decode_text("a&#27;b&#8238;c", 0);
        let texts: Vec<&str> = segs.iter().map(|(g, _, _)| g.as_str()).collect();
        assert_eq!(texts, ["a", "\u{fffd}", "b", "\u{fffd}", "c"]);
    }

    #[test]
    fn decode_text_combining_grapheme_maps_outer_chars() {
        // "e" + combining acute + entity: one grapheme spanning the
        // base/combining chars, then the decoded entity.
        let segs = decode_text("e\u{301}&amp;", 5);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].0, "e\u{301}");
        assert_eq!((segs[0].1, segs[0].2), (5, 8));
        assert_eq!(segs[1].0, "&");
        assert_eq!((segs[1].1, segs[1].2), (8, 13));
    }

    #[test]
    fn placeholder_src_strips_bidi_controls() {
        let cleaned = sanitise_placeholder_src("https://x/\u{202e}bad\u{200f}");
        assert!(!cleaned.contains('\u{202e}'));
        assert!(!cleaned.contains('\u{200f}'));
    }

    #[test]
    fn srcset_first_url_and_scheme_media() {
        let tag = parse_html_tag(
            "<source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png 1x, dark2.png 2x\">",
        )
        .expect("tag");
        assert_eq!(first_srcset_url(&tag).as_deref(), Some("dark.png"));
        assert!(matches!(
            source_scheme(tag.attr("media")),
            Some(Scheme::Dark)
        ));
        let tag = parse_html_tag("<source src=\"plain.png\">").expect("tag");
        assert_eq!(first_srcset_url(&tag).as_deref(), Some("plain.png"));
        assert!(source_scheme(tag.attr("media")).is_none());
    }

    #[test]
    fn offset_map_folds_crlf_and_falls_back_on_divergence() {
        // Normalized "\n" from raw "\r\n": start maps to the `\r`,
        // end maps past the `\n`; later offsets shift cumulatively.
        let map = OffsetMap::new(100, "a\nb\n", "a\r\nb\r\n");
        assert_eq!(map.abs(0), 100, "'a'");
        assert_eq!(map.abs(1), 101, "'\\n' starts at the '\\r'");
        assert_eq!(map.abs(2), 103, "'b' after one folded CRLF");
        assert_eq!(map.abs(4), 106, "end past the final CRLF");
        assert_eq!(
            map.range(1, 2),
            SourceRange {
                start: ByteOffset(101),
                end: ByteOffset(103),
            },
            "the CRLF grapheme covers both raw bytes"
        );
        // Past-the-end offsets clamp to the raw slice end.
        assert_eq!(map.abs(999), 106);

        // LF-only and lone-`\r` texts align identically.
        let map = OffsetMap::new(0, "a\nb\rc", "a\nb\rc");
        assert_eq!((map.abs(1), map.abs(3), map.abs(5)), (1, 3, 5));

        // Divergence beyond CRLF folding: identity fallback (the
        // previous base+offset behaviour), never a panic.
        let map = OffsetMap::new(10, "abc", "axc");
        assert_eq!(map.abs(2), 12);
    }

    #[test]
    fn placeholder_sanitises_src() {
        let tag = parse_html_tag("<iframe src=\"https://e.test/a\u{1b}[31mb\">").expect("tag");
        let text = placeholder_text("iframe", &tag);
        assert!(text.starts_with("[iframe: https://e.test/a"), "{text}");
        assert!(!text.contains('\u{1b}'), "control chars stripped: {text:?}");
    }
}
