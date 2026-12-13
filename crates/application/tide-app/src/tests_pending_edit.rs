//! Incremental-reparse pending-edit tests
//! (`docs/architecture/incremental-reparse.md` §3.1/§5).
//!
//! Slice-4 migration (flagged per the slice-4 brief): slice 1
//! stashed the folded span in `App::pending_edit` across
//! refreshes (tests observed the accumulated hull via
//! `take_pending_edit` after the fact). Slice 4 consumes the span
//! in the *same* refresh that folds it (`refresh_inner` folds,
//! then immediately takes, before parsing — `len_delta` is
//! relative to the buffer at last consumption, and the document
//! revision advances every refresh), so cross-refresh accumulation
//! no longer occurs in production and there is nothing span-shaped
//! left for a test to observe after a typing refresh. The tests
//! below are therefore rewritten to the new contract: each
//! edit-driving refresh leaves `pending_edit == None`
//! (consumption), and the *document* — the only remaining
//! observable — still matches a fresh whole-parse app (the
//! `tests_incremental` oracle pattern, locally inlined). The
//! accessor primitive itself (`take_pending_edit` returns and
//! clears) is still covered directly by manually stashing a span.
//! Tests that held under both contracts (cursor-only refresh has
//! no span; wholesale open/reload resets) keep their assertions.
//! Kept separate from `tests.rs` (which must stay unmodified).

use std::path::PathBuf;

use tide_buffer_crop::CropBuffer;
use tide_history::AppliedEdit;
use tide_markdown_pulldown::PulldownParser;
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, Modifiers, TerminalEvent};
use tide_types::{ByteOffset, SourceRange};

use crate::App;

fn make_app(source: &str) -> App<CropBuffer, PulldownParser> {
    App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        None,
        40,
        10,
    )
    .expect("app")
}

fn make_named_app(source: &str, path: PathBuf) -> App<CropBuffer, PulldownParser> {
    App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        Some(path),
        40,
        10,
    )
    .expect("named app")
}

fn key(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(code, Modifiers::from_bits(0)))
}

fn ctrl_key(c: char) -> TerminalEvent {
    TerminalEvent::Key(KE::press(
        KC::Char(c),
        Modifiers::from_bits(0).union(Modifiers::CONTROL),
    ))
}

fn type_char(app: &mut App<CropBuffer, PulldownParser>, c: char) {
    app.handle_event(key(KC::Char(c))).expect("type char");
}

/// Slice-4 oracle (local `tests_incremental` pattern): the edited
/// app's document must equal a fresh app's whole parse of the same
/// text, block for block including ids. Revisions legitimately
/// differ (the fresh app never edited), so the fresh document's
/// revision is normalised to the edited app's before comparing —
/// every other field is compared exactly.
fn assert_document_matches_fresh(app: &App<CropBuffer, PulldownParser>) {
    let fresh = make_app(&app.buffer_text());
    let mut expected = fresh.document.clone();
    expected.revision = app.document.revision;
    assert_eq!(
        app.document,
        expected,
        "document diverged from fresh whole parse of {:?}",
        app.buffer_text()
    );
}

/// Asserts the typing refresh consumed its span: nothing is left
/// stashed for the next refresh to misinterpret.
fn assert_consumed(app: &mut App<CropBuffer, PulldownParser>) {
    assert!(
        app.take_pending_edit().is_none(),
        "the edit's refresh must fold+take its span (slice 4 consumption)"
    );
}

/// Asserts the exact `(range.start, range.end, len_delta)` triple.
fn assert_span(edit: AppliedEdit, start: usize, end: usize, len_delta: isize) {
    assert_eq!(
        (edit.range.start.get(), edit.range.end.get(), edit.len_delta),
        (start, end, len_delta)
    );
}

fn take_span(app: &mut App<CropBuffer, PulldownParser>) -> AppliedEdit {
    app.take_pending_edit().expect("pending edit span")
}

/// A fabricated span for the accessor/reset primitives below: post
/// slice 4 only a span stashed *without* an intervening refresh
/// can sit in `pending_edit` between refreshes, so tests stash one
/// manually to exercise `take_pending_edit` and the wholesale
/// resets non-vacuously.
fn manual_span(start: usize, end: usize, len_delta: isize) -> AppliedEdit {
    AppliedEdit {
        range: SourceRange {
            start: ByteOffset(start),
            end: ByteOffset(end),
        },
        len_delta,
    }
}

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "tide-app-test-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

/// MIGRATED (slice 4): was
/// `typing_char_leaves_pending_edit_covering_inserted_byte`,
/// asserting the stashed span `(0, 1, +1)` after the insert. The
/// refresh now folds+takes that span itself, so the observable
/// contract is consumption + a correct document.
#[test]
fn typing_char_refresh_consumes_pending_edit() {
    let mut app = make_app("");
    type_char(&mut app, 'a');
    assert_eq!(app.buffer_text(), "a");
    assert_consumed(&mut app);
    assert_document_matches_fresh(&app);
}

/// MIGRATED (slice 4): the production path no longer leaves a span
/// for the accessor to return after a typing refresh (asserted
/// first); the accessor primitive (returns + clears) is covered
/// by stashing a span manually, as only an unrefreshed stash can
/// exist between refreshes now.
#[test]
fn take_pending_edit_returns_and_clears() {
    let mut app = make_app("x");
    app.handle_event(key(KC::End)).expect("end");
    type_char(&mut app, 'y');
    assert!(
        app.pending_edit.is_none(),
        "typing refresh consumed its span"
    );
    app.pending_edit = Some(manual_span(1, 2, 1));
    assert!(app.pending_edit.is_some());
    assert_span(take_span(&mut app), 1, 2, 1);
    assert!(
        app.pending_edit.is_none(),
        "accessor must clear the stashed span"
    );
    assert!(
        app.take_pending_edit().is_none(),
        "a second take finds nothing"
    );
}

#[test]
fn cursor_only_refresh_leaves_pending_edit_none() {
    let mut app = make_app("ab\n");
    // Construction's refresh and cursor moves record no edits, so
    // there is nothing to fold.
    assert!(app.take_pending_edit().is_none());
    app.handle_event(key(KC::End)).expect("end");
    app.handle_event(key(KC::Left)).expect("left");
    assert!(
        app.take_pending_edit().is_none(),
        "cursor-only refreshes must not invent a span"
    );
}

/// MIGRATED (slice 4): was `backspace_leaves_point_span_at_deletion_site`,
/// asserting the stashed point span `(1, 1, -1)`.
#[test]
fn backspace_refresh_consumes_pending_edit() {
    let mut app = make_app("ab");
    app.handle_event(key(KC::End)).expect("end");
    app.handle_event(key(KC::Backspace)).expect("backspace");
    assert_eq!(app.buffer_text(), "a");
    assert_consumed(&mut app);
    assert_document_matches_fresh(&app);
}

/// MIGRATED (slice 4): was
/// `forward_delete_leaves_point_span_at_cursor`, asserting the
/// stashed point span `(0, 0, -1)`.
#[test]
fn forward_delete_refresh_consumes_pending_edit() {
    let mut app = make_app("ab");
    app.handle_event(key(KC::Delete)).expect("delete");
    assert_eq!(app.buffer_text(), "b");
    assert_consumed(&mut app);
    assert_document_matches_fresh(&app);
}

/// MIGRATED (slice 4): was `task_toggle_leaves_marker_span`,
/// asserting the stashed marker span `(3, 4, 0)`.
#[test]
fn task_toggle_refresh_consumes_pending_edit() {
    let mut app = make_app("- [ ] todo\n");
    app.handle_event(ctrl_key('t')).expect("toggle task");
    assert_eq!(app.buffer_text(), "- [x] todo\n");
    assert_consumed(&mut app);
    assert_document_matches_fresh(&app);
}

/// MIGRATED (slice 4): was `undo_and_redo_spans_cover_the_reverted_region`,
/// asserting each stashed insert/undo/redo span. Each of those
/// refreshes now consumes its own span; the document must still
/// track the reverted/reapplied text exactly (this also exercises
/// the windowed attempt on undo/redo hulls via the oracle).
#[test]
fn undo_and_redo_refreshes_consume_pending_edit() {
    let mut app = make_app("");
    type_char(&mut app, 'x');
    assert_consumed(&mut app);
    assert_document_matches_fresh(&app);

    app.handle_event(ctrl_key('z')).expect("undo");
    assert_eq!(app.buffer_text(), "");
    assert_consumed(&mut app);
    assert_document_matches_fresh(&app);

    app.handle_event(ctrl_key('y')).expect("redo");
    assert_eq!(app.buffer_text(), "x");
    assert_consumed(&mut app);
    assert_document_matches_fresh(&app);
}

/// MIGRATED (slice 4): was `empty_undo_does_not_lose_pending_span`.
/// That contract is obsolete: the insert's span was already
/// consumed by its own refresh, so there is no cross-refresh span
/// for an empty undo to lose — and an empty undo (which applies
/// nothing) must not resurrect or invent one.
#[test]
fn empty_undo_after_consumed_edits_leaves_no_pending_span() {
    let mut app = make_app("");
    type_char(&mut app, 'x');
    app.handle_event(ctrl_key('z')).expect("undo");
    app.handle_event(ctrl_key('z')).expect("empty undo");
    assert_eq!(app.buffer_text(), "");
    assert_consumed(&mut app);
    assert_document_matches_fresh(&app);
}

/// MIGRATED (slice 4): was `successive_typing_accumulates_union_hull`,
/// asserting one take returned the union `(0, 2, +2)` of both
/// inserts. Accumulation across refreshes no longer happens in
/// production: each typing refresh consumes its own span, so the
/// second insert's delta is relative to the buffer/document the
/// first refresh adopted.
#[test]
fn successive_typing_refreshes_each_consume_span() {
    let mut app = make_app("");
    type_char(&mut app, 'a');
    assert_consumed(&mut app);
    type_char(&mut app, 'b');
    assert_eq!(app.buffer_text(), "ab");
    assert_consumed(&mut app);
    assert_document_matches_fresh(&app);
}

/// MIGRATED (slice 4): was
/// `disjoint_edits_accumulate_conservative_superset_hull`,
/// asserting an accumulated `(0, 4, +2)` superset. Each disjoint
/// edit's refresh now consumes its own span against the document
/// it just adopted; no superset hull is carried (the fold's union
/// branch remains only as a defensive path for a span stashed
/// without an intervening refresh).
#[test]
fn disjoint_edits_each_refresh_consumes_span() {
    let mut app = make_app("XY");
    app.handle_event(key(KC::End)).expect("end");
    type_char(&mut app, 'a');
    assert_eq!(app.buffer_text(), "XYa");
    assert_consumed(&mut app);
    app.handle_event(key(KC::Home)).expect("home");
    type_char(&mut app, 'b');
    assert_eq!(app.buffer_text(), "bXYa");
    assert_consumed(&mut app);
    assert_document_matches_fresh(&app);
}

/// MIGRATED precondition (slice 4): the typing refresh consumes
/// its span and `save` leaves none — was `pending_edit.is_some()`
/// at both points. The wholesale-reset assertion itself is
/// unchanged and still holds; a span is stashed manually before
/// the open so the reset is exercised non-vacuously (post slice 4
/// no production path leaves one between refreshes).
#[test]
fn open_file_resets_pending_edit() {
    let dir = unique_temp_dir("pending-open");
    let main = dir.join("main.md");
    let other = dir.join("other.md");
    std::fs::write(&other, "other\n").expect("write other");

    let mut app = make_named_app("main\n", main);
    // Bound files start in Normal; enter Insert and type — the
    // typing refresh consumes its span — then save (a clean save
    // point is required for `open_file` to proceed).
    app.handle_event(key(KC::Char('i'))).expect("insert mode");
    type_char(&mut app, 'x');
    assert!(
        app.pending_edit.is_none(),
        "typing refresh must consume its span"
    );
    app.save().expect("save");
    assert!(
        app.pending_edit.is_none(),
        "save must not leave a stale span"
    );
    app.pending_edit = Some(manual_span(0, 1, 1));

    assert!(app.open_file(other).expect("open other"));
    assert_eq!(app.buffer_text(), "other\n");
    assert!(
        app.take_pending_edit().is_none(),
        "wholesale open must reset the pending span (whole-doc)"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// MIGRATED precondition (slice 4): as `open_file_resets_pending_edit`
/// — the typing refresh consumes its span; the reload reset is
/// exercised with a manually stashed span and still holds.
#[test]
fn handle_external_change_resets_pending_edit() {
    let dir = unique_temp_dir("pending-reload");
    let main = dir.join("main.md");
    std::fs::write(&main, "v1\n").expect("write v1");

    let mut app = make_named_app("v1\n", main.clone());
    app.handle_event(key(KC::Char('i'))).expect("insert mode");
    type_char(&mut app, 'x');
    assert!(
        app.pending_edit.is_none(),
        "typing refresh must consume its span"
    );
    app.save().expect("save");
    app.pending_edit = Some(manual_span(0, 1, 1));

    // Different length so the (mtime, len) fingerprint differs
    // even within the same mtime tick.
    std::fs::write(&main, "v2-longer\n").expect("write v2");
    app.handle_external_change().expect("reload");
    assert_eq!(app.buffer_text(), "v2-longer\n");
    assert!(
        app.take_pending_edit().is_none(),
        "wholesale reload must reset the pending span (whole-doc)"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
