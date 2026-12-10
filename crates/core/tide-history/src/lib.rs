//! Undo/redo edit history built on the [`tide_buffer_api`] contract.
//!
//! History operates purely in Tide-owned types ([`SourceRange`] byte
//! offsets plus the deleted/inserted text captured from `EditOutcome`),
//! so it works with any buffer implementation. Consecutive edits can be
//! grouped into a transaction (e.g. join-lines, paste-over-selection)
//! that undoes atomically; see [`history`] for the explicit lifecycle.

#![forbid(unsafe_code)]

pub mod change;
pub mod error;
pub mod history;

pub use change::Change;
pub use error::HistoryError;
pub use history::History;
pub use tide_buffer_api::{BufferError, TextBuffer};
