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
