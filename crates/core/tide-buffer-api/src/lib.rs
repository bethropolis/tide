//! Provider-independent text-buffer contract.
//!
//! The buffer is the canonical source of document contents. Implementations
//! (initially `crop` behind `tide-buffer-crop`) must not leak provider types
//! through this API: all positions are [`SourceRange`] byte offsets and all
//! edits report a [`tide_types::Revision`] plus the text they displaced, so
//! history and derived-data invalidation never need provider knowledge.

pub use tide_types::{Revision, SourceRange};

/// Errors returned by buffer operations.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BufferError {
    /// A byte offset past the end of the buffer.
    #[error("byte offset {index} out of bounds (buffer length {len})")]
    OutOfBounds {
        /// The offending byte offset.
        index: usize,
        /// Buffer length in bytes at the time of the call.
        len: usize,
    },
    /// A byte offset that falls inside a UTF-8 character.
    #[error("byte offset {index} is not a char boundary")]
    NotCharBoundary {
        /// The offending byte offset.
        index: usize,
    },
    /// A range whose start is after its end.
    #[error("invalid range {start}..{end}")]
    InvalidRange {
        /// Range start.
        start: usize,
        /// Range end.
        end: usize,
    },
}

/// The outcome of a successful buffer edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditOutcome {
    /// Buffer revision after the edit.
    pub revision: Revision,
    /// The range that was replaced.
    pub range: SourceRange,
    /// Text that occupied `range` before the edit (for undo/redo).
    pub deleted: String,
    /// Number of bytes inserted in place of `range`.
    pub inserted_len: usize,
}

impl EditOutcome {
    /// The range the inserted text now occupies (post-edit coordinates):
    /// `[range.start, range.start + inserted_len)`.
    ///
    /// This is the range an undo must replace with [`Self::deleted`].
    #[must_use]
    pub fn inserted_range(&self) -> SourceRange {
        SourceRange {
            start: self.range.start,
            end: self.range.start + self.inserted_len,
        }
    }

    /// Whether the edit changed nothing (no bytes removed or inserted).
    #[must_use]
    pub fn is_noop(&self) -> bool {
        self.deleted.is_empty() && self.inserted_len == 0
    }

    /// Net change in buffer length caused by the edit, in bytes
    /// (negative when more was deleted than inserted).
    #[must_use]
    pub fn len_delta(&self) -> isize {
        isize::try_from(self.inserted_len).unwrap_or(isize::MAX)
            - isize::try_from(self.deleted.len()).unwrap_or(isize::MAX)
    }
}

/// Validates `range` against a buffer snapshot of `len` bytes whose char
/// boundaries are given by `is_boundary` (usually `str::is_char_boundary`).
///
/// Adapters with a cheaper boundary test (e.g. `crop`'s rope) can validate
/// inline; this helper covers the common snapshot-based case.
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
        if index > len {
            return Err(BufferError::OutOfBounds { index, len });
        }
        if !is_boundary(index) {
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
    at: usize,
) -> Result<(), BufferError> {
    validate_range(len, is_boundary, SourceRange::point(at))
}

/// The Tide-owned text buffer contract.
pub trait TextBuffer: Send {
    /// Current buffer revision; increments on every successful edit.
    fn revision(&self) -> Revision;

    /// Buffer length in bytes.
    fn byte_len(&self) -> usize;

    /// A snapshot of the full buffer contents.
    fn text(&self) -> String;

    /// Reads the text in `range`.
    fn slice(&self, range: SourceRange) -> Result<String, BufferError>;

    /// Inserts `text` at byte offset `at`.
    fn insert(&mut self, at: usize, text: &str) -> Result<EditOutcome, BufferError>;

    /// Deletes the text in `range`.
    fn delete(&mut self, range: SourceRange) -> Result<EditOutcome, BufferError>;

    /// Replaces the text in `range` with `text` as a single edit.
    fn replace(&mut self, range: SourceRange, text: &str) -> Result<EditOutcome, BufferError>;

    /// Whether the buffer holds no bytes.
    #[must_use]
    fn is_empty(&self) -> bool {
        self.byte_len() == 0
    }

    /// The range covering the whole buffer, `[0, byte_len)`.
    #[must_use]
    fn full_range(&self) -> SourceRange {
        SourceRange {
            start: 0,
            end: self.byte_len(),
        }
    }

    /// Reads the whole buffer through [`slice`](Self::slice) over
    /// [`full_range`](Self::full_range); equivalent to
    /// [`text`](Self::text) but exercises range validation.
    fn text_via_slice(&self) -> Result<String, BufferError> {
        self.slice(self.full_range())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_range_checks() {
        let s = "é!"; // é = bytes 0..2, ! = byte 2..3
        let ok = |r: SourceRange| validate_range(s.len(), |i| s.is_char_boundary(i), r);
        assert!(ok(SourceRange { start: 0, end: 2 }).is_ok());
        assert!(matches!(
            ok(SourceRange { start: 0, end: 1 }),
            Err(BufferError::NotCharBoundary { index: 1 })
        ));
        assert!(matches!(
            ok(SourceRange { start: 0, end: 9 }),
            Err(BufferError::OutOfBounds { index: 9, len: 3 })
        ));
        assert!(matches!(
            ok(SourceRange { start: 3, end: 1 }),
            Err(BufferError::InvalidRange { .. })
        ));
    }

    #[test]
    fn validate_point_checks() {
        let s = "é!";
        let ok = |at: usize| validate_point(s.len(), |i| s.is_char_boundary(i), at);
        assert!(ok(0).is_ok());
        assert!(ok(3).is_ok(), "EOF is a valid insertion point");
        assert!(matches!(
            ok(1),
            Err(BufferError::NotCharBoundary { index: 1 })
        ));
        assert!(matches!(
            ok(9),
            Err(BufferError::OutOfBounds { index: 9, len: 3 })
        ));
    }

    #[test]
    fn edit_outcome_helpers() {
        let grown = EditOutcome {
            revision: Revision(1),
            range: SourceRange { start: 2, end: 5 },
            deleted: "abc".to_owned(),
            inserted_len: 4,
        };
        assert_eq!(grown.inserted_range(), SourceRange { start: 2, end: 6 });
        assert!(!grown.is_noop());
        assert_eq!(grown.len_delta(), 1);

        let shrunk = EditOutcome {
            revision: Revision(2),
            range: SourceRange { start: 0, end: 3 },
            deleted: "xyz".to_owned(),
            inserted_len: 1,
        };
        assert_eq!(shrunk.len_delta(), -2);

        let noop = EditOutcome {
            revision: Revision(3),
            range: SourceRange::point(0),
            deleted: String::new(),
            inserted_len: 0,
        };
        assert!(noop.is_noop());
        assert_eq!(noop.inserted_range(), SourceRange::point(0));
    }

    #[test]
    fn validate_range_start_boundary_and_precedence() {
        let s = "é!"; // é = bytes 0..2, ! = byte 2..3
        let ok = |r: SourceRange| validate_range(s.len(), |i| s.is_char_boundary(i), r);
        // A non-boundary start is reported even when the end is fine.
        assert!(matches!(
            ok(SourceRange { start: 1, end: 2 }),
            Err(BufferError::NotCharBoundary { index: 1 })
        ));
        // Start is bounds-checked before the end.
        assert!(matches!(
            ok(SourceRange { start: 9, end: 10 }),
            Err(BufferError::OutOfBounds { index: 9, len: 3 })
        ));
        // Inverted ranges are reported before any bounds/boundary checks,
        // even when both offsets would also be out of bounds.
        assert!(matches!(
            ok(SourceRange { start: 99, end: 1 }),
            Err(BufferError::InvalidRange { start: 99, end: 1 })
        ));
        // Empty ranges at both buffer ends are valid when on boundaries.
        assert!(ok(SourceRange::point(0)).is_ok());
        assert!(ok(SourceRange::point(3)).is_ok());
        assert!(ok(SourceRange { start: 2, end: 3 }).is_ok());
        // Error values carry the exact offending index/len for diagnostics.
        assert_eq!(
            ok(SourceRange { start: 0, end: 4 }),
            Err(BufferError::OutOfBounds { index: 4, len: 3 })
        );
    }

    #[test]
    fn edit_outcome_delete_only_and_zero_delta() {
        // A pure deletion inserts nothing, so its inserted range (what an
        // undo must replace) is the empty point at the deletion start.
        let deleted_only = EditOutcome {
            revision: Revision(4),
            range: SourceRange { start: 3, end: 8 },
            deleted: "hello".to_owned(),
            inserted_len: 0,
        };
        assert!(!deleted_only.is_noop());
        assert_eq!(deleted_only.inserted_range(), SourceRange::point(3));
        assert_eq!(deleted_only.len_delta(), -5);

        // Equal-length replacement has zero delta but is not a noop.
        let swapped = EditOutcome {
            revision: Revision(5),
            range: SourceRange { start: 0, end: 2 },
            deleted: "ab".to_owned(),
            inserted_len: 2,
        };
        assert_eq!(swapped.len_delta(), 0);
        assert!(!swapped.is_noop());
        assert_eq!(swapped.inserted_range(), SourceRange { start: 0, end: 2 });

        // Inserted text that is empty while deleted text is not is a
        // deletion; both empty is the only noop shape.
        let replaced_with_empty = EditOutcome {
            deleted: "x".to_owned(),
            ..EditOutcome {
                revision: Revision(6),
                range: SourceRange::point(0),
                deleted: String::new(),
                inserted_len: 0,
            }
        };
        assert!(!replaced_with_empty.is_noop());
        assert_eq!(replaced_with_empty.len_delta(), -1);
    }
}
