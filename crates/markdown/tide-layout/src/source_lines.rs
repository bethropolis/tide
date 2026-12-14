//! Source-revealed layout: blocks laid out verbatim from their source
//! slice (cursor inside), plus literal code-block contents. Shared
//! [`source_line_chunks`] clamps the block range to char boundaries so
//! a hand-built document whose range starts/ends mid-character cannot
//! panic the slicing below (previously `&source[start..end]` would).

use tide_document::{Block, BlockKind};
use tide_render_model::{Line, Span};
use tide_syntax_api::HighlightedSpan;
use tide_types::{ByteOffset, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

use crate::spans::{
    StyledGrapheme, expand_tabs, grapheme_width, make_span, point_span, spans_from_styled,
    syntax_style_at,
};

/// Byte offset floored to a char boundary.
fn floor_boundary(source: &str, mut offset: usize) -> usize {
    offset = offset.min(source.len());
    while !source.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// Byte offset ceiled to a char boundary.
fn ceil_boundary(source: &str, mut offset: usize) -> usize {
    offset = offset.min(source.len());
    while !source.is_char_boundary(offset) {
        offset += 1;
    }
    offset
}

/// `(source offset, line text without `\n`/trailing `\r`)` per source
/// line of `block`, with exact CRLF-safe offsets.
fn source_line_chunks<'a>(block: &Block, source: &'a str) -> Vec<(usize, &'a str)> {
    let start = floor_boundary(source, block.source.start.get());
    let end = ceil_boundary(source, block.source.end.get());
    let slice = &source[start..end];
    let mut chunks = Vec::new();
    let mut offset = start;
    for chunk in slice.split_inclusive('\n') {
        let raw_len = chunk.len();
        let text = chunk.strip_suffix('\n').unwrap_or(chunk);
        let text = text.strip_suffix('\r').unwrap_or(text);
        chunks.push((offset, text));
        offset = (offset + raw_len).min(end);
    }
    chunks
}

/// Number of visual lines [`source_lines`] would emit for `block`:
/// the [`source_line_chunks`] count over the char-boundary-clamped
/// source slice, with the empty-slice case counting as the single
/// blank line `source_lines` pushes. Counting `'\n'` bytes in the
/// clamped slice (no chunk allocation) — `split_inclusive('\n')`
/// yields one chunk per newline plus a final partial chunk iff the
/// slice is non-empty and does not end with `'\n'`.
pub(crate) fn source_line_count(block: &Block, source: &str) -> usize {
    let start = floor_boundary(source, block.source.start.get());
    let end = ceil_boundary(source, block.source.end.get());
    let slice = &source[start..end];
    if slice.is_empty() {
        return 1;
    }
    let newlines = slice.bytes().filter(|&byte| byte == b'\n').count();
    if slice.ends_with('\n') {
        newlines
    } else {
        newlines + 1
    }
}

/// Lays out a block verbatim from its source slice (syntax revealed).
pub(crate) fn source_lines(
    block: &Block,
    source: &str,
    style: &str,
    tab_width: usize,
) -> Vec<Line> {
    let mut lines = Vec::new();
    for (offset, chunk) in source_line_chunks(block, source) {
        let mut sources = Vec::new();
        let mut cursor = ByteOffset(offset);
        for grapheme in chunk.graphemes(true) {
            let end = cursor.saturating_add(grapheme.len());
            sources.push(SourceRange { start: cursor, end });
            cursor = end;
        }
        let (text, sources) = expand_tabs(chunk, &sources, tab_width);
        lines.push(Line::with_spans(vec![make_span(text, style, sources)]));
    }
    if lines.is_empty() {
        lines.push(Line::new());
    }
    lines
}

/// Lays out a revealed fenced code block straight from its source
/// slice (like [`source_lines`]), but styles content graphemes with
/// the syntax style of the corresponding `block.text` grapheme.
/// Fence graphemes have no `block.text` counterpart and keep `"source"`.
///
/// The source-offset -> `block.text`-offset map is built from
/// `block.grapheme_sources` (sorted by source start for code blocks)
/// paired with cumulative grapheme byte offsets in `block.text`.
pub(crate) fn revealed_code_lines(
    block: &Block,
    source: &str,
    syntax: &[HighlightedSpan],
    tab_width: usize,
) -> Vec<Line> {
    let mut source_to_text: Vec<(ByteOffset, ByteOffset)> =
        Vec::with_capacity(block.grapheme_sources.len());
    let mut text_offset = ByteOffset::ZERO;
    for (i, grapheme) in block.text.graphemes(true).enumerate() {
        if let Some(src) = block.grapheme_sources.get(i) {
            source_to_text.push((src.start, text_offset));
        }
        text_offset = text_offset.saturating_add(grapheme.len());
    }
    // Defensive: `grapheme_sources` are in document order for code
    // blocks; sorting keeps the binary search valid regardless.
    source_to_text.sort_unstable();

    let mut lines = Vec::new();
    for (offset, chunk) in source_line_chunks(block, source) {
        let mut entries: Vec<StyledGrapheme> = Vec::new();
        let mut cursor = ByteOffset(offset);
        for grapheme in chunk.graphemes(true) {
            let end = cursor.saturating_add(grapheme.len());
            let source_range = SourceRange { start: cursor, end };
            let style = source_to_text
                .binary_search_by_key(&cursor, |(src_start, _)| *src_start)
                .ok()
                .and_then(|idx| syntax_style_at(syntax, source_to_text[idx].1))
                .unwrap_or("source");
            entries.push(StyledGrapheme::single(
                grapheme.to_owned(),
                style.to_owned(),
                source_range,
            ));
            cursor = end;
        }
        lines.push(Line::with_spans(spans_from_styled(
            entries, tab_width, "source",
        )));
    }
    if lines.is_empty() {
        lines.push(Line::new());
    }
    lines
}

/// Lays out literal code-block contents, one visual line per source
/// line (splitting `block.text` at `'\n'` graphemes). With syntax
/// spans, each grapheme is styled by the span covering its cumulative
/// byte offset in `block.text`; without, every grapheme is `"code"`,
/// exactly as before.
pub(crate) fn code_lines(
    block: &Block,
    tab_width: usize,
    syntax: Option<&[HighlightedSpan]>,
) -> Vec<Line> {
    let fallback = if syntax.is_some() { "plain" } else { "code" };
    let mut lines: Vec<Line> = Vec::new();
    let mut current: Vec<StyledGrapheme> = Vec::new();
    let mut byte_offset = ByteOffset::ZERO;
    for (i, grapheme) in block.text.graphemes(true).enumerate() {
        let offset = byte_offset;
        byte_offset = byte_offset.saturating_add(grapheme.len());
        if grapheme == "\n" || grapheme == "\r\n" || grapheme == "\r" {
            lines.push(Line::with_spans(spans_from_styled(
                std::mem::take(&mut current),
                tab_width,
                fallback,
            )));
            continue;
        }
        let style = match syntax {
            Some(spans) => syntax_style_at(spans, offset).unwrap_or(fallback),
            None => "code",
        };
        current.push(StyledGrapheme::single(
            grapheme.to_owned(),
            style.to_owned(),
            block
                .grapheme_sources
                .get(i)
                .copied()
                .unwrap_or(SourceRange::point(ByteOffset::ZERO)),
        ));
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(Line::with_spans(spans_from_styled(
            current, tab_width, fallback,
        )));
    }
    lines
}

/// Display width of code graphemes after tab expansion (a tab
/// occupies `tab_width` cells in the rendered line, not zero).
fn code_display_width(entries: &[StyledGrapheme], tab_width: usize) -> usize {
    entries
        .iter()
        .map(|entry| {
            if entry.text == "\t" {
                tab_width.max(1)
            } else {
                grapheme_width(&entry.text)
            }
        })
        .sum()
}

/// Lays out literal code contents as a bordered card totalling
/// `width` cells (the caller degrades widths below 8 to plain
/// [`code_lines`]): a top border (with an optional `" {lang} "`
/// `code_lang` label segment), one body line per source line
/// (`"│ "` `code_border` prefix, a per-block 1-based line-number
/// gutter styled `"line_number"` and sourceless — right-aligned to
/// the decimal digits of the body line count, plus a trailing
/// space — code graphemes styled `["code_bg", syntax_style]`,
/// space padding to the card's inner width in `"code_bg"` pointing
/// at that source line's end), and a bottom border. There is
/// deliberately no right-hand bar: it would force truncation of
/// long code lines, so the card is a left-bar card and over-wide
/// code simply extends past the border width. Indented blocks
/// share this path, so they get the same numbering; the revealed
/// form and the below-8 degrade path carry no gutter.
///
/// Border and prefix graphemes carry zero-length point sources at
/// the block's start; padding points at its line's end. Code
/// graphemes keep their exact sources (tabs expand as in
/// [`code_lines`]). The gutter adds cells within each body line
/// but no lines, so card height is unchanged.
pub(crate) fn code_card_lines(
    block: &Block,
    tab_width: usize,
    syntax: Option<&[HighlightedSpan]>,
    width: usize,
) -> Vec<Line> {
    let width = width.max(1);
    let fallback = if syntax.is_some() { "plain" } else { "code" };

    // Split `block.text` into body lines, tracking each line's end
    // (the end of its last content grapheme) for padding points.
    struct BodyLine {
        entries: Vec<StyledGrapheme>,
        end: ByteOffset,
        display_width: usize,
    }
    let mut body: Vec<BodyLine> = Vec::new();
    let mut current: Vec<StyledGrapheme> = Vec::new();
    let mut current_end: Option<ByteOffset> = None;
    let mut byte_offset = ByteOffset::ZERO;
    for (i, grapheme) in block.text.graphemes(true).enumerate() {
        let offset = byte_offset;
        byte_offset = byte_offset.saturating_add(grapheme.len());
        if grapheme == "\n" || grapheme == "\r\n" || grapheme == "\r" {
            let end = current_end.unwrap_or_else(|| {
                block
                    .grapheme_sources
                    .get(i)
                    .map_or(block.source.end, |range| range.start)
            });
            let display_width = code_display_width(&current, tab_width);
            body.push(BodyLine {
                entries: std::mem::take(&mut current),
                end,
                display_width,
            });
            current_end = None;
            continue;
        }
        let style = match syntax {
            Some(spans) => syntax_style_at(spans, offset).unwrap_or(fallback),
            None => "code",
        };
        let source = block
            .grapheme_sources
            .get(i)
            .copied()
            .unwrap_or(SourceRange::point(ByteOffset::ZERO));
        current_end = Some(source.end);
        current.push(StyledGrapheme {
            text: grapheme.to_owned(),
            styles: vec!["code_bg".to_owned(), style.to_owned()],
            source,
            destination: None,
            fg: None,
            bg: None,
            bold: false,
        });
    }
    if !current.is_empty() || body.is_empty() {
        let display_width = code_display_width(&current, tab_width);
        body.push(BodyLine {
            entries: current,
            end: current_end.unwrap_or(block.source.end),
            display_width,
        });
    }

    let inner = width.saturating_sub(2);
    let language = match &block.kind {
        BlockKind::CodeBlock { language, .. } => language.clone(),
        _ => None,
    };
    let mut lines: Vec<Line> = Vec::new();

    // Top border: corner, optional language label, fill, corner.
    // A label too wide for the card is truncated grapheme-wise to
    // the inner width so the border always totals `width` cells.
    let mut top_spans: Vec<tide_render_model::Span> = Vec::new();
    match language.filter(|lang| !lang.is_empty()) {
        Some(lang) => {
            let label = format!(" {lang} ");
            let mut truncated = String::new();
            let mut label_width = 0usize;
            for grapheme in label.graphemes(true) {
                let gw = grapheme_width(grapheme);
                if label_width + gw > inner {
                    break;
                }
                label_width += gw;
                truncated.push_str(grapheme);
            }
            let fill = inner.saturating_sub(label_width);
            top_spans.push(point_span("┌", "code_border", block.source.start));
            if !truncated.is_empty() {
                top_spans.push(point_span(&truncated, "code_lang", block.source.start));
            }
            top_spans.push(point_span(
                &format!("{}┐", "─".repeat(fill)),
                "code_border",
                block.source.start,
            ));
        }
        None => top_spans.push(point_span(
            &format!("┌{}┐", "─".repeat(inner)),
            "code_border",
            block.source.start,
        )),
    }
    lines.push(Line::with_spans(top_spans));

    // Body lines: left bar, per-block line-number gutter, code,
    // padding to the inner width. The gutter is sourceless (empty
    // `grapheme_sources`), mirroring the plain-text gutter in
    // `lib.rs`, so hit-testing skips it onto real code graphemes.
    let digits = body.len().to_string().len().max(1);
    let gutter_width = digits + 1;
    for (index, line) in body.into_iter().enumerate() {
        let number = index + 1;
        let mut spans = vec![
            point_span("│ ", "code_border", block.source.start),
            Span::new(format!("{number:>digits$} "), "line_number", Vec::new()),
        ];
        if !line.entries.is_empty() {
            spans.extend(spans_from_styled(line.entries, tab_width, fallback));
        }
        let padding = inner.saturating_sub(gutter_width + line.display_width);
        if padding > 0 {
            spans.push(point_span(&" ".repeat(padding), "code_bg", line.end));
        }
        lines.push(Line::with_spans(spans));
    }

    // Bottom border.
    lines.push(Line::with_spans(vec![point_span(
        &format!("└{}┘", "─".repeat(inner)),
        "code_border",
        block.source.start,
    )]));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spans::grapheme_width;
    use tide_document::BlockKind;

    #[test]
    fn source_line_chunks_clamp_mid_char_block_ranges() {
        // `é` occupies bytes 3..5 of "café"; a block range starting at
        // byte 4 (mid-character) must not panic slicing.
        let source = "café";
        let mut block = Block::new(
            BlockKind::Paragraph,
            SourceRange {
                start: ByteOffset(4),
                end: ByteOffset(5),
            },
        );
        block.text = "é".to_owned();
        let chunks = source_line_chunks(&block, source);
        assert_eq!(chunks, vec![(3, "é")]);
        assert_eq!(chunks[0].0 + chunks[0].1.len(), 5);
        // Out-of-range ends clamp to the source length.
        block.source = SourceRange {
            start: ByteOffset(0),
            end: ByteOffset(999),
        };
        assert_eq!(source_line_chunks(&block, source), vec![(0, "café")]);
        // A zero-width grapheme has no cells; widths stay in cells.
        assert_eq!(grapheme_width("\u{301}"), 0);
    }
}
