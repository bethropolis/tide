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
            end: self.range.start + self.inserted.len(),
        }
    }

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
    ///
    /// Buffer contents are untouched; previously recorded edits
    /// simply become non-undoable.
    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.open_transaction = None;
    }

    /// Discards the open transaction's recorded changes without
    /// pushing them as an undo step, and returns how many there were.
    ///
    /// The edits themselves remain applied to the buffer; they just
    /// become non-undoable. Prefer [`end_transaction`](Self::end_transaction)
    /// unless the caller has already compensated for the edits.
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
        if let Some(changes) = self.open_transaction.take()
            && !changes.is_empty()
        {
            self.undo_stack.push(changes);
            self.trim_to_limit();
        }
    }

    /// Records a change that has already been applied to a buffer.
    ///
    /// No-op changes (nothing deleted or inserted) are ignored and
    /// do not clear the redo stack. Recording a real change clears
    /// redo, as the redo branch no longer applies.
    pub fn record(&mut self, change: Change) {
        if change.is_noop() {
            return;
        }
        self.redo_stack.clear();
        match &mut self.open_transaction {
            Some(changes) => changes.push(change),
            None => {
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
            return Err(error);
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
        let mut result = Ok(());
        for change in &changes {
            let deleted_range = SourceRange {
                start: change.range.start,
                end: change.range.start + change.deleted.len(),
            };
            result = buf.replace(deleted_range, &change.inserted).map(|_| ());
            if result.is_err() {
                break;
            }
        }
        if let Err(error) = result {
            self.redo_stack.push(changes);
            return Err(error);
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

    #[test]
    fn limit_drops_oldest_groups() {
        let mut buf = CropBuffer::from_text("");
        let mut hist = History::with_limit(2);
        assert_eq!(hist.limit(), Some(2));
        hist.insert(&mut buf, 0, "a", 0).expect("a");
        hist.insert(&mut buf, 1, "b", 1).expect("b");
        hist.insert(&mut buf, 2, "c", 2).expect("c");
        assert_eq!(hist.undo_depth(), 2);
        assert!(hist.undo(&mut buf).expect("undo c").is_some());
        assert!(hist.undo(&mut buf).expect("undo b").is_some());
        assert!(hist.undo(&mut buf).expect("a was dropped").is_none());
        assert_eq!(buf.text(), "a");
    }

    #[test]
    fn zero_limit_and_clear() {
        let mut buf = CropBuffer::from_text("x");
        let mut hist = History::with_limit(0);
        hist.insert(&mut buf, 1, "y", 1).expect("insert");
        assert!(!hist.can_undo());

        let mut hist = History::new();
        hist.insert(&mut buf, 2, "z", 2).expect("insert");
        assert_eq!(hist.undo_depth(), 1);
        hist.clear();
        assert!(!hist.can_undo() && !hist.can_redo());
        assert_eq!(buf.text(), "xyz", "clear does not touch contents");
    }

    #[test]
    fn noop_changes_are_not_recorded() {
        let mut buf = CropBuffer::from_text("x");
        let mut hist = History::new();
        hist.insert(&mut buf, 1, "", 1).expect("empty insert");
        assert!(!hist.can_undo(), "empty insert records no undo step");
        assert!(
            Change {
                range: SourceRange::point(0),
                deleted: String::new(),
                inserted: String::new(),
                cursor_before: 0,
            }
            .is_noop()
        );
    }

    #[test]
    fn failed_undo_keeps_step() {
        // Record a change against a longer text, then undo against a
        // shorter buffer: the replace is out of bounds and the step
        // must stay on the undo stack instead of vanishing.
        let mut hist = History::new();
        hist.record(Change {
            range: SourceRange { start: 90, end: 90 },
            deleted: String::new(),
            inserted: "nope".to_owned(),
            cursor_before: 90,
        });
        let mut buf = CropBuffer::from_text("short");
        assert!(hist.undo(&mut buf).is_err());
        assert!(hist.can_undo(), "failed undo preserves the step");
        assert!(!hist.can_redo());
        assert_eq!(buf.text(), "short");
    }

    #[test]
    fn transaction_state_queries_and_discard() {
        let mut buf = CropBuffer::from_text("ab");
        let mut hist = History::new();
        assert!(!hist.in_transaction());
        hist.begin_transaction();
        assert!(hist.in_transaction());
        hist.insert(&mut buf, 2, "c", 2).expect("insert");
        assert_eq!(hist.open_transaction_len(), 1);
        assert!(!hist.can_undo(), "open transaction is not yet a step");
        assert_eq!(hist.discard_open_transaction(), 1);
        assert!(!hist.in_transaction());
        assert!(!hist.can_undo());
        assert_eq!(buf.text(), "abc", "discard keeps the applied edit");
    }

    #[test]
    fn replace_undo_restores_deleted_text() {
        let mut buf = CropBuffer::from_text("hello");
        let mut hist = History::new();
        hist.replace(&mut buf, SourceRange { start: 0, end: 5 }, "bye", 0)
            .expect("replace");
        let cursor = hist.undo(&mut buf).expect("undo");
        assert_eq!(cursor, Some(0));
        assert_eq!(buf.text(), "hello");
        assert_eq!(hist.redo_depth(), 1);
        assert!(hist.redo(&mut buf).expect("redo").is_some());
        assert_eq!(buf.text(), "bye");
        assert_eq!(hist.undo_depth(), 1);
    }

    #[test]
    fn failed_redo_preserves_step() {
        // Regression guard for the wave-1 bugfix, mirrored on the redo
        // side: a redo that fails against a too-short buffer must keep
        // its step on the redo stack instead of dropping it.
        let mut buf = CropBuffer::from_text("hello");
        let mut hist = History::new();
        hist.insert(&mut buf, 5, " world", 5).expect("insert");
        assert!(hist.undo(&mut buf).expect("undo").is_some());
        assert_eq!(hist.redo_depth(), 1);
        // Shrink the buffer behind history's back so the redo replace
        // (inserted range 5..11) is out of bounds.
        let mut short = CropBuffer::from_text("hi");
        assert!(hist.redo(&mut short).is_err());
        assert!(hist.can_redo(), "failed redo preserves the step");
        assert_eq!(hist.redo_depth(), 1);
        assert!(!hist.can_undo());
        assert_eq!(short.text(), "hi");
        // The preserved step is still usable once the buffer matches again.
        assert!(hist.redo(&mut buf).expect("retry redo").is_some());
        assert_eq!(buf.text(), "hello world");
        assert!(hist.can_undo());
        assert!(!hist.can_redo());
    }

    #[test]
    fn failed_undo_step_can_be_retried() {
        let mut hist = History::new();
        hist.record(Change {
            range: SourceRange { start: 90, end: 90 },
            deleted: String::new(),
            inserted: "nope".to_owned(),
            cursor_before: 90,
        });
        let mut buf = CropBuffer::from_text("short");
        assert!(hist.undo(&mut buf).is_err());
        assert_eq!(hist.undo_depth(), 1);
        // Pad the buffer (directly, bypassing history) so the preserved
        // undo replace at 90..94 becomes valid, then retry.
        buf.insert(5, &"x".repeat(90)).expect("pad");
        let cursor = hist.undo(&mut buf).expect("retry undo");
        assert_eq!(cursor, Some(90));
        assert_eq!(
            buf.byte_len(),
            5 + 90 - 4,
            "the four padded x's under 'nope' are removed"
        );
        assert!(hist.can_redo());
    }

    #[test]
    fn with_limit_counts_transactions_as_single_groups() {
        let mut buf = CropBuffer::from_text("");
        let mut hist = History::with_limit(2);
        // First transaction: three ops, one retained group.
        hist.begin_transaction();
        hist.insert(&mut buf, 0, "a", 0).expect("a");
        hist.insert(&mut buf, 1, "b", 1).expect("b");
        hist.insert(&mut buf, 2, "c", 2).expect("c");
        hist.end_transaction();
        assert_eq!(hist.undo_depth(), 1);
        // Second transaction pushes out nothing yet.
        hist.begin_transaction();
        hist.insert(&mut buf, 3, "d", 3).expect("d");
        hist.end_transaction();
        assert_eq!(hist.undo_depth(), 2);
        // A third group trims the oldest transaction as a whole, so
        // "a","b","c" become non-undoable together (never partially).
        hist.insert(&mut buf, 4, "e", 4).expect("e");
        assert_eq!(hist.undo_depth(), 2);
        assert!(hist.undo(&mut buf).expect("undo e").is_some());
        assert!(hist.undo(&mut buf).expect("undo txn d").is_some());
        assert!(hist.undo(&mut buf).expect("first txn trimmed").is_none());
        assert_eq!(buf.text(), "abc");
    }

    #[test]
    fn limit_trims_on_end_transaction_with_limit_one() {
        let mut buf = CropBuffer::from_text("x");
        let mut hist = History::with_limit(1);
        hist.begin_transaction();
        hist.insert(&mut buf, 1, "a", 1).expect("a");
        hist.end_transaction();
        hist.begin_transaction();
        hist.insert(&mut buf, 2, "b", 2).expect("b");
        hist.end_transaction();
        assert_eq!(
            hist.undo_depth(),
            1,
            "only the newest transaction is retained"
        );
        assert!(hist.undo(&mut buf).expect("undo b").is_some());
        assert!(hist.undo(&mut buf).expect("a trimmed").is_none());
        assert_eq!(buf.text(), "xa");
    }

    #[test]
    fn noop_change_does_not_clear_redo() {
        // Documented: recording a noop is ignored entirely, including
        // the redo-clearing side effect of a real change.
        let mut buf = CropBuffer::from_text("x");
        let mut hist = History::new();
        hist.insert(&mut buf, 1, "y", 1).expect("insert");
        assert!(hist.undo(&mut buf).expect("undo").is_some());
        assert!(hist.can_redo());
        hist.record(Change {
            range: SourceRange::point(1),
            deleted: String::new(),
            inserted: String::new(),
            cursor_before: 1,
        });
        assert!(hist.can_redo(), "noop record must not clear redo");
        assert_eq!(hist.redo_depth(), 1);
        // An empty insert/delete through the helpers is likewise a noop:
        // the buffer edit succeeds but nothing is recorded.
        hist.insert(&mut buf, 1, "", 1).expect("empty insert");
        assert!(hist.can_redo());
        hist.delete(&mut buf, SourceRange::point(1), 1)
            .expect("empty delete");
        assert!(hist.can_redo());
        assert!(!hist.can_undo());
        // The preserved redo step still applies.
        assert!(hist.redo(&mut buf).expect("redo").is_some());
        assert_eq!(buf.text(), "xy");
    }

    #[test]
    fn transaction_grouping_state_edges() {
        let mut buf = CropBuffer::from_text("ab");
        let mut hist = History::new();
        // end_transaction with nothing open is a harmless no-op.
        hist.end_transaction();
        assert_eq!(hist.undo_depth(), 0);
        // Discarding with no open transaction reports zero changes.
        assert_eq!(hist.discard_open_transaction(), 0);
        // An empty transaction commits nothing.
        hist.begin_transaction();
        hist.end_transaction();
        assert_eq!(hist.undo_depth(), 0);
        assert!(!hist.in_transaction());
        // Nested begin is ignored: still a single transaction, and one
        // end commits it.
        hist.begin_transaction();
        hist.begin_transaction();
        hist.insert(&mut buf, 2, "c", 2).expect("c");
        hist.insert(&mut buf, 3, "d", 3).expect("d");
        hist.insert(&mut buf, 4, "e", 4).expect("e");
        assert_eq!(hist.open_transaction_len(), 3);
        assert!(!hist.can_undo());
        hist.end_transaction();
        assert!(!hist.in_transaction());
        assert_eq!(hist.undo_depth(), 1, "three ops grouped as one step");
        // A further end_transaction does not resurrect anything.
        hist.end_transaction();
        assert_eq!(hist.undo_depth(), 1);
        // Undo restores the first change's cursor; redo lands after the
        // last change's inserted text.
        assert_eq!(hist.undo(&mut buf).expect("undo"), Some(2));
        assert_eq!(buf.text(), "ab");
        assert_eq!(hist.redo(&mut buf).expect("redo"), Some(5));
        assert_eq!(buf.text(), "abcde");
    }

    #[test]
    fn discard_open_transaction_counts_and_disables() {
        let mut buf = CropBuffer::from_text("");
        let mut hist = History::new();
        hist.begin_transaction();
        hist.insert(&mut buf, 0, "a", 0).expect("a");
        hist.insert(&mut buf, 1, "b", 1).expect("b");
        assert_eq!(hist.discard_open_transaction(), 2);
        assert_eq!(
            hist.discard_open_transaction(),
            0,
            "second discard has nothing"
        );
        hist.end_transaction();
        assert_eq!(
            hist.undo_depth(),
            0,
            "discarded edits stay applied but non-undoable"
        );
        assert_eq!(buf.text(), "ab");
        // clear() also drops an open transaction.
        hist.begin_transaction();
        hist.insert(&mut buf, 2, "c", 2).expect("c");
        hist.clear();
        assert!(!hist.in_transaction());
        assert_eq!(hist.open_transaction_len(), 0);
        assert_eq!(buf.text(), "abc");
    }

    #[test]
    fn failed_buffer_edit_records_nothing() {
        let mut buf = CropBuffer::from_text("x");
        let mut hist = History::new();
        assert!(hist.insert(&mut buf, 99, "y", 99).is_err());
        assert!(
            hist.delete(&mut buf, SourceRange { start: 0, end: 99 }, 0)
                .is_err()
        );
        assert!(
            hist.replace(&mut buf, SourceRange { start: 5, end: 9 }, "y", 5)
                .is_err()
        );
        assert!(!hist.can_undo() && !hist.can_redo());
        assert_eq!(buf.text(), "x");
        // Inside a transaction, a failed edit adds no change either.
        hist.begin_transaction();
        assert!(hist.insert(&mut buf, 99, "y", 99).is_err());
        assert_eq!(hist.open_transaction_len(), 0);
        hist.end_transaction();
        assert!(
            !hist.can_undo(),
            "transaction of only failed edits records nothing"
        );
    }

    #[test]
    fn change_inserted_range_and_noop_shape() {
        let change = Change {
            range: SourceRange { start: 4, end: 9 },
            deleted: "hello".to_owned(),
            inserted: "bye".to_owned(),
            cursor_before: 4,
        };
        assert!(!change.is_noop());
        assert_eq!(change.inserted_range(), SourceRange { start: 4, end: 7 });
        // Delete-only and insert-only are both non-noop shapes.
        let del = Change {
            inserted: String::new(),
            ..change.clone()
        };
        assert!(!del.is_noop());
        let ins = Change {
            deleted: String::new(),
            ..change
        };
        assert!(!ins.is_noop());
    }
}
