//! Shared span-building helpers: styled-grapheme grouping, tab
//! expansion, syntax-style lookup, and display widths. Coordinates are
//! kept distinct: grapheme *sources* are UTF-8 byte ranges in the
//! document source, while widths are terminal cells.

use tide_document::BlockKind;
use tide_render_model::Span;
use tide_syntax_api::HighlightedSpan;
use tide_text::char_display_width;
use tide_types::{ByteOffset, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

/// Style name for a block kind in rendered (syntax-hidden) mode.
pub(crate) fn style_name(kind: &BlockKind) -> String {
    match kind {
        BlockKind::Heading { level } => format!("heading{}", (*level).clamp(1, 6)),
        BlockKind::BlockQuote { .. } => "blockquote".to_owned(),
        BlockKind::CodeBlock { .. } => "code".to_owned(),
        BlockKind::TableCell => "table".to_owned(),
        BlockKind::ThematicBreak => "rule".to_owned(),
        BlockKind::HtmlBlock => "source".to_owned(),
        BlockKind::ListItem { .. } | BlockKind::Paragraph | BlockKind::Other => "text".to_owned(),
    }
}

/// One grapheme with its resolved style and original source range.
pub(crate) struct StyledGrapheme {
    pub(crate) text: String,
    pub(crate) style: String,
    pub(crate) source: SourceRange,
    /// Link/image destination for this grapheme, if any. Runs break
    /// at destination changes even within one style (see
    /// [`spans_from_styled`]).
    pub(crate) destination: Option<String>,
}

/// Style of the highlighted span covering byte offset `offset` in
/// `block.text`, if any span covers it. Spans are in ascending order
/// and partition the text, so binary search applies.
pub(crate) fn syntax_style_at(spans: &[HighlightedSpan], offset: ByteOffset) -> Option<&str> {
    let idx = spans.partition_point(|span| span.range.end <= offset);
    spans
        .get(idx)
        .filter(|span| span.range.start <= offset && offset < span.range.end)
        .map(|span| span.style.as_str())
}

/// Groups styled graphemes into spans of consecutive equal style
/// and equal destination, expanding tabs to `tab_width` spaces
/// (each expansion keeps the tab's style, destination, and source).
/// An empty line yields a single empty span in `empty_style`,
/// matching the previous single-span behaviour. Each span's
/// `styles` holds the single style for now (Phase 2 composition
/// fills it fully) and `style` is that entry.
pub(crate) fn spans_from_styled(
    graphemes: Vec<StyledGrapheme>,
    tab_width: usize,
    empty_style: &str,
) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    let push_grapheme = |spans: &mut Vec<Span>,
                         text: &str,
                         style: &str,
                         destination: &Option<String>,
                         source: SourceRange| {
        match spans.last_mut() {
            Some(last)
                if last.style == style && last.destination.as_ref() == destination.as_ref() =>
            {
                last.text.push_str(text);
                last.grapheme_sources.push(source);
            }
            _ => {
                let mut span = Span::new(text.to_owned(), style.to_owned(), vec![source]);
                span.destination = destination.clone();
                spans.push(span);
            }
        }
    };
    for entry in graphemes {
        if entry.text == "\t" {
            for _ in 0..tab_width.max(1) {
                push_grapheme(
                    &mut spans,
                    " ",
                    &entry.style,
                    &entry.destination,
                    entry.source,
                );
            }
        } else {
            push_grapheme(
                &mut spans,
                &entry.text,
                &entry.style,
                &entry.destination,
                entry.source,
            );
        }
    }
    if spans.is_empty() {
        spans.push(make_span(String::new(), empty_style, Vec::new()));
    }
    spans
}

/// Expands tabs to `tab_width` spaces, duplicating the tab's source range.
pub(crate) fn expand_tabs(
    text: &str,
    grapheme_sources: &[SourceRange],
    tab_width: usize,
) -> (String, Vec<SourceRange>) {
    if !text.contains('\t') {
        return (text.to_owned(), grapheme_sources.to_vec());
    }
    let mut out = String::new();
    let mut sources = Vec::new();
    for (i, grapheme) in text.graphemes(true).enumerate() {
        let source = grapheme_sources
            .get(i)
            .copied()
            .unwrap_or(SourceRange::point(ByteOffset::ZERO));
        if grapheme == "\t" {
            for _ in 0..tab_width.max(1) {
                out.push(' ');
                sources.push(source);
            }
        } else {
            out.push_str(grapheme);
            sources.push(source);
        }
    }
    (out, sources)
}

pub(crate) fn make_span(text: String, style: &str, grapheme_sources: Vec<SourceRange>) -> Span {
    Span::new(text, style.to_owned(), grapheme_sources)
}

pub(crate) fn point_span(text: &str, style: &str, at: ByteOffset) -> Span {
    let count = text.graphemes(true).count();
    make_span(text.to_owned(), style, vec![SourceRange::point(at); count])
}

pub(crate) fn grapheme_width(grapheme: &str) -> usize {
    grapheme.chars().map(char_display_width).sum()
}
