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
}
