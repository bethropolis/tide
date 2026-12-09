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
    #[must_use]
    pub fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

/// Identifier for an in-flight request (search, parse, layout, ...).
///
/// Responses carry the request id (and, for document-derived work, the
/// source revision) so results can be matched to the work that produced them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct RequestId(pub u64);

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
}
