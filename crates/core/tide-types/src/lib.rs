//! Shared identifiers and foundational value types for Tide.
//!
//! These types are deliberately provider-free: no `crop`, `pulldown-cmark`,
//! `ratatui`, or other implementation types appear here.

/// Monotonic revision of a text buffer.
///
/// Every successful edit produces a new revision. Derived data (parsed
/// document, layout, render model) is tagged with the revision it was
/// computed from so stale background results can be discarded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Revision(pub u64);

impl Revision {
    /// The revision every buffer starts at.
    pub const INITIAL: Self = Self(0);

    /// Returns the next revision after this one.
    ///
    /// Saturates at `u64::MAX` instead of overflowing, so a buffer can
    /// never wrap back to a previously-seen revision.
    #[must_use]
    pub fn next(self) -> Self {
        self.saturating_next()
    }

    /// The revision after this one, or `None` at `u64::MAX`.
    #[must_use]
    pub fn checked_next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }

    /// The revision after this one, saturating at `u64::MAX`.
    #[must_use]
    pub fn saturating_next(self) -> Self {
        Self(self.0.saturating_add(1))
    }

    /// Whether this revision was computed from strictly newer content.
    #[must_use]
    pub fn is_after(self, other: Self) -> bool {
        self > other
    }

    /// Number of edits between this revision and `other` (`other` first).
    ///
    /// Returns `None` if `other` is after this revision.
    #[must_use]
    pub fn distance_from(self, other: Self) -> Option<u64> {
        self.0.checked_sub(other.0)
    }
}

/// Identifier for an in-flight request (search, parse, layout, ...).
///
/// Responses carry the request id (and, for document-derived work, the
/// source revision) so results can be matched to the work that produced them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct RequestId(pub u64);

impl RequestId {
    /// The first request id.
    pub const INITIAL: Self = Self(0);

    /// Returns the next request id, saturating at `u64::MAX`.
    #[must_use]
    pub fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

/// A UTF-8 byte offset into a buffer.
///
/// Distinct from [`GraphemeIndex`] and [`CellColumn`] so the three
/// coordinate systems (bytes, graphemes, terminal cells) cannot be
/// conflated at compile time. Convert explicitly via the owning crate's
/// helpers (`tide-text`), never by reinterpreting the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ByteOffset(pub usize);

impl ByteOffset {
    /// The offset at the start of a buffer.
    pub const ZERO: Self = Self(0);

    /// The raw byte offset.
    #[must_use]
    pub fn get(self) -> usize {
        self.0
    }
}

impl From<usize> for ByteOffset {
    fn from(value: usize) -> Self {
        Self(value)
    }
}

impl From<ByteOffset> for usize {
    fn from(value: ByteOffset) -> usize {
        value.0
    }
}

/// A grapheme-cluster index: a logical cursor position.
///
/// A grapheme may span several bytes and zero, one, or two terminal
/// cells; this index says nothing about either.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct GraphemeIndex(pub usize);

impl GraphemeIndex {
    /// The index of the first grapheme.
    pub const ZERO: Self = Self(0);

    /// The raw grapheme index.
    #[must_use]
    pub fn get(self) -> usize {
        self.0
    }
}

impl From<usize> for GraphemeIndex {
    fn from(value: usize) -> Self {
        Self(value)
    }
}

impl From<GraphemeIndex> for usize {
    fn from(value: GraphemeIndex) -> usize {
        value.0
    }
}

/// A terminal-cell column: a screen position.
///
/// Rendering only; never a source or cursor coordinate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct CellColumn(pub usize);

impl CellColumn {
    /// The leftmost terminal cell.
    pub const ZERO: Self = Self(0);

    /// The raw cell column.
    #[must_use]
    pub fn get(self) -> usize {
        self.0
    }
}

impl From<usize> for CellColumn {
    fn from(value: usize) -> Self {
        Self(value)
    }
}

impl From<CellColumn> for usize {
    fn from(value: CellColumn) -> usize {
        value.0
    }
}

/// A half-open range of UTF-8 byte offsets into a buffer: `[start, end)`.
///
/// Ranges are always interpreted against the [`Revision`] that produced them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct SourceRange {
    /// Inclusive start byte offset.
    pub start: usize,
    /// Exclusive end byte offset.
    pub end: usize,
}

impl SourceRange {
    /// Creates an empty range at `offset`.
    #[must_use]
    pub fn point(offset: usize) -> Self {
        Self {
            start: offset,
            end: offset,
        }
    }

    /// Creates a range, or returns `None` if `start > end`.
    #[must_use]
    pub fn try_new(start: usize, end: usize) -> Option<Self> {
        if start > end {
            None
        } else {
            Some(Self { start, end })
        }
    }

    /// Length of the range in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.end - self.start
    }

    /// Whether the range covers no bytes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }

    /// Whether `byte` lies in `[start, end]`.
    ///
    /// The end is included so a cursor sitting exactly at the end of a range
    /// (common at buffer EOF) still counts as inside it.
    #[must_use]
    pub fn contains(&self, byte: usize) -> bool {
        byte >= self.start && byte <= self.end
    }

    /// Whether this range covers bytes that also lie in `other`
    /// (half-open semantics; an empty range overlaps nothing).
    #[must_use]
    pub fn overlaps(&self, other: Self) -> bool {
        !self.is_empty() && !other.is_empty() && self.start < other.end && other.start < self.end
    }

    /// Whether this range lies entirely before `other` (no shared bytes).
    ///
    /// Ranges that merely touch (`self.end == other.start`) count as
    /// before, matching half-open `[start, end)` semantics.
    #[must_use]
    pub fn is_before(&self, other: Self) -> bool {
        self.end <= other.start
    }

    /// Whether every byte of `other` (including a cursor at its end)
    /// lies within this range.
    #[must_use]
    pub fn contains_range(&self, other: Self) -> bool {
        other.start >= self.start && other.end <= self.end
    }

    /// The intersection of the two ranges, or `None` if they do not
    /// overlap in any byte.
    #[must_use]
    pub fn intersection(&self, other: Self) -> Option<Self> {
        let start = self.start.max(other.start);
        let end = self.end.min(other.end);
        Self::try_new(start, end).filter(|range| !range.is_empty())
    }

    /// This range clamped to a buffer of `len` bytes.
    ///
    /// An inverted range clamps to an empty range at the clamped start,
    /// so the result always satisfies `start <= end <= len`.
    #[must_use]
    pub fn clamped_to_len(&self, len: usize) -> Self {
        let start = self.start.min(len);
        let end = self.end.min(len).max(start);
        Self { start, end }
    }

    /// The smallest range covering both ranges.
    #[must_use]
    pub fn union(&self, other: Self) -> Self {
        Self {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_increments() {
        assert_eq!(Revision::INITIAL.next(), Revision(1));
        assert!(Revision(2) > Revision(1));
    }

    #[test]
    fn range_basics() {
        let r = SourceRange::try_new(3, 7).expect("valid range");
        assert_eq!(r.len(), 4);
        assert!(!r.is_empty());
        assert!(r.contains(3));
        assert!(r.contains(7), "end is inclusive for cursor containment");
        assert!(!r.contains(8));
        assert!(SourceRange::try_new(7, 3).is_none());
        assert!(SourceRange::point(5).is_empty());
    }

    #[test]
    fn revision_saturates_and_measures_distance() {
        assert_eq!(Revision(u64::MAX).next(), Revision(u64::MAX));
        assert_eq!(Revision(u64::MAX).checked_next(), None);
        assert_eq!(Revision(9).distance_from(Revision(4)), Some(5));
        assert_eq!(Revision(4).distance_from(Revision(9)), None);
        assert!(Revision(9).is_after(Revision(4)));
        assert_eq!(RequestId::INITIAL.next(), RequestId(1));
        assert_eq!(
            RequestId(u64::MAX).next(),
            RequestId(u64::MAX),
            "request ids saturate rather than wrap onto a live id"
        );
    }

    #[test]
    fn range_algebra() {
        let a = SourceRange::try_new(2, 6).expect("valid");
        let b = SourceRange::try_new(5, 9).expect("valid");
        let c = SourceRange::try_new(6, 9).expect("valid");
        assert!(a.overlaps(b));
        assert!(!a.overlaps(c), "touching ranges share no byte");
        assert!(
            !a.overlaps(SourceRange::point(4)),
            "empty ranges overlap nothing"
        );
        assert!(a.is_before(c));
        assert!(!b.is_before(a));
        assert!(
            SourceRange::try_new(0, 10)
                .expect("valid")
                .contains_range(a)
        );
        assert_eq!(a.intersection(b), SourceRange::try_new(5, 6));
        assert_eq!(a.intersection(c), None);
        assert_eq!(a.union(b), SourceRange::try_new(2, 9).expect("valid"));
        assert_eq!(
            SourceRange::try_new(8, 99)
                .expect("valid")
                .clamped_to_len(10),
            SourceRange::try_new(8, 10).expect("valid")
        );
        assert_eq!(
            SourceRange::try_new(99, 100)
                .expect("valid")
                .clamped_to_len(10),
            SourceRange::point(10)
        );
    }

    #[test]
    fn coordinate_newtypes_are_distinct_values() {
        let byte: ByteOffset = 12_usize.into();
        let grapheme: GraphemeIndex = 3_usize.into();
        let cell: CellColumn = 7_usize.into();
        assert_eq!(byte.get(), 12);
        assert_eq!(grapheme.get(), 3);
        assert_eq!(cell.get(), 7);
        assert_eq!(usize::from(byte), 12);
        assert_eq!(ByteOffset::ZERO, ByteOffset(0));
        // Ordering is within each coordinate system only.
        assert!(ByteOffset(2) < ByteOffset(10));
        assert!(GraphemeIndex(0) < GraphemeIndex(1));
        assert!(CellColumn(0) < CellColumn(2));
    }

    #[test]
    fn revision_saturating_next_at_max() {
        let max = Revision(u64::MAX);
        assert_eq!(max.saturating_next(), max);
        assert_eq!(max.next(), max);
        assert_eq!(max.checked_next(), None);
        assert_eq!(Revision(u64::MAX - 1).saturating_next(), max);
        assert_eq!(Revision(u64::MAX - 1).checked_next(), Some(max));
        assert_eq!(Revision::INITIAL.saturating_next(), Revision(1));
    }

    #[test]
    fn distance_from_and_is_after_are_symmetric() {
        for (higher, lower) in [
            (0_u64, 0_u64),
            (1, 0),
            (9, 4),
            (u64::MAX, 0),
            (u64::MAX, u64::MAX - 1),
        ] {
            let (hi, lo) = (Revision(higher), Revision(lower));
            assert_eq!(
                hi.distance_from(lo),
                Some(higher - lower),
                "{hi:?} from {lo:?}"
            );
            assert_eq!(
                lo.distance_from(hi),
                if higher == lower { Some(0) } else { None }
            );
            assert_eq!(hi.is_after(lo), higher > lower);
            assert_eq!(lo.is_after(hi), lower > higher);
            assert!(!hi.is_after(hi), "a revision is never after itself");
            assert_eq!(hi.distance_from(hi), Some(0));
        }
    }

    #[test]
    fn empty_and_adjacent_range_algebra() {
        let point = SourceRange::point(4);
        let a = SourceRange::try_new(2, 6).expect("valid");
        // Empty ranges: no bytes, contain only their own offset, overlap nothing.
        assert_eq!(point.len(), 0);
        assert!(point.is_empty());
        assert!(point.contains(4));
        assert!(!point.contains(3) && !point.contains(5));
        assert!(!point.overlaps(a) && !a.overlaps(point));
        assert!(!point.overlaps(point));
        assert_eq!(point.intersection(a), None);
        assert_eq!(a.intersection(point), None);
        assert_eq!(point.intersection(point), None);
        assert!(
            a.contains_range(point),
            "empty range inside a range is contained"
        );
        assert!(!point.contains_range(a));

        // Adjacent (touching) ranges share no byte but are ordered.
        let left = SourceRange::try_new(0, 3).expect("valid");
        let right = SourceRange::try_new(3, 7).expect("valid");
        assert!(!left.overlaps(right) && !right.overlaps(left));
        assert_eq!(left.intersection(right), None);
        assert!(left.is_before(right));
        assert!(!right.is_before(left));
        assert!(
            !left.is_before(left),
            "a non-empty range is not before itself"
        );
        assert!(
            SourceRange::point(3).is_before(SourceRange::point(3)),
            "empty range is before itself"
        );
        assert!(SourceRange::point(3).is_before(SourceRange::try_new(3, 5).expect("valid")));

        // Disjoint ranges far apart.
        let far = SourceRange::try_new(20, 25).expect("valid");
        assert_eq!(a.intersection(far), None);
        assert!(!a.overlaps(far) && a.is_before(far));
    }

    #[test]
    fn union_of_disjoint_nested_and_empty() {
        let a = SourceRange::try_new(2, 6).expect("valid");
        let disjoint = SourceRange::try_new(10, 12).expect("valid");
        let expected = SourceRange::try_new(2, 12).expect("valid");
        assert_eq!(a.union(disjoint), expected);
        assert_eq!(disjoint.union(a), expected, "union is commutative");
        // Nested union is the outer range; empty union extends to the point.
        let outer = SourceRange::try_new(0, 20).expect("valid");
        assert_eq!(a.union(outer), outer);
        assert_eq!(outer.union(a), outer);
        assert_eq!(
            a.union(SourceRange::point(9)),
            SourceRange::try_new(2, 9).expect("valid")
        );
        assert_eq!(a.union(SourceRange::point(2)), a);
        assert_eq!(
            SourceRange::point(3).union(SourceRange::point(3)),
            SourceRange::point(3)
        );
    }

    #[test]
    fn clamped_to_len_edges() {
        // Past-the-end start and end both clamp to a point at len.
        assert_eq!(
            SourceRange::try_new(50, 60)
                .expect("valid")
                .clamped_to_len(10),
            SourceRange::point(10)
        );
        // Clamping to an empty buffer collapses everything to origin.
        assert_eq!(
            SourceRange::try_new(3, 7).expect("valid").clamped_to_len(0),
            SourceRange::point(0)
        );
        // In-range ranges are unchanged; end exactly at len is unchanged.
        let r = SourceRange::try_new(2, 10).expect("valid");
        assert_eq!(r.clamped_to_len(10), r);
        assert_eq!(r.clamped_to_len(100), r);
        // Directly constructed inverted range: start is clamped first, so
        // the result is an empty range at the clamped start, never inverted.
        let inverted = SourceRange { start: 8, end: 3 };
        let clamped = inverted.clamped_to_len(10);
        assert_eq!(clamped, SourceRange::point(8));
        assert!(clamped.start <= clamped.end && clamped.end <= 10);
        let inverted_past = SourceRange { start: 99, end: 3 };
        assert_eq!(inverted_past.clamped_to_len(10), SourceRange::point(10));
    }

    #[test]
    fn contains_range_edges() {
        let a = SourceRange::try_new(2, 6).expect("valid");
        assert!(a.contains_range(a), "a range contains itself");
        assert!(a.contains_range(SourceRange::point(2)));
        assert!(
            a.contains_range(SourceRange::point(6)),
            "cursor at end counts as inside"
        );
        assert!(!a.contains_range(SourceRange::point(7)));
        assert!(!a.contains_range(SourceRange::try_new(2, 7).expect("valid")));
        assert!(!a.contains_range(SourceRange::try_new(1, 6).expect("valid")));
        assert_eq!(SourceRange::try_new(4, 4).expect("valid").len(), 0);
        assert!(SourceRange::try_new(4, 4).expect("valid").is_empty());
    }

    #[test]
    fn coordinate_newtype_from_round_trips() {
        for value in [0_usize, 1, 12, 4096, usize::MAX] {
            assert_eq!(usize::from(ByteOffset::from(value)), value);
            assert_eq!(ByteOffset::from(value).get(), value);
            assert_eq!(usize::from(GraphemeIndex::from(value)), value);
            assert_eq!(GraphemeIndex::from(value).get(), value);
            assert_eq!(usize::from(CellColumn::from(value)), value);
            assert_eq!(CellColumn::from(value).get(), value);
        }
        assert_eq!(GraphemeIndex::ZERO.get(), 0);
        assert_eq!(CellColumn::ZERO.get(), 0);
        assert_eq!(ByteOffset(3).get(), usize::from(ByteOffset(3)));
    }
}
