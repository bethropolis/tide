//! Tests for the click-and-edit-mode plan (single-click open;
//! the former `Ctrl+R` edit-mode toggle was removed — `i` enters
//! Insert and `Esc` exits it). The file began as repro tests
//! written before any behaviour change: pins showing a bound
//! markdown file and a session restore both stay Normal, plus
//! desired-behaviour tests for single-click open and
//! force-Normal on open (ruling A). Later tests cover the plan
//! edge cases around directory toggles, refused opens,
//! already-bound files, read-only files, and modal overlays.
//!
//! Helpers duplicate the small ones in `tests.rs` (that module's
//! private helpers are not reachable from here).

use std::path::PathBuf;

use tide_buffer_crop::CropBuffer;
use tide_explorer::ExplorerTree;
use tide_markdown_pulldown::PulldownParser;
use tide_session::{DocumentViewState, Session};
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, Modifiers, TerminalEvent};
use tide_types::ByteOffset;

use crate::{App, EditorMode, PaneFocus};

type TestApp = App<CropBuffer, PulldownParser>;

const RICH_SOURCE: &str = "# Title\n\nHello **bold** world.\n";

fn make_app(source: &str) -> TestApp {
    App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        None,
        40,
        10,
    )
    .expect("app")
}

/// App bound to a (fake, never read) path: starts in Normal mode
/// (`app.rs` owner decision).
fn make_named_app(source: &str, path: PathBuf) -> TestApp {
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

fn shift_key(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(
        code,
        Modifiers::from_bits(0).union(Modifiers::SHIFT),
    ))
}

fn mouse_down(column: u16, row: u16) -> TerminalEvent {
    TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
        kind: tide_terminal_api::MouseEventKind::Down(tide_terminal_api::MouseButton::Left),
        column,
        row,
        modifiers: Modifiers::from_bits(0),
    })
}

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "tide-click-edit-test-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

/// All rendered model span text, line by line. Raw/revealed source
/// shows up verbatim here (`# Title`, `**bold**`); rich rendering
/// strips the markers.
fn joined_model_text(app: &TestApp) -> String {
    app.view()
        .model
        .lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Plan §1, first half: a bound `.md` via `App::new(path)` starts
/// Normal, and a body click neither changes the mode nor reveals
/// raw source. (Pins the "not reproduced" finding; expected PASS
/// already at HEAD.)
#[test]
fn repro_bound_md_open_and_body_click_stay_normal_and_rich() {
    let mut app = make_named_app(RICH_SOURCE, PathBuf::from("/work/doc.md"));
    assert_eq!(app.mode(), EditorMode::Normal, "bound file starts Normal");
    let before = joined_model_text(&app);
    assert!(before.contains("Title"), "rich heading: {before:?}");
    assert!(
        !before.contains("# Title") && !before.contains("**bold**"),
        "rich at open, no raw markers: {before:?}"
    );

    // Body click into the heading row (cell 3 -> 't' of "Title",
    // one content-pad cell in; cf. `mouse_click_places_cursor...`).
    app.handle_event(mouse_down(3, 0)).expect("body click");
    assert_eq!(
        app.mode(),
        EditorMode::Normal,
        "body click must not edit-mode"
    );
    assert!(app.cursor_byte() > 0, "click placed the cursor");
    let after = joined_model_text(&app);
    assert!(
        !after.contains("# Title") && !after.contains("**bold**"),
        "still rich after body click in Normal: {after:?}"
    );
}

/// Plan §1, second half: session restore must not resurrect Insert
/// mode for a bound file. `DocumentViewState` carries only
/// cursor/anchor/scroll (no mode field), and `with_restored_session`
/// forces Normal — so this is expected PASS already at HEAD.
#[test]
fn repro_session_restore_keeps_bound_file_normal() {
    let path = PathBuf::from("/work/doc.md");
    let mut session = Session::new();
    session.open(path.clone());
    let mut view = DocumentViewState::new(path.clone());
    view.cursor_byte = ByteOffset(5);
    session.set_view_state(view);

    let mut app = make_named_app("abcd efgh", path.clone());
    app.handle_event(key(KC::Char('i'))).expect("enter insert");
    assert_eq!(app.mode(), EditorMode::Insert);

    let app = app.with_restored_session(session);
    assert_eq!(
        app.mode(),
        EditorMode::Normal,
        "restored bound file must start Normal"
    );
    assert_eq!(app.cursor_byte(), 5, "cursor view state is still restored");
}

/// Plan step 2 / §4: a SINGLE click on an unselected explorer file
/// row opens it, selects it, and focuses the document pane.
#[test]
fn repro_single_click_on_unselected_file_opens_it() {
    let dir = unique_temp_dir("single-click");
    let a = dir.join("a.md");
    let b = dir.join("b.md");
    std::fs::write(&a, "aaa").expect("write a");
    std::fs::write(&b, "bbb").expect("write b");
    let tree = ExplorerTree::build(dir.clone(), [(a.clone(), false), (b.clone(), false)]);
    let mut app = make_named_app("aaa", a.clone()).with_explorer(tree);
    assert_eq!(app.mode(), EditorMode::Normal);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // b.md is drawn on row 2 (row 0 header, a.md row 1) and is NOT
    // the initially selected row.
    app.handle_event(mouse_down(0, 2))
        .expect("single click on b");

    assert_eq!(
        app.path(),
        Some(&b),
        "single click must open b.md (focus={:?}, buffer={:?})",
        app.focus(),
        app.buffer_text()
    );
    assert_eq!(app.buffer_text(), "bbb");
    assert_eq!(app.focus(), PaneFocus::Document, "open focuses document");
    assert_eq!(app.mode(), EditorMode::Normal, "mode unchanged by open");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Root-cause variant found while tracing plan §1: the
/// directory-launch path (`tide-bootstrap`: dir arg -> path `None`
/// -> unnamed buffer starts Insert) followed by opening a `.md`
/// keeps Insert — `open_file` only forces Normal for read-only
/// kinds — so `refresh` sets `reveal_active_block` and the cursor
/// block renders raw on open. This is the "raw markdown on
/// open" report. Plan ambiguity resolved by ruling A (2026-12-13),
/// which supersedes §4's "mode unchanged": a successfully opened
/// file always lands in Normal.
#[test]
fn repro_opening_md_from_unnamed_insert_buffer_shows_rich_not_raw() {
    let dir = unique_temp_dir("insert-open");
    let md = dir.join("doc.md");
    std::fs::write(&md, RICH_SOURCE).expect("write doc");
    let tree = ExplorerTree::build(dir.clone(), [(md.clone(), false)]);
    let mut app = make_app("").with_explorer(tree);
    assert_eq!(
        app.mode(),
        EditorMode::Insert,
        "dir-launch unnamed buffer starts Insert"
    );
    app.handle_event(ctrl_key('e')).expect("open explorer");
    app.focus_explorer();
    app.handle_event(key(KC::Enter)).expect("enter opens doc");

    let joined = joined_model_text(&app);
    assert_eq!(
        app.mode(),
        EditorMode::Normal,
        "opening a bound .md should not leave the cursor block raw; \
         model text: {joined:?}"
    );
    assert!(
        !joined.contains("# Title") && !joined.contains("**bold**"),
        "rich, not raw, after open: {joined:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `Ctrl+R` is unbound (removed): it must not toggle the mode in
/// either editor mode, nor insert an `r`, in the document pane.
#[test]
fn ctrl_r_is_unbound_in_both_modes() {
    let mut app = make_named_app("hello world", PathBuf::from("/work/doc.md"));
    assert_eq!(app.mode(), EditorMode::Normal);
    app.handle_event(ctrl_key('r')).expect("ctrl+r in normal");
    assert_eq!(
        app.mode(),
        EditorMode::Normal,
        "Ctrl+R does not enter Insert"
    );
    assert_eq!(app.buffer_text(), "hello world", "Ctrl+R is not text");

    app.handle_event(key(KC::Char('i')))
        .expect("enter insert via i");
    assert_eq!(app.mode(), EditorMode::Insert);
    app.handle_event(ctrl_key('r')).expect("ctrl+r in insert");
    assert_eq!(
        app.mode(),
        EditorMode::Insert,
        "Ctrl+R does not exit Insert"
    );
    assert_eq!(app.buffer_text(), "hello world", "Ctrl+R inserts no text");
}

/// Plan §4 / ruling B: a single click on an unselected directory row
/// selects it, toggles it open, and keeps focus on the explorer.
#[test]
fn single_click_on_unselected_dir_toggles_and_keeps_explorer_focus() {
    let dir = unique_temp_dir("dir-click");
    let sub1 = dir.join("sub1");
    let sub2 = dir.join("sub2");
    std::fs::create_dir_all(&sub1).expect("mkdir sub1");
    std::fs::create_dir_all(&sub2).expect("mkdir sub2");
    std::fs::write(sub1.join("one.md"), "one").expect("write one");
    std::fs::write(sub2.join("two.md"), "two").expect("write two");
    let tree = ExplorerTree::build(
        dir.clone(),
        [(sub1.join("one.md"), false), (sub2.join("two.md"), false)],
    );
    let mut app = make_app("orig").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // Directories sort first: sub1 row 1 (initially selected),
    // sub2 row 2 (unselected).
    app.handle_event(mouse_down(0, 2))
        .expect("single click sub2");

    assert_eq!(app.view().overlay.sidebar_selected, 1, "sub2 selected");
    assert!(
        app.explorer_expansion().is_expanded(&sub2),
        "single click toggles sub2 open"
    );
    assert_eq!(
        app.focus(),
        PaneFocus::Explorer,
        "dir toggle keeps explorer focus"
    );
    assert_eq!(app.buffer_text(), "orig", "toggling must not open/edit");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Plan §4: a refused open (dirty-buffer guard) keeps explorer
/// focus, leaves buffer/path/mode untouched, and surfaces the
/// refusal status.
#[test]
fn single_click_refused_open_keeps_explorer_focus_and_status() {
    let dir = unique_temp_dir("refused-click");
    let a = dir.join("a.md");
    let b = dir.join("b.md");
    std::fs::write(&a, "aaa").expect("write a");
    std::fs::write(&b, "bbb").expect("write b");
    let tree = ExplorerTree::build(dir.clone(), [(a.clone(), false), (b.clone(), false)]);
    let mut app = make_named_app("aaa", a.clone()).with_explorer(tree);
    // Dirty the bound buffer (Insert typing), then click b.md.
    app.handle_event(key(KC::Char('i'))).expect("enter insert");
    app.handle_event(key(KC::Char('x'))).expect("type x");
    assert_eq!(app.buffer_text(), "xaaa");
    app.handle_event(ctrl_key('e')).expect("open explorer");
    app.handle_event(mouse_down(0, 2)).expect("single click b");

    assert_eq!(app.focus(), PaneFocus::Explorer, "refusal keeps focus");
    assert_eq!(app.path(), Some(&a), "refusal does not rebind");
    assert_eq!(app.buffer_text(), "xaaa", "refusal does not reload");
    assert_eq!(
        app.mode(),
        EditorMode::Insert,
        "failed opens change nothing, mode included"
    );
    assert!(
        app.status().contains("Unsaved changes"),
        "refusal status shown: {:?}",
        app.status()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Plan §4: clicking the already-open bound file only focuses the
/// document — no re-open/reload, so unsaved edits survive.
#[test]
fn single_click_on_already_bound_file_focuses_only_and_keeps_edits() {
    let dir = unique_temp_dir("bound-click");
    let a = dir.join("a.md");
    std::fs::write(&a, "aaa").expect("write a");
    let tree = ExplorerTree::build(dir.clone(), [(a.clone(), false)]);
    let mut app = make_named_app("aaa", a.clone()).with_explorer(tree);
    app.handle_event(key(KC::Char('i'))).expect("enter insert");
    app.handle_event(key(KC::Char('x'))).expect("type x");
    assert_eq!(app.buffer_text(), "xaaa");
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // a.md is the only entry, drawn on row 1 and already bound.
    app.handle_event(mouse_down(0, 1)).expect("click bound a");

    assert_eq!(app.focus(), PaneFocus::Document, "bound click focuses doc");
    assert_eq!(app.path(), Some(&a));
    assert_eq!(
        app.buffer_text(),
        "xaaa",
        "already-bound click must not reload from disk"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `Ctrl+R` is unbound with the explorer pane focused too (the
/// former ruling-B toggle was removed with the key).
#[test]
fn ctrl_r_is_unbound_while_explorer_focused() {
    let mut app = make_named_app("hello world", PathBuf::from("/work/doc.md"));
    app.handle_event(ctrl_key('e')).expect("open explorer");
    app.focus_explorer();
    assert_eq!(app.focus(), PaneFocus::Explorer);

    app.handle_event(ctrl_key('r')).expect("ctrl+r in explorer");
    assert_eq!(app.mode(), EditorMode::Normal, "Ctrl+R toggles nothing");
    assert_eq!(app.focus(), PaneFocus::Explorer, "focus untouched");
    assert_eq!(app.buffer_text(), "hello world", "Ctrl+R is not text");
}

/// Esc in Insert (entered via `i`, the surviving entry key)
/// keeps cursor and selection exactly.
#[test]
fn esc_in_insert_keeps_cursor_and_selection() {
    let setup = |app: &mut TestApp| {
        app.handle_event(key(KC::Right)).expect("right");
        app.handle_event(key(KC::Right)).expect("right");
        app.handle_event(key(KC::Right)).expect("right");
        app.handle_event(key(KC::Char('i'))).expect("to insert");
        assert_eq!(app.mode(), EditorMode::Insert);
        app.handle_event(shift_key(KC::Left)).expect("extend left");
    };
    let sel = |app: &TestApp| {
        app.selection()
            .map(|range| (range.start.get(), range.end.get()))
    };

    let mut esc_app = make_named_app("hello world", PathBuf::from("/work/doc.md"));
    setup(&mut esc_app);
    let esc_cursor = esc_app.cursor_byte();
    let esc_selection = sel(&esc_app);
    assert!(esc_selection.is_some(), "setup must leave a selection");
    esc_app
        .handle_event(key(KC::Esc))
        .expect("esc exits insert");
    assert_eq!(esc_app.mode(), EditorMode::Normal);
    assert_eq!(esc_app.cursor_byte(), esc_cursor);
    assert_eq!(sel(&esc_app), esc_selection, "Esc keeps the selection");
}
