//! Half-open ranges of UTF-8 byte offsets, `[start, end)`.
//!
//! Ranges are always interpreted against the [`Revision`](super::Revision)
//! that produced them. Both ends are [`ByteOffset`]s so a grapheme index
//! or cell column cannot be spliced into a source range by accident.

use std::ops::Range;

use serde::{Deserialize, Serialize};

use super::coordinate::ByteOffset;

/// A half-open range of UTF-8 byte offsets into a buffer: `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct SourceRange {
    /// Inclusive start byte offset.
    pub start: ByteOffset,
    /// Exclusive end byte offset.
    pub end: ByteOffset,
}

impl SourceRange {
    /// Creates an empty range at `offset`.
    #[must_use]
    pub fn point(offset: ByteOffset) -> Self {
        Self {
            start: offset,
            end: offset,
        }
    }

    /// Creates an empty range at a raw byte offset.
    #[must_use]
    pub fn point_usize(offset: usize) -> Self {
        Self::point(ByteOffset(offset))
    }

    /// Creates a range from raw byte positions, or returns `None` if
    /// `start > end`.
    #[must_use]
    pub fn try_new_usize(start: usize, end: usize) -> Option<Self> {
        Self::try_new(ByteOffset(start), ByteOffset(end))
    }

    /// Creates a range from a std `Range<usize>` of raw byte offsets
    /// (e.g. a parser's span), saturating an inverted range to empty
    /// at its start — see [`from_usize_pair`](Self::from_usize_pair).
    #[must_use]
    pub fn from_std_range(range: Range<usize>) -> Self {
        Self::from_usize_pair(range.start, range.end)
    }

    /// Creates a range, or returns `None` if `start > end`.
    #[must_use]
    pub fn try_new(start: ByteOffset, end: ByteOffset) -> Option<Self> {
        if start > end {
            None
        } else {
            Some(Self { start, end })
        }
    }

    /// Creates a range from raw byte positions, saturating an inverted
    /// range to an empty range at `start`. Prefer [`try_new`](Self::try_new)
    /// at API boundaries; this is for adapter-internal arithmetic.
    #[must_use]
    pub fn from_usize_pair(start: usize, end: usize) -> Self {
        Self {
            start: ByteOffset(start),
            end: ByteOffset(end.max(start)),
        }
    }

    /// The range as a std `Range<usize>` of raw byte offsets (for slicing).
    #[must_use]
    pub fn to_std_range(&self) -> Range<usize> {
        self.start.get()..self.end.get()
    }

    /// Length of the range in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.end.get() - self.start.get()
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
    pub fn contains(&self, byte: ByteOffset) -> bool {
        byte >= self.start && byte <= self.end
    }

    /// Whether this range covers bytes that also lie in `other`
    /// (half-open semantics; an empty range overlaps nothing).
    #[must_use]
    pub fn overlaps(&self, other: Self) -> bool {
        !self.is_empty() && !other.is_empty() && self.start < other.end && other.start < self.end
    }

    /// Whether this range lies entirely before `other` (no shared bytes).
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

    /// This range clamped to a buffer of `len` bytes (a byte *length*).
    ///
    /// An inverted range clamps to an empty range at the clamped start,
    /// so the result always satisfies `start <= end <= len`.
    #[must_use]
    pub fn clamped_to_len(&self, len: usize) -> Self {
        let start = ByteOffset(self.start.get().min(len));
        let end = ByteOffset(self.end.get().min(len)).max(start);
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

impl From<ByteOffset> for SourceRange {
    /// An empty range at `offset` (see [`SourceRange::point`]).
    fn from(offset: ByteOffset) -> Self {
        Self::point(offset)
    }
}

impl From<Range<usize>> for SourceRange {
    /// See [`SourceRange::from_std_range`].
    fn from(range: Range<usize>) -> Self {
        Self::from_std_range(range)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_basics() {
        let r = SourceRange::try_new(ByteOffset(3), ByteOffset(7)).expect("valid range");
        assert_eq!(r.len(), 4);
        assert!(!r.is_empty());
        assert!(r.contains(ByteOffset(3)));
        assert!(
            r.contains(ByteOffset(7)),
            "end is inclusive for cursor containment"
        );
        assert!(!r.contains(ByteOffset(8)));
        assert!(SourceRange::try_new(ByteOffset(7), ByteOffset(3)).is_none());
        assert!(SourceRange::point(ByteOffset(5)).is_empty());
    }
    #[test]
    fn range_algebra() {
        let a = SourceRange::try_new(ByteOffset(2), ByteOffset(6)).expect("valid");
        let b = SourceRange::try_new(ByteOffset(5), ByteOffset(9)).expect("valid");
        let c = SourceRange::try_new(ByteOffset(6), ByteOffset(9)).expect("valid");
        assert!(a.overlaps(b));
        assert!(!a.overlaps(c), "touching ranges share no byte");
        assert!(
            !a.overlaps(SourceRange::point(ByteOffset(4))),
            "empty ranges overlap nothing"
        );
        assert!(a.is_before(c));
        assert!(!b.is_before(a));
        assert!(
            SourceRange::try_new(ByteOffset(0), ByteOffset(10))
                .expect("valid")
                .contains_range(a)
        );
        assert_eq!(
            a.intersection(b),
            SourceRange::try_new(ByteOffset(5), ByteOffset(6))
        );
        assert_eq!(a.intersection(c), None);
        assert_eq!(
            a.union(b),
            SourceRange::try_new(ByteOffset(2), ByteOffset(9)).expect("valid")
        );
        assert_eq!(
            SourceRange::try_new(ByteOffset(8), ByteOffset(99))
                .expect("valid")
                .clamped_to_len(10),
            SourceRange::try_new(ByteOffset(8), ByteOffset(10)).expect("valid")
        );
        assert_eq!(
            SourceRange::try_new(ByteOffset(99), ByteOffset(100))
                .expect("valid")
                .clamped_to_len(10),
            SourceRange::point(ByteOffset(10))
        );
    }
    #[test]
    fn empty_and_adjacent_range_algebra() {
        let point = SourceRange::point(ByteOffset(4));
        let a = SourceRange::try_new(ByteOffset(2), ByteOffset(6)).expect("valid");
        // Empty ranges: no bytes, contain only their own offset, overlap nothing.
        assert_eq!(point.len(), 0);
        assert!(point.is_empty());
        assert!(point.contains(ByteOffset(4)));
        assert!(!point.contains(ByteOffset(3)) && !point.contains(ByteOffset(5)));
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
        let left = SourceRange::try_new(ByteOffset(0), ByteOffset(3)).expect("valid");
        let right = SourceRange::try_new(ByteOffset(3), ByteOffset(7)).expect("valid");
        assert!(!left.overlaps(right) && !right.overlaps(left));
        assert_eq!(left.intersection(right), None);
        assert!(left.is_before(right));
        assert!(!right.is_before(left));
        assert!(
            !left.is_before(left),
            "a non-empty range is not before itself"
        );
        assert!(
            SourceRange::point(ByteOffset(3)).is_before(SourceRange::point(ByteOffset(3))),
            "empty range is before itself"
        );
        assert!(
            SourceRange::point(ByteOffset(3))
                .is_before(SourceRange::try_new(ByteOffset(3), ByteOffset(5)).expect("valid"))
        );

        // Disjoint ranges far apart.
        let far = SourceRange::try_new(ByteOffset(20), ByteOffset(25)).expect("valid");
        assert_eq!(a.intersection(far), None);
        assert!(!a.overlaps(far) && a.is_before(far));
    }
    #[test]
    fn union_of_disjoint_nested_and_empty() {
        let a = SourceRange::try_new(ByteOffset(2), ByteOffset(6)).expect("valid");
        let disjoint = SourceRange::try_new(ByteOffset(10), ByteOffset(12)).expect("valid");
        let expected = SourceRange::try_new(ByteOffset(2), ByteOffset(12)).expect("valid");
        assert_eq!(a.union(disjoint), expected);
        assert_eq!(disjoint.union(a), expected, "union is commutative");
        // Nested union is the outer range; empty union extends to the point.
        let outer = SourceRange::try_new(ByteOffset(0), ByteOffset(20)).expect("valid");
        assert_eq!(a.union(outer), outer);
        assert_eq!(outer.union(a), outer);
        assert_eq!(
            a.union(SourceRange::point(ByteOffset(9))),
            SourceRange::try_new(ByteOffset(2), ByteOffset(9)).expect("valid")
        );
        assert_eq!(a.union(SourceRange::point(ByteOffset(2))), a);
        assert_eq!(
            SourceRange::point(ByteOffset(3)).union(SourceRange::point(ByteOffset(3))),
            SourceRange::point(ByteOffset(3))
        );
    }
    #[test]
    fn clamped_to_len_edges() {
        // Past-the-end start and end both clamp to a point at len.
        assert_eq!(
            SourceRange::try_new(ByteOffset(50), ByteOffset(60))
                .expect("valid")
                .clamped_to_len(10),
            SourceRange::point(ByteOffset(10))
        );
        // Clamping to an empty buffer collapses everything to origin.
        assert_eq!(
            SourceRange::try_new(ByteOffset(3), ByteOffset(7))
                .expect("valid")
                .clamped_to_len(0),
            SourceRange::point(ByteOffset(0))
        );
        // In-range ranges are unchanged; end exactly at len is unchanged.
        let r = SourceRange::try_new(ByteOffset(2), ByteOffset(10)).expect("valid");
        assert_eq!(r.clamped_to_len(10), r);
        assert_eq!(r.clamped_to_len(100), r);
        // Directly constructed inverted range: start is clamped first, so
        // the result is an empty range at the clamped start, never inverted.
        let inverted = SourceRange {
            start: ByteOffset(8),
            end: ByteOffset(3),
        };
        let clamped = inverted.clamped_to_len(10);
        assert_eq!(clamped, SourceRange::point(ByteOffset(8)));
        assert!(clamped.start <= clamped.end && clamped.end <= ByteOffset(10));
        let inverted_past = SourceRange {
            start: ByteOffset(99),
            end: ByteOffset(3),
        };
        assert_eq!(
            inverted_past.clamped_to_len(10),
            SourceRange::point(ByteOffset(10))
        );
    }
    #[test]
    fn usize_and_std_range_constructors() {
        assert_eq!(
            SourceRange::point_usize(4),
            SourceRange::point(ByteOffset(4))
        );
        assert_eq!(
            SourceRange::try_new_usize(2, 6),
            SourceRange::try_new(ByteOffset(2), ByteOffset(6))
        );
        assert_eq!(SourceRange::try_new_usize(6, 2), None);
        assert_eq!(
            SourceRange::from_std_range(2..6),
            SourceRange::try_new(ByteOffset(2), ByteOffset(6)).expect("valid")
        );
        assert_eq!(SourceRange::from(2..6), SourceRange::from_std_range(2..6));
        // Inverted std ranges saturate to empty at the start, never panic.
        assert_eq!(
            SourceRange::from_std_range(std::ops::Range { start: 6, end: 2 }),
            SourceRange::point_usize(6)
        );
        assert_eq!(
            SourceRange::from(ByteOffset(3)),
            SourceRange::point_usize(3)
        );
        // Round-trip through to_std_range for slicing.
        let r = SourceRange::point_usize(1).union(SourceRange::from_std_range(1..4));
        assert_eq!(&"abcd"[r.to_std_range()], "bcd");
    }
    #[test]
    fn contains_range_edges() {
        let a = SourceRange::try_new(ByteOffset(2), ByteOffset(6)).expect("valid");
        assert!(a.contains_range(a), "a range contains itself");
        assert!(a.contains_range(SourceRange::point(ByteOffset(2))));
        assert!(
            a.contains_range(SourceRange::point(ByteOffset(6))),
            "cursor at end counts as inside"
        );
        assert!(!a.contains_range(SourceRange::point(ByteOffset(7))));
        assert!(
            !a.contains_range(SourceRange::try_new(ByteOffset(2), ByteOffset(7)).expect("valid"))
        );
        assert!(
            !a.contains_range(SourceRange::try_new(ByteOffset(1), ByteOffset(6)).expect("valid"))
        );
        assert_eq!(
            SourceRange::try_new(ByteOffset(4), ByteOffset(4))
                .expect("valid")
                .len(),
            0
        );
        assert!(
            SourceRange::try_new(ByteOffset(4), ByteOffset(4))
                .expect("valid")
                .is_empty()
        );
    }
}
