//! The Tide-owned text buffer contract.

use tide_types::{ByteOffset, Revision, SourceRange};

use crate::error::BufferError;
use crate::outcome::EditOutcome;

/// The Tide-owned text buffer contract.
///
/// All positions are [`ByteOffset`]s / [`SourceRange`]s (UTF-8 byte
/// coordinates); lengths returned by [`byte_len`](Self::byte_len) are
/// plain byte counts. Implementations must not leak provider types.
pub trait TextBuffer: Send {
    /// Current buffer revision; increments on every successful edit.
    fn revision(&self) -> Revision;

    /// Buffer length in bytes (a length, not an offset).
    fn byte_len(&self) -> usize;

    /// A snapshot of the full buffer contents.
    fn text(&self) -> String;

    /// Reads the text in `range`.
    fn slice(&self, range: SourceRange) -> Result<String, BufferError>;

    /// Inserts `text` at byte offset `at`.
    fn insert(&mut self, at: ByteOffset, text: &str) -> Result<EditOutcome, BufferError>;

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
            start: ByteOffset::ZERO,
            end: ByteOffset(self.byte_len()),
        }
    }
}
