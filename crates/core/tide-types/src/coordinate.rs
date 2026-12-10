//! Coordinate newtypes: byte offsets, grapheme indexes, terminal cells.
//!
//! The three coordinate systems (UTF-8 bytes, grapheme clusters, terminal
//! cells) are distinct types so they cannot be conflated at compile time.
//! Convert explicitly via the owning crate's helpers (`tide-text`), never
//! by reinterpreting the raw value. Display *widths* and byte *lengths*
//! remain plain `usize` measures; only positions use these types.

use serde::{Deserialize, Serialize};

macro_rules! coordinate {
    ($name:ident, $doc:literal, $zero_doc:literal, $get_doc:literal) => {
        #[doc = $doc]
        #[derive(
            Debug,
            Clone,
            Copy,
            PartialEq,
            Eq,
            PartialOrd,
            Ord,
            Hash,
            Default,
            Serialize,
            Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub usize);

        impl $name {
            #[doc = $zero_doc]
            pub const ZERO: Self = Self(0);

            #[doc = $get_doc]
            #[must_use]
            pub fn get(self) -> usize {
                self.0
            }
        }

        impl From<usize> for $name {
            fn from(value: usize) -> Self {
                Self(value)
            }
        }

        impl From<$name> for usize {
            fn from(value: $name) -> usize {
                value.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

coordinate!(
    ByteOffset,
    "A UTF-8 byte offset into a buffer.",
    "The offset at the start of a buffer.",
    "The raw byte offset."
);
coordinate!(
    GraphemeIndex,
    "A grapheme-cluster index: a logical cursor position. A grapheme may span several bytes and zero, one, or two terminal cells; this index says nothing about either.",
    "The index of the first grapheme.",
    "The raw grapheme index."
);
coordinate!(
    CellColumn,
    "A terminal-cell column: a screen position. Rendering only; never a source or cursor coordinate.",
    "The leftmost terminal cell.",
    "The raw cell column."
);

impl ByteOffset {
    /// This offset advanced by `len` bytes, saturating at `usize::MAX`.
    #[must_use]
    pub fn saturating_add(self, len: usize) -> Self {
        Self(self.0.saturating_add(len))
    }

    /// This offset moved back by `len` bytes, saturating at zero.
    #[must_use]
    pub fn saturating_sub(self, len: usize) -> Self {
        Self(self.0.saturating_sub(len))
    }

    /// Number of bytes from `self` to `other` (`other` first); `0` if `other` is before `self`.
    #[must_use]
    pub fn distance_from(self, other: Self) -> usize {
        self.0.saturating_sub(other.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
