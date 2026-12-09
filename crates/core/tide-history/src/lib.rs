//! Undo/redo edit history built on the [`tide_buffer_api`] contract.
//!
//! History operates purely in Tide-owned types (`SourceRange` byte offsets
//! plus the deleted/inserted text captured from [`EditOutcome`]), so it works
//! with any buffer implementation. Consecutive edits can be grouped into a
//! transaction (e.g. join-lines, paste-over-selection) that undoes atomically.

use tide_buffer_api::{BufferError, EditOutcome, SourceRange, TextBuffer};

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
    pub cursor_before: usize,
}

impl Change {
    fn from_outcome(outcome: &EditOutcome, inserted: &str, cursor_before: usize) -> Self {
        Self {
            range: outcome.range,
            deleted: outcome.deleted.clone(),
            inserted: inserted.to_owned(),
            cursor_before,
        }
    }
}

/// Undo/redo history with transaction grouping.
#[derive(Debug, Default)]
pub struct History {
    undo_stack: Vec<Vec<Change>>,
    redo_stack: Vec<Vec<Change>>,
    open_transaction: Option<Vec<Change>>,
}

impl History {
    /// Creates an empty history.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts grouping subsequent changes into one undo step.
    ///
    /// Nested calls are ignored: a transaction is either open or not.
    pub fn begin_transaction(&mut self) {
        if self.open_transaction.is_none() {
            self.open_transaction = Some(Vec::new());
        }
    }

    /// Commits the open transaction as a single undo step.
    ///
    /// An empty transaction records nothing.
    pub fn end_transaction(&mut self) {
        if let Some(changes) = self.open_transaction.take() {
            if !changes.is_empty() {
                self.undo_stack.push(changes);
            }
        }
    }

    /// Records a change that has already been applied to a buffer.
    pub fn record(&mut self, change: Change) {
        self.redo_stack.clear();
        match &mut self.open_transaction {
            Some(changes) => changes.push(change),
            None => self.undo_stack.push(vec![change]),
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
        at: usize,
        text: &str,
        cursor_before: usize,
    ) -> Result<EditOutcome, BufferError> {
        let outcome = buf.insert(at, text)?;
        self.record(Change::from_outcome(&outcome, text, cursor_before));
        Ok(outcome)
    }

    /// Deletes `range` from `buf` and records the change.
    pub fn delete(
        &mut self,
        buf: &mut dyn TextBuffer,
        range: SourceRange,
        cursor_before: usize,
    ) -> Result<EditOutcome, BufferError> {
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
        cursor_before: usize,
    ) -> Result<EditOutcome, BufferError> {
        let outcome = buf.replace(range, text)?;
        self.record(Change::from_outcome(&outcome, text, cursor_before));
        Ok(outcome)
    }

    /// Undoes the most recent change (or transaction).
    ///
    /// Returns `Ok(None)` when there is nothing to undo, otherwise the
    /// cursor byte offset to restore (the first change's pre-edit cursor).
    pub fn undo(&mut self, buf: &mut dyn TextBuffer) -> Result<Option<usize>, BufferError> {
        let Some(changes) = self.undo_stack.pop() else {
            return Ok(None);
        };
        let cursor = changes.first().map_or(0, |c| c.cursor_before);
        for change in changes.iter().rev() {
            let inserted_range = SourceRange {
                start: change.range.start,
                end: change.range.start + change.inserted.len(),
            };
            buf.replace(inserted_range, &change.deleted)?;
        }
        self.redo_stack.push(changes);
        Ok(Some(cursor))
    }

    /// Redoes the most recently undone change (or transaction).
    ///
    /// Returns `Ok(None)` when there is nothing to redo, otherwise the
    /// cursor byte offset after the reapplied edit.
    pub fn redo(&mut self, buf: &mut dyn TextBuffer) -> Result<Option<usize>, BufferError> {
        let Some(changes) = self.redo_stack.pop() else {
            return Ok(None);
        };
        let cursor = changes
            .last()
            .map_or(0, |c| c.range.start + c.inserted.len());
        for change in &changes {
            let deleted_range = SourceRange {
                start: change.range.start,
                end: change.range.start + change.deleted.len(),
            };
            buf.replace(deleted_range, &change.inserted)?;
        }
        self.undo_stack.push(changes);
        Ok(Some(cursor))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tide_buffer_crop::CropBuffer;

    #[test]
    fn undo_redo_insert_and_delete() {
        let mut buf = CropBuffer::from_text("hello");
        let mut hist = History::new();

        hist.insert(&mut buf, 5, " world", 5).expect("insert");
        hist.delete(&mut buf, SourceRange { start: 0, end: 6 }, 11)
            .expect("delete");
        assert_eq!(buf.text(), "world");

        assert!(hist.undo(&mut buf).expect("undo").is_some());
        assert_eq!(buf.text(), "hello world");
        assert!(hist.undo(&mut buf).expect("undo").is_some());
        assert_eq!(buf.text(), "hello");
        assert!(hist.undo(&mut buf).expect("nothing left").is_none());

        assert!(hist.redo(&mut buf).expect("redo").is_some());
        assert_eq!(buf.text(), "hello world");
        assert!(hist.can_redo());
        assert!(hist.redo(&mut buf).expect("redo").is_some());
        assert_eq!(buf.text(), "world");
    }

    #[test]
    fn transaction_undoes_atomically() {
        let mut buf = CropBuffer::from_text("ab\ncd");
        let mut hist = History::new();

        hist.begin_transaction();
        hist.delete(&mut buf, SourceRange { start: 2, end: 3 }, 3)
            .expect("del nl");
        hist.insert(&mut buf, 2, " ", 2).expect("insert space");
        hist.end_transaction();
        assert_eq!(buf.text(), "ab cd");

        assert!(hist.undo(&mut buf).expect("undo").is_some());
        assert_eq!(buf.text(), "ab\ncd");
        assert!(hist.redo(&mut buf).expect("redo").is_some());
        assert_eq!(buf.text(), "ab cd");
    }

    #[test]
    fn new_change_clears_redo() {
        let mut buf = CropBuffer::from_text("x");
        let mut hist = History::new();
        hist.insert(&mut buf, 1, "y", 1).expect("insert");
        assert!(hist.undo(&mut buf).expect("undo").is_some());
        assert!(hist.can_redo());
        hist.insert(&mut buf, 1, "z", 1).expect("insert");
        assert!(!hist.can_redo());
    }
}
