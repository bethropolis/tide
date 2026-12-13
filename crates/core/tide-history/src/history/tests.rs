//! Tests for [`super::History`].

use super::*;
use tide_buffer_crop::CropBuffer;
use tide_types::ByteOffset;

#[test]
fn undo_redo_insert_and_delete() {
    let mut buf = CropBuffer::from_text("hello");
    let mut hist = History::new();

    hist.insert(&mut buf, ByteOffset(5), " world", ByteOffset(5))
        .expect("insert");
    hist.delete(
        &mut buf,
        SourceRange {
            start: ByteOffset(0),
            end: ByteOffset(6),
        },
        ByteOffset(11),
    )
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
    hist.delete(
        &mut buf,
        SourceRange {
            start: ByteOffset(2),
            end: ByteOffset(3),
        },
        ByteOffset(3),
    )
    .expect("del nl");
    hist.insert(&mut buf, ByteOffset(2), " ", ByteOffset(2))
        .expect("insert space");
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
    hist.insert(&mut buf, ByteOffset(1), "y", ByteOffset(1))
        .expect("insert");
    assert!(hist.undo(&mut buf).expect("undo").is_some());
    assert!(hist.can_redo());
    hist.insert(&mut buf, ByteOffset(1), "z", ByteOffset(1))
        .expect("insert");
    assert!(!hist.can_redo());
}

#[test]
fn limit_drops_oldest_groups() {
    let mut buf = CropBuffer::from_text("");
    let mut hist = History::with_limit(2);
    assert_eq!(hist.limit(), Some(2));
    hist.insert(&mut buf, ByteOffset(0), "a", ByteOffset(0))
        .expect("a");
    hist.insert(&mut buf, ByteOffset(1), "b", ByteOffset(1))
        .expect("b");
    hist.insert(&mut buf, ByteOffset(2), "c", ByteOffset(2))
        .expect("c");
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
    hist.insert(&mut buf, ByteOffset(1), "y", ByteOffset(1))
        .expect("insert");
    assert!(!hist.can_undo());

    let mut hist = History::new();
    hist.insert(&mut buf, ByteOffset(2), "z", ByteOffset(2))
        .expect("insert");
    assert_eq!(hist.undo_depth(), 1);
    hist.clear();
    assert!(!hist.can_undo() && !hist.can_redo());
    assert_eq!(buf.text(), "xyz", "clear does not touch contents");
}

#[test]
fn noop_changes_are_not_recorded() {
    let mut buf = CropBuffer::from_text("x");
    let mut hist = History::new();
    hist.insert(&mut buf, ByteOffset(1), "", ByteOffset(1))
        .expect("empty insert");
    assert!(!hist.can_undo(), "empty insert records no undo step");
    assert!(
        Change {
            range: SourceRange::point(ByteOffset(0)),
            deleted: String::new(),
            inserted: String::new(),
            cursor_before: ByteOffset(0),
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
        range: SourceRange {
            start: ByteOffset(90),
            end: ByteOffset(90),
        },
        deleted: String::new(),
        inserted: "nope".to_owned(),
        cursor_before: ByteOffset(90),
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
    hist.insert(&mut buf, ByteOffset(2), "c", ByteOffset(2))
        .expect("insert");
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
    hist.replace(
        &mut buf,
        SourceRange {
            start: ByteOffset(0),
            end: ByteOffset(5),
        },
        "bye",
        ByteOffset(0),
    )
    .expect("replace");
    let cursor = hist.undo(&mut buf).expect("undo");
    assert_eq!(cursor, Some(ByteOffset(0)));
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
    hist.insert(&mut buf, ByteOffset(5), " world", ByteOffset(5))
        .expect("insert");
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
        range: SourceRange {
            start: ByteOffset(90),
            end: ByteOffset(90),
        },
        deleted: String::new(),
        inserted: "nope".to_owned(),
        cursor_before: ByteOffset(90),
    });
    let mut buf = CropBuffer::from_text("short");
    assert!(hist.undo(&mut buf).is_err());
    assert_eq!(hist.undo_depth(), 1);
    // Pad the buffer (directly, bypassing history) so the preserved
    // undo replace at 90..94 becomes valid, then retry.
    buf.insert(ByteOffset(5), &"x".repeat(90)).expect("pad");
    let cursor = hist.undo(&mut buf).expect("retry undo");
    assert_eq!(cursor, Some(ByteOffset(90)));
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
    hist.insert(&mut buf, ByteOffset(0), "a", ByteOffset(0))
        .expect("a");
    hist.insert(&mut buf, ByteOffset(1), "b", ByteOffset(1))
        .expect("b");
    hist.insert(&mut buf, ByteOffset(2), "c", ByteOffset(2))
        .expect("c");
    hist.end_transaction();
    assert_eq!(hist.undo_depth(), 1);
    // Second transaction pushes out nothing yet.
    hist.begin_transaction();
    hist.insert(&mut buf, ByteOffset(3), "d", ByteOffset(3))
        .expect("d");
    hist.end_transaction();
    assert_eq!(hist.undo_depth(), 2);
    // A third group trims the oldest transaction as a whole, so
    // "a","b","c" become non-undoable together (never partially).
    hist.insert(&mut buf, ByteOffset(4), "e", ByteOffset(4))
        .expect("e");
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
    hist.insert(&mut buf, ByteOffset(1), "a", ByteOffset(1))
        .expect("a");
    hist.end_transaction();
    hist.begin_transaction();
    hist.insert(&mut buf, ByteOffset(2), "b", ByteOffset(2))
        .expect("b");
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
    hist.insert(&mut buf, ByteOffset(1), "y", ByteOffset(1))
        .expect("insert");
    assert!(hist.undo(&mut buf).expect("undo").is_some());
    assert!(hist.can_redo());
    hist.record(Change {
        range: SourceRange::point(ByteOffset(1)),
        deleted: String::new(),
        inserted: String::new(),
        cursor_before: ByteOffset(1),
    });
    assert!(hist.can_redo(), "noop record must not clear redo");
    assert_eq!(hist.redo_depth(), 1);
    // An empty insert/delete through the helpers is likewise a noop:
    // the buffer edit succeeds but nothing is recorded.
    hist.insert(&mut buf, ByteOffset(1), "", ByteOffset(1))
        .expect("empty insert");
    assert!(hist.can_redo());
    hist.delete(&mut buf, SourceRange::point(ByteOffset(1)), ByteOffset(1))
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
    hist.insert(&mut buf, ByteOffset(2), "c", ByteOffset(2))
        .expect("c");
    hist.insert(&mut buf, ByteOffset(3), "d", ByteOffset(3))
        .expect("d");
    hist.insert(&mut buf, ByteOffset(4), "e", ByteOffset(4))
        .expect("e");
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
    assert_eq!(hist.undo(&mut buf).expect("undo"), Some(ByteOffset(2)));
    assert_eq!(buf.text(), "ab");
    assert_eq!(hist.redo(&mut buf).expect("redo"), Some(ByteOffset(5)));
    assert_eq!(buf.text(), "abcde");
}

#[test]
fn discard_open_transaction_counts_and_disables() {
    let mut buf = CropBuffer::from_text("");
    let mut hist = History::new();
    hist.begin_transaction();
    hist.insert(&mut buf, ByteOffset(0), "a", ByteOffset(0))
        .expect("a");
    hist.insert(&mut buf, ByteOffset(1), "b", ByteOffset(1))
        .expect("b");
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
    hist.insert(&mut buf, ByteOffset(2), "c", ByteOffset(2))
        .expect("c");
    hist.clear();
    assert!(!hist.in_transaction());
    assert_eq!(hist.open_transaction_len(), 0);
    assert_eq!(buf.text(), "abc");
}

#[test]
fn failed_buffer_edit_records_nothing() {
    let mut buf = CropBuffer::from_text("x");
    let mut hist = History::new();
    assert!(
        hist.insert(&mut buf, ByteOffset(99), "y", ByteOffset(99))
            .is_err()
    );
    assert!(
        hist.delete(
            &mut buf,
            SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(99)
            },
            ByteOffset(0)
        )
        .is_err()
    );
    assert!(
        hist.replace(
            &mut buf,
            SourceRange {
                start: ByteOffset(5),
                end: ByteOffset(9)
            },
            "y",
            ByteOffset(5)
        )
        .is_err()
    );
    assert!(!hist.can_undo() && !hist.can_redo());
    assert_eq!(buf.text(), "x");
    // Inside a transaction, a failed edit adds no change either.
    hist.begin_transaction();
    assert!(
        hist.insert(&mut buf, ByteOffset(99), "y", ByteOffset(99))
            .is_err()
    );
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
        range: SourceRange {
            start: ByteOffset(4),
            end: ByteOffset(9),
        },
        deleted: "hello".to_owned(),
        inserted: "bye".to_owned(),
        cursor_before: ByteOffset(4),
    };
    assert!(!change.is_noop());
    assert_eq!(
        change.inserted_range(),
        SourceRange {
            start: ByteOffset(4),
            end: ByteOffset(7)
        }
    );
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

#[test]
fn discarded_transaction_preserves_redo_and_open_txn_blocks_undo_redo() {
    let mut buf = CropBuffer::from_text("x");
    let mut hist = History::new();
    hist.insert(&mut buf, ByteOffset(1), "y", ByteOffset(1))
        .expect("insert");
    assert!(hist.undo(&mut buf).expect("undo").is_some());
    assert!(hist.can_redo());
    // Recording inside a transaction must not clear redo yet.
    assert!(hist.begin_transaction());
    assert!(
        !hist.begin_transaction(),
        "nested begin reports already-open"
    );
    hist.insert(&mut buf, ByteOffset(1), "z", ByteOffset(1))
        .expect("txn insert");
    assert!(hist.can_redo(), "redo survives until commit");
    // Undo/redo are rejected while the transaction is open.
    assert_eq!(
        hist.undo(&mut buf),
        Err(HistoryError::OpenTransaction { operation: "undo" })
    );
    assert_eq!(
        hist.redo(&mut buf),
        Err(HistoryError::OpenTransaction { operation: "redo" })
    );
    assert_eq!(hist.discard_open_transaction(), 1);
    assert!(hist.can_redo(), "discarding leaves redo intact");
    assert_eq!(buf.text(), "xz");
    assert!(hist.redo(&mut buf).expect("redo still applies").is_some());
    // Buffer is "x" after undo, then txn inserted z bypassing redo history;
    // discard drops z's history entry but not its buffer effect ("xz").
    // Redoing the y-insert has an empty deleted range, so it inserts "y"
    // at byte 1 ahead of the "z": "xyz".
    assert_eq!(buf.text(), "xyz");
}

#[test]
fn committed_transaction_clears_redo_and_reports_count() {
    let mut buf = CropBuffer::from_text("x");
    let mut hist = History::new();
    hist.insert(&mut buf, ByteOffset(1), "y", ByteOffset(1))
        .expect("insert");
    assert!(hist.undo(&mut buf).expect("undo").is_some());
    assert!(hist.can_redo());
    assert!(hist.begin_transaction());
    hist.insert(&mut buf, ByteOffset(1), "z", ByteOffset(1))
        .expect("txn insert");
    assert_eq!(hist.end_transaction(), 1);
    assert!(!hist.can_redo(), "commit clears redo");
    assert_eq!(hist.end_transaction(), 0, "second end commits nothing");
}

#[test]
fn save_point_tracks_undo_and_redo_back_to_saved_state() {
    // B14: undoing back to the exact saved text is clean again, and
    // redoing away from it is modified again.
    let mut buf = CropBuffer::from_text("");
    let mut hist = History::new();
    assert!(hist.is_at_saved_point(), "fresh history starts clean");

    hist.insert(&mut buf, ByteOffset(0), "a", ByteOffset(0))
        .expect("insert a");
    assert!(!hist.is_at_saved_point());
    hist.mark_saved();
    assert!(hist.is_at_saved_point());

    hist.insert(&mut buf, ByteOffset(1), "b", ByteOffset(1))
        .expect("insert b");
    assert!(!hist.is_at_saved_point());
    assert!(hist.undo(&mut buf).expect("undo b").is_some());
    assert_eq!(buf.text(), "a");
    assert!(hist.is_at_saved_point(), "undo back to saved text is clean");
    assert!(hist.undo(&mut buf).expect("undo a").is_some());
    assert!(
        !hist.is_at_saved_point(),
        "before the save point is modified"
    );
    assert!(hist.redo(&mut buf).expect("redo a").is_some());
    assert!(hist.is_at_saved_point(), "redo back to saved text is clean");
    assert!(hist.redo(&mut buf).expect("redo b").is_some());
    assert!(!hist.is_at_saved_point());
}

#[test]
fn save_point_new_branch_at_same_depth_is_not_saved() {
    // Undo past the save point and edit a new branch: the stack
    // returns to the saved depth but with a different group on top,
    // which must still report modified (depth alone is not enough).
    let mut buf = CropBuffer::from_text("");
    let mut hist = History::new();
    hist.insert(&mut buf, ByteOffset(0), "a", ByteOffset(0))
        .expect("insert a");
    hist.mark_saved();
    assert!(hist.undo(&mut buf).expect("undo a").is_some());
    hist.insert(&mut buf, ByteOffset(0), "b", ByteOffset(0))
        .expect("insert b on new branch");
    assert_eq!(buf.text(), "b");
    assert!(
        !hist.is_at_saved_point(),
        "new branch is not the saved state"
    );
    // And it never becomes clean by undoing the new branch either:
    // empty is before the (non-empty) save point.
    assert!(hist.undo(&mut buf).expect("undo b").is_some());
    assert!(!hist.is_at_saved_point());
}

#[test]
fn save_point_at_empty_and_after_clear() {
    let mut buf = CropBuffer::from_text("x");
    let mut hist = History::new();
    hist.delete(
        &mut buf,
        SourceRange {
            start: ByteOffset(0),
            end: ByteOffset(1),
        },
        ByteOffset(0),
    )
    .expect("delete x");
    assert!(!hist.is_at_saved_point());
    assert!(hist.undo(&mut buf).expect("undo").is_some());
    assert_eq!(buf.text(), "x");
    assert!(
        hist.is_at_saved_point(),
        "undo to the initial state is clean"
    );

    hist.insert(&mut buf, ByteOffset(1), "y", ByteOffset(1))
        .expect("insert y");
    hist.clear();
    assert!(hist.is_at_saved_point(), "cleared history is clean");
    assert!(!hist.can_undo() && !hist.can_redo());
}

// ---------------------------------------------------------------------
// AppliedEdit / take_last_applied (incremental-reparse plumbing, §3.1).
// Ranges are post-edit (current-buffer) coordinates; len_delta is the
// total signed length change since the previous take.

fn span_range(start: usize, end: usize) -> SourceRange {
    SourceRange {
        start: ByteOffset(start),
        end: ByteOffset(end),
    }
}

fn applied_edit(start: usize, end: usize, len_delta: isize) -> AppliedEdit {
    AppliedEdit {
        range: span_range(start, end),
        len_delta,
    }
}

#[test]
fn applied_span_single_insert_and_take_resets() {
    let mut buf = CropBuffer::from_text("hello");
    let mut hist = History::new();
    assert_eq!(hist.take_last_applied(), None, "fresh history: no span");

    hist.insert(&mut buf, ByteOffset(5), " world", ByteOffset(5))
        .expect("insert");
    assert_eq!(buf.text(), "hello world");
    assert_eq!(
        hist.take_last_applied(),
        Some(applied_edit(5, 11, 6)),
        "inserted_range hull, post-edit coords"
    );
    assert_eq!(hist.take_last_applied(), None, "take resets");
}

#[test]
fn applied_span_multiple_inserts_accumulate_hull() {
    let mut buf = CropBuffer::from_text("ab");
    let mut hist = History::new();
    // "aXb": X at [1,2).
    hist.insert(&mut buf, ByteOffset(1), "X", ByteOffset(1))
        .expect("insert X");
    // "YaXb": the earlier X region shifts +1 to [2,3); hull [0,3).
    hist.insert(&mut buf, ByteOffset(0), "Y", ByteOffset(0))
        .expect("insert Y");
    // "YaXbZ": appended at the end; hull grows to [0,5).
    hist.insert(&mut buf, ByteOffset(4), "Z", ByteOffset(4))
        .expect("insert Z");
    assert_eq!(buf.text(), "YaXbZ");
    assert_eq!(
        hist.take_last_applied(),
        Some(applied_edit(0, 5, 3)),
        "hull spans all three inserts, deltas summed"
    );
    assert_eq!(hist.take_last_applied(), None);
}

#[test]
fn applied_span_delete_collapses_to_point() {
    let mut buf = CropBuffer::from_text("hello world");
    let mut hist = History::new();
    hist.delete(&mut buf, span_range(5, 11), ByteOffset(11))
        .expect("delete");
    assert_eq!(buf.text(), "hello");
    assert_eq!(
        hist.take_last_applied(),
        Some(applied_edit(5, 5, -6)),
        "pure deletion: empty point at the deletion start, negative delta"
    );
}

#[test]
fn applied_span_replace_and_zero_delta_replace() {
    let mut buf = CropBuffer::from_text("hello");
    let mut hist = History::new();
    hist.replace(&mut buf, span_range(0, 5), "bye", ByteOffset(0))
        .expect("replace");
    assert_eq!(
        hist.take_last_applied(),
        Some(applied_edit(0, 3, -2)),
        "replacement occupies [0,3) post-edit"
    );
    // Equal-length replacement: delta 0 but still a real span.
    let mut buf = CropBuffer::from_text("abcd");
    hist.replace(&mut buf, span_range(2, 4), "XY", ByteOffset(2))
        .expect("same-length replace");
    assert_eq!(buf.text(), "abXY");
    assert_eq!(hist.take_last_applied(), Some(applied_edit(2, 4, 0)));
}

#[test]
fn applied_span_transaction_later_edit_before_earlier_shifts_hull() {
    // Coordinate-transform correctness: the second member inserts
    // *before* the first member's bytes, so the first member's region
    // moves +5 in post-commit coords. A naive union of the members'
    // era inserted_ranges ([10,12) and [0,5) => [0,12)) would miss
    // bytes [12,17) of the final buffer.
    let mut buf = CropBuffer::from_text("0123456789ABCDEF");
    let mut hist = History::new();
    hist.begin_transaction();
    hist.insert(&mut buf, ByteOffset(10), "XX", ByteOffset(10))
        .expect("insert XX");
    hist.insert(&mut buf, ByteOffset(0), "YYYYY", ByteOffset(0))
        .expect("insert YYYYY");
    assert_eq!(hist.end_transaction(), 2);
    assert_eq!(buf.text(), "YYYYY0123456789XXABCDEF");
    assert_eq!(
        hist.take_last_applied(),
        Some(applied_edit(0, 17, 7)),
        "XX lands at [15,17) post-commit; hull covers both inserts"
    );
}

#[test]
fn applied_span_transaction_later_edit_after_earlier_does_not_shift_it() {
    // The second member inserts *after* the first member's bytes, so
    // the first region must not move. (Adding the Σ-later-deltas
    // unconditionally — the design doc's shorthand — would shift the
    // XX region to [1,3) and miss byte 0; the sequential transform
    // only shifts bytes at/after the later edit.)
    let mut buf = CropBuffer::from_text("0123456789");
    let mut hist = History::new();
    hist.begin_transaction();
    hist.insert(&mut buf, ByteOffset(0), "XX", ByteOffset(0))
        .expect("insert XX");
    hist.insert(&mut buf, ByteOffset(8), "Y", ByteOffset(8))
        .expect("insert Y");
    assert_eq!(hist.end_transaction(), 2);
    assert_eq!(buf.text(), "XX012345Y6789");
    assert_eq!(
        hist.take_last_applied(),
        Some(applied_edit(0, 9, 3)),
        "XX stays [0,2), Y at [8,9); hull [0,9)"
    );
}

#[test]
fn applied_span_transaction_delete_then_insert_at_same_point() {
    // Join-lines shape: delete "\n" at [2,3), then insert " " there.
    // Net delta 0; the hull is the inserted space's range.
    let mut buf = CropBuffer::from_text("ab\ncd");
    let mut hist = History::new();
    hist.begin_transaction();
    hist.delete(&mut buf, span_range(2, 3), ByteOffset(3))
        .expect("delete newline");
    hist.insert(&mut buf, ByteOffset(2), " ", ByteOffset(2))
        .expect("insert space");
    assert_eq!(hist.end_transaction(), 2);
    assert_eq!(buf.text(), "ab cd");
    assert_eq!(hist.take_last_applied(), Some(applied_edit(2, 3, 0)));

    // Undoing the group reverts to the same hull (deltas cancel).
    assert!(hist.undo(&mut buf).expect("undo").is_some());
    assert_eq!(buf.text(), "ab\ncd");
    assert_eq!(hist.take_last_applied(), Some(applied_edit(2, 3, 0)));
}

#[test]
fn applied_span_undo_and_redo_single_change() {
    let mut buf = CropBuffer::from_text("hello");
    let mut hist = History::new();
    hist.insert(&mut buf, ByteOffset(5), "!", ByteOffset(5))
        .expect("insert");
    assert_eq!(hist.take_last_applied(), Some(applied_edit(5, 6, 1)));

    assert!(hist.undo(&mut buf).expect("undo").is_some());
    assert_eq!(buf.text(), "hello");
    assert_eq!(
        hist.take_last_applied(),
        Some(applied_edit(5, 5, -1)),
        "reverted insert collapses to the point it occupied"
    );

    assert!(hist.redo(&mut buf).expect("redo").is_some());
    assert_eq!(buf.text(), "hello!");
    assert_eq!(
        hist.take_last_applied(),
        Some(applied_edit(5, 6, 1)),
        "reapplied insert occupies its range again"
    );
}

#[test]
fn applied_span_undo_and_redo_group_hulls() {
    let mut buf = CropBuffer::from_text("0123456789ABCDEF");
    let mut hist = History::new();
    hist.begin_transaction();
    hist.insert(&mut buf, ByteOffset(10), "XX", ByteOffset(10))
        .expect("insert XX");
    hist.insert(&mut buf, ByteOffset(0), "YYYYY", ByteOffset(0))
        .expect("insert YYYYY");
    hist.end_transaction();
    assert_eq!(hist.take_last_applied(), Some(applied_edit(0, 17, 7)));

    // Undo: the YYYYY removal collapses to point 0, the XX removal
    // (at 10..12 in the partially-reverted buffer, i.e. post-undo
    // point 10 after the -5 shift from the first revert) — hull
    // [0,10), total delta -7.
    assert!(hist.undo(&mut buf).expect("undo").is_some());
    assert_eq!(buf.text(), "0123456789ABCDEF");
    assert_eq!(hist.take_last_applied(), Some(applied_edit(0, 10, -7)));

    // Redo replays the group forward: same hull as the original commit.
    assert!(hist.redo(&mut buf).expect("redo").is_some());
    assert_eq!(buf.text(), "YYYYY0123456789XXABCDEF");
    assert_eq!(hist.take_last_applied(), Some(applied_edit(0, 17, 7)));
}

#[test]
fn applied_span_take_then_edit_then_undo() {
    // The accumulator spans a take boundary correctly: edits drained
    // by a take are excluded; a later insert+undo pair nets to delta
    // 0 at the touched point.
    let mut buf = CropBuffer::from_text("abcd");
    let mut hist = History::new();
    hist.insert(&mut buf, ByteOffset(2), "X", ByteOffset(2))
        .expect("insert X");
    assert_eq!(
        hist.take_last_applied(),
        Some(applied_edit(2, 3, 1)),
        "drained span describes the X insert"
    );
    hist.insert(&mut buf, ByteOffset(0), "YY", ByteOffset(0))
        .expect("insert YY");
    assert!(hist.undo(&mut buf).expect("undo YY").is_some());
    assert_eq!(buf.text(), "abXcd");
    assert_eq!(
        hist.take_last_applied(),
        Some(applied_edit(0, 0, 0)),
        "only the YY insert+undo since the take"
    );
}

#[test]
fn applied_span_clear_resets_and_history_stays_usable() {
    let mut buf = CropBuffer::from_text("x");
    let mut hist = History::new();
    hist.insert(&mut buf, ByteOffset(1), "y", ByteOffset(1))
        .expect("insert y");
    hist.clear();
    assert_eq!(
        hist.take_last_applied(),
        None,
        "post-clear take is None (whole-buffer), not a stale span"
    );
    hist.insert(&mut buf, ByteOffset(2), "z", ByteOffset(2))
        .expect("insert z after clear");
    assert_eq!(hist.take_last_applied(), Some(applied_edit(2, 3, 1)));
}

#[test]
fn applied_span_noop_and_empty_transaction_create_none() {
    let mut buf = CropBuffer::from_text("x");
    let mut hist = History::new();
    // Empty transaction.
    hist.begin_transaction();
    assert_eq!(hist.end_transaction(), 0);
    assert_eq!(hist.take_last_applied(), None);
    // Transaction containing only a noop edit.
    hist.begin_transaction();
    hist.insert(&mut buf, ByteOffset(1), "", ByteOffset(1))
        .expect("empty insert in txn");
    assert_eq!(hist.end_transaction(), 0);
    assert_eq!(hist.take_last_applied(), None);
    // Noop record / empty insert / empty delete outside a transaction.
    hist.record(Change {
        range: SourceRange::point(ByteOffset(1)),
        deleted: String::new(),
        inserted: String::new(),
        cursor_before: ByteOffset(1),
    });
    hist.insert(&mut buf, ByteOffset(1), "", ByteOffset(1))
        .expect("empty insert");
    hist.delete(&mut buf, SourceRange::point(ByteOffset(1)), ByteOffset(1))
        .expect("empty delete");
    assert_eq!(hist.take_last_applied(), None, "noops create no span");
    // Undo/redo with nothing to do applies nothing.
    assert!(hist.undo(&mut buf).expect("undo none").is_none());
    assert!(hist.redo(&mut buf).expect("redo none").is_none());
    assert_eq!(hist.take_last_applied(), None);
    assert_eq!(buf.text(), "x");
}

#[test]
fn applied_span_failed_undo_and_redo_clear_accumulator() {
    // Failed undo (buffer too short for the recorded range): the
    // accumulator is cleared so consumers fall back to whole-buffer.
    let mut hist = History::new();
    hist.record(Change {
        range: SourceRange {
            start: ByteOffset(90),
            end: ByteOffset(90),
        },
        deleted: String::new(),
        inserted: "nope".to_owned(),
        cursor_before: ByteOffset(90),
    });
    let mut short = CropBuffer::from_text("short");
    assert!(hist.undo(&mut short).is_err());
    assert!(hist.can_undo(), "step preserved, as before");
    assert_eq!(hist.take_last_applied(), None, "cleared on Err");

    // Failed redo likewise, then a successful retry repopulates.
    let mut buf = CropBuffer::from_text("hello");
    let mut hist = History::new();
    hist.insert(&mut buf, ByteOffset(5), " world", ByteOffset(5))
        .expect("insert");
    assert!(hist.undo(&mut buf).expect("undo").is_some());
    // Accumulator now holds the undo span; a failed redo must clear it.
    let mut hi = CropBuffer::from_text("hi");
    assert!(hist.redo(&mut hi).is_err());
    assert!(hist.can_redo(), "step preserved, as before");
    assert_eq!(hist.take_last_applied(), None, "cleared on Err");
    assert!(hist.redo(&mut buf).expect("retry redo").is_some());
    assert_eq!(buf.text(), "hello world");
    assert_eq!(hist.take_last_applied(), Some(applied_edit(5, 11, 6)));
}

#[test]
fn applied_span_open_transaction_rejection_and_discard_keep_span() {
    let mut buf = CropBuffer::from_text("x");
    let mut hist = History::new();
    hist.begin_transaction();
    hist.insert(&mut buf, ByteOffset(1), "z", ByteOffset(1))
        .expect("txn insert");
    // Rejected before any buffer access: no edit applied, span kept.
    assert_eq!(
        hist.undo(&mut buf),
        Err(HistoryError::OpenTransaction { operation: "undo" })
    );
    assert_eq!(
        hist.take_last_applied(),
        Some(applied_edit(1, 2, 1)),
        "the txn insert really happened; its span survives"
    );
    // Discarding drops undoability, not the span.
    assert_eq!(hist.discard_open_transaction(), 1);
    hist.begin_transaction();
    hist.insert(&mut buf, ByteOffset(2), "q", ByteOffset(2))
        .expect("txn insert q");
    assert_eq!(hist.discard_open_transaction(), 1);
    assert_eq!(buf.text(), "xzq");
    assert_eq!(hist.take_last_applied(), Some(applied_edit(2, 3, 1)));
    assert!(!hist.can_undo(), "discarded edits are not undoable");
}

#[test]
fn applied_span_failed_buffer_edit_creates_no_span() {
    let mut buf = CropBuffer::from_text("x");
    let mut hist = History::new();
    assert!(
        hist.insert(&mut buf, ByteOffset(99), "y", ByteOffset(99))
            .is_err()
    );
    assert!(
        hist.delete(&mut buf, span_range(0, 99), ByteOffset(0))
            .is_err()
    );
    assert!(
        hist.replace(&mut buf, span_range(5, 9), "y", ByteOffset(5))
            .is_err()
    );
    assert_eq!(hist.take_last_applied(), None);
}

#[test]
fn applied_span_zero_limit_still_reports_span() {
    // Limit 0 retains no undo step, but the edit still happened, so
    // its span is still reported.
    let mut buf = CropBuffer::from_text("x");
    let mut hist = History::with_limit(0);
    hist.insert(&mut buf, ByteOffset(1), "y", ByteOffset(1))
        .expect("insert");
    assert!(!hist.can_undo());
    assert_eq!(hist.take_last_applied(), Some(applied_edit(1, 2, 1)));
}
