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
            if let Some(mut done) = run.take() {
                done.compact_grapheme_sources();
                new_spans.push(done);
            }
        };
        let mut sources = span.grapheme_sources.iter();
        for grapheme in span.text.graphemes(true) {
            let source = sources.next();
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
                // Explicit colours survive the split on every
                // fragment; the renderer keeps `"selection"` colours
                // winning over them for selected runs.
                created.fg = span.fg;
                created.bg = span.bg;
                created.bold = span.bold;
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

#[cfg(test)]
mod tests {
    use super::*;
    use tide_types::ByteOffset;

    fn range(start: usize, end: usize) -> SourceRange {
        SourceRange {
            start: ByteOffset(start),
            end: ByteOffset(end),
        }
    }

    #[test]
    fn selection_split_preserves_explicit_colours_on_every_fragment() {
        let mut line = Line::with_spans(vec![
            Span::new("abcd", "text", (0..4).map(|i| range(i, i + 1)).collect()).with_colours(
                Some((10, 20, 30)),
                Some((40, 50, 60)),
                true,
            ),
        ]);
        apply_selection(&mut line, range(1, 3));
        let texts: Vec<&str> = line.spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, vec!["a", "bc", "d"]);
        assert_eq!(line.spans[1].style, "selection");
        for span in &line.spans {
            assert_eq!(span.fg, Some((10, 20, 30)), "{span:?}");
            assert_eq!(span.bg, Some((40, 50, 60)), "{span:?}");
            assert!(span.bold, "{span:?}");
        }
    }
}
