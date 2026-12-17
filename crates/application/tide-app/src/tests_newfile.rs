//! New-file / Save-As prompt tests (plan §1.3): `Ctrl+N` and
//! `Ctrl+S`-on-unnamed flows, refusals, and modal precedence.
//! Helpers duplicate the small ones in `tests.rs` (that module's
//! private helpers are not reachable from here).

use std::path::PathBuf;

use tide_buffer_crop::CropBuffer;
use tide_explorer::ExplorerTree;
use tide_markdown_pulldown::PulldownParser;
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, Modifiers, TerminalEvent};

use crate::{App, EditorMode, PaneFocus};

type TestApp = App<CropBuffer, PulldownParser>;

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

fn key(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(code, Modifiers::from_bits(0)))
}

fn ctrl_key(c: char) -> TerminalEvent {
    TerminalEvent::Key(KE::press(
        KC::Char(c),
        Modifiers::from_bits(0).union(Modifiers::CONTROL),
    ))
}

fn type_chars(app: &mut TestApp, text: &str) {
    for c in text.chars() {
        app.handle_event(key(KC::Char(c))).expect("type char");
    }
}

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "tide-newfile-test-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

/// Backspaces the prompt text away (there is no select-all/cursor
/// editing in the prompt — Backspace from the end is the whole
/// editing model, as in find).
fn clear_prompt(app: &mut TestApp) {
    while app
        .newfile
        .as_ref()
        .is_some_and(|state| !state.query.is_empty())
    {
        app.handle_event(key(KC::Backspace)).expect("backspace");
    }
}

fn prompt_query(app: &TestApp) -> String {
    app.newfile
        .as_ref()
        .map_or_else(String::new, |state| state.query.clone())
}

#[test]
fn filesystem_session_requires_a_file_before_insert() {
    let dir = unique_temp_dir("named-editing");
    let mut app = TestApp::new_file_editor(
        CropBuffer::from_text(""),
        PulldownParser::new(),
        None,
        80,
        24,
    )
    .expect("file editor")
    .with_explorer(ExplorerTree::new(dir.clone()));
    assert_eq!(app.mode(), EditorMode::Normal);
    let view = app.view();
    let hints = &view
        .overlay
        .empty_state
        .as_ref()
        .expect("welcome screen")
        .hints;
    assert_eq!(hints[0].0, "Ctrl+N");
    assert!(hints.iter().all(|(key, _)| key != "i" && key != "Type"));

    type_chars(&mut app, "xyz");
    app.handle_event(TerminalEvent::Paste("clipboard".into()))
        .expect("paste");
    assert!(app.buffer_text().is_empty());
    for key_char in ['i', 'a', 'I', 'A', 'o', 'O'] {
        app.handle_event(key(KC::Char(key_char)))
            .expect("attempt insert");
        assert!(app.is_newfile_open());
        assert_eq!(app.mode(), EditorMode::Normal);
        assert!(app.path().is_none());
        app.handle_event(key(KC::Esc)).expect("cancel");
    }

    app.handle_event(ctrl_key('n')).expect("new file");
    app.handle_event(key(KC::Enter)).expect("create file");
    let target = dir.join("untitled.md");
    assert_eq!(app.path(), Some(&target));
    assert!(target.is_file());
    assert_eq!(app.mode(), EditorMode::Normal);
    app.handle_event(key(KC::Char('i'))).expect("enter insert");
    assert_eq!(app.mode(), EditorMode::Insert);
    type_chars(&mut app, "hello");
    assert_eq!(app.buffer_text(), "hello");
    std::fs::remove_dir_all(dir).expect("remove temporary directory");
}

#[test]
fn ctrl_n_creates_untitled_md_in_explorer_root_and_saves_scratch() {
    let dir = unique_temp_dir("ctrl-n");
    let target = dir.join("untitled.md");
    let mut app = make_app("").with_explorer(ExplorerTree::new(dir.clone()));
    type_chars(&mut app, "hi");

    app.handle_event(ctrl_key('n')).expect("ctrl+n");
    assert!(app.is_newfile_open(), "prompt opens");
    assert_eq!(
        prompt_query(&app),
        target.display().to_string(),
        "prefilled with <explorer root>/untitled.md"
    );
    assert_eq!(app.path(), None, "not bound until confirmed");

    app.handle_event(key(KC::Enter)).expect("confirm");
    assert!(!app.is_newfile_open(), "prompt closes on confirm");
    assert_eq!(app.path(), Some(&target), "bound to the new file");
    assert_eq!(
        std::fs::read_to_string(&target).expect("read new file"),
        "hi",
        "scratch text carried over and saved immediately"
    );
    assert!(!app.is_modified(), "saved point marked");
    assert_eq!(
        app.session().active_path(),
        Some(target.as_path()),
        "session remembers the new path"
    );
    assert_eq!(app.mode(), EditorMode::Insert, "mode stays");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ctrl_n_existing_target_is_refused_and_prompt_stays_open() {
    let dir = unique_temp_dir("ctrl-n-exists");
    let target = dir.join("untitled.md");
    std::fs::write(&target, "keep me").expect("seed target");
    let mut app = make_app("mine").with_explorer(ExplorerTree::new(dir.clone()));

    app.handle_event(ctrl_key('n')).expect("ctrl+n");
    app.handle_event(key(KC::Enter)).expect("confirm");
    assert!(app.is_newfile_open(), "refusal keeps the prompt open");
    assert!(
        app.status().contains("already exists"),
        "status explains: {}",
        app.status()
    );
    assert_eq!(app.path(), None, "binding unchanged");
    assert_eq!(app.buffer_text(), "mine", "buffer unchanged");
    assert_eq!(
        std::fs::read_to_string(&target).expect("read target"),
        "keep me",
        "existing file never clobbered"
    );

    app.handle_event(key(KC::Esc)).expect("esc");
    assert!(!app.is_newfile_open());
    assert_eq!(app.path(), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ctrl_s_on_unnamed_opens_save_as_and_appends_md_extension() {
    let dir = unique_temp_dir("save-as");
    let target = dir.join("notes.md");
    let mut app = make_app("draft").with_explorer(ExplorerTree::new(dir.clone()));

    app.handle_event(ctrl_key('s')).expect("ctrl+s");
    assert!(app.is_newfile_open(), "unnamed Ctrl+S opens Save As");
    assert_eq!(
        prompt_query(&app),
        dir.join("untitled.md").display().to_string()
    );

    clear_prompt(&mut app);
    type_chars(&mut app, "notes");
    app.handle_event(key(KC::Enter)).expect("confirm");
    assert!(!app.is_newfile_open());
    assert_eq!(
        app.path(),
        Some(&target),
        ".md appended to extensionless name"
    );
    assert_eq!(std::fs::read_to_string(&target).expect("read"), "draft");
    assert!(!app.is_modified());
    assert_eq!(app.mode(), EditorMode::Insert, "mode stays");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn save_as_esc_leaves_buffer_and_path_unchanged() {
    let dir = unique_temp_dir("save-as-esc");
    let mut app = make_app("draft").with_explorer(ExplorerTree::new(dir.clone()));

    app.handle_event(ctrl_key('s')).expect("ctrl+s");
    clear_prompt(&mut app);
    type_chars(&mut app, "xyz");
    app.handle_event(key(KC::Esc)).expect("esc");
    assert!(!app.is_newfile_open());
    assert_eq!(app.path(), None, "still unnamed");
    assert_eq!(app.buffer_text(), "draft", "buffer untouched");
    assert!(!dir.join("xyz.md").exists(), "nothing created");
    assert!(!dir.join("untitled.md").exists(), "nothing created");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ctrl_n_opens_prompt_for_modified_named_buffer() {
    let dir = unique_temp_dir("ctrl-n-modified");
    let file = dir.join("doc.md");
    std::fs::write(&file, "orig").expect("seed");
    let mut app = App::new(
        CropBuffer::from_text("orig"),
        PulldownParser::new(),
        Some(file.clone()),
        40,
        10,
    )
    .expect("named app")
    .with_explorer(ExplorerTree::new(dir.clone()));
    app.handle_event(key(KC::Char('i'))).expect("insert mode");
    type_chars(&mut app, "X");
    assert!(app.is_modified());

    app.handle_event(ctrl_key('n')).expect("ctrl+n");
    assert!(
        app.is_newfile_open(),
        "a dirty named buffer is parked in a tab on confirm, so the prompt opens"
    );
    assert_eq!(app.path(), Some(&file), "binding unchanged until confirm");
    assert_eq!(app.buffer_text(), "Xorig");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ctrl_n_in_normal_mode_opens_prompt() {
    let dir = unique_temp_dir("ctrl-n-normal");
    let file = dir.join("doc.md");
    std::fs::write(&file, "orig").expect("seed");
    let mut app = App::new(
        CropBuffer::from_text("orig"),
        PulldownParser::new(),
        Some(file.clone()),
        40,
        10,
    )
    .expect("named app")
    .with_explorer(ExplorerTree::new(dir.clone()));
    assert_eq!(app.mode(), EditorMode::Normal);

    app.handle_event(ctrl_key('n')).expect("ctrl+n");
    assert!(app.is_newfile_open(), "Ctrl+N works in Normal mode too");
    app.handle_event(key(KC::Esc)).expect("esc");
    assert!(!app.is_newfile_open());
    assert_eq!(app.path(), Some(&file), "cancel leaves the binding alone");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ctrl_n_while_palette_open_does_nothing() {
    let dir = unique_temp_dir("ctrl-n-palette");
    let file = dir.join("a.md");
    std::fs::write(&file, "a").expect("seed");
    let mut app = make_app("")
        .with_explorer(ExplorerTree::new(dir.clone()))
        .with_files(vec![file]);
    app.handle_event(ctrl_key('p')).expect("open palette");
    assert!(app.is_palette_open());

    app.handle_event(ctrl_key('n'))
        .expect("ctrl+n under palette");
    assert!(!app.is_newfile_open(), "the modal palette claims the key");
    assert!(app.is_palette_open(), "palette untouched");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ctrl_s_on_named_buffer_saves_without_prompt() {
    let dir = unique_temp_dir("named-save");
    let file = dir.join("doc.md");
    std::fs::write(&file, "one\n").expect("seed");
    let mut app = App::new(
        CropBuffer::from_text("one\n"),
        PulldownParser::new(),
        Some(file.clone()),
        40,
        10,
    )
    .expect("named app");
    app.handle_event(key(KC::Char('i'))).expect("insert mode");
    type_chars(&mut app, "!");

    app.handle_event(ctrl_key('s')).expect("ctrl+s");
    assert!(!app.is_newfile_open(), "named Ctrl+S is a plain save");
    assert_eq!(std::fs::read_to_string(&file).expect("read"), "!one\n");
    assert!(!app.is_modified());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn save_as_creates_parent_directories() {
    let dir = unique_temp_dir("save-as-parents");
    let target = dir.join("sub/dir/note.md");
    let mut app = make_app("nested").with_explorer(ExplorerTree::new(dir.clone()));

    app.handle_event(ctrl_key('s')).expect("ctrl+s");
    clear_prompt(&mut app);
    type_chars(&mut app, "sub/dir/note");
    app.handle_event(key(KC::Enter)).expect("confirm");
    assert_eq!(app.path(), Some(&target));
    assert_eq!(std::fs::read_to_string(&target).expect("read"), "nested");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ctrl_n_without_explorer_prefills_dot_relative_default() {
    // No explorer wired: the root fallback is "." (cwd-relative).
    // Confirming is not exercised here — it would write into the
    // process working directory shared by parallel tests.
    let mut app = make_app("");
    app.handle_event(ctrl_key('n')).expect("ctrl+n");
    assert!(app.is_newfile_open());
    assert_eq!(prompt_query(&app), "./untitled.md");
    app.handle_event(key(KC::Esc)).expect("esc");
    assert!(!app.is_newfile_open());
}

#[test]
fn ctrl_n_from_explorer_focus_opens_prompt_on_document() {
    let dir = unique_temp_dir("ctrl-n-explorer-focus");
    std::fs::write(dir.join("a.md"), "a").expect("seed");
    let mut app = make_app("")
        .with_explorer(ExplorerTree::new(dir.clone()))
        .with_explorer_open(true);
    app.focus_explorer();
    assert_eq!(app.focus(), PaneFocus::Explorer);

    app.handle_event(ctrl_key('n')).expect("ctrl+n");
    assert!(app.is_newfile_open(), "prompt opens from explorer focus");
    assert_eq!(
        app.focus(),
        PaneFocus::Document,
        "the prompt belongs to the document pane (like Ctrl+F)"
    );
    app.handle_event(key(KC::Esc)).expect("esc");
    assert!(!app.is_newfile_open());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn paste_into_save_as_prompt_extends_the_name() {
    let dir = unique_temp_dir("save-as-paste");
    let target = dir.join("via-paste.md");
    let mut app = make_app("pasted draft").with_explorer(ExplorerTree::new(dir.clone()));

    app.handle_event(ctrl_key('s')).expect("ctrl+s");
    clear_prompt(&mut app);
    app.handle_event(TerminalEvent::Paste("via-paste".to_owned()))
        .expect("paste");
    assert_eq!(prompt_query(&app), "via-paste");
    app.handle_event(key(KC::Enter)).expect("confirm");
    assert_eq!(app.path(), Some(&target));
    assert_eq!(
        std::fs::read_to_string(&target).expect("read"),
        "pasted draft"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
