//! Undo/redo history with explicit transaction semantics.
//!
//! Transaction lifecycle: [`begin_transaction`](History::begin_transaction)
//! opens a grouping (nested begins are ignored and report `false`);
//! [`end_transaction`](History::end_transaction) commits the grouping as
//! one undo step, clears the redo stack, and reports how many changes it
//! committed; [`discard_open_transaction`](History::discard_open_transaction)
//! drops the grouping without recording it (edits stay applied) and
//! leaves the redo stack untouched. Undo/redo while a transaction is
//! open is an [`HistoryError::OpenTransaction`] error, never a silent
//! pop past the grouping.

use tide_buffer_api::{EditOutcome, SourceRange, TextBuffer};
use tide_types::ByteOffset;

use crate::change::Change;
use crate::error::HistoryError;

/// Undo/redo history with transaction grouping.
#[derive(Debug, Default)]
pub struct History {
    undo_stack: Vec<Vec<Change>>,
    redo_stack: Vec<Vec<Change>>,
    open_transaction: Option<Vec<Change>>,
    /// Maximum number of retained undo groups; `None` is unlimited.
    limit: Option<usize>,
}

impl History {
    /// Creates an empty history with no limit on retained undo steps.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an empty history retaining at most `limit` undo groups
    /// (a transaction counts as one group). `limit == 0` retains
    /// nothing: every recorded step is immediately dropped.
    #[must_use]
    pub fn with_limit(limit: usize) -> Self {
        Self {
            limit: Some(limit),
            ..Self::default()
        }
    }

    /// The configured undo-group limit, if any.
    #[must_use]
    pub fn limit(&self) -> Option<usize> {
        self.limit
    }

    /// Number of undo groups currently retained.
    #[must_use]
    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    /// Number of redo groups currently retained.
    #[must_use]
    pub fn redo_depth(&self) -> usize {
        self.redo_stack.len()
    }

    /// Whether a transaction is currently open.
    #[must_use]
    pub fn in_transaction(&self) -> bool {
        self.open_transaction.is_some()
    }

    /// Number of changes in the open transaction (0 if none is open).
    #[must_use]
    pub fn open_transaction_len(&self) -> usize {
        self.open_transaction.as_ref().map_or(0, Vec::len)
    }

    /// Drops all undo/redo state and any open transaction.
    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.open_transaction = None;
    }

    /// Discards the open transaction's recorded changes without
    /// pushing them as an undo step, and returns how many there were.
    ///
    /// The edits themselves remain applied to the buffer; they just
    /// become non-undoable. The redo stack is left untouched:
    /// discarding never recorded anything.
    pub fn discard_open_transaction(&mut self) -> usize {
        self.open_transaction
            .take()
            .map_or(0, |changes| changes.len())
    }

    fn trim_to_limit(&mut self) {
        if let Some(limit) = self.limit
            && self.undo_stack.len() > limit
        {
            let excess = self.undo_stack.len() - limit;
            self.undo_stack.drain(..excess);
        }
    }

    /// Starts grouping subsequent changes into one undo step.
    ///
    /// Returns `true` if this call opened the transaction, `false` if
    /// one was already open (nested begins are ignored).
    pub fn begin_transaction(&mut self) -> bool {
        if self.open_transaction.is_none() {
            self.open_transaction = Some(Vec::new());
            true
        } else {
            false
        }
    }

    /// Commits the open transaction as a single undo step and clears
    /// the redo stack (the redo branch no longer applies).
    ///
    /// Returns the number of changes committed; `0` if no transaction
    /// was open or it was empty (nothing recorded, redo untouched).
    pub fn end_transaction(&mut self) -> usize {
        let changes = self.open_transaction.take().unwrap_or_default();
        let committed = changes.len();
        if committed > 0 {
            self.redo_stack.clear();
            self.undo_stack.push(changes);
            self.trim_to_limit();
        }
        committed
    }

    /// Records a change that has already been applied to a buffer.
    ///
    /// No-op changes (nothing deleted or inserted) are ignored and
    /// do not clear the redo stack. A change recorded outside a
    /// transaction clears redo immediately; a change recorded inside
    /// a transaction clears redo only when the transaction commits
    /// ([`end_transaction`](Self::end_transaction)), so discarding a
    /// transaction leaves redo intact.
    pub fn record(&mut self, change: Change) {
        if change.is_noop() {
            return;
        }
        match &mut self.open_transaction {
            Some(changes) => changes.push(change),
            None => {
                self.redo_stack.clear();
                self.undo_stack.push(vec![change]);
                self.trim_to_limit();
            }
        }
    }

    /// Whether there is an edit available to undo.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    /// Whether there is an undone edit available to redo.
    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Inserts text into `buf` and records the change.
    pub fn insert(
        &mut self,
        buf: &mut dyn TextBuffer,
        at: ByteOffset,
        text: &str,
        cursor_before: ByteOffset,
    ) -> Result<EditOutcome, HistoryError> {
        let outcome = buf.insert(at, text)?;
        self.record(Change::from_outcome(&outcome, text, cursor_before));
        Ok(outcome)
    }

    /// Deletes `range` from `buf` and records the change.
    pub fn delete(
        &mut self,
        buf: &mut dyn TextBuffer,
        range: SourceRange,
        cursor_before: ByteOffset,
    ) -> Result<EditOutcome, HistoryError> {
        let outcome = buf.delete(range)?;
        self.record(Change::from_outcome(&outcome, "", cursor_before));
        Ok(outcome)
    }

    /// Replaces `range` in `buf` with `text` and records the change.
    pub fn replace(
        &mut self,
        buf: &mut dyn TextBuffer,
        range: SourceRange,
        text: &str,
        cursor_before: ByteOffset,
    ) -> Result<EditOutcome, HistoryError> {
        let outcome = buf.replace(range, text)?;
        self.record(Change::from_outcome(&outcome, text, cursor_before));
        Ok(outcome)
    }

    fn require_no_open_transaction(&self, operation: &'static str) -> Result<(), HistoryError> {
        if self.in_transaction() {
            Err(HistoryError::OpenTransaction { operation })
        } else {
            Ok(())
        }
    }

    /// Undoes the most recent change (or transaction).
    ///
    /// Returns `Ok(None)` when there is nothing to undo, otherwise the
    /// cursor byte offset to restore (the first change's pre-edit cursor).
    ///
    /// # Errors
    /// [`HistoryError::OpenTransaction`] if a transaction is open, or
    /// the buffer error if a revert fails (the step is preserved).
    pub fn undo(&mut self, buf: &mut dyn TextBuffer) -> Result<Option<ByteOffset>, HistoryError> {
        self.require_no_open_transaction("undo")?;
        let Some(changes) = self.undo_stack.pop() else {
            return Ok(None);
        };
        let cursor = changes
            .first()
            .map_or(ByteOffset::ZERO, |c| c.cursor_before);
        let mut result = Ok(());
        for change in changes.iter().rev() {
            result = buf
                .replace(change.inserted_range(), &change.deleted)
                .map(|_| ());
            if result.is_err() {
                break;
            }
        }
        if let Err(error) = result {
            // Buffer/history have desynchronised; keep the step
            // undoable rather than silently losing it. Changes
            // already reverted in this loop stay reverted, so the
            // caller should treat the buffer as suspect.
            self.undo_stack.push(changes);
            return Err(error.into());
        }
        self.redo_stack.push(changes);
        Ok(Some(cursor))
    }

    /// Redoes the most recently undone change (or transaction).
    ///
    /// Returns `Ok(None)` when there is nothing to redo, otherwise the
    /// cursor byte offset after the reapplied edit.
    ///
    /// # Errors
    /// [`HistoryError::OpenTransaction`] if a transaction is open, or
    /// the buffer error if a reapply fails (the step is preserved).
    pub fn redo(&mut self, buf: &mut dyn TextBuffer) -> Result<Option<ByteOffset>, HistoryError> {
        self.require_no_open_transaction("redo")?;
        let Some(changes) = self.redo_stack.pop() else {
            return Ok(None);
        };
        let cursor = changes.last().map_or(ByteOffset::ZERO, |c| {
            c.range.start.saturating_add(c.inserted.len())
        });
        let mut result = Ok(());
        for change in &changes {
            let deleted_range = SourceRange {
                start: change.range.start,
                end: change.range.start.saturating_add(change.deleted.len()),
            };
            result = buf.replace(deleted_range, &change.inserted).map(|_| ());
            if result.is_err() {
                break;
            }
        }
        if let Err(error) = result {
            self.redo_stack.push(changes);
            return Err(error.into());
        }
        self.undo_stack.push(changes);
        Ok(Some(cursor))
    }
}

#[cfg(test)]
mod tests;
