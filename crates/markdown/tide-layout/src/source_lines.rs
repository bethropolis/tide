//! Source-revealed layout: blocks laid out verbatim from their source
//! slice (cursor inside), plus literal code-block contents. Shared
//! [`source_line_chunks`] clamps the block range to char boundaries so
//! a hand-built document whose range starts/ends mid-character cannot
//! panic the slicing below (previously `&source[start..end]` would).

use tide_document::Block;
use tide_render_model::Line;
use tide_syntax_api::HighlightedSpan;
use tide_types::{ByteOffset, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

use crate::spans::{StyledGrapheme, expand_tabs, make_span, spans_from_styled, syntax_style_at};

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
            entries.push(StyledGrapheme {
                text: grapheme.to_owned(),
                style: style.to_owned(),
                source: source_range,
                destination: None,
            });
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
        current.push(StyledGrapheme {
            text: grapheme.to_owned(),
            style: style.to_owned(),
            source: block
                .grapheme_sources
                .get(i)
                .copied()
                .unwrap_or(SourceRange::point(ByteOffset::ZERO)),
            destination: None,
        });
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(Line::with_spans(spans_from_styled(
            current, tab_width, fallback,
        )));
    }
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
