//! Spans, lines, and the laid-out [`RenderModel`].

use tide_types::{Revision, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

/// A run of graphemes sharing one style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    /// Display text (tabs already expanded by layout).
    pub text: String,
    /// Semantic style name (e.g. `"heading1"`, `"code"`, `"text"`).
    /// See `tide_theme::style_name` for the canonical vocabulary;
    /// this crate stays string-based so it need not depend on the
    /// theme (producers are rewired to the constants in wave 2).
    pub style: String,
    /// Source range for each grapheme of `text`, in order. May be
    /// shorter than the grapheme count (unmapped tail graphemes);
    /// entries beyond the grapheme count are ignored by readers.
    pub grapheme_sources: Vec<SourceRange>,
}

impl Span {
    /// Creates a span with no mapped graphemes.
    #[must_use]
    pub fn new(text: impl Into<String>, style: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: style.into(),
            grapheme_sources: Vec::new(),
        }
    }

    /// Creates a span with per-grapheme source mapping.
    #[must_use]
    pub fn with_sources(
        text: impl Into<String>,
        style: impl Into<String>,
        grapheme_sources: Vec<SourceRange>,
    ) -> Self {
        Self {
            text: text.into(),
            style: style.into(),
            grapheme_sources,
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

    /// Iterates `(grapheme_text, source_range)` pairs across the line,
    /// skipping graphemes with no mapped source.
    pub fn graphemes(&self) -> impl Iterator<Item = (&str, SourceRange)> {
        let mut pairs: Vec<(&str, SourceRange)> = Vec::new();
        // Rebuilt eagerly: lines are short and this avoids lifetime
        // gymnastics across span boundaries in the iterator type.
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

#[cfg(test)]
mod tests {
    use super::*;
    use tide_types::ByteOffset;

    #[test]
    fn span_source_and_line_grapheme_pairs() {
        assert_eq!(Span::new("abc", "text").source(), None);
        let span = Span::with_sources(
            "abc",
            "text",
            vec![
                SourceRange {
                    start: ByteOffset(10),
                    end: ByteOffset(11),
                },
                SourceRange {
                    start: ByteOffset(11),
                    end: ByteOffset(13),
                },
                SourceRange {
                    start: ByteOffset(20),
                    end: ByteOffset(21),
                },
            ],
        );
        assert_eq!(
            span.source(),
            SourceRange::try_new(ByteOffset(10), ByteOffset(21))
        );
        assert_eq!(span.source().expect("source").len(), 11);

        // Only 'x' mapped: 'y' is skipped by graphemes().
        let partial = Span::with_sources(
            "xy",
            "text",
            vec![SourceRange {
                start: ByteOffset(30),
                end: ByteOffset(31),
            }],
        );
        let line = Line::with_spans(vec![span, partial]);
        let pairs: Vec<(&str, SourceRange)> = line.graphemes().collect();
        assert_eq!(pairs.len(), 4, "unmapped 'y' is skipped: {pairs:?}");
        assert_eq!(
            pairs[0],
            (
                "a",
                SourceRange {
                    start: ByteOffset(10),
                    end: ByteOffset(11)
                }
            )
        );
        assert_eq!(
            pairs[3],
            (
                "x",
                SourceRange {
                    start: ByteOffset(30),
                    end: ByteOffset(31)
                }
            )
        );
        assert_eq!(line.text(), "abcxy");
        assert!(!line.is_empty());
        assert!(Line::new().is_empty());
    }

    #[test]
    fn empty_model_accessors() {
        let model = RenderModel::new(Revision(7), 80);
        assert_eq!(model.line_count(), 0);
        assert_eq!(model.revision, Revision(7));
        assert_eq!(model.width, 80);
    }
}
