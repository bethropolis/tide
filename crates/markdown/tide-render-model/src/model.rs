//! Spans, lines, and the laid-out [`RenderModel`].

use tide_types::{Revision, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

/// A run of graphemes sharing one style (and, for links/images, one
/// destination).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    /// Display text (tabs already expanded by layout).
    pub text: String,
    /// Semantic style name (e.g. `"heading1"`, `"code"`, `"text"`).
    /// See `tide_theme::style_name` for the canonical vocabulary;
    /// this crate stays string-based so it need not depend on the
    /// theme (producers are rewired to the constants in wave 2).
    ///
    /// Kept alongside [`Span::styles`] as the strongest (last) style:
    /// when `styles` is non-empty, `style == styles.last()`. Phase 2
    /// composition fills `styles` fully; until then layout emits
    /// `styles == vec![style.clone()]` and readers may keep using
    /// this single field.
    pub style: String,
    /// All matching style names for this run, weakest to strongest.
    /// The renderer folds them in order (Phase 2); for now layout
    /// sets this to a single entry equal to [`Span::style`].
    pub styles: Vec<String>,
    /// Hyperlink/image destination (`InlineSpan.destination` in the
    /// document model) for link/image graphemes, else `None`. The
    /// app (not the renderer) owns activation; this carries the URL
    /// for the Phase 4 OSC 8 pass.
    pub destination: Option<String>,
    /// Source range for each grapheme of `text`, in order. May be
    /// shorter than the grapheme count (unmapped tail graphemes);
    /// entries beyond the grapheme count are ignored by readers.
    pub grapheme_sources: Vec<SourceRange>,
}

impl Span {
    /// Creates a span with per-grapheme source mapping, a single
    /// style (`styles == [style]`), and no destination.
    #[must_use]
    pub fn new(
        text: impl Into<String>,
        style: impl Into<String>,
        grapheme_sources: Vec<SourceRange>,
    ) -> Self {
        let style = style.into();
        Self {
            text: text.into(),
            styles: vec![style.clone()],
            style,
            destination: None,
            grapheme_sources,
        }
    }

    /// Creates a span with per-grapheme source mapping.
    /// Equivalent to [`Span::new`]; kept for callers that already
    /// used this name.
    #[must_use]
    pub fn with_sources(
        text: impl Into<String>,
        style: impl Into<String>,
        grapheme_sources: Vec<SourceRange>,
    ) -> Self {
        Self::new(text, style, grapheme_sources)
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

/// Decoded RGBA pixels for one image destination.
///
/// `rgba` is row-major, top row first, four bytes per pixel
/// (red, green, blue, alpha); a well-formed buffer holds exactly
/// `width * height * 4` bytes. Layout never fetches or decodes
/// images itself: producers supply these through
/// `tide_layout::LayoutOptions::images`, keyed by the destination
/// string exactly as written in the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedPixels {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Row-major RGBA bytes, four per pixel.
    pub rgba: Vec<u8>,
}

impl DecodedPixels {
    /// The `[r, g, b, a]` pixel at `(x, y)`.
    ///
    /// Coordinates outside the image (including a short `rgba`
    /// buffer) return opaque black, `[0, 0, 0, 255]`, rather than
    /// panicking — samplers (layout's nearest-neighbour downscale)
    /// can then treat every source as total.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0, 0, 0, 255];
        }
        let index = (y as usize)
            .checked_mul(self.width as usize)
            .and_then(|row| row.checked_add(x as usize))
            .and_then(|pixel| pixel.checked_mul(4));
        match index.and_then(|at| self.rgba.get(at..at + 4)) {
            Some(bytes) => [bytes[0], bytes[1], bytes[2], bytes[3]],
            None => [0, 0, 0, 255],
        }
    }
}

/// One block-level image placed by layout: slot *metadata* plus
/// (when decoded pixels were supplied) the pixels to draw there.
///
/// The slot occupies `rows` placeholder lines starting at visual
/// line `line_start` (each an empty [`Line`] in
/// [`RenderModel::lines`]); a later renderer slice draws over
/// those rows — half-blocks from `pixels`, or a card from
/// `destination`/`alt` when `pixels` is `None`. Slots are rebuilt
/// by every layout pass, so `line_start` is only meaningful for
/// the model instance that carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageSlot {
    /// Source range of the image inline span (`![alt](dest)`),
    /// markup included.
    pub source: SourceRange,
    /// Image destination exactly as written in the source (the
    /// key layout used for its pixel lookup).
    pub destination: String,
    /// Alt text (the image inline's plain text).
    pub alt: String,
    /// Index in [`RenderModel::lines`] of the first placeholder
    /// line reserved for this slot.
    pub line_start: usize,
    /// Terminal cells from the line start to the slot's left edge
    /// (blockquote bars: `2 * quote_level`, else `0`).
    pub col_offset: u16,
    /// Slot width in terminal cells.
    pub cols: u16,
    /// Slot height in terminal cells (also the placeholder-line
    /// count). Half-block drawing renders `rows * 2` pixel rows.
    pub rows: u16,
    /// Downscaled pixels at exactly `cols` × `rows * 2`, or `None`
    /// for a card slot (no pixels supplied, or card mode).
    pub pixels: Option<DecodedPixels>,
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
    /// Block-level image slots in document order. Each slot's
    /// `line_start`/`rows` refer to placeholder lines in `lines`;
    /// empty when the document has no block images (or every one
    /// was revealed as source).
    pub images: Vec<ImageSlot>,
}

impl RenderModel {
    /// Creates an empty model.
    #[must_use]
    pub fn new(revision: Revision, width: usize) -> Self {
        Self {
            revision,
            width,
            lines: Vec::new(),
            images: Vec::new(),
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
        assert_eq!(Span::new("abc", "text", Vec::new()).source(), None);
        let solo = Span::new("abc", "text", Vec::new());
        assert_eq!(solo.styles, vec!["text".to_owned()]);
        assert_eq!(solo.style, "text");
        assert_eq!(solo.destination, None);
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
        assert!(model.images.is_empty());
    }

    #[test]
    fn decoded_pixels_pixel_reads_rgba_and_blackens_out_of_range() {
        let pixels = DecodedPixels {
            width: 2,
            height: 2,
            rgba: vec![
                10, 11, 12, 255, //
                20, 21, 22, 255, //
                30, 31, 32, 200, //
                40, 41, 42, 255,
            ],
        };
        assert_eq!(pixels.pixel(0, 0), [10, 11, 12, 255]);
        assert_eq!(pixels.pixel(1, 0), [20, 21, 22, 255]);
        assert_eq!(pixels.pixel(0, 1), [30, 31, 32, 200]);
        assert_eq!(pixels.pixel(1, 1), [40, 41, 42, 255]);
        // Out-of-range coordinates (either axis) and short buffers
        // are opaque black, never a panic.
        assert_eq!(pixels.pixel(2, 0), [0, 0, 0, 255]);
        assert_eq!(pixels.pixel(0, 2), [0, 0, 0, 255]);
        assert_eq!(pixels.pixel(u32::MAX, 0), [0, 0, 0, 255]);
        let short = DecodedPixels {
            width: 2,
            height: 1,
            rgba: vec![1, 2, 3, 255],
        };
        assert_eq!(short.pixel(1, 0), [0, 0, 0, 255]);
        let empty = DecodedPixels {
            width: 0,
            height: 0,
            rgba: Vec::new(),
        };
        assert_eq!(empty.pixel(0, 0), [0, 0, 0, 255]);
    }

    #[test]
    fn image_slot_carries_card_metadata() {
        let source = SourceRange {
            start: ByteOffset(3),
            end: ByteOffset(18),
        };
        let slot = ImageSlot {
            source,
            destination: "img.png".to_owned(),
            alt: "alt".to_owned(),
            line_start: 4,
            col_offset: 2,
            cols: 16,
            rows: 3,
            pixels: None,
        };
        assert_eq!(slot.source, source);
        assert_eq!(slot.line_start, 4);
        assert_eq!((slot.col_offset, slot.cols, slot.rows), (2, 16, 3));

        let mut model = RenderModel::new(Revision::INITIAL, 40);
        model.images.push(slot.clone());
        assert_eq!(model.images, vec![slot]);
    }
}
