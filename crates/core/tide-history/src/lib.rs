//! Undo/redo edit history built on the [`tide_buffer_api`] contract.
//!
//! History operates purely in Tide-owned types ([`SourceRange`] byte
//! offsets plus the deleted/inserted text captured from `EditOutcome`),
//! so it works with any buffer implementation. Consecutive edits can be
//! grouped into a transaction (e.g. join-lines, paste-over-selection)
//! that undoes atomically; see [`history`] for the explicit lifecycle.
//!
//! [`History::take_last_applied`] additionally surfaces the hull of
//! the edits applied since the previous take ([`AppliedEdit`], in
//! post-edit coordinates) — plumbing for incremental reparse, with no
//! effect on undo/redo behaviour.

#![forbid(unsafe_code)]

pub mod change;
pub mod error;
pub mod history;

pub use change::Change;
pub use error::HistoryError;
pub use history::{AppliedEdit, History};
pub use tide_buffer_api::{BufferError, TextBuffer};
