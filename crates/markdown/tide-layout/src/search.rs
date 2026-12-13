//! Find-bar match restyling: splitting spans at match boundaries.
//!
//! [`apply_search`] is the weakest of the two overlay passes: layout
//! applies it before [`crate::selection::apply_selection`], so a
//! grapheme that is both searched and selected ends up styled
//! `"selection"` (the selection wins).

use tide_render_model::{Line, Span};
use tide_types::SourceRange;
use unicode_segmentation::UnicodeSegmentation;

/// Whether `grapheme`'s source and `range` share a byte.
///
/// Half-open overlap written as the raw inequality
/// (`grapheme.start < range.end && range.start < grapheme.end`) rather
/// than [`SourceRange::overlaps`], which rejects empty ranges: a
/// zero-length synthetic grapheme source (quote bars, table padding,
/// details indicators) strictly inside a match range still counts,
/// because with `grapheme.start == grapheme.end` the formula reduces to
/// `range.start < grapheme.start < range.end`.
fn intersects(grapheme: SourceRange, range: SourceRange) -> bool {
    grapheme.start < range.end && range.start < grapheme.end
}

/// The search style for one grapheme source, if any: the current
/// match wins over the other matches.
fn search_style(
    source: SourceRange,
    matches: &[SourceRange],
    current: Option<SourceRange>,
) -> Option<&'static str> {
    if current.is_some_and(|range| intersects(source, range)) {
        Some("search_current")
    } else if matches.iter().any(|range| intersects(source, *range)) {
        Some("search_match")
    } else {
        None
    }
}

/// Restyles the graphemes of `line` that fall inside find-bar matches.
///
/// Each span is split at the match boundaries: a grapheme whose source
/// intersects the current match range is styled `"search_current"`;
/// otherwise a grapheme intersecting any match is styled
/// `"search_match"`; every other grapheme keeps its span's fields
/// exactly. A restyled grapheme appends the search style to its
/// original style stack (weakest to strongest), with the span's
/// `style` set to the search style as the single-style fallback;
/// destinations are preserved either way (search overlays style, it
/// does not change which link/image a grapheme belongs to).
/// Consecutive graphemes with identical resulting styles and
/// destination are grouped into one span, preserving per-grapheme
/// sources and order. An empty match list is a no-op.
pub(crate) fn apply_search(line: &mut Line, matches: &[SourceRange], current: Option<SourceRange>) {
    if matches.is_empty() {
        return;
    }
    let mut new_spans: Vec<Span> = Vec::with_capacity(line.spans.len());
    for span in std::mem::take(&mut line.spans) {
        if span.text.is_empty() {
            new_spans.push(span);
            continue;
        }
        // Within one span the original styles and destination are
        // constant, so a run breaks exactly when the search style
        // changes (or the span ends).
        let mut run: Option<(Span, Option<&'static str>)> = None;
        let mut flush = |run: &mut Option<(Span, Option<&'static str>)>| {
            if let Some((mut done, _)) = run.take() {
                done.compact_grapheme_sources();
                new_spans.push(done);
            }
        };
        let mut sources = span.grapheme_sources.iter();
        for grapheme in span.text.graphemes(true) {
            let source = sources.next();
            let style = source.and_then(|range| search_style(range, matches, current));
            let same_run = run
                .as_ref()
                .is_some_and(|(_, run_style)| *run_style == style);
            if !same_run {
                flush(&mut run);
                // Matching graphemes append the search style to the
                // original stack; non-matching graphemes keep it
                // exactly (including an empty `styles`).
                let (span_style, styles) = match style {
                    Some(search) => {
                        let mut styles = span.styles.clone();
                        styles.push(search.to_owned());
                        (search, styles)
                    }
                    None => (span.style.as_str(), span.styles.clone()),
                };
                let mut created = Span::new(String::new(), span_style.to_owned(), Vec::new());
                created.styles = styles;
                created.destination = span.destination.clone();
                created.fg = span.fg;
                created.bg = span.bg;
                created.bold = span.bold;
                run = Some((created, style));
            }
            if let Some((current, _)) = run.as_mut() {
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
    fn search_split_preserves_explicit_colours_on_every_fragment() {
        let mut line = Line::with_spans(vec![
            Span::new("abcd", "text", (0..4).map(|i| range(i, i + 1)).collect()).with_colours(
                Some((10, 20, 30)),
                Some((40, 50, 60)),
                true,
            ),
        ]);
        apply_search(&mut line, &[range(1, 3)], None);
        let texts: Vec<&str> = line.spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, vec!["a", "bc", "d"]);
        assert_eq!(line.spans[1].style, "search_match");
        for span in &line.spans {
            assert_eq!(span.fg, Some((10, 20, 30)), "{span:?}");
            assert_eq!(span.bg, Some((40, 50, 60)), "{span:?}");
            assert!(span.bold, "{span:?}");
        }
    }
}
