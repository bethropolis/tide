//! Selection restyling: splitting spans at selection boundaries.

use tide_render_model::{Line, Span};
use tide_types::SourceRange;
use unicode_segmentation::UnicodeSegmentation;

/// Splits each span of `line` at the selection boundaries.
///
/// A grapheme whose source range intersects `selection` (half-open
/// overlap: `grapheme.start < selection.end && selection.start <
/// grapheme.end`, so a zero-length synthetic source strictly inside
/// the selection also counts) is restyled `"selection"`. Consecutive
/// graphemes sharing a style within a span are grouped into one span,
/// preserving per-grapheme sources and order.
pub(crate) fn apply_selection(line: &mut Line, selection: SourceRange) {
    if selection.is_empty() {
        return;
    }
    let mut new_spans: Vec<Span> = Vec::with_capacity(line.spans.len());
    for span in std::mem::take(&mut line.spans) {
        if span.text.is_empty() {
            new_spans.push(span);
            continue;
        }
        let mut run: Option<Span> = None;
        let mut flush = |run: &mut Option<Span>| {
            if let Some(done) = run.take() {
                new_spans.push(done);
            }
        };
        for (i, grapheme) in span.text.graphemes(true).enumerate() {
            let source = span.grapheme_sources.get(i).copied();
            let selected = source
                .is_some_and(|range| range.start < selection.end && selection.start < range.end);
            let style = if selected {
                "selection"
            } else {
                span.style.as_str()
            };
            let matches = run
                .as_ref()
                .is_some_and(|r| r.style == style && r.destination == span.destination);
            if !matches {
                flush(&mut run);
                // Selected graphemes restyle to the single
                // `"selection"` style; unselected graphemes keep the
                // span's styles (normalising an empty `styles` to
                // `[style]`). The destination is preserved either
                // way: selection overlays style, it does not change
                // which link/image a grapheme belongs to.
                let mut created = Span::new(String::new(), style.to_owned(), Vec::new());
                if !selected && !span.styles.is_empty() {
                    created.styles = span.styles.clone();
                }
                created.destination = span.destination.clone();
                run = Some(created);
            }
            if let Some(current) = run.as_mut() {
                current.text.push_str(grapheme);
                if let Some(source) = source {
                    current.grapheme_sources.push(source);
                }
            }
        }
        flush(&mut run);
    }
    line.spans = new_spans;
}
