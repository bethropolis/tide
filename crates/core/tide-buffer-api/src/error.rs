//! Errors returned by buffer operations.

use tide_types::ByteOffset;

/// Errors returned by buffer operations.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BufferError {
    /// A byte offset past the end of the buffer.
    #[error("byte offset {index} out of bounds (buffer length {len})")]
    OutOfBounds {
        /// The offending byte offset.
        index: ByteOffset,
        /// Buffer length in bytes at the time of the call (a byte length, not an offset).
        len: usize,
    },
    /// A byte offset that falls inside a UTF-8 character.
    #[error("byte offset {index} is not a char boundary")]
    NotCharBoundary {
        /// The offending byte offset.
        index: ByteOffset,
    },
    /// A range whose start is after its end.
    #[error("invalid range {start}..{end}")]
    InvalidRange {
        /// Range start.
        start: ByteOffset,
        /// Range end.
        end: ByteOffset,
    },
}
