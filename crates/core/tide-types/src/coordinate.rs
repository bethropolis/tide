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

            /// Creates this coordinate from a raw `usize` value in the
            /// same coordinate system (e.g. a length or index computed
            /// from `str` APIs such as `len()`).
            #[must_use]
            pub const fn from_usize(value: usize) -> Self {
                Self(value)
            }

            /// This coordinate advanced by `n`, saturating at `usize::MAX`.
            #[must_use]
            pub fn saturating_add(self, n: usize) -> Self {
                Self(self.0.saturating_add(n))
            }

            /// This coordinate moved back by `n`, saturating at zero.
            #[must_use]
            pub fn saturating_sub(self, n: usize) -> Self {
                Self(self.0.saturating_sub(n))
            }

            /// Distance from `other` to `self` within this coordinate
            /// system (`other` first); `0` if `other` is ahead of `self`.
            #[must_use]
            pub fn distance_from(self, other: Self) -> usize {
                self.0.saturating_sub(other.0)
            }
        }

        impl std::ops::Add<usize> for $name {
            type Output = Self;

            /// Panics on overflow in debug builds, like `usize` addition.
            fn add(self, rhs: usize) -> Self {
                Self(self.0 + rhs)
            }
        }

        impl std::ops::AddAssign<usize> for $name {
            fn add_assign(&mut self, rhs: usize) {
                self.0 += rhs;
            }
        }

        impl std::ops::Sub<usize> for $name {
            type Output = Self;

            /// Panics on underflow in debug builds, like `usize` subtraction.
            fn sub(self, rhs: usize) -> Self {
                Self(self.0 - rhs)
            }
        }

        impl std::ops::SubAssign<usize> for $name {
            fn sub_assign(&mut self, rhs: usize) {
                self.0 -= rhs;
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
    /// This offset clamped to a buffer of `len` bytes (a byte *length*).
    #[must_use]
    pub fn clamped_to_len(self, len: usize) -> Self {
        Self(self.0.min(len))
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
    #[test]
    fn coordinate_ergonomics_from_usize_arithmetic_and_clamp() {
        assert_eq!(ByteOffset::from_usize(7), ByteOffset(7));
        assert_eq!(GraphemeIndex::from_usize(3), GraphemeIndex(3));
        assert_eq!(CellColumn::from_usize(5), CellColumn(5));
        // Plain `+`/`-` with a count in the same unit (downstream cursor
        // arithmetic such as `offset + text.len()`).
        assert_eq!(ByteOffset(4) + 3, ByteOffset(7));
        assert_eq!(ByteOffset(4) - 3, ByteOffset(1));
        assert_eq!(GraphemeIndex(4) + 1, GraphemeIndex(5));
        assert_eq!(CellColumn(9) - 4, CellColumn(5));
        let mut cursor = ByteOffset(2);
        cursor += "ab".len();
        assert_eq!(cursor, ByteOffset(4));
        cursor -= 1;
        assert_eq!(cursor, ByteOffset(3));
        // Saturating forms and distance are available on every coordinate.
        assert_eq!(
            ByteOffset(usize::MAX).saturating_add(1),
            ByteOffset(usize::MAX)
        );
        assert_eq!(GraphemeIndex(0).saturating_sub(1), GraphemeIndex::ZERO);
        assert_eq!(CellColumn(2).saturating_add(3), CellColumn(5));
        assert_eq!(ByteOffset(10).distance_from(ByteOffset(4)), 6);
        assert_eq!(ByteOffset(4).distance_from(ByteOffset(10)), 0);
        assert_eq!(GraphemeIndex(5).distance_from(GraphemeIndex(5)), 0);
        // Clamping a byte offset to a buffer length (restore-time clamp).
        assert_eq!(ByteOffset(42).clamped_to_len(10), ByteOffset(10));
        assert_eq!(ByteOffset(3).clamped_to_len(10), ByteOffset(3));
        assert_eq!(ByteOffset(3).clamped_to_len(0), ByteOffset::ZERO);
    }
}
