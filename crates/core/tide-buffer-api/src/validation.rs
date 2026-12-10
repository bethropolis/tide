//! Range/point validation against a buffer snapshot.

use tide_types::{ByteOffset, SourceRange};

use crate::error::BufferError;

/// Validates `range` against a buffer snapshot of `len` bytes whose char
/// boundaries are given by `is_boundary` (usually `str::is_char_boundary`).
///
/// `len` is a byte *length*; `is_boundary` is probed with raw byte offsets
/// by adapters with a cheaper boundary test (e.g. `crop`'s rope).
pub fn validate_range(
    len: usize,
    is_boundary: impl Fn(usize) -> bool,
    range: SourceRange,
) -> Result<(), BufferError> {
    if range.start > range.end {
        return Err(BufferError::InvalidRange {
            start: range.start,
            end: range.end,
        });
    }
    for index in [range.start, range.end] {
        if index.get() > len {
            return Err(BufferError::OutOfBounds { index, len });
        }
        if !is_boundary(index.get()) {
            return Err(BufferError::NotCharBoundary { index });
        }
    }
    Ok(())
}

/// Validates a single insertion point `at` against a buffer snapshot:
/// the point form of [`validate_range`].
pub fn validate_point(
    len: usize,
    is_boundary: impl Fn(usize) -> bool,
    at: ByteOffset,
) -> Result<(), BufferError> {
    validate_range(len, is_boundary, SourceRange::point(at))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validate_range_checks() {
        let s = "é!"; // é = bytes 0..2, ! = byte 2..3
        let ok = |r: SourceRange| validate_range(s.len(), |i| s.is_char_boundary(i), r);
        assert!(
            ok(SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(2)
            })
            .is_ok()
        );
        assert!(matches!(
            ok(SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(1)
            }),
            Err(BufferError::NotCharBoundary {
                index: ByteOffset(1)
            })
        ));
        assert!(matches!(
            ok(SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(9)
            }),
            Err(BufferError::OutOfBounds {
                index: ByteOffset(9),
                len: 3
            })
        ));
        assert!(matches!(
            ok(SourceRange {
                start: ByteOffset(3),
                end: ByteOffset(1)
            }),
            Err(BufferError::InvalidRange { .. })
        ));
    }
    #[test]
    fn validate_point_checks() {
        let s = "é!";
        let ok = |at: ByteOffset| validate_point(s.len(), |i| s.is_char_boundary(i), at);
        assert!(ok(ByteOffset(0)).is_ok());
        assert!(ok(ByteOffset(3)).is_ok(), "EOF is a valid insertion point");
        assert!(matches!(
            ok(ByteOffset(1)),
            Err(BufferError::NotCharBoundary {
                index: ByteOffset(1)
            })
        ));
        assert!(matches!(
            ok(ByteOffset(9)),
            Err(BufferError::OutOfBounds {
                index: ByteOffset(9),
                len: 3
            })
        ));
    }
    #[test]
    fn validate_range_start_boundary_and_precedence() {
        let s = "é!"; // é = bytes 0..2, ! = byte 2..3
        let ok = |r: SourceRange| validate_range(s.len(), |i| s.is_char_boundary(i), r);
        // A non-boundary start is reported even when the end is fine.
        assert!(matches!(
            ok(SourceRange {
                start: ByteOffset(1),
                end: ByteOffset(2)
            }),
            Err(BufferError::NotCharBoundary {
                index: ByteOffset(1)
            })
        ));
        // Start is bounds-checked before the end.
        assert!(matches!(
            ok(SourceRange {
                start: ByteOffset(9),
                end: ByteOffset(10)
            }),
            Err(BufferError::OutOfBounds {
                index: ByteOffset(9),
                len: 3
            })
        ));
        // Inverted ranges are reported before any bounds/boundary checks,
        // even when both offsets would also be out of bounds.
        assert!(matches!(
            ok(SourceRange {
                start: ByteOffset(99),
                end: ByteOffset(1)
            }),
            Err(BufferError::InvalidRange {
                start: ByteOffset(99),
                end: ByteOffset(1)
            })
        ));
        // Empty ranges at both buffer ends are valid when on boundaries.
        assert!(ok(SourceRange::point(ByteOffset(0))).is_ok());
        assert!(ok(SourceRange::point(ByteOffset(3))).is_ok());
        assert!(
            ok(SourceRange {
                start: ByteOffset(2),
                end: ByteOffset(3)
            })
            .is_ok()
        );
        // Error values carry the exact offending index/len for diagnostics.
        assert_eq!(
            ok(SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(4)
            }),
            Err(BufferError::OutOfBounds {
                index: ByteOffset(4),
                len: 3
            })
        );
    }
}
