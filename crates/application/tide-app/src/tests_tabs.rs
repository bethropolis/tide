//! Multi-file tab tests: parking/switching preserves per-tab state,
//! opening an open file switches, closing picks a neighbour, quit
//! warns about background tabs, and the tab bar/mouse geometry.

use std::path::PathBuf;

use tide_buffer_crop::CropBuffer;
use tide_markdown_pulldown::PulldownParser;
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, Modifiers, TerminalEvent};

use crate::{Action, App};

type TestApp = App<CropBuffer, PulldownParser>;

fn key(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(code, Modifiers::from_bits(0)))
}

fn ctrl_key(c: char) -> TerminalEvent {
    TerminalEvent::Key(KE::press(
        KC::Char(c),
        Modifiers::from_bits(0).union(Modifiers::CONTROL),
    ))
}

fn alt_key(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(code, Modifiers::ALT))
}

fn click(column: u16, row: u16) -> TerminalEvent {
    TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
        kind: tide_terminal_api::MouseEventKind::Down(tide_terminal_api::MouseButton::Left),
        column,
        row,
        modifiers: Modifiers::from_bits(0),
    })
}

fn temp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir =
        std::env::temp_dir().join(format!("tide-tabs-{label}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

/// An app on a tall terminal (so the tab bar row exists) with `files`
/// written to a temp dir; the first one is bound at startup.
fn app_with_files(label: &str, files: &[(&str, &str)]) -> (TestApp, Vec<PathBuf>, PathBuf) {
    let dir = temp_dir(label);
    let paths: Vec<PathBuf> = files
        .iter()
        .map(|(name, text)| {
            let path = dir.join(name);
            std::fs::write(&path, text).expect("write");
            path
        })
        .collect();
    let app = App::new(
        CropBuffer::from_text(files[0].1),
        PulldownParser::new(),
        Some(paths[0].clone()),
        100,
        30,
    )
    .expect("app");
    (app, paths, dir)
}

fn type_chars(app: &mut TestApp, text: &str) {
    for c in text.chars() {
        app.handle_event(key(KC::Char(c))).expect("type");
    }
}

#[test]
fn opening_files_adds_tabs_and_preserves_per_tab_state() {
    let (mut app, paths, dir) = app_with_files("state", &[("a.md", "alpha\n"), ("b.md", "beta\n")]);
    assert_eq!(app.tab_count(), 1);
    app.handle_event(key(KC::Char('i'))).expect("insert");
    type_chars(&mut app, "X");
    assert!(app.is_modified());

    assert!(app.open_file(paths[1].clone()).expect("open b"));
    assert_eq!((app.tab_count(), app.active_tab_index()), (2, 1));
    assert_eq!(app.buffer_text(), "beta\n");
    assert!(!app.is_modified());

    // Back to a.md: edit, cursor and undo history are intact.
    app.activate_tab(0).expect("switch");
    assert_eq!(app.buffer_text(), "Xalpha\n");
    assert!(app.is_modified());
    app.handle_event(key(KC::Char('i'))).ok();
    app.handle_event(ctrl_key('z')).expect("undo");
    assert_eq!(
        app.buffer_text(),
        "alpha\n",
        "undo history survived the switch"
    );
    assert!(!app.is_modified());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opening_an_already_open_file_switches_to_its_tab() {
    let (mut app, paths, dir) = app_with_files("dup", &[("a.md", "a"), ("b.md", "b")]);
    app.open_file(paths[1].clone()).expect("open b");
    assert!(app.open_file(paths[0].clone()).expect("reopen a"));
    assert_eq!(app.tab_count(), 2, "no duplicate tab");
    assert_eq!(app.path(), Some(&paths[0]));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn blank_startup_buffer_is_replaced_not_kept_as_a_tab() {
    let dir = temp_dir("blank");
    let file = dir.join("a.md");
    std::fs::write(&file, "a").expect("write");
    let mut app = App::new(
        CropBuffer::from_text(""),
        PulldownParser::new(),
        None,
        100,
        30,
    )
    .expect("app");
    app.open_file(file.clone()).expect("open");
    assert_eq!(app.tab_count(), 1);
    assert_eq!(app.path(), Some(&file));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn empty_landing_screen_has_no_tab_until_a_file_exists() {
    let mut app = App::new(
        CropBuffer::from_text(""),
        PulldownParser::new(),
        None,
        100,
        30,
    )
    .expect("app");
    assert!(app.view().overlay.tabs.is_empty(), "no [No Name] tab");
    // Typing into the unnamed buffer makes it a real (unsaved) tab.
    app.handle_event(key(KC::Char('i'))).expect("insert");
    type_chars(&mut app, "x");
    assert_eq!(app.view().overlay.tabs.len(), 1);
    assert_eq!(app.view().overlay.tabs[0].label, "[No Name]");
}

#[test]
fn ctrl_n_creates_a_named_file_in_a_tab_without_a_no_name_tab() {
    let dir = temp_dir("newfile");
    let mut app = App::new(
        CropBuffer::from_text(""),
        PulldownParser::new(),
        None,
        100,
        30,
    )
    .expect("app");
    app.handle_event(ctrl_key('n')).expect("ctrl+n");
    assert!(app.view().overlay.tabs.is_empty(), "prompt is not a tab");
    // Replace the prefilled name with a path in the temp dir.
    for _ in 0..200 {
        app.handle_event(key(KC::Backspace)).expect("backspace");
    }
    type_chars(&mut app, &format!("{}/fresh.md", dir.display()));
    app.handle_event(key(KC::Enter)).expect("confirm");
    let tabs = app.view().overlay.tabs;
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].label, "fresh.md");
    assert!(dir.join("fresh.md").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn alt_arrows_cycle_tabs_and_wrap() {
    let (mut app, paths, dir) =
        app_with_files("cycle", &[("a.md", "a"), ("b.md", "b"), ("c.md", "c")]);
    app.open_file(paths[1].clone()).expect("open b");
    app.open_file(paths[2].clone()).expect("open c");
    assert_eq!(app.active_tab_index(), 2);
    app.handle_event(alt_key(KC::Right)).expect("right");
    assert_eq!(app.active_tab_index(), 0, "wraps forward");
    app.handle_event(alt_key(KC::Left)).expect("left");
    assert_eq!(app.active_tab_index(), 2, "wraps back");
    app.handle_event(alt_key(KC::Left)).expect("left");
    assert_eq!(app.path(), Some(&paths[1]));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ctrl_w_closes_the_active_tab_and_activates_a_neighbour() {
    let (mut app, paths, dir) =
        app_with_files("close", &[("a.md", "a"), ("b.md", "b"), ("c.md", "c")]);
    app.open_file(paths[1].clone()).expect("open b");
    app.open_file(paths[2].clone()).expect("open c");
    app.activate_tab(1).expect("to b");
    app.handle_event(ctrl_key('w')).expect("close b");
    assert_eq!(app.tab_count(), 2);
    assert_eq!(app.path(), Some(&paths[2]), "right neighbour takes over");
    app.handle_event(ctrl_key('w')).expect("close c");
    assert_eq!(app.path(), Some(&paths[0]), "falls back to the left");
    // The last tab closes to a blank buffer, not to zero tabs.
    app.handle_event(ctrl_key('w')).expect("close a");
    assert_eq!(app.tab_count(), 1);
    assert_eq!(app.path(), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn quit_warns_about_unsaved_changes_in_a_background_tab() {
    let (mut app, paths, dir) = app_with_files("quit", &[("a.md", "a"), ("b.md", "b")]);
    app.handle_event(key(KC::Char('i'))).expect("insert");
    type_chars(&mut app, "X");
    app.open_file(paths[1].clone()).expect("open b");
    assert!(!app.is_modified() && app.any_tab_modified());
    assert_eq!(
        app.handle_event(ctrl_key('c')).expect("first"),
        Action::Redraw
    );
    assert!(app.status().contains("Unsaved"), "{}", app.status());
    assert_eq!(
        app.handle_event(ctrl_key('c')).expect("second"),
        Action::Quit
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clean_parked_tab_picks_up_external_changes_on_switch() {
    let (mut app, paths, dir) = app_with_files("reload", &[("a.md", "old\n"), ("b.md", "b\n")]);
    app.open_file(paths[1].clone()).expect("open b");
    std::fs::write(&paths[0], "new content\n").expect("external edit");
    app.activate_tab(0).expect("switch");
    assert_eq!(app.buffer_text(), "new content\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tab_bar_draws_in_the_gutter_row_and_clicks_switch_or_close() {
    let (mut app, paths, dir) = app_with_files("bar", &[("a.md", "a"), ("b.md", "b")]);
    app.open_file(paths[1].clone()).expect("open b");
    let tabs = app.view().overlay.tabs;
    assert_eq!(tabs.len(), 2);
    assert_eq!(tabs[0].label, "a.md");
    assert!(tabs[1].active && !tabs[0].active);
    // Click the first tab's label (row 0, no sidebar): switches.
    app.handle_event(click(2, 0)).expect("click tab a");
    assert_eq!(app.active_tab_index(), 0);
    // Click the first tab's × marker (label 4 + 2 = column 6): closes.
    app.handle_event(click(6, 0)).expect("click close");
    assert_eq!(app.tab_count(), 1);
    assert_eq!(app.path(), Some(&paths[1]));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dirty_tab_is_marked_in_the_tab_items() {
    let (mut app, _paths, dir) = app_with_files("dirty", &[("a.md", "a")]);
    app.handle_event(key(KC::Char('i'))).expect("insert");
    type_chars(&mut app, "X");
    assert!(app.view().overlay.tabs[0].dirty);
    let _ = std::fs::remove_dir_all(&dir);
}

fn model_text(app: &TestApp) -> Vec<String> {
    app.view().model.lines.iter().map(|l| l.text()).collect()
}

#[test]
fn switching_back_reuses_the_parked_parse_and_matches_a_fresh_one() {
    let a = "# Alpha\n\nfirst *para*\n\n- one\n- two\n";
    let b = "# Beta\n\n```rs\nlet x = 1;\n```\n";
    let (mut app, paths, dir) = app_with_files("parked", &[("a.md", a), ("b.md", b)]);
    app.open_file(paths[1].clone()).expect("open b");
    let fresh_b = model_text(&app);
    app.activate_tab(0).expect("to a");
    let after_a = model_text(&app);
    app.activate_tab(1).expect("to b");
    assert_eq!(
        model_text(&app),
        fresh_b,
        "parked parse renders like a fresh one"
    );
    app.activate_tab(0).expect("to a");
    assert_eq!(model_text(&app), after_a);
    // Editing on top of the reused parse behaves like editing a fresh one.
    app.handle_event(key(KC::Char('i'))).expect("insert");
    type_chars(&mut app, "Z");
    assert!(model_text(&app).iter().any(|line| line.contains('Z')));
    app.activate_tab(1).expect("to b");
    app.activate_tab(0).expect("back to edited a");
    assert!(model_text(&app).iter().any(|line| line.contains('Z')));
    // A clean tab changed on disk reloads instead of showing the old parse.
    app.activate_tab(1).expect("to b");
    std::fs::write(&paths[1], "# Changed\n").expect("rewrite");
    app.activate_tab(0).expect("to a");
    app.activate_tab(1).expect("to b");
    assert!(model_text(&app).iter().any(|line| line.contains("Changed")));
    let _ = std::fs::remove_dir_all(&dir);
}
