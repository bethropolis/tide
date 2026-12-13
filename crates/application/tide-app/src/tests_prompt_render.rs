//! New-file / Save-As prompt rendering-state tests (plan §1.3
//! follow-up slice): the prompt is materialised into
//! `view().overlay.newfile` with the label for its kind, the
//! document cursor is hidden while it is open, and the mouse is
//! modal behind it (press/drag/move/wheel ignored, like the find
//! bar — B06). State/key behaviour itself is covered by
//! `tests_newfile`; helpers duplicate the small ones there (that
//! module's private helpers are not reachable from here).

use tide_buffer_crop::CropBuffer;
use tide_markdown_pulldown::PulldownParser;
use tide_render_model::NewFilePromptData;
use tide_terminal_api::{
    KeyCode as KC, KeyEvent as KE, Modifiers, MouseButton, MouseEvent, MouseEventKind,
    TerminalEvent,
};

use crate::App;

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

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> TerminalEvent {
    TerminalEvent::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: Modifiers::from_bits(0),
    })
}

#[test]
fn ctrl_n_prompt_materialises_in_overlay_with_new_file_label_and_hides_cursor() {
    let mut app = make_app("hello\nworld\n");
    assert_eq!(app.view().overlay.newfile, None, "closed at rest");
    assert!(app.view().cursor.is_some(), "document cursor shown at rest");

    app.handle_event(ctrl_key('n')).expect("ctrl+n");
    assert!(app.is_newfile_open(), "prompt opens");
    let view = app.view();
    assert_eq!(
        view.overlay.newfile,
        Some(NewFilePromptData {
            label: "New file:".to_owned(),
            // No explorer wired: the "." fallback prefill.
            query: "./untitled.md".to_owned(),
        }),
        "label + prefilled query reach the renderer"
    );
    assert_eq!(
        view.cursor, None,
        "document cursor hidden behind the prompt"
    );
    assert_eq!(view.cursor_shape, None, "and its shape with it");
}

#[test]
fn save_as_prompt_materialises_with_save_as_label() {
    let mut app = make_app("draft");
    app.handle_event(ctrl_key('s')).expect("ctrl+s on unnamed");
    assert!(app.is_newfile_open());
    let view = app.view();
    let prompt = view.overlay.newfile.as_ref().expect("prompt in overlay");
    assert_eq!(prompt.label, "Save as:");
    assert_eq!(prompt.query, "./untitled.md");
    assert_eq!(
        view.cursor, None,
        "document cursor hidden behind the prompt"
    );
}

#[test]
fn esc_closes_prompt_and_overlay_clears() {
    let mut app = make_app("hello\nworld\n");
    app.handle_event(ctrl_key('n')).expect("ctrl+n");
    assert!(app.view().overlay.newfile.is_some());

    app.handle_event(key(KC::Esc)).expect("esc");
    assert!(!app.is_newfile_open());
    let view = app.view();
    assert_eq!(view.overlay.newfile, None, "overlay clears on Esc");
    assert!(view.cursor.is_some(), "document cursor returns after Esc");
}

#[test]
fn mouse_is_ignored_while_prompt_open() {
    let mut app = make_app("hello\nworld\nthird line\nfourth\nfifth\n");
    app.handle_event(ctrl_key('n')).expect("ctrl+n");
    assert!(app.is_newfile_open());
    let cursor_before = app.cursor;
    let scroll_before = app.scroll_line;

    // Press, drag, move, wheel and release: none may move the
    // cursor, scroll, start a selection, or close the prompt
    // (the prompt is modal for the mouse, like the find bar —
    // there is no click-to-close / click-to-confirm).
    app.handle_event(mouse(MouseEventKind::Down(MouseButton::Left), 5, 2))
        .expect("press");
    app.handle_event(mouse(MouseEventKind::Drag(MouseButton::Left), 6, 3))
        .expect("drag");
    app.handle_event(mouse(MouseEventKind::Move, 7, 4))
        .expect("move");
    app.handle_event(mouse(MouseEventKind::ScrollDown, 5, 2))
        .expect("wheel");
    app.handle_event(mouse(MouseEventKind::Up(MouseButton::Left), 5, 2))
        .expect("release");

    assert!(app.is_newfile_open(), "prompt stays open");
    assert_eq!(app.cursor, cursor_before, "cursor unmoved");
    assert_eq!(app.scroll_line, scroll_before, "wheel did not scroll");
    assert_eq!(app.selection_anchor, None, "no selection started");
    assert_eq!(
        app.buffer_text(),
        "hello\nworld\nthird line\nfourth\nfifth\n",
        "buffer untouched"
    );

    // After Esc the same click reaches the document again.
    app.handle_event(key(KC::Esc)).expect("esc");
    app.handle_event(mouse(MouseEventKind::Down(MouseButton::Left), 5, 2))
        .expect("press after esc");
    assert_ne!(app.cursor, cursor_before, "clicks work again once closed");
}
