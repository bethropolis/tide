//! Spans, lines, and the laid-out [`RenderModel`].

use tide_types::{ByteOffset, Revision, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

/// An `(r, g, b)` true-colour triple: the same type as
/// `tide_theme::Rgb` (an alias for `(u8, u8, u8)`, so values move
/// between the two spellings freely). This crate spells it locally
/// rather than depending on `tide-theme`, keeping the model
/// dependency-light; producers/readers that already hold a
/// `tide_theme::Rgb` need no conversion.
pub type Rgb = (u8, u8, u8);

/// Compact storage for a span's per-grapheme source ranges
/// (perf Phase 2b).
///
/// The common case — a span whose text is a substring of the source —
/// needs no per-grapheme storage at all: the ranges are a partition of
/// one contiguous byte interval, fully described by the base offset
/// plus the grapheme byte lengths. Grapheme byte lengths are *not*
/// arithmetic in general (multi-byte clusters), so the representation
/// is:
///
/// - [`Repr::Uniform`]: every grapheme has the same byte length
///   (all-ASCII text is the dominant case: length 1). O(1) storage.
/// - [`Repr::Lengths`]: base offset plus one length byte per grapheme
///   (each ≤ 255). 1 byte/grapheme instead of 16.
/// - [`Repr::Repeated`]: every grapheme carries the *same* range
///   (synthetic point spans: quote bars, table padding/borders,
///   tab-expansion runs are this or Mixed). O(1) storage.
/// - [`Repr::Mixed`]: explicit `Vec<SourceRange>` fallback for
///   anything else (tab-expanded spans mixing repeated and real
///   ranges, graphemes longer than 255 bytes, sources longer than the
///   grapheme count, …).
///
/// The representation is an implementation detail behind a
/// sequence-like API ([`get`](Self::get), [`first`](Self::first),
/// [`last`](Self::last), [`iter`](Self::iter), [`to_vec`](Self::to_vec),
/// [`len`](Self::len), [`push`](Self::push)): reading operations
/// return owned `SourceRange` copies recomputed from the stored base
/// (there is no `&SourceRange` to hand out for a computed range, and
/// no slice to index into). Equality is by materialized sequence, so
/// two spans compare equal regardless of which representation each
/// producer chose. Producers that built their ranges incrementally
/// call [`compact_with_text`](Self::compact_with_text) once the span
/// text is final; [`Span::new`] and
/// [`from_text_and_sources`](Self::from_text_and_sources) compact
/// eagerly.
#[derive(Clone)]
pub struct GraphemeSources {
    repr: Repr,
}

/// Storage variants of [`GraphemeSources`] (see its docs).
#[derive(Clone)]
enum Repr {
    /// Explicit per-grapheme ranges (fallback).
    Mixed(Vec<SourceRange>),
    /// `count` consecutive graphemes partition
    /// `[start, start + count * byte_len)` into equal parts.
    Uniform {
        /// Byte offset of the first grapheme's start.
        start: ByteOffset,
        /// Byte length of every grapheme (≥ 1).
        byte_len: usize,
        /// Number of graphemes.
        count: usize,
    },
    /// Consecutive graphemes partition a contiguous interval starting
    /// at `start`; `lengths[i]` is grapheme `i`'s byte length (1..=255).
    Lengths {
        /// Byte offset of the first grapheme's start.
        start: ByteOffset,
        /// Per-grapheme byte lengths.
        lengths: Box<[u8]>,
    },
    /// Every grapheme carries the same range (synthetic points).
    Repeated {
        /// The range every grapheme carries.
        range: SourceRange,
        /// Number of graphemes.
        count: usize,
    },
}

impl Default for GraphemeSources {
    fn default() -> Self {
        Self {
            repr: Repr::Mixed(Vec::new()),
        }
    }
}

impl From<Vec<SourceRange>> for GraphemeSources {
    /// Stores `sources` verbatim as [`Repr::Mixed`] — no compaction
    /// (there is no span text here to compact against). Prefer
    /// [`Span::new`] / [`from_text_and_sources`](Self::from_text_and_sources)
    /// at production sites so the compact forms get picked.
    fn from(sources: Vec<SourceRange>) -> Self {
        Self {
            repr: Repr::Mixed(sources),
        }
    }
}

impl GraphemeSources {
    /// Compacts `sources` against `text`: uses the Uniform/Lengths
    /// forms when the sources are exactly the grapheme-boundary
    /// partition of a prefix of `text` starting at `sources[0].start`
    /// (a shorter-than-text source list stays valid — the unmapped
    /// tail simply has no entries, as with the old `Vec`), the
    /// Repeated form when every entry is identical, and Mixed
    /// otherwise (including sources longer than the grapheme count,
    /// whose extra entries readers ignore but `len()` must keep
    /// reporting).
    #[must_use]
    pub fn from_text_and_sources(text: &str, sources: Vec<SourceRange>) -> Self {
        Self {
            repr: compact_repr(text, sources),
        }
    }

    /// Re-compacts an incrementally built (Mixed) sequence against
    /// the finished span `text`. No-op for already-compact forms.
    /// Producers that append via [`push`](Self::push) (span grouping,
    /// selection/search restyling) call this once text is final.
    pub fn compact_with_text(&mut self, text: &str) {
        if matches!(self.repr, Repr::Mixed(_)) {
            let mixed = Repr::Mixed(Vec::new());
            let Repr::Mixed(sources) = std::mem::replace(&mut self.repr, mixed) else {
                unreachable!("checked Mixed above")
            };
            self.repr = compact_repr(text, sources);
        }
    }

    /// Number of stored grapheme sources.
    #[must_use]
    pub fn len(&self) -> usize {
        match &self.repr {
            Repr::Mixed(sources) => sources.len(),
            Repr::Uniform { count, .. } => *count,
            Repr::Lengths { lengths, .. } => lengths.len(),
            Repr::Repeated { count, .. } => *count,
        }
    }

    /// Whether no grapheme sources are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Source range of grapheme `index`, if any. Uniform/Repeated are
    /// O(1); Lengths sums the preceding length bytes (sequential
    /// consumers should use [`iter`](Self::iter) instead).
    #[must_use]
    pub fn get(&self, index: usize) -> Option<SourceRange> {
        match &self.repr {
            Repr::Mixed(sources) => sources.get(index).copied(),
            Repr::Uniform {
                start,
                byte_len,
                count,
            } => {
                if index >= *count {
                    return None;
                }
                let from = start.get().saturating_add(index.saturating_mul(*byte_len));
                Some(SourceRange::from_usize_pair(
                    from,
                    from.saturating_add(*byte_len),
                ))
            }
            Repr::Lengths { start, lengths } => {
                let len = usize::from(*lengths.get(index)?);
                let offset: usize = lengths[..index].iter().map(|b| usize::from(*b)).sum();
                let from = start.get().saturating_add(offset);
                Some(SourceRange::from_usize_pair(from, from.saturating_add(len)))
            }
            Repr::Repeated { range, count } => (*count > index).then_some(*range),
        }
    }

    /// Source range of the first grapheme, if any (owned copy — the
    /// compat shim for the old `Vec::first` call sites).
    #[must_use]
    pub fn first(&self) -> Option<SourceRange> {
        self.get(0)
    }

    /// Source range of the last grapheme, if any.
    #[must_use]
    pub fn last(&self) -> Option<SourceRange> {
        match &self.repr {
            Repr::Mixed(sources) => sources.last().copied(),
            Repr::Uniform {
                start,
                byte_len,
                count,
            } => {
                if *count == 0 {
                    return None;
                }
                let from = start
                    .get()
                    .saturating_add(count.saturating_sub(1).saturating_mul(*byte_len));
                Some(SourceRange::from_usize_pair(
                    from,
                    from.saturating_add(*byte_len),
                ))
            }
            Repr::Lengths { start, lengths } => {
                let last_len = usize::from(*lengths.last()?);
                let total: usize = lengths.iter().map(|b| usize::from(*b)).sum();
                let from = start.get().saturating_add(total.saturating_sub(last_len));
                Some(SourceRange::from_usize_pair(
                    from,
                    from.saturating_add(last_len),
                ))
            }
            Repr::Repeated { range, count } => (*count > 0).then_some(*range),
        }
    }

    /// Iterates the stored ranges in order as owned copies, without
    /// materializing a `Vec`. Sequential and O(1) amortized per item
    /// for every representation.
    pub fn iter(&self) -> GraphemeSourcesIter<'_> {
        let inner = match &self.repr {
            Repr::Mixed(sources) => IterInner::Mixed(sources.iter()),
            Repr::Uniform {
                start,
                byte_len,
                count,
            } => IterInner::Uniform {
                next_start: start.get(),
                byte_len: *byte_len,
                remaining: *count,
            },
            Repr::Lengths { start, lengths } => IterInner::Lengths {
                start: start.get(),
                offset: 0,
                lengths: lengths.iter(),
            },
            Repr::Repeated { range, count } => IterInner::Repeated {
                range: *range,
                remaining: *count,
            },
        };
        GraphemeSourcesIter { inner }
    }

    /// Materializes the sequence as a `Vec` (the old storage form).
    /// For tests and cold paths only — hot consumers iterate.
    #[must_use]
    pub fn to_vec(&self) -> Vec<SourceRange> {
        self.iter().collect()
    }

    /// Appends one grapheme's source, extending the compact form when
    /// the new range continues it and degrading to Mixed otherwise
    /// (a later [`compact_with_text`](Self::compact_with_text) can
    /// re-compact once the span's text is final).
    pub fn push(&mut self, source: SourceRange) {
        match &mut self.repr {
            Repr::Mixed(sources) => sources.push(source),
            Repr::Uniform {
                start,
                byte_len,
                count,
            } => {
                let from = start.get().saturating_add(count.saturating_mul(*byte_len));
                let expected = SourceRange::from_usize_pair(from, from.saturating_add(*byte_len));
                if source == expected {
                    *count = count.saturating_add(1);
                } else {
                    let mut sources = self.to_vec();
                    sources.push(source);
                    self.repr = Repr::Mixed(sources);
                }
            }
            Repr::Lengths { start, lengths } => {
                let total: usize = lengths.iter().map(|b| usize::from(*b)).sum();
                let expected_start = start.get().saturating_add(total);
                let len = source.end.get().saturating_sub(source.start.get());
                if source.start.get() == expected_start && (1..=255).contains(&len) {
                    let mut next = lengths.to_vec();
                    // len in 1..=255 fits u8.
                    #[allow(clippy::cast_possible_truncation)]
                    next.push(len as u8);
                    *lengths = next.into_boxed_slice();
                } else {
                    let mut sources = self.to_vec();
                    sources.push(source);
                    self.repr = Repr::Mixed(sources);
                }
            }
            Repr::Repeated { range, count } => {
                if source == *range {
                    *count = count.saturating_add(1);
                } else {
                    let mut sources = self.to_vec();
                    sources.push(source);
                    self.repr = Repr::Mixed(sources);
                }
            }
        }
    }

    /// Estimated heap bytes held by the storage itself (excluding the
    /// inline representation, charged by callers via `size_of` where
    /// wanted): Mixed charges its vector *capacity*, Lengths one byte
    /// per grapheme, Uniform/Repeated nothing.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        match &self.repr {
            Repr::Mixed(sources) => sources
                .capacity()
                .saturating_mul(std::mem::size_of::<SourceRange>()),
            Repr::Uniform { .. } | Repr::Repeated { .. } => 0,
            Repr::Lengths { lengths, .. } => lengths.len(),
        }
    }

    /// Test/debug helper: heap bytes plus the inline representation
    /// size — the per-span storage a 16 B/grapheme `Vec` used to cost
    /// at capacity, for memory-sanity assertions.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn debug_storage_bytes(&self) -> usize {
        std::mem::size_of::<Self>().saturating_add(self.heap_bytes())
    }

    /// Whether the storage is a compact (non-Mixed) form.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_compact(&self) -> bool {
        !matches!(self.repr, Repr::Mixed(_))
    }
}

/// Picks the representation for `sources` against span `text` (see
/// [`GraphemeSources::from_text_and_sources`]); moves `sources` into
/// the Mixed result unchanged when no compact form applies.
fn compact_repr(text: &str, sources: Vec<SourceRange>) -> Repr {
    if sources.is_empty() {
        return Repr::Mixed(sources);
    }
    // Contiguous-partition check: grapheme i's source must be exactly
    // the i-th grapheme slice of `text` offset by sources[0].start.
    let base = sources[0].start.get();
    let mut lengths: Vec<usize> = Vec::with_capacity(sources.len());
    let mut offset = 0usize;
    let mut contiguous = true;
    for (source, grapheme) in sources.iter().zip(text.graphemes(true)) {
        let len = grapheme.len();
        let from = base.saturating_add(offset);
        if *source != SourceRange::from_usize_pair(from, from.saturating_add(len)) {
            contiguous = false;
            break;
        }
        offset = offset.saturating_add(len);
        lengths.push(len);
    }
    // Zip stops at the shorter side: sources longer than the grapheme
    // count cannot be a partition (their extra entries stay Mixed).
    if contiguous
        && lengths.len() == sources.len()
        && let Some(&first_len) = lengths.first()
    {
        if lengths.iter().all(|len| *len == first_len) {
            return Repr::Uniform {
                start: sources[0].start,
                byte_len: first_len,
                count: sources.len(),
            };
        }
        if lengths.iter().all(|len| *len <= 255) {
            return Repr::Lengths {
                start: sources[0].start,
                lengths: lengths
                    .iter()
                    .map(|len| {
                        // Checked ≤ 255 above.
                        #[allow(clippy::cast_possible_truncation)]
                        let byte = *len as u8;
                        byte
                    })
                    .collect(),
            };
        }
    }
    // Synthetic repeated ranges (points, duplicated tab sources).
    if sources.len() > 1 && sources.iter().all(|source| *source == sources[0]) {
        return Repr::Repeated {
            range: sources[0],
            count: sources.len(),
        };
    }
    Repr::Mixed(sources)
}

/// Iterator over a [`GraphemeSources`] sequence (see
/// [`GraphemeSources::iter`]); yields owned ranges.
pub struct GraphemeSourcesIter<'a> {
    inner: IterInner<'a>,
}

#[derive(Clone)]
enum IterInner<'a> {
    Mixed(std::slice::Iter<'a, SourceRange>),
    Uniform {
        next_start: usize,
        byte_len: usize,
        remaining: usize,
    },
    Lengths {
        start: usize,
        offset: usize,
        lengths: std::slice::Iter<'a, u8>,
    },
    Repeated {
        range: SourceRange,
        remaining: usize,
    },
}

impl Iterator for GraphemeSourcesIter<'_> {
    type Item = SourceRange;

    fn next(&mut self) -> Option<SourceRange> {
        match &mut self.inner {
            IterInner::Mixed(sources) => sources.next().copied(),
            IterInner::Uniform {
                next_start,
                byte_len,
                remaining,
            } => {
                if *remaining == 0 {
                    return None;
                }
                let from = *next_start;
                *next_start = next_start.saturating_add(*byte_len);
                *remaining -= 1;
                Some(SourceRange::from_usize_pair(
                    from,
                    from.saturating_add(*byte_len),
                ))
            }
            IterInner::Lengths {
                start,
                offset,
                lengths,
            } => {
                let len = usize::from(*lengths.next()?);
                let from = start.saturating_add(*offset);
                *offset = offset.saturating_add(len);
                Some(SourceRange::from_usize_pair(from, from.saturating_add(len)))
            }
            IterInner::Repeated { range, remaining } => {
                if *remaining == 0 {
                    return None;
                }
                *remaining -= 1;
                Some(*range)
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = match &self.inner {
            IterInner::Mixed(sources) => sources.len(),
            IterInner::Uniform { remaining, .. } => *remaining,
            IterInner::Lengths { lengths, .. } => lengths.len(),
            IterInner::Repeated { remaining, .. } => *remaining,
        };
        (remaining, Some(remaining))
    }
}

impl ExactSizeIterator for GraphemeSourcesIter<'_> {}

impl PartialEq for GraphemeSources {
    /// Sequence equality: same length and pairwise-equal ranges,
    /// regardless of representation.
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl Eq for GraphemeSources {}

impl PartialEq<Vec<SourceRange>> for GraphemeSources {
    fn eq(&self, other: &Vec<SourceRange>) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter().copied())
    }
}

impl PartialEq<&[SourceRange]> for GraphemeSources {
    fn eq(&self, other: &&[SourceRange]) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter().copied())
    }
}

impl PartialEq<[SourceRange]> for GraphemeSources {
    fn eq(&self, other: &[SourceRange]) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter().copied())
    }
}

impl std::fmt::Debug for GraphemeSources {
    /// Prints as the materialized `Vec<SourceRange>` debug form, so
    /// `Span` debug output (and assertion failures) read as before.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.to_vec(), f)
    }
}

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
    /// Explicit foreground colour for this run (e.g. a badge pill's
    /// contrast colour), or `None` to take the theme style's
    /// foreground. When set, the renderer honours it ahead of the
    /// resolved [`Span::style`]/[`Span::styles`] theme colours; all
    /// other theme attributes (italic, underline, …) still apply.
    /// `None` on every span produced today except badge segments.
    pub fg: Option<Rgb>,
    /// Explicit background colour for this run, or `None` for the
    /// theme style's background. Same precedence as [`Span::fg`],
    /// except that a `"selection"`-styled run keeps the selection
    /// colours (selection still wins over explicit colours).
    pub bg: Option<Rgb>,
    /// Explicit bold request for this run, unioned with (never
    /// replacing) the theme style's attributes by the renderer.
    pub bold: bool,
    /// Source range for each grapheme of `text`, in order, in compact
    /// storage (see [`GraphemeSources`]). May be shorter than the
    /// grapheme count (unmapped tail graphemes); entries beyond the
    /// grapheme count are ignored by readers. The field type keeps
    /// the sequence-reading surface (`first`/`get`/`iter`/`len`/
    /// `last`/`is_empty`/`push`) call sites were written against —
    /// with owned-copy returns instead of `&SourceRange` — so
    /// producers/consumers migrate by dropping `.copied()`/
    /// references, not by restructuring.
    pub grapheme_sources: GraphemeSources,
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
        let text = text.into();
        Self {
            grapheme_sources: GraphemeSources::from_text_and_sources(&text, grapheme_sources),
            text,
            styles: vec![style.clone()],
            style,
            destination: None,
            fg: None,
            bg: None,
            bold: false,
        }
    }

    /// Sets this span's explicit colours (see [`Span::fg`],
    /// [`Span::bg`], [`Span::bold`]) and returns it, for fluent
    /// construction by producers that emit coloured segments
    /// (badge rendering). Spans that need no explicit colours keep
    /// the [`Span::new`] defaults (`None`/`None`/`false`) and never
    /// call this.
    #[must_use]
    pub fn with_colours(mut self, fg: Option<Rgb>, bg: Option<Rgb>, bold: bool) -> Self {
        self.fg = fg;
        self.bg = bg;
        self.bold = bold;
        self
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

    /// Source range of grapheme `index` of `text`, if mapped (owned
    /// copy; see [`GraphemeSources::get`]).
    #[must_use]
    pub fn grapheme_source(&self, index: usize) -> Option<SourceRange> {
        self.grapheme_sources.get(index)
    }

    /// Re-compacts [`grapheme_sources`](Self::grapheme_sources)
    /// against the (final) [`text`](Self::text) after incremental
    /// building via `push`. Producers that grow span text and sources
    /// in lockstep (grouping/restyling passes) call this once per
    /// finished span; spans built whole via [`Span::new`] are already
    /// compact.
    pub fn compact_grapheme_sources(&mut self) {
        self.grapheme_sources.compact_with_text(&self.text);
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
    /// The `[r, g, b, a]` pixel at `(x, y)`, alpha preserved.
    ///
    /// Returns `None` for coordinates outside the image (either
    /// axis) and for a short `rgba` buffer (fewer than four bytes
    /// at the pixel), rather than panicking. In-bounds pixels are
    /// returned exactly as stored, including a zero alpha — unlike
    /// [`Self::pixel`], which loses the in/out-of-bounds distinction
    /// (and must, for its existing samplers). Alpha-aware readers
    /// (the image-slot renderer) use this accessor and decide for
    /// themselves how `None` renders; layout's downscale sampler
    /// keeps using the total [`Self::pixel`].
    #[must_use]
    pub fn pixel_rgba(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let index = (y as usize)
            .checked_mul(self.width as usize)
            .and_then(|row| row.checked_add(x as usize))
            .and_then(|pixel| pixel.checked_mul(4));
        index
            .and_then(|at| self.rgba.get(at..at + 4))
            .map(|bytes| [bytes[0], bytes[1], bytes[2], bytes[3]])
    }

    /// The `[r, g, b, a]` pixel at `(x, y)`.
    ///
    /// Coordinates outside the image (including a short `rgba`
    /// buffer) return opaque black, `[0, 0, 0, 255]`, rather than
    /// panicking — samplers (layout's nearest-neighbour downscale)
    /// can then treat every source as total. Kept unchanged for
    /// those callers; see [`Self::pixel_rgba`] for the alpha-aware
    /// variant that distinguishes out-of-bounds from a stored
    /// (possibly transparent) pixel.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        self.pixel_rgba(x, y).unwrap_or([0, 0, 0, 255])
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
/// the model instance that carries it. `line_start` is an
/// *absolute* visual line (windowed-layout slice 1): in a
/// windowed model ([`RenderModel::line_offset`] &gt; 0, or a stored
/// virtual total beyond the materialized slice) the slice index
/// of the first placeholder line is
/// `line_start - line_offset`; in a full model the two coincide.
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
    /// Absolute visual line of the first placeholder line
    /// reserved for this slot (see the type docs: subtract
    /// [`RenderModel::line_offset`] for the slice index in a
    /// windowed model).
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
            let mut sources = span.grapheme_sources.iter();
            for grapheme in span.text.graphemes(true) {
                if let Some(source) = sources.next() {
                    pairs.push((grapheme, source));
                }
            }
        }
        pairs.into_iter()
    }
}

/// The full laid-out view of a document at one buffer revision.
///
/// Windowed-layout slice 1 (see `docs/architecture/windowed-layout.md`
/// §2.3): `lines` may be a *slice* of the whole document's visual
/// lines, starting at absolute line [`line_offset`](Self::line_offset)
/// and covering [`virtual_line_count`](Self::virtual_line_count)
/// lines in total (materialized plus not-yet-laid-out). Full-layout
/// models — the only kind produced until the app opts into windowing
/// in a later slice — have `line_offset == 0` and a stored virtual
/// total equal to `lines.len()`, so every pre-existing consumer sees
/// byte-identical behaviour. Hand-built models (tests that set
/// `lines` directly after [`RenderModel::new`]) get
/// `virtual_line_count() == lines.len()` through the accessor's
/// fallback, with no field writes needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderModel {
    /// Buffer revision this model was laid out from.
    pub revision: Revision,
    /// Terminal width (cells) the lines were laid out for.
    pub width: usize,
    /// Visual lines (the materialized slice in a windowed model),
    /// top to bottom. Slice index `i` is absolute line
    /// `line_offset + i`.
    pub lines: Vec<Line>,
    /// Block-level image slots in document order, for the units in
    /// `lines`. Each slot's `line_start` is absolute (see
    /// [`ImageSlot`]); empty when the document (slice) has no block
    /// images (or every one was revealed as source).
    pub images: Vec<ImageSlot>,
    /// Absolute visual line of `lines[0]`; `0` for a full-layout
    /// model (the default for hand-built models).
    pub line_offset: usize,
    /// Stored total visual line count of the whole document,
    /// including lines not materialized in `lines`. `0` means
    /// "unset": read the total through
    /// [`virtual_line_count`](Self::virtual_line_count), whose
    /// fallback (`line_offset + lines.len()`) makes hand-built and
    /// full-layout models report their slice length, exactly as
    /// before this field existed.
    pub virtual_line_count: usize,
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
            line_offset: 0,
            virtual_line_count: 0,
        }
    }

    /// Number of visual lines materialized in this model (the slice
    /// length in a windowed model). Unchanged by windowing: this is
    /// *not* the document total — use
    /// [`virtual_line_count`](Self::virtual_line_count) for that.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// Total visual lines of the whole document this model was laid
    /// out from, including lines outside the materialized slice.
    ///
    /// The stored [`virtual_line_count`](Self::virtual_line_count)
    /// field, raised to at least the end of the materialized slice
    /// (`line_offset + lines.len()`): models built by hand (field
    /// left at its `0` "unset" default) and full-layout models both
    /// report their slice length, and a stale stored total smaller
    /// than the slice can never under-report lines that exist.
    #[must_use]
    pub fn virtual_line_count(&self) -> usize {
        self.virtual_line_count
            .max(self.line_offset.saturating_add(self.lines.len()))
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

    fn ranges(start: usize, lens: &[usize]) -> Vec<SourceRange> {
        let mut at = start;
        lens.iter()
            .map(|len| {
                let range = SourceRange::from_usize_pair(at, at + len);
                at += len;
                range
            })
            .collect()
    }

    #[test]
    fn compact_sources_match_old_vec_sequences() {
        // ASCII: uniform-1 partition.
        let ascii = ranges(10, &[1, 1, 1, 1]);
        let span = Span::new("abcd", "text", ascii.clone());
        assert!(span.grapheme_sources.is_compact());
        assert_eq!(span.grapheme_sources, ascii);
        assert_eq!(span.grapheme_sources.first(), ascii.first().copied());
        // The compat pattern tide-app compiles against (view.rs
        // `first_source_on_line`): bind the owned copy and read
        // `source.start.get()` with no reference/deref adjustments.
        if let Some(source) = span.grapheme_sources.first() {
            assert_eq!(source.start.get(), 10);
        } else {
            panic!("first grapheme source missing");
        }
        assert_eq!(span.grapheme_sources.last(), ascii.last().copied());
        assert_eq!(span.grapheme_sources.get(2), ascii.get(2).copied());
        assert_eq!(span.grapheme_sources.get(4), None);
        let collected: Vec<SourceRange> = span.grapheme_sources.iter().collect();
        assert_eq!(collected, ascii);

        // Multi-byte grapheme clusters ("é" = 2 bytes, combining
        // "e\u{301}" = 3 bytes, CJK = 3 bytes): non-uniform lengths.
        let text = "é\x65\u{301}好";
        let expected = ranges(20, &[2, 3, 3]);
        let span = Span::new(text, "text", expected.clone());
        assert!(span.grapheme_sources.is_compact());
        assert_eq!(span.grapheme_sources.to_vec(), expected);
        assert_eq!(span.grapheme_sources.get(0), expected.first().copied());
        assert_eq!(span.grapheme_sources.get(1), expected.get(1).copied());
        assert_eq!(span.grapheme_sources.get(2), expected.get(2).copied());
        assert_eq!(span.grapheme_sources.last(), expected.last().copied());

        // Emoji ZWJ sequence is one grapheme (7 bytes) among ASCII.
        let text = "a👨‍👩‍👧b";
        let expected = ranges(7, &[1, 11, 1]);
        let span = Span::new(text, "text", expected.clone());
        assert_eq!(span.grapheme_sources.to_vec(), expected);

        // Uniform multi-byte (CJK, 3 bytes each): O(1) uniform form.
        let expected = ranges(3, &[3, 3]);
        let span = Span::new("好世", "text", expected.clone());
        assert!(span.grapheme_sources.is_compact());
        assert_eq!(span.grapheme_sources, expected);

        // Synthetic padding: repeated point ranges.
        let point = SourceRange::point(ByteOffset(9));
        let span = Span::new("    ", "table", vec![point; 4]);
        assert!(span.grapheme_sources.is_compact());
        assert_eq!(span.grapheme_sources.to_vec(), vec![point; 4]);
        assert_eq!(span.grapheme_sources.last(), Some(point));

        // Mixed: disjoint ranges and tab-expansion duplicates stay
        // explicit but read back identically.
        let mixed = vec![
            SourceRange::from_usize_pair(0, 1),
            SourceRange::from_usize_pair(0, 1),
            SourceRange::from_usize_pair(5, 9),
        ];
        let span = Span::new("a b", "text", mixed.clone());
        assert_eq!(span.grapheme_sources.to_vec(), mixed);
        assert_eq!(span.grapheme_sources, mixed);

        // Partial mapping (prefix only): unmapped tail has no entries.
        let span = Span::new("abc", "text", ranges(4, &[1, 1]));
        assert_eq!(span.grapheme_sources.len(), 2);
        assert_eq!(span.grapheme_sources.get(2), None);
        assert_eq!(
            span.source(),
            SourceRange::try_new(ByteOffset(4), ByteOffset(6))
        );

        // Empty span / no sources.
        let span = Span::new("", "text", Vec::new());
        assert!(span.grapheme_sources.is_empty());
        assert_eq!(span.grapheme_sources.first(), None);
        assert_eq!(span.source(), None);

        // Representation-insensitive equality: a Mixed copy and a
        // compact span over the same sequence compare equal.
        let compact = Span::new("ab", "text", ranges(10, &[1, 1]));
        let mut mixed_span = Span::new("ab", "text", Vec::new());
        mixed_span.grapheme_sources = ranges(10, &[1, 1]).into();
        assert_eq!(compact.grapheme_sources, mixed_span.grapheme_sources);
    }

    #[test]
    fn compact_grapheme_storage_is_constant_for_ascii() {
        // 10k ASCII graphemes: old Vec cost 10k * 16 B at capacity;
        // the uniform form is O(1) (inline repr only).
        let text = "a".repeat(10_000);
        let span = Span::new(text, "text", ranges(0, &vec![1; 10_000]));
        assert!(span.grapheme_sources.is_compact());
        assert_eq!(span.grapheme_sources.len(), 10_000);
        assert_eq!(span.grapheme_sources.heap_bytes(), 0);
        assert!(
            span.grapheme_sources.debug_storage_bytes() < 64,
            "O(1) storage, got {} bytes",
            span.grapheme_sources.debug_storage_bytes()
        );
        // The 1-byte-per-grapheme Lengths form stays far below the
        // old 16 B/grapheme on mixed-width text.
        let span = Span::new("é好éa", "text", ranges(0, &[2, 3, 2, 1]));
        assert_eq!(span.grapheme_sources.heap_bytes(), 4);
    }

    #[test]
    fn grapheme_sources_push_then_compact_round_trips() {
        use unicode_segmentation::UnicodeSegmentation;
        // Incremental producers: push onto an empty span, then compact
        // once text is final (selection/search restyling path).
        let mut span = Span::new(String::new(), "text", Vec::new());
        for grapheme in "aé好".graphemes(true) {
            span.text.push_str(grapheme);
        }
        for source in ranges(30, &[1, 2, 3]) {
            span.grapheme_sources.push(source);
        }
        span.compact_grapheme_sources();
        assert!(span.grapheme_sources.is_compact());
        assert_eq!(span.grapheme_sources.to_vec(), ranges(30, &[1, 2, 3]));
        assert_eq!(span.text, "aé好");
    }

    #[test]
    fn span_colours_default_to_none_and_not_bold() {
        // Existing constructors keep the no-explicit-colour default,
        // so current call sites are unaffected by the new fields.
        for span in [
            Span::new("abc", "text", Vec::new()),
            Span::with_sources("abc", "text", ranges(0, &[1, 1, 1])),
        ] {
            assert_eq!(span.fg, None);
            assert_eq!(span.bg, None);
            assert!(!span.bold);
        }
    }

    #[test]
    fn with_colours_sets_explicit_fields() {
        let span = Span::new("pill", "text", Vec::new()).with_colours(
            Some((255, 255, 255)),
            Some((200, 30, 30)),
            true,
        );
        assert_eq!(span.fg, Some((255, 255, 255)));
        assert_eq!(span.bg, Some((200, 30, 30)));
        assert!(span.bold);
        // Explicit colours participate in equality (derived
        // `PartialEq`), so a coloured span never compares equal to
        // its theme-only twin.
        assert_ne!(span, Span::new("pill", "text", Vec::new()));
    }

    #[test]
    fn empty_model_accessors() {
        let model = RenderModel::new(Revision(7), 80);
        assert_eq!(model.line_count(), 0);
        assert_eq!(model.revision, Revision(7));
        assert_eq!(model.width, 80);
        assert!(model.images.is_empty());
        // Windowed-layout defaults: a fresh model is a full model
        // starting at line 0 with no stored virtual total.
        assert_eq!(model.line_offset, 0);
        assert_eq!(model.virtual_line_count, 0);
        assert_eq!(model.virtual_line_count(), 0);
    }

    #[test]
    fn virtual_line_count_falls_back_to_slice_end_when_unset() {
        // Hand-built full model: lines pushed directly, fields left
        // at their defaults — the accessor reports the slice length,
        // exactly the pre-windowing meaning of "document lines".
        let mut model = RenderModel::new(Revision::INITIAL, 40);
        model.lines = vec![Line::new(), Line::new()];
        assert_eq!(model.line_count(), 2);
        assert_eq!(model.virtual_line_count(), 2);

        // Windowed slice: stored total wins over the slice end...
        model.line_offset = 10;
        model.virtual_line_count = 42;
        assert_eq!(model.line_count(), 2, "slice length is unchanged");
        assert_eq!(model.virtual_line_count(), 42);
        // ...but a stored total below the slice end never
        // under-reports lines that exist.
        model.virtual_line_count = 5;
        assert_eq!(model.virtual_line_count(), 12);
        model.virtual_line_count = 0;
        assert_eq!(model.virtual_line_count(), 12);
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
    fn pixel_rgba_preserves_alpha_and_reports_out_of_range_as_none() {
        let pixels = DecodedPixels {
            width: 2,
            height: 2,
            rgba: vec![
                10, 11, 12, 0, //
                20, 21, 22, 128, //
                30, 31, 32, 200, //
                40, 41, 42, 255,
            ],
        };
        // In bounds: returned exactly, alpha included (0 stays 0).
        assert_eq!(pixels.pixel_rgba(0, 0), Some([10, 11, 12, 0]));
        assert_eq!(pixels.pixel_rgba(1, 0), Some([20, 21, 22, 128]));
        assert_eq!(pixels.pixel_rgba(0, 1), Some([30, 31, 32, 200]));
        assert_eq!(pixels.pixel_rgba(1, 1), Some([40, 41, 42, 255]));
        // Out of range (either axis), extremes, short buffers and
        // empty images are `None` — never a panic, never fabricated
        // opaque black — while `pixel()` on the same coordinates
        // keeps its legacy opaque-black fallback (API compatible).
        for (x, y) in [(2, 0), (0, 2), (u32::MAX, 0), (0, u32::MAX)] {
            assert_eq!(pixels.pixel_rgba(x, y), None, "({x}, {y})");
            assert_eq!(pixels.pixel(x, y), [0, 0, 0, 255], "({x}, {y})");
        }
        let short = DecodedPixels {
            width: 2,
            height: 1,
            rgba: vec![1, 2, 3, 255],
        };
        assert_eq!(short.pixel_rgba(0, 0), Some([1, 2, 3, 255]));
        assert_eq!(short.pixel_rgba(1, 0), None);
        assert_eq!(short.pixel(1, 0), [0, 0, 0, 255]);
        let empty = DecodedPixels {
            width: 0,
            height: 0,
            rgba: Vec::new(),
        };
        assert_eq!(empty.pixel_rgba(0, 0), None);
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
