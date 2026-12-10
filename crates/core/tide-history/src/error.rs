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

impl HistoryError {
    /// The underlying [`BufferError`], if the buffer rejected the edit.
    ///
    /// Lets callers whose error type already converts from
    /// [`BufferError`] (e.g. an app-level `AppError::Buffer`) map a
    /// `HistoryError` without matching on the variants themselves.
    #[must_use]
    pub fn buffer_error(&self) -> Option<&BufferError> {
        match self {
            Self::Buffer(source) => Some(source),
            Self::OpenTransaction { .. } => None,
        }
    }

    /// Splits this error into its [`BufferError`], or returns `self`
    /// unchanged when the failure was not a buffer rejection
    /// ([`HistoryError::OpenTransaction`]).
    ///
    /// # Errors
    ///
    /// Returns `Err(self)` for [`HistoryError::OpenTransaction`].
    pub fn into_buffer_error(self) -> Result<BufferError, Self> {
        match self {
            Self::Buffer(source) => Ok(source),
            this @ Self::OpenTransaction { .. } => Err(this),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tide_buffer_api::BufferError as BufferErr;
    use tide_types::ByteOffset;

    fn buffer_error() -> BufferErr {
        BufferErr::OutOfBounds {
            index: ByteOffset(9),
            len: 5,
        }
    }

    #[test]
    fn buffer_accessors_extract_buffer_variant() {
        let err = HistoryError::Buffer(buffer_error());
        assert_eq!(err.buffer_error(), Some(&buffer_error()));
        assert_eq!(err.into_buffer_error(), Ok(buffer_error()));
    }

    #[test]
    fn buffer_accessors_leave_open_transaction_untouched() {
        let err = HistoryError::OpenTransaction { operation: "undo" };
        assert_eq!(err.buffer_error(), None);
        assert_eq!(
            err.into_buffer_error(),
            Err(HistoryError::OpenTransaction { operation: "undo" })
        );
    }
}
