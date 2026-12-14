//! Empty-state + help-overlay tests (plan §1.1/§1.4/§1.5/§5):
//! empty unnamed buffer shows variant A/B per explorer entries,
//! typing/naming/modals hide it, mode-dependent hint lists, and the
//! F1 help binding with modal exclusivity.

use std::path::PathBuf;

use tide_buffer_crop::CropBuffer;
use tide_explorer::ExplorerTree;
use tide_markdown_pulldown::PulldownParser;
use tide_render_model::EmptyStateVariant;
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, Modifiers, TerminalEvent};

use crate::{App, EditorMode};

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

fn send(app: &mut TestApp, event: TerminalEvent) {
    app.handle_event(event).expect("event");
}

fn empty_state(app: &TestApp) -> tide_render_model::EmptyStateData {
    app.view()
        .overlay
        .empty_state
        .clone()
        .expect("empty state present")
}

fn hint_keys(data: &tide_render_model::EmptyStateData) -> Vec<&str> {
    data.hints.iter().map(|(key, _)| key.as_str()).collect()
}

#[test]
fn empty_unnamed_shows_variant_a_with_insert_hints() {
    let app = make_app("");
    let data = empty_state(&app);
    assert_eq!(data.variant, EmptyStateVariant::EmptyFolder);
    assert_eq!(data.root_label, ".", "no tree wired: cwd fallback");
    assert!(data.footer.contains("empty folder"), "{:?}", data.footer);
    assert_eq!(
        hint_keys(&data),
        vec!["Type", "Ctrl+N", "F1", "Ctrl+C"],
        "Insert variant A per §5; `n` is never advertised"
    );
    assert!(data.one_line.contains("F1"), "{:?}", data.one_line);
    assert!(!app.is_help_open());
}

#[test]
fn typing_a_char_hides_empty_state_and_delete_back_stays_hidden() {
    let mut app = make_app("");
    assert!(app.view().overlay.empty_state.is_some());
    send(&mut app, key(KC::Char('x')));
    assert_eq!(app.buffer_text(), "x");
    assert_eq!(app.view().overlay.empty_state, None, "first char hides it");
    send(&mut app, key(KC::Backspace));
    assert_eq!(app.buffer_text(), "");
    assert_eq!(
        app.view().overlay.empty_state,
        None,
        "back-to-empty stays hidden: buffer is modified vs save point"
    );
}

#[test]
fn named_empty_file_shows_no_empty_state() {
    let path = PathBuf::from("/tmp/tide-empty-state-named.md");
    let app = App::new(
        CropBuffer::from_text(""),
        PulldownParser::new(),
        Some(path),
        40,
        10,
    )
    .expect("app");
    assert_eq!(app.view().overlay.empty_state, None);
}

#[test]
fn palette_open_hides_empty_state() {
    let mut app = make_app("");
    send(&mut app, ctrl_key('p'));
    assert!(app.is_palette_open());
    assert_eq!(app.view().overlay.empty_state, None);
    send(&mut app, key(KC::Esc));
    assert!(app.view().overlay.empty_state.is_some());
}

#[test]
fn variant_b_with_tree_containing_files() {
    let dir = std::env::temp_dir().join("tide-empty-help-variant-b");
    let app = make_app("").with_explorer(ExplorerTree::build(
        dir.clone(),
        [(dir.join("a.md"), false)],
    ));
    let data = empty_state(&app);
    assert_eq!(data.variant, EmptyStateVariant::HasFiles);
    assert_eq!(data.root_label, dir.display().to_string());
    assert_eq!(
        hint_keys(&data),
        vec!["Ctrl+P", "Ctrl+E", "Type", "Ctrl+N", "F1", "Ctrl+C"],
        "Insert variant B per §5"
    );
    assert!(!data.footer.contains("empty folder"), "{:?}", data.footer);
}

#[test]
fn variant_a_with_wired_empty_tree() {
    let dir = std::env::temp_dir().join("tide-empty-help-variant-a");
    let app = make_app("").with_explorer(ExplorerTree::new(dir.clone()));
    let data = empty_state(&app);
    assert_eq!(data.variant, EmptyStateVariant::EmptyFolder);
    assert_eq!(data.root_label, dir.display().to_string());
    assert!(data.footer.contains("empty folder"), "{:?}", data.footer);
}

#[test]
fn normal_vs_insert_hint_lists_differ_per_section_5() {
    let mut app = make_app("");
    let insert = empty_state(&app);
    send(&mut app, key(KC::Esc));
    assert_eq!(app.mode(), EditorMode::Normal);
    let normal = empty_state(&app);
    assert_eq!(
        hint_keys(&normal),
        vec!["i", "Ctrl+N", "F1", "Ctrl+C"],
        "Normal variant A per §5"
    );
    assert!(normal.one_line.contains("F1"), "{:?}", normal.one_line);
    assert_ne!(hint_keys(&insert), hint_keys(&normal));
    // `n` in Normal still repeats find — never "new file".
    send(&mut app, key(KC::Char('n')));
    assert!(!app.is_help_open());
    assert!(!app.is_newfile_open());
    assert_eq!(
        app.status(),
        "No previous search",
        "n repeated the (absent) find, per §5"
    );
}

#[test]
fn f1_opens_help_and_esc_closes() {
    let mut app = make_app("hello");
    send(&mut app, key(KC::F(1)));
    assert!(app.is_help_open(), "F1 opens help from Insert mode");
    assert!(app.view().overlay.help.is_some());
    assert_eq!(app.view().overlay.empty_state, None);
    send(&mut app, key(KC::Esc));
    assert!(!app.is_help_open(), "Esc closes");
}

#[test]
fn f1_opens_help_in_both_modes_and_esc_closes() {
    let mut app = make_app("");
    // Insert mode (unnamed start): F1 opens; F1 again does nothing.
    send(&mut app, key(KC::F(1)));
    assert!(app.is_help_open(), "F1 opens in Insert");
    send(&mut app, key(KC::F(1)));
    assert!(app.is_help_open(), "F1 while open is ignored (Esc closes)");
    send(&mut app, key(KC::Esc));
    assert!(!app.is_help_open(), "Esc closes in Insert");
    // Normal mode.
    send(&mut app, key(KC::Esc));
    assert_eq!(app.mode(), EditorMode::Normal);
    send(&mut app, key(KC::F(1)));
    assert!(app.is_help_open(), "F1 opens in Normal");
    send(&mut app, key(KC::Esc));
    assert!(!app.is_help_open(), "Esc closes in Normal");
}

#[test]
fn question_mark_types_in_insert_and_is_ignored_in_normal() {
    let mut app = make_app("");
    send(&mut app, key(KC::Char('?')));
    assert_eq!(app.buffer_text(), "?", "Insert ? types");
    assert!(!app.is_help_open());

    let mut app = make_app("");
    send(&mut app, key(KC::Esc)); // Normal
    send(&mut app, key(KC::Char('?')));
    assert!(!app.is_help_open(), "? no longer opens help in Normal");
    assert_eq!(app.buffer_text(), "", "no insertion in Normal");
}

#[test]
fn help_closes_when_palette_opens() {
    let mut app = make_app("");
    send(&mut app, key(KC::F(1)));
    assert!(app.is_help_open());
    send(&mut app, ctrl_key('p'));
    assert!(!app.is_help_open(), "opening palette closes help");
    assert!(app.is_palette_open());
}

#[test]
fn f1_while_find_open_does_nothing() {
    let mut app = make_app("hello");
    send(&mut app, ctrl_key('f'));
    assert!(app.is_find_open());
    send(&mut app, key(KC::F(1)));
    assert!(app.is_find_open(), "find modal wins over F1");
    assert!(!app.is_help_open());
    send(&mut app, key(KC::Esc));
    assert!(!app.is_find_open());
}

#[test]
fn help_open_hides_empty_state_and_suppresses_typing() {
    let mut app = make_app("");
    send(&mut app, key(KC::F(1)));
    assert!(app.is_help_open());
    assert_eq!(app.view().overlay.empty_state, None);
    send(&mut app, key(KC::Char('x')));
    assert_eq!(app.buffer_text(), "", "help is modal: char does not insert");
    assert!(app.is_help_open());
}

#[test]
fn help_paging_moves_selection() {
    let mut app = make_app("hello");
    send(&mut app, key(KC::F(1)));
    let before = app.help.as_ref().expect("help state").selected;
    send(&mut app, key(KC::PageDown));
    let after = app.help.as_ref().expect("help state").selected;
    assert!(after > before, "PageDown pages: {before} -> {after}");
    send(&mut app, key(KC::Home));
    assert_eq!(app.help.as_ref().expect("help state").selected, 0);
    send(&mut app, key(KC::End));
    assert!(app.help.as_ref().expect("help state").selected > 0);
}

#[test]
fn help_mouse_wheel_pages_and_clicks_are_ignored() {
    use tide_terminal_api::{MouseButton, MouseEvent, MouseEventKind};

    let mouse = |kind: MouseEventKind, column: u16, row: u16| {
        TerminalEvent::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: Modifiers::from_bits(0),
        })
    };
    let mut app = make_app("alpha\n\nbeta\n\ngamma\n");
    send(&mut app, key(KC::Esc));
    send(&mut app, key(KC::F(1)));
    assert!(app.is_help_open());
    let selected = |app: &TestApp| app.help.as_ref().expect("help state").selected;
    assert_eq!(selected(&app), 0);

    // Wheel pages one row per notch (outline-wheel rule).
    send(&mut app, mouse(MouseEventKind::ScrollDown, 20, 5));
    assert_eq!(selected(&app), 1, "wheel down pages help");
    send(&mut app, mouse(MouseEventKind::ScrollUp, 20, 5));
    assert_eq!(selected(&app), 0, "wheel up pages help back");

    // Clicks/drags behind the modal help move nothing and keep it open.
    let cursor = app.cursor_byte();
    send(
        &mut app,
        mouse(MouseEventKind::Down(MouseButton::Left), 5, 4),
    );
    send(
        &mut app,
        mouse(MouseEventKind::Drag(MouseButton::Left), 2, 2),
    );
    send(&mut app, mouse(MouseEventKind::Up(MouseButton::Left), 2, 2));
    assert_eq!(app.cursor_byte(), cursor, "click behind help moved cursor");
    assert!(app.is_help_open(), "click must not close help");
    assert_eq!(
        app.yanked_text(),
        "",
        "release behind help must not auto-copy"
    );
}
