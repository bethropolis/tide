//! Framework-independent description of terminal content to draw.
//!
//! A [`RenderModel`] is a list of lines laid out for a specific terminal
//! width. Each [`Span`] carries its text, the semantic style name to resolve
//! through the theme, and — per grapheme — the source byte range it came
//! from. That per-grapheme mapping is what lets hit-testing and cursor
//! placement round-trip between screen cells and source edits.
//!
//! This crate must not expose Ratatui (or any renderer) types.

use tide_types::{Revision, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

/// A run of graphemes sharing one style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    /// Display text (tabs already expanded by layout).
    pub text: String,
    /// Semantic style name (e.g. `"heading1"`, `"code"`, `"text"`).
    pub style: String,
    /// Source range for each grapheme of `text`, in order.
    pub grapheme_sources: Vec<SourceRange>,
}

impl Span {
    /// Creates a span.
    #[must_use]
    pub fn new(text: impl Into<String>, style: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: style.into(),
            grapheme_sources: Vec::new(),
        }
    }

    /// The source range covered by this span, if it has any mapped graphemes.
    #[must_use]
    pub fn source(&self) -> Option<SourceRange> {
        match (self.grapheme_sources.first(), self.grapheme_sources.last()) {
            (Some(first), Some(last)) => Some(SourceRange {
                start: first.start,
                end: last.end,
            }),
            _ => None,
        }
    }
}

/// One laid-out visual line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    /// Spans in left-to-right order.
    pub spans: Vec<Span>,
}

impl Line {
    /// Creates an empty line.
    #[must_use]
    pub fn new() -> Self {
        Self { spans: Vec::new() }
    }

    /// Creates a line with the given spans.
    #[must_use]
    pub fn with_spans(spans: Vec<Span>) -> Self {
        Self { spans }
    }

    /// Concatenated display text of the line.
    #[must_use]
    pub fn text(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }

    /// Whether the line has no display text.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.spans.iter().all(|s| s.text.is_empty())
    }

    /// Iterates `(grapheme_text, source_range)` pairs across the line.
    pub fn graphemes(&self) -> impl Iterator<Item = (&str, SourceRange)> {
        let mut pairs: Vec<(&str, SourceRange)> = Vec::new();
        // Rebuilt eagerly: lines are short and this avoids lifetime gymnastics
        // across span boundaries in the iterator type.
        for span in &self.spans {
            for (i, grapheme) in span.text.graphemes(true).enumerate() {
                if let Some(source) = span.grapheme_sources.get(i) {
                    pairs.push((grapheme, *source));
                }
            }
        }
        pairs.into_iter()
    }
}

/// The full laid-out view of a document at one buffer revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderModel {
    /// Buffer revision this model was laid out from.
    pub revision: Revision,
    /// Terminal width (cells) the lines were laid out for.
    pub width: usize,
    /// Visual lines, top to bottom.
    pub lines: Vec<Line>,
}

impl RenderModel {
    /// Creates an empty model.
    #[must_use]
    pub fn new(revision: Revision, width: usize) -> Self {
        Self {
            revision,
            width,
            lines: Vec::new(),
        }
    }

    /// Number of visual lines.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.lines.len()
    }
}

/// Fuzzy-palette overlay state, as plain strings for the renderer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PaletteData {
    /// Current query text typed by the user.
    pub query: String,
    /// Candidate labels, best match first.
    pub items: Vec<String>,
    /// Index of the currently selected item.
    pub selected: usize,
    /// Index of the first visible item. The application maintains this
    /// so `selected` is always inside the drawn window; renderers draw
    /// the slice `items[scroll_offset..]` (windowed to the available
    /// inner height, adjusting the offset if needed).
    pub scroll_offset: usize,
}

impl PaletteData {
    /// The `(start, end)` window of `items` to draw for a given number
    /// of visible item rows (`capacity`, clamped to at least 1).
    ///
    /// `scroll_offset` is clamped so the window never starts past the
    /// last full window, and is then adjusted so `selected` lies inside
    /// the window. An empty item list yields `(0, 0)`.
    #[must_use]
    pub fn visible_window(&self, capacity: usize) -> (usize, usize) {
        palette_window(
            self.items.len(),
            self.selected,
            self.scroll_offset,
            capacity,
        )
    }
}

/// Computes the visible `(start, end)` item window; see
/// [`PaletteData::visible_window`].
#[must_use]
pub fn palette_window(
    item_count: usize,
    selected: usize,
    scroll_offset: usize,
    capacity: usize,
) -> (usize, usize) {
    if item_count == 0 {
        return (0, 0);
    }
    let capacity = capacity.max(1);
    let selected = selected.min(item_count - 1);
    let last_start = item_count.saturating_sub(capacity);
    let mut start = scroll_offset.min(last_start);
    if selected < start {
        start = selected;
    } else if selected >= start + capacity {
        start = selected + 1 - capacity;
    }
    let end = (start + capacity).min(item_count);
    (start, end)
}

/// Transient UI overlays drawn on top of (or beside) the document body.
///
/// An empty `sidebar` means no sidebar is shown. `palette` is `Some`
/// while the fuzzy file palette is open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OverlayData {
    /// Sidebar lines (already indented/formatted by the application).
    pub sidebar: Vec<String>,
    /// Index of the selected sidebar row.
    pub sidebar_selected: usize,
    /// Fuzzy palette, when open.
    pub palette: Option<PaletteData>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette(items: usize, selected: usize, scroll_offset: usize) -> PaletteData {
        PaletteData {
            query: String::new(),
            items: (0..items).map(|i| i.to_string()).collect(),
            selected,
            scroll_offset,
        }
    }

    #[test]
    fn palette_window_keeps_selected_visible() {
        // Fits entirely: no scrolling.
        assert_eq!(palette(3, 2, 0).visible_window(6), (0, 3));
        // Selected far below the window: window slides down to it.
        assert_eq!(palette(10, 9, 0).visible_window(4), (6, 10));
        // Selected above the window: window slides up to it.
        assert_eq!(palette(10, 1, 6).visible_window(4), (1, 5));
        // Selected inside the window: offset is preserved.
        assert_eq!(palette(10, 5, 4).visible_window(4), (4, 8));
        // Stale offset past the end clamps to the last full window.
        assert_eq!(palette(10, 9, 99).visible_window(4), (6, 10));
        // Out-of-range selection clamps to the last item.
        assert_eq!(palette(10, 99, 0).visible_window(4), (6, 10));
        // Capacity of zero behaves as one row.
        assert_eq!(palette(3, 2, 0).visible_window(0), (2, 3));
        // Empty list.
        assert_eq!(palette(0, 0, 5).visible_window(4), (0, 0));
    }

    #[test]
    fn palette_window_property_selected_always_visible_and_bounded() {
        // Property-style sweep: for every small combination of item
        // count, selection (including out-of-range), stale scroll
        // offset, and capacity (including zero), the clamped selected
        // item must lie strictly inside a bounded, full-size window.
        for item_count in 0_usize..=12 {
            for selected in 0_usize..=(item_count + 2) {
                for scroll_offset in 0_usize..=(item_count + 2) {
                    for capacity in 0_usize..=5 {
                        let (start, end) =
                            palette_window(item_count, selected, scroll_offset, capacity);
                        assert!(
                            start <= end && end <= item_count,
                            "n={item_count} sel={selected} off={scroll_offset} cap={capacity} -> ({start},{end})"
                        );
                        if item_count == 0 {
                            assert_eq!((start, end), (0, 0));
                            continue;
                        }
                        let clamped_selected = selected.min(item_count - 1);
                        assert!(
                            start <= clamped_selected && clamped_selected < end,
                            "selected {clamped_selected} outside ({start},{end}) n={item_count} sel={selected} off={scroll_offset} cap={capacity}"
                        );
                        assert_eq!(
                            end - start,
                            capacity.max(1).min(item_count),
                            "window is exactly min(capacity, n) rows n={item_count} sel={selected} off={scroll_offset} cap={capacity}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn palette_window_capacity_larger_than_items_shows_all() {
        // Capacity below the item count windows; at/above it, all show.
        assert_eq!(palette_window(3, 0, 0, 1), (0, 1));
        for capacity in [3_usize, 100] {
            assert_eq!(palette_window(3, 0, 0, capacity), (0, 3));
            assert_eq!(palette_window(3, 2, 99, capacity.max(3)), (0, 3));
        }
        assert_eq!(palette_window(1, 0, 0, 0), (0, 1));
        assert_eq!(palette_window(1, 5, 5, 4), (0, 1));
        // Selection at the window's last row keeps the offset; one row
        // further slides the window by exactly one.
        assert_eq!(palette_window(10, 3, 0, 4), (0, 4));
        assert_eq!(palette_window(10, 4, 0, 4), (1, 5));
    }

    #[test]
    fn span_source_and_line_grapheme_pairs() {
        // No mapped graphemes -> no source span.
        assert_eq!(Span::new("abc", "text").source(), None);
        let mut span = Span::new("abc", "text");
        span.grapheme_sources = vec![
            SourceRange { start: 10, end: 11 },
            SourceRange { start: 11, end: 13 },
            SourceRange { start: 20, end: 21 },
        ];
        // source() spans first.start..last.end even across a gap.
        assert_eq!(span.source(), SourceRange::try_new(10, 21));
        assert_eq!(span.source().expect("source").len(), 11);

        // Line::graphemes pairs display graphemes with sources across
        // spans, skipping graphemes that have no mapped source.
        let mut partial = Span::new("xy", "text");
        partial.grapheme_sources = vec![SourceRange { start: 30, end: 31 }]; // only 'x' mapped
        let line = Line::with_spans(vec![span.clone(), partial]);
        let pairs: Vec<(&str, SourceRange)> = line.graphemes().collect();
        assert_eq!(pairs.len(), 4, "unmapped 'y' is skipped: {pairs:?}");
        assert_eq!(pairs[0], ("a", SourceRange { start: 10, end: 11 }));
        assert_eq!(pairs[3], ("x", SourceRange { start: 30, end: 31 }));
        assert_eq!(line.text(), "abcxy");
        assert!(!line.is_empty());

        assert!(Line::new().is_empty());
        assert!(Line::with_spans(vec![Span::new("", "text")]).is_empty());
        assert!(
            Line::with_spans(vec![Span::new("", "text"), Span::new("z", "text")])
                .graphemes()
                .count()
                == 0
        );
    }

    #[test]
    fn empty_model_accessors() {
        let model = RenderModel::new(Revision(7), 80);
        assert_eq!(model.line_count(), 0);
        assert_eq!(model.revision, Revision(7));
        assert_eq!(model.width, 80);
        assert!(model.lines.is_empty());
    }
}
