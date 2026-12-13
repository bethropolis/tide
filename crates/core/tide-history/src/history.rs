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

/// One undo group plus the unique id assigned when it was first
/// committed. Ids are never reused (the counter only moves forward,
/// even across [`History::clear`]), so the id of the group on top of
/// the undo stack identifies one exact point in the edit timeline —
/// this is what the save-point tracking below compares.
#[derive(Debug)]
struct HistoryGroup {
    id: u64,
    changes: Vec<Change>,
}

/// The hull of the edits applied through a [`History`] since the last
/// [`History::take_last_applied`] call (incremental-reparse plumbing,
/// `docs/architecture/incremental-reparse.md` §3.1).
///
/// # Coordinate system
///
/// [`Self::range`] is expressed in the coordinates of the buffer *after*
/// every edit it summarises — the coordinate system the next reader of
/// the buffer (e.g. the next parse) sees. [`Self::len_delta`] is the
/// total length change over the same span of edits:
/// `(length after the last summarised edit) − (length before the first
/// one)`, i.e. the shift that applies to bytes after the hull when
/// mapping back to the pre-edit coordinate system.
///
/// # Conservatism guarantee
///
/// `range` is a *superset* hull of the touched bytes in current-buffer
/// coordinates: every byte any summarised edit inserted lies in
/// `range`, and every region any summarised edit deleted or reverted
/// maps into `range` at the position that edit collapsed it to (a pure
/// deletion maps to the empty point at the deletion start, shifted by
/// any later edits before it). Untouched bytes *between* two disjoint
/// touches are included too — a hull, not an exact diff — so callers
/// must treat `range` as a conservative dirty window, never as the
/// precise set of changed bytes. Consumers may rely on: bytes before
/// `range.start` are untouched by all summarised edits, and bytes at or
/// after `range.end` are untouched and shifted by exactly `len_delta`
/// relative to the pre-edit buffer.
///
/// # Assumptions and cost
///
/// The guarantee holds when the summarised [`Change`]s were recorded in
/// application order with range coordinates accurate for the buffer
/// state each edit was applied to (as [`History::insert`] /
/// [`History::delete`] / [`History::replace`] and honest
/// [`History::record`] callers provide). Fabricated or out-of-sync
/// records produce a correspondingly meaningless — but always
/// well-formed (`start <= end`) — span. Accumulation is O(1) per
/// recorded change and per undo/redo step (offset arithmetic only, no
/// text is scanned), and taking is O(1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppliedEdit {
    /// Hull of the touched regions in post-edit (current-buffer)
    /// coordinates; see the type-level guarantee.
    pub range: SourceRange,
    /// Total signed length change of the summarised edits, in bytes.
    pub len_delta: isize,
}

/// Undo/redo history with transaction grouping.
#[derive(Debug, Default)]
pub struct History {
    undo_stack: Vec<HistoryGroup>,
    redo_stack: Vec<HistoryGroup>,
    open_transaction: Option<Vec<Change>>,
    /// Maximum number of retained undo groups; `None` is unlimited.
    limit: Option<usize>,
    /// Next group id to assign (pre-incremented; `0` is reserved for
    /// "no group" — the empty-history save point).
    next_group_id: u64,
    /// Id of the undo-stack tip when [`History::mark_saved`] was last
    /// called, or `0` when the history was empty then (the initial
    /// state of a fresh/cleared history).
    saved_group_id: u64,
    /// Hull of every edit applied since the last
    /// [`take_last_applied`](Self::take_last_applied), in the
    /// coordinates of the buffer after the most recent of those edits.
    /// `None` initially, after a take, after [`clear`](Self::clear),
    /// and after a failed undo/redo (buffer suspect ⇒ whole-buffer).
    last_applied: Option<AppliedEdit>,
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
    /// The cleared history is its own save point (an empty history
    /// starts clean), but the group-id counter keeps moving forward
    /// so an id captured before the clear can never collide with a
    /// group committed afterwards.
    ///
    /// Also resets the [`take_last_applied`](Self::take_last_applied)
    /// accumulator: a post-clear take returns `None`. Edits applied
    /// before the clear are thereby reported as "no pending edit"
    /// (whole-buffer) rather than with a span — the safe direction,
    /// since clear callers (open/reload) already force a full refresh
    /// by replacing the buffer contents wholesale.
    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.open_transaction = None;
        self.saved_group_id = 0;
        self.last_applied = None;
    }

    fn alloc_group_id(&mut self) -> u64 {
        self.next_group_id = self.next_group_id.max(1);
        let id = self.next_group_id;
        self.next_group_id = self.next_group_id.saturating_add(1);
        id
    }

    /// Marks the current tip of the undo stack as the saved state.
    ///
    /// Callers should commit any open transaction first
    /// ([`end_transaction`](Self::end_transaction)): an open
    /// transaction is not yet a group, so marking saved while one is
    /// open records the last *committed* tip, and committing the
    /// open transaction afterwards is correctly "modified" again.
    pub fn mark_saved(&mut self) {
        self.saved_group_id = self.undo_stack.last().map_or(0, |group| group.id);
    }

    /// Whether the current contents are exactly the marked-saved
    /// state: the undo tip is the group that was on top at
    /// [`mark_saved`](Self::mark_saved) time (or the stack is empty
    /// and it was marked empty).
    ///
    /// Comparing group identity rather than stack depth is what
    /// makes undo/redo back to the saved text clean even when the
    /// buffer *revision* has moved on, and keeps a new edit branch
    /// (undo past the save point, then edit — redo is cleared and a
    /// fresh group id is pushed) correctly modified even if it
    /// lands at the same stack depth as the save point. If the
    /// saved group was evicted by [`with_limit`](Self::with_limit)
    /// trimming, this stays `false` until the next `mark_saved`.
    #[must_use]
    pub fn is_at_saved_point(&self) -> bool {
        // Uncommitted changes in an open transaction are not any
        // committed state, saved or otherwise.
        if self
            .open_transaction
            .as_ref()
            .is_some_and(|changes| !changes.is_empty())
        {
            return false;
        }
        self.undo_stack.last().map_or(0, |group| group.id) == self.saved_group_id
    }

    /// Discards the open transaction's recorded changes without
    /// pushing them as an undo step, and returns how many there were.
    ///
    /// The edits themselves remain applied to the buffer; they just
    /// become non-undoable. The redo stack is left untouched:
    /// discarding never recorded anything. The
    /// [`take_last_applied`](Self::take_last_applied) accumulator is
    /// likewise kept: the discarded edits really happened, so their
    /// span still describes the buffer change since the last take.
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
    /// An empty transaction also contributes nothing to the
    /// [`take_last_applied`](Self::take_last_applied) accumulator —
    /// member edits, if any, already noted their spans at record time.
    pub fn end_transaction(&mut self) -> usize {
        let changes = self.open_transaction.take().unwrap_or_default();
        let committed = changes.len();
        if committed > 0 {
            self.redo_stack.clear();
            let id = self.alloc_group_id();
            self.undo_stack.push(HistoryGroup { id, changes });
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
    ///
    /// A non-noop change also folds its span into the
    /// [`take_last_applied`](Self::take_last_applied) accumulator, in
    /// application order — including inside a transaction, so a
    /// committed (or discarded) group's hull is the sequential
    /// transform of its members' spans into post-commit coordinates.
    /// Noop changes create no span.
    pub fn record(&mut self, change: Change) {
        if change.is_noop() {
            return;
        }
        self.note_applied_edit(change.range, change.inserted_range(), change.len_delta());
        match &mut self.open_transaction {
            Some(changes) => changes.push(change),
            None => {
                self.redo_stack.clear();
                let id = self.alloc_group_id();
                self.undo_stack.push(HistoryGroup {
                    id,
                    changes: vec![change],
                });
                self.trim_to_limit();
            }
        }
    }

    /// Takes the hull of everything applied through this history
    /// since the previous take, and resets the accumulator.
    ///
    /// "Applied" covers forward edits ([`record`](Self::record) and
    /// the `insert`/`delete`/`replace` helpers), successful
    /// [`undo`](Self::undo)/[`redo`](Self::redo) steps (each undo/redo
    /// of a group contributes its whole reverted/reapplied region),
    /// and edits inside a transaction whether it commits or is
    /// discarded. The returned [`AppliedEdit::range`] is in
    /// coordinates of the buffer after the most recent of those
    /// edits; see [`AppliedEdit`] for the exact guarantee.
    ///
    /// Returns `None` when nothing has been applied since the last
    /// take (or ever): fresh history, a second consecutive take,
    /// noop-only edits, an empty transaction, after
    /// [`clear`](Self::clear), and after a failed undo/redo. A buffer
    /// error during undo/redo clears the accumulator (`None` ⇒ the
    /// caller must treat the whole buffer as changed) because buffer
    /// and history may have desynchronised mid-group. An
    /// [`HistoryError::OpenTransaction`] rejection, by contrast,
    /// happens before any buffer access and any edit, so it leaves
    /// the accumulator intact. Undo/redo with nothing to undo/redo
    /// (`Ok(None)`) likewise applied nothing and changes nothing.
    /// Trimming old groups to satisfy
    /// [`with_limit`](Self::with_limit) does not clear the
    /// accumulator: the trimmed edits still happened.
    ///
    /// O(1). The accumulator is write-only side state: taking it
    /// never affects undo/redo behaviour.
    #[must_use]
    pub fn take_last_applied(&mut self) -> Option<AppliedEdit> {
        self.last_applied.take()
    }

    /// Folds one applied edit step into the accumulator.
    ///
    /// `pre_range` is the range the step replaced in the buffer state
    /// *before* it, `inserted_range` the range its replacement text
    /// occupies *after* it, and `len_delta` the step's signed length
    /// change. The existing hull (recorded against the pre-step
    /// state) is transformed through the step position-by-position —
    /// bytes before the step keep their offsets, bytes after it shift
    /// by `len_delta`, bytes inside it collapse onto the inserted
    /// range — and unioned with `inserted_range`, so the result is
    /// the exact convex hull of the image of the previous hull plus
    /// the new bytes, expressed in post-step coordinates.
    fn note_applied_edit(
        &mut self,
        pre_range: SourceRange,
        inserted_range: SourceRange,
        len_delta: isize,
    ) {
        let edit = match self.last_applied.take() {
            None => AppliedEdit {
                range: inserted_range,
                len_delta,
            },
            Some(previous) => AppliedEdit {
                range: transform_range_through_change(
                    previous.range,
                    pre_range,
                    inserted_range,
                    len_delta,
                )
                .union(inserted_range),
                len_delta: previous.len_delta.saturating_add(len_delta),
            },
        };
        self.last_applied = Some(edit);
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
    /// A successful undo folds every reverted change, in the order
    /// reverted, into the [`take_last_applied`](Self::take_last_applied)
    /// accumulator; a buffer error clears it (see there).
    ///
    /// # Errors
    /// [`HistoryError::OpenTransaction`] if a transaction is open, or
    /// the buffer error if a revert fails (the step is preserved).
    pub fn undo(&mut self, buf: &mut dyn TextBuffer) -> Result<Option<ByteOffset>, HistoryError> {
        self.require_no_open_transaction("undo")?;
        let Some(group) = self.undo_stack.pop() else {
            return Ok(None);
        };
        let HistoryGroup { id, changes } = group;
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
            // caller should treat the buffer as suspect — signalled
            // to span consumers by clearing the accumulator.
            self.last_applied = None;
            self.undo_stack.push(HistoryGroup { id, changes });
            return Err(error.into());
        }
        // Fold the reverted region into the accumulator in the order
        // the revert steps were applied (last change first): each
        // step replaced the change's inserted range with its deleted
        // text, in the coordinates current at that step.
        for change in changes.iter().rev() {
            self.note_applied_edit(
                change.inserted_range(),
                change.deleted_range(),
                change.len_delta().saturating_neg(),
            );
        }
        self.redo_stack.push(HistoryGroup { id, changes });
        Ok(Some(cursor))
    }

    /// Redoes the most recently undone change (or transaction).
    ///
    /// Returns `Ok(None)` when there is nothing to redo, otherwise the
    /// cursor byte offset after the reapplied edit.
    ///
    /// A successful redo folds every reapplied change, in the order
    /// applied, into the [`take_last_applied`](Self::take_last_applied)
    /// accumulator; a buffer error clears it (see there).
    ///
    /// # Errors
    /// [`HistoryError::OpenTransaction`] if a transaction is open, or
    /// the buffer error if a reapply fails (the step is preserved).
    pub fn redo(&mut self, buf: &mut dyn TextBuffer) -> Result<Option<ByteOffset>, HistoryError> {
        self.require_no_open_transaction("redo")?;
        let Some(group) = self.redo_stack.pop() else {
            return Ok(None);
        };
        let HistoryGroup { id, changes } = group;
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
            // Buffer suspect, as in undo: clear the accumulator so
            // span consumers fall back to the whole buffer.
            self.last_applied = None;
            self.redo_stack.push(HistoryGroup { id, changes });
            return Err(error.into());
        }
        // Fold the reapplied region into the accumulator in the
        // order the redo steps were applied (first change first):
        // each step replaced the change's deleted range with its
        // inserted text, in the coordinates current at that step.
        for change in &changes {
            self.note_applied_edit(
                change.deleted_range(),
                change.inserted_range(),
                change.len_delta(),
            );
        }
        self.undo_stack.push(HistoryGroup { id, changes });
        Ok(Some(cursor))
    }
}

/// `offset` shifted by `len_delta` bytes (signed), clamped to
/// `[0, usize::MAX]` — a fabricated out-of-sync range can underflow,
/// and saturating beats panicking in span bookkeeping.
fn shifted_offset(offset: ByteOffset, len_delta: isize) -> ByteOffset {
    let shifted = isize::try_from(offset.get())
        .unwrap_or(isize::MAX)
        .saturating_add(len_delta);
    ByteOffset(usize::try_from(shifted).unwrap_or(0))
}

/// The image of `range` (pre-step coordinates) under one edit step
/// that replaced `pre_range` with `inserted_range` (`len_delta` is
/// `inserted_range.len() − pre_range.len()` for honest changes),
/// expressed in post-step coordinates, as a single range.
///
/// Bytes before the replaced region keep their offsets; bytes after
/// it shift by `len_delta`; bytes inside it collapse onto the
/// inserted range. When `range` straddles the replaced region the
/// result is the convex hull of the (possibly disjoint) head, the
/// inserted range, and the shifted tail — i.e. the smallest range
/// covering every image byte. Boundary points are ambiguous by
/// nature (a point at the insertion site may attach to either side);
/// the caller unions `inserted_range` afterwards, which widens the
/// hull to cover both readings. Inverted input saturates to a point
/// via [`SourceRange::from_usize_pair`] instead of propagating.
fn transform_range_through_change(
    range: SourceRange,
    pre_range: SourceRange,
    inserted_range: SourceRange,
    len_delta: isize,
) -> SourceRange {
    let start = if range.start < pre_range.start {
        range.start
    } else if range.start >= pre_range.end {
        shifted_offset(range.start, len_delta)
    } else {
        inserted_range.start
    };
    let end = if range.end <= pre_range.start {
        range.end
    } else if range.end > pre_range.end {
        shifted_offset(range.end, len_delta)
    } else {
        inserted_range.end
    };
    SourceRange::from_usize_pair(start.get(), end.get())
}

#[cfg(test)]
mod tests;
