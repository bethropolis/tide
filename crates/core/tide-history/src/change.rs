//! One reversible buffer edit.

use tide_buffer_api::{EditOutcome, SourceRange};
use tide_types::ByteOffset;

/// One reversible buffer edit: `deleted` was replaced by `inserted` at `range`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// Range that was replaced, in pre-edit coordinates.
    pub range: SourceRange,
    /// Text removed by the edit.
    pub deleted: String,
    /// Text inserted by the edit.
    pub inserted: String,
    /// Cursor byte offset before the edit (restored on undo).
    pub cursor_before: ByteOffset,
}

impl Change {
    /// Whether this change removed and inserted nothing.
    #[must_use]
    pub fn is_noop(&self) -> bool {
        self.deleted.is_empty() && self.inserted.is_empty()
    }

    /// Range the inserted text occupies in post-edit coordinates.
    #[must_use]
    pub fn inserted_range(&self) -> SourceRange {
        SourceRange {
            start: self.range.start,
            end: self.range.start.saturating_add(self.inserted.len()),
        }
    }

    pub(crate) fn from_outcome(
        outcome: &EditOutcome,
        inserted: &str,
        cursor_before: ByteOffset,
    ) -> Self {
        Self {
            range: outcome.range,
            deleted: outcome.deleted.clone(),
            inserted: inserted.to_owned(),
            cursor_before,
        }
    }
}
