//! Errors returned by history operations.

use tide_buffer_api::BufferError;

/// Errors returned by [`History`](crate::History) operations.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HistoryError {
    /// The underlying buffer rejected an edit.
    #[error("buffer error: {0}")]
    Buffer(#[from] BufferError),
    /// Undo/redo was attempted while a transaction is still open.
    /// Commit with `end_transaction` or drop the grouping with
    /// `discard_open_transaction` first; silently undoing past an
    /// open transaction would desynchronise the stacks.
    #[error("cannot {operation} while a transaction is open")]
    OpenTransaction {
        /// The attempted operation (`"undo"` or `"redo"`).
        operation: &'static str,
    },
}
