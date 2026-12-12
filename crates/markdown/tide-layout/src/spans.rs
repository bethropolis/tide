//! Shared span-building helpers: styled-grapheme grouping, tab
//! expansion, syntax-style lookup, and display widths. Coordinates are
//! kept distinct: grapheme *sources* are UTF-8 byte ranges in the
//! document source, while widths are terminal cells.

use tide_document::BlockKind;
use tide_render_model::Span;
use tide_syntax_api::HighlightedSpan;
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

/// One grapheme with its resolved styles and original source range.
///
/// `styles` is the full composed style stack, weakest to strongest;
/// the span-level invariant is `Span::style == styles.last()`.
pub(crate) struct StyledGrapheme {
    pub(crate) text: String,
    pub(crate) styles: Vec<String>,
    pub(crate) source: SourceRange,
    /// Link/image destination for this grapheme, if any. Runs break
    /// at destination changes even within one style stack (see
    /// [`spans_from_styled`]).
    pub(crate) destination: Option<String>,
}

impl StyledGrapheme {
    /// A grapheme carrying the single `style`.
    pub(crate) fn single(text: String, style: impl Into<String>, source: SourceRange) -> Self {
        Self {
            text,
            styles: vec![style.into()],
            source,
            destination: None,
        }
    }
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
/// *stack* and equal destination (runs break on either change),
/// expanding tabs to `tab_width` spaces (each expansion keeps the
/// tab's styles, destination, and source). An empty line yields a
/// single empty span in `empty_style`, matching the previous
/// single-span behaviour. Each span's `style` is the last (strongest)
/// entry of its `styles` stack.
pub(crate) fn spans_from_styled(
    graphemes: Vec<StyledGrapheme>,
    tab_width: usize,
    empty_style: &str,
) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    let push_grapheme = |spans: &mut Vec<Span>,
                         text: &str,
                         styles: &[String],
                         destination: &Option<String>,
                         source: SourceRange| {
        match spans.last_mut() {
            Some(last)
                if last.styles == styles && last.destination.as_ref() == destination.as_ref() =>
            {
                last.text.push_str(text);
                last.grapheme_sources.push(source);
            }
            _ => {
                let mut span =
                    make_span_with_styles(text.to_owned(), styles.to_vec(), vec![source]);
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
                    &entry.styles,
                    &entry.destination,
                    entry.source,
                );
            }
        } else {
            push_grapheme(
                &mut spans,
                &entry.text,
                &entry.styles,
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

/// Builds a span from a full style stack, keeping the Phase 0
/// invariant `style == styles.last()`. An empty stack defensively
/// collapses to the plain `"text"` style (callers always pass a
/// non-empty stack headed by the block body style).
pub(crate) fn make_span_with_styles(
    text: String,
    styles: Vec<String>,
    grapheme_sources: Vec<SourceRange>,
) -> Span {
    let styles = if styles.is_empty() {
        vec!["text".to_owned()]
    } else {
        styles
    };
    let style = styles.last().cloned().unwrap_or_default();
    Span {
        text,
        style,
        styles,
        destination: None,
        grapheme_sources,
    }
}

pub(crate) fn point_span(text: &str, style: &str, at: ByteOffset) -> Span {
    let count = text.graphemes(true).count();
    make_span(text.to_owned(), style, vec![SourceRange::point(at); count])
}

/// Per-grapheme display width in terminal cells. Delegates to
/// Tide's single grapheme-width definition in `tide-text`
/// (Phase 0 contract §9); do not reintroduce a local measure here.
pub(crate) use tide_text::grapheme_display_width as grapheme_width;
