use std::path::{Path, PathBuf};

use tide_buffer_api::{ByteOffset, SourceRange};
use tide_render_model::SidebarRow;
use tide_session::{DocumentViewState, Session};
use tide_terminal_api::{TerminalCursorShape, TerminalEvent};
use tide_workspace::Workspace;

use crate::types::FileKind;
use crate::{Action, App, EditorMode, PaneFocus};
use tide_buffer_crop::CropBuffer;
use tide_markdown_pulldown::PulldownParser;
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE};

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

/// App bound to a (fake, never read) path: starts in Normal mode.
fn make_named_app(source: &str) -> App<CropBuffer, PulldownParser> {
    App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        Some(PathBuf::from("/work/doc.md")),
        40,
        10,
    )
    .expect("named app")
}

fn ctrl_special(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(
        code,
        tide_terminal_api::Modifiers::from_bits(0).union(tide_terminal_api::Modifiers::CONTROL),
    ))
}

fn type_chars(app: &mut App<CropBuffer, PulldownParser>, text: &str) {
    for c in text.chars() {
        app.handle_event(key(KC::Char(c))).expect("type char");
    }
}

/// Icon `tide-explorer` assigns to a `.txt` file (extension keyed).
fn txt_file_icon() -> char {
    tide_explorer::file_icon(std::path::Path::new("notes.txt"))
}

/// Icon `tide-explorer` assigns to a `.rs` file (extension keyed).
fn rs_file_icon() -> char {
    tide_explorer::file_icon(std::path::Path::new("main.rs"))
}

fn key(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(code, tide_terminal_api::Modifiers::from_bits(0)))
}

fn ctrl_key(c: char) -> TerminalEvent {
    TerminalEvent::Key(KE::press(
        KC::Char(c),
        tide_terminal_api::Modifiers::from_bits(0).union(tide_terminal_api::Modifiers::CONTROL),
    ))
}

fn alt_enter() -> TerminalEvent {
    TerminalEvent::Key(KE::press(KC::Enter, tide_terminal_api::Modifiers::ALT))
}

fn shift_key(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(
        code,
        tide_terminal_api::Modifiers::from_bits(0).union(tide_terminal_api::Modifiers::SHIFT),
    ))
}

fn mouse(kind: tide_terminal_api::MouseEventKind, column: u16, row: u16) -> TerminalEvent {
    TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
        kind,
        column,
        row,
        modifiers: tide_terminal_api::Modifiers::from_bits(0),
    })
}

fn mouse_down(column: u16, row: u16) -> TerminalEvent {
    mouse(
        tide_terminal_api::MouseEventKind::Down(tide_terminal_api::MouseButton::Left),
        column,
        row,
    )
}

fn mouse_drag(column: u16, row: u16) -> TerminalEvent {
    mouse(
        tide_terminal_api::MouseEventKind::Drag(tide_terminal_api::MouseButton::Left),
        column,
        row,
    )
}

fn mouse_up(column: u16, row: u16) -> TerminalEvent {
    mouse(
        tide_terminal_api::MouseEventKind::Up(tide_terminal_api::MouseButton::Left),
        column,
        row,
    )
}

fn mouse_move(column: u16, row: u16) -> TerminalEvent {
    mouse(tide_terminal_api::MouseEventKind::Move, column, row)
}

#[test]
fn typing_inserts_and_backspace_deletes_grapheme() {
    let mut app = make_app("héllo");
    // cursor at 0; move right twice (h, é), insert X between é and l.
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(key(KC::Char('X'))).expect("type");
    assert_eq!(app.buffer_text(), "héXllo");
    app.handle_event(key(KC::Backspace)).expect("backspace");
    assert_eq!(app.buffer_text(), "héllo");
    assert_eq!(app.cursor_byte(), "hé".len());
}

#[test]
fn cursor_grapheme_navigation_across_clusters_lines_and_edges() {
    // Cursor movement/deletion resolve grapheme boundaries through
    // the buffer (`grapheme_before`/`grapheme_after`), including
    // the `None` cases at the document edges where the former
    // snapshot helpers returned their 0 / len sentinels.
    let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
    let source = format!("a{family}\r\nb e\u{301}\u{302}\n");
    let mut app = make_app(&source);
    // Left at the document start stays at 0.
    app.handle_event(key(KC::Left)).expect("left at start");
    assert_eq!(app.cursor_byte(), 0);
    // Right over 'a', then over the whole ZWJ family as one grapheme.
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(key(KC::Right)).expect("right");
    assert_eq!(app.cursor_byte(), 1 + family.len());
    // Right crosses the CRLF as a single grapheme.
    app.handle_event(key(KC::Right)).expect("right over crlf");
    assert_eq!(app.cursor_byte(), 1 + family.len() + 2);
    // Backspace at the line start deletes the CRLF grapheme.
    app.handle_event(key(KC::Backspace))
        .expect("backspace crlf");
    assert_eq!(app.buffer_text(), format!("a{family}b e\u{301}\u{302}\n"));
    assert_eq!(app.cursor_byte(), 1 + family.len());
    // Right over 'b' and the space, then Delete removes the
    // combining sequence (e + two marks) as one grapheme.
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(key(KC::Delete))
        .expect("delete combining cluster");
    assert_eq!(app.buffer_text(), format!("a{family}b \n"));
    // Right to EOF, then Right again stays; Delete at EOF is a no-op.
    app.handle_event(key(KC::Right)).expect("right to eof");
    assert_eq!(app.cursor_byte(), app.buffer_text().len());
    app.handle_event(key(KC::Right)).expect("right past eof");
    app.handle_event(key(KC::Delete)).expect("delete at eof");
    assert_eq!(app.buffer_text(), format!("a{family}b \n"));
    assert_eq!(app.cursor_byte(), app.buffer_text().len());
    // Backspace at EOF deletes the final newline grapheme.
    app.handle_event(key(KC::Backspace))
        .expect("backspace newline");
    assert_eq!(app.buffer_text(), format!("a{family}b "));
    assert_eq!(app.cursor_byte(), app.buffer_text().len());
}

#[test]
fn undo_redo_via_keys() {
    let mut app = make_app("ab");
    app.handle_event(ctrl_key('z')).expect("undo noop");
    app.handle_event(key(KC::End)).expect("end");
    app.handle_event(key(KC::Char('c'))).expect("type");
    assert_eq!(app.buffer_text(), "abc");
    app.handle_event(ctrl_key('z')).expect("undo");
    assert_eq!(app.buffer_text(), "ab");
    app.handle_event(ctrl_key('Z')).expect("redo");
    assert_eq!(app.buffer_text(), "abc");
}

#[test]
fn ctrl_q_quits_and_ctrl_s_saves() {
    let dir = std::env::temp_dir().join(format!("tide-app-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("note.md");
    let mut app = App::new(
        CropBuffer::from_text("# Hi\n"),
        PulldownParser::new(),
        Some(path.clone()),
        40,
        10,
    )
    .expect("app");
    // FLIP (Phase 1): a bound file starts in Normal mode, so '!'
    // would be ignored as a printable key; enter Insert first.
    assert_eq!(app.mode(), EditorMode::Normal);
    app.handle_event(key(KC::End)).expect("end");
    app.handle_event(key(KC::Right)).expect("past newline");
    app.handle_event(key(KC::Char('i'))).expect("enter insert");
    app.handle_event(key(KC::Char('!'))).expect("type");
    assert!(app.is_modified());
    app.handle_event(ctrl_key('s')).expect("save");
    assert!(!app.is_modified());
    assert_eq!(std::fs::read_to_string(&path).expect("saved"), "# Hi\n!");
    assert_eq!(app.handle_event(ctrl_key('c')).expect("quit"), Action::Quit);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn shift_arrows_extend_and_shrink_selection() {
    let mut app = make_app("héllo");
    assert_eq!(app.selection(), None);
    // Extend over "h" then "é" (one grapheme, two bytes).
    app.handle_event(shift_key(KC::Right)).expect("extend");
    assert_eq!(app.selected_text(), "h");
    app.handle_event(shift_key(KC::Right)).expect("extend");
    assert_eq!(
        app.selection(),
        Some(SourceRange {
            start: ByteOffset(0),
            end: ByteOffset("hé".len())
        })
    );
    assert_eq!(app.selected_text(), "hé");
    // Shrinking back onto the anchor empties the selection.
    app.handle_event(shift_key(KC::Left)).expect("shrink");
    app.handle_event(shift_key(KC::Left)).expect("shrink");
    assert_eq!(app.selection(), None);
    assert_eq!(app.cursor_byte(), 0);
}

#[test]
fn typing_replaces_selection_and_undoes_atomically() {
    let mut app = make_app("hello");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(shift_key(KC::Right)).expect("extend");
    app.handle_event(shift_key(KC::Right)).expect("extend");
    assert_eq!(app.selected_text(), "el");
    app.handle_event(key(KC::Char('X'))).expect("type over");
    assert_eq!(app.buffer_text(), "hXlo");
    assert_eq!(app.selection(), None);
    assert_eq!(app.cursor_byte(), "hX".len());
    app.handle_event(ctrl_key('z')).expect("undo");
    assert_eq!(app.buffer_text(), "hello");
    app.handle_event(ctrl_key('Z')).expect("redo");
    assert_eq!(app.buffer_text(), "hXlo");
}

#[test]
fn backspace_and_delete_remove_selection() {
    let mut app = make_app("abcdef");
    app.handle_event(ctrl_key('a')).expect("select all");
    assert_eq!(app.selected_text(), "abcdef");
    app.handle_event(key(KC::Backspace)).expect("backspace");
    assert_eq!(app.buffer_text(), "");
    assert_eq!(app.selection(), None);

    let mut app = make_app("abcdef");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(shift_key(KC::Right)).expect("extend");
    app.handle_event(key(KC::Delete)).expect("delete");
    assert_eq!(app.buffer_text(), "acdef");
    assert_eq!(app.cursor_byte(), 1);
}

#[test]
fn plain_left_right_collapse_selection_to_edge() {
    let mut app = make_app("hello");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(shift_key(KC::Right)).expect("extend");
    app.handle_event(shift_key(KC::Right)).expect("extend");
    // Selection is "el" (bytes 1..3); Left collapses, does not delete.
    app.handle_event(key(KC::Left)).expect("left");
    assert_eq!(app.buffer_text(), "hello");
    assert_eq!(app.selection(), None);
    assert_eq!(app.cursor_byte(), 1);
    // Re-select, then Right collapses to the end.
    app.handle_event(shift_key(KC::Right)).expect("extend");
    app.handle_event(shift_key(KC::Right)).expect("extend");
    app.handle_event(key(KC::Right)).expect("right");
    assert_eq!(app.cursor_byte(), 3);
    assert_eq!(app.selection(), None);
}

#[test]
fn shift_end_and_ctrl_a_extend_selection() {
    let mut app = make_app("ab\ncdef");
    app.handle_event(shift_key(KC::End)).expect("shift+end");
    assert_eq!(app.selected_text(), "ab");
    app.handle_event(ctrl_key('a')).expect("select all");
    assert_eq!(app.selected_text(), "ab\ncdef");
    // Selection reaches the render model via layout spans, not the view.
    let selected_texts: String = app
        .view()
        .model
        .lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .filter(|span| span.style == "selection")
        .map(|span| span.text.as_str())
        .collect();
    assert_eq!(selected_texts, "abcdef");
    app.handle_event(key(KC::Char('x'))).expect("replace all");
    assert_eq!(app.buffer_text(), "x");
}

#[test]
fn paste_replaces_selection() {
    let mut app = make_app("hello");
    app.handle_event(ctrl_key('a')).expect("select all");
    app.handle_event(TerminalEvent::Paste("bye".to_owned()))
        .expect("paste");
    assert_eq!(app.buffer_text(), "bye");
    assert_eq!(app.selection(), None);
}

/// Clipboard double backed by shared state, plus a failing variant.
#[derive(Clone)]
struct SharedClipboard(std::sync::Arc<std::sync::Mutex<String>>);

impl tide_clipboard_api::Clipboard for SharedClipboard {
    fn get_text(&mut self) -> Result<String, tide_clipboard_api::ClipboardError> {
        let text = self.0.lock().expect("lock").clone();
        if text.is_empty() {
            Err(tide_clipboard_api::ClipboardError::ContentNotAvailable)
        } else {
            Ok(text)
        }
    }

    fn set_text(&mut self, text: &str) -> Result<(), tide_clipboard_api::ClipboardError> {
        *self.0.lock().expect("lock") = text.to_owned();
        Ok(())
    }
}

struct FailingClipboard;

impl tide_clipboard_api::Clipboard for FailingClipboard {
    fn get_text(&mut self) -> Result<String, tide_clipboard_api::ClipboardError> {
        Err(tide_clipboard_api::ClipboardError::Unavailable(
            "no display".to_owned(),
        ))
    }

    fn set_text(&mut self, _text: &str) -> Result<(), tide_clipboard_api::ClipboardError> {
        Err(tide_clipboard_api::ClipboardError::Unavailable(
            "no display".to_owned(),
        ))
    }
}

/// Selects the first `n` graphemes (Shift+Right from the start).
fn select_range(app: &mut App<CropBuffer, PulldownParser>, n: usize) {
    for _ in 0..n {
        app.handle_event(shift_key(KC::Right)).expect("extend");
    }
}

#[test]
fn copy_is_non_destructive_and_ctrl_v_pastes_yank() {
    let mut app = make_app("hello");
    select_range(&mut app, 2); // no provider: yank buffer only
    app.handle_event(ctrl_key('c')).expect("copy");
    assert_eq!(app.buffer_text(), "hello");
    assert!(!app.is_modified(), "copy must not mark the buffer edited");
    assert_eq!(app.yanked_text(), "he");
    assert_eq!(app.selected_text(), "he", "copy keeps the selection");
    app.handle_event(key(KC::End)).expect("end");
    app.handle_event(ctrl_key('v')).expect("paste");
    assert_eq!(app.buffer_text(), "hellohe");
}

#[test]
fn cut_deletes_selection_undoably_and_paste_reinserts() {
    let mut app = make_app("hello");
    select_range(&mut app, 2);
    app.handle_event(ctrl_key('x')).expect("cut");
    assert_eq!(app.buffer_text(), "llo");
    assert_eq!(app.yanked_text(), "he");
    assert_eq!(app.selection(), None);
    app.handle_event(ctrl_key('z')).expect("undo cut");
    assert_eq!(app.buffer_text(), "hello");
    app.handle_event(ctrl_key('v')).expect("paste cut text");
    assert_eq!(app.buffer_text(), "hehello");
}

#[test]
fn copy_writes_provider_and_paste_prefers_provider_text() {
    let shared = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let mut app = make_app("hello").with_clipboard(SharedClipboard(shared.clone()));
    select_range(&mut app, 2);
    app.handle_event(ctrl_key('c')).expect("copy");
    assert_eq!(*shared.lock().expect("lock"), "he");
    // Simulate another app copying "OUT" meanwhile: Ctrl+V pastes it,
    // replacing the still-active selection atomically.
    *shared.lock().expect("lock") = "OUT".to_owned();
    app.handle_event(ctrl_key('v')).expect("paste");
    assert_eq!(app.buffer_text(), "OUTllo");
    assert_eq!(app.yanked_text(), "he", "yank is not clobbered by paste");
    app.handle_event(ctrl_key('z')).expect("undo paste");
    assert_eq!(app.buffer_text(), "hello");
}

#[test]
fn failing_provider_falls_back_to_yank() {
    let mut app = make_app("ab").with_clipboard(FailingClipboard);
    app.handle_event(ctrl_key('a')).expect("select all");
    app.handle_event(ctrl_key('c')).expect("copy");
    assert_eq!(app.yanked_text(), "ab");
    app.handle_event(key(KC::End)).expect("end");
    app.handle_event(ctrl_key('v')).expect("paste via yank");
    assert_eq!(app.buffer_text(), "abab");
}

#[test]
fn copy_cut_and_paste_without_selection_or_text_are_noops() {
    let mut app = make_app("x");
    // Ctrl+C with no selection is quit, not copy — see
    // `ctrl_c_quits_in_both_modes_and_either_focus`.
    app.handle_event(ctrl_key('x')).expect("cut noop");
    assert_eq!(app.buffer_text(), "x");
    assert!(!app.is_modified());
    app.handle_event(ctrl_key('v')).expect("paste noop");
    assert_eq!(app.buffer_text(), "x");
    assert!(!app.is_modified());
}

#[test]
fn ctrl_c_copies_with_selection_and_quits_without() {
    let mut app = make_named_app("hello");
    select_range(&mut app, 2);
    app.handle_event(ctrl_key('c'))
        .expect("copy with selection");
    assert_eq!(app.yanked_text(), "he");
    assert_eq!(
        app.selected_text(),
        "he",
        "Ctrl+C with a selection copies (and keeps it), never quits"
    );
    app.handle_event(key(KC::Esc)).expect("clear selection");
    assert_eq!(
        app.handle_event(ctrl_key('c')).expect("ctrl+c quit"),
        Action::Quit,
        "Ctrl+C with no selection quits"
    );
}

#[test]
fn save_without_path_opens_save_as_prompt() {
    // §1.3 (Task 3): Ctrl+S on an unnamed buffer is Save As, not a
    // dead-end "cannot save" status (that status remains only as a
    // defensive fallback inside save()).
    let mut app = make_app("x");
    app.handle_event(ctrl_key('s')).expect("save-as prompt");
    assert!(app.is_newfile_open(), "status: {}", app.status());
    assert_eq!(app.path(), None, "not bound until the prompt confirms");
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

#[test]
fn selection_is_styled_in_view_model_spans() {
    let mut app = make_app("hello");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(shift_key(KC::Right)).expect("extend");
    app.handle_event(shift_key(KC::Right)).expect("extend");
    assert_eq!(app.selected_text(), "el");
    let view = app.view();
    let line_texts: Vec<&str> = view.model.lines[0]
        .spans
        .iter()
        .map(|span| span.text.as_str())
        .collect();
    let styles: Vec<&str> = view.model.lines[0]
        .spans
        .iter()
        .map(|span| span.style.as_str())
        .collect();
    // Markdown content is padded by one cell, so the pad span leads.
    assert_eq!(
        line_texts,
        [" ", "h", "el", "lo"],
        "model: {:?}",
        view.model
    );
    assert_eq!(styles[2], "selection");
}

#[test]
fn config_tab_width_reaches_layout() {
    let mut config = tide_config_model::Config::default();
    config.editor.tab_width = 8;
    let mut app = make_app("a\tb").with_config(config);
    // Cursor starts inside the paragraph, so its source (with the
    // tab expanded to the configured width) is revealed.
    // Markdown content is padded by one leading cell.
    let text = app.view().model.lines[0].text();
    assert_eq!(text, " a        b", "8-cell tab expansion: {text:?}");
    assert_eq!(app.config().editor.tab_width, 8);
    // Sanity: the default (4) expands narrower.
    let default_app = make_app("a\tb");
    assert_eq!(default_app.view().model.lines[0].text(), " a    b");
    let _ = &mut app;
}

/// Thirty short lines (7 source bytes each), so model line `n`
/// starts at byte `7 * n` and the cursor (column 0) sits there.
/// `make_app` is 10 rows high, i.e. a 9-row body.
fn numbered_lines(count: usize) -> String {
    (0..count).map(|i| format!("line{i:02}\n")).collect()
}

fn app_with_scroll_off(source: &str, scroll_off: usize) -> App<CropBuffer, PulldownParser> {
    let mut config = tide_config_model::Config::default();
    config.editor.scroll_off = scroll_off;
    make_app(source).with_config(config)
}

fn move_cursor(app: &mut App<CropBuffer, PulldownParser>, code: KC, count: usize) {
    for _ in 0..count {
        app.handle_event(key(code.clone())).expect("cursor move");
    }
}

#[test]
fn scroll_off_keeps_context_lines_around_cursor() {
    let mut app = app_with_scroll_off(&numbered_lines(30), 3);
    // Down to line 10: the window only starts scrolling once the
    // cursor would come within 3 lines of the bottom edge, leaving
    // lines 11-13 visible below it (window 5..=13, cursor row 5).
    move_cursor(&mut app, KC::Down, 10);
    assert_eq!(app.cursor_byte(), 70, "cursor on line 10");
    assert_eq!(app.view().scroll_line, 5);
    // Back up to line 4: symmetrically, 3 lines stay visible above
    // the cursor (window 1..=9, cursor row 3).
    move_cursor(&mut app, KC::Up, 6);
    assert_eq!(app.cursor_byte(), 28, "cursor on line 4");
    assert_eq!(app.view().scroll_line, 1);
}

#[test]
fn scroll_off_zero_preserves_minimal_scrolling() {
    let mut app = app_with_scroll_off(&numbered_lines(30), 0);
    // With no margin the cursor pins to the bottom edge it crosses:
    // line 9 is the first line past the 9-row window.
    move_cursor(&mut app, KC::Down, 9);
    assert_eq!(app.cursor_byte(), 63, "cursor on line 9");
    assert_eq!(app.view().scroll_line, 1);
    move_cursor(&mut app, KC::Down, 3);
    assert_eq!(app.view().scroll_line, 4, "cursor on line 12");
    // And to the top edge on the way back up.
    move_cursor(&mut app, KC::Up, 9);
    assert_eq!(app.cursor_byte(), 21, "cursor on line 3");
    assert_eq!(app.view().scroll_line, 3);
}

#[test]
fn scroll_off_huge_value_clamps_to_half_body_height() {
    // Body height 9 -> margin clamps to (9 - 1) / 2 = 4, however
    // large the configured value is.
    let mut app = app_with_scroll_off(&numbered_lines(30), usize::MAX);
    move_cursor(&mut app, KC::Down, 10);
    assert_eq!(app.cursor_byte(), 70, "cursor on line 10");
    assert_eq!(app.view().scroll_line, 6, "window 6..=14, cursor row 4");
    // At the end of the document the window clamps to the last full
    // page instead of overscrolling past the final line.
    move_cursor(&mut app, KC::Down, 25);
    let view = app.view();
    let max_scroll = view.model.line_count().saturating_sub(9);
    assert_eq!(view.scroll_line, max_scroll);
    let (line, _) = view.cursor.expect("cursor mapped");
    assert!(
        (view.scroll_line..view.scroll_line + 9).contains(&line),
        "cursor line {line} inside window starting {}",
        view.scroll_line
    );
}

#[test]
fn scroll_off_change_via_with_config_applies_on_next_cursor_move() {
    let mut app = app_with_scroll_off(&numbered_lines(30), 0);
    move_cursor(&mut app, KC::Down, 12);
    assert_eq!(app.view().scroll_line, 4, "minimal scrolling at line 12");

    let mut config = tide_config_model::Config::default();
    config.editor.scroll_off = 3;
    let mut app = app.with_config(config);
    assert_eq!(app.config().editor.scroll_off, 3);
    // `with_config` refreshes but does not itself scroll; the next
    // cursor move runs `ensure_cursor_visible` with the new margin,
    // scrolling so 3 lines remain below the cursor (window 8..=16).
    move_cursor(&mut app, KC::Down, 1);
    assert_eq!(app.cursor_byte(), 91, "cursor on line 13");
    assert_eq!(app.view().scroll_line, 8);
}

#[test]
fn palette_open_filter_and_enter_opens_file() {
    let dir = unique_temp_dir("palette");
    let alpha = dir.join("alpha.md");
    let alpine = dir.join("alpine.md");
    let beta = dir.join("beta.md");
    std::fs::write(&alpha, "alpha body").expect("write alpha");
    std::fs::write(&alpine, "alpine body").expect("write alpine");
    std::fs::write(&beta, "beta body").expect("write beta");
    let files = vec![alpha.clone(), alpine.clone(), beta];

    let mut app = make_app("").with_files(files);
    app.handle_event(ctrl_key('p')).expect("open palette");
    assert!(app.is_palette_open());
    {
        let view = app.view();
        let palette = view.overlay.palette.as_ref().expect("palette");
        assert_eq!(palette.query, "");
        assert_eq!(palette.items.len(), 3, "empty query = all files");
        assert_eq!(palette.selected, 0);
    }
    // Typing filters (substring fallback) and must not touch buffer.
    for c in "alp".chars() {
        app.handle_event(key(KC::Char(c))).expect("type query");
    }
    assert_eq!(app.buffer_text(), "");
    {
        let view = app.view();
        let palette = view.overlay.palette.as_ref().expect("palette");
        assert_eq!(palette.query, "alp");
        assert_eq!(
            palette.items,
            vec![
                format!("\u{E73E} {}", alpha.display()),
                format!("\u{E73E} {}", alpine.display())
            ]
        );
    }
    // Backspace widens the filter again.
    app.handle_event(key(KC::Backspace)).expect("backspace");
    {
        let view = app.view();
        assert_eq!(view.overlay.palette.as_ref().expect("palette").query, "al");
    }
    // Down selects alpine; Enter opens it and closes the palette.
    app.handle_event(key(KC::Down)).expect("down");
    app.handle_event(key(KC::Enter)).expect("enter opens");
    assert!(!app.is_palette_open());
    assert_eq!(app.buffer_text(), "alpine body");
    assert_eq!(app.path(), Some(&alpine));
    assert!(!app.is_modified());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn palette_esc_closes_without_opening_and_up_down_clamp() {
    let dir = unique_temp_dir("palette-esc");
    let a = dir.join("a.md");
    let b = dir.join("b.md");
    std::fs::write(&a, "a").expect("write a");
    std::fs::write(&b, "b").expect("write b");
    let mut app = make_app("orig").with_files(vec![a, b]);
    app.handle_event(ctrl_key('p')).expect("open");
    app.handle_event(key(KC::Up)).expect("up clamps at 0");
    assert_eq!(app.view().overlay.palette.as_ref().expect("p").selected, 0);
    app.handle_event(key(KC::Down)).expect("down");
    app.handle_event(key(KC::Down)).expect("down clamps at end");
    assert_eq!(app.view().overlay.palette.as_ref().expect("p").selected, 1);
    app.handle_event(key(KC::Esc)).expect("esc closes");
    assert!(!app.is_palette_open());
    assert_eq!(app.buffer_text(), "orig");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn palette_page_up_down_move_by_visible_page_and_clamp() {
    // `make_app` is 40x10: body height 9, so the palette shows
    // 9 - 3 = 6 rows and one page step is 6 items.
    let files: Vec<PathBuf> = (0..20)
        .map(|i| PathBuf::from(format!("/x/f{i:02}.md")))
        .collect();
    let mut app = make_app("orig").with_files(files);
    app.handle_event(ctrl_key('p')).expect("open");
    let selected = |app: &App<CropBuffer, PulldownParser>| {
        app.view().overlay.palette.as_ref().expect("p").selected
    };
    assert_eq!(selected(&app), 0);
    app.handle_event(key(KC::PageDown)).expect("page down");
    assert_eq!(selected(&app), 6);
    app.handle_event(key(KC::PageDown)).expect("page down");
    assert_eq!(selected(&app), 12);
    // PageDown clamps at the last item instead of wrapping.
    app.handle_event(key(KC::PageDown)).expect("page down");
    app.handle_event(key(KC::PageDown))
        .expect("page down clamps");
    assert_eq!(selected(&app), 19);
    // The selection stays inside the drawn window at the end.
    let palette = app.view().overlay.palette.clone().expect("p");
    assert!(
        palette.selected >= palette.scroll_offset && palette.selected < palette.scroll_offset + 6,
        "selected {} outside window at {}",
        palette.selected,
        palette.scroll_offset
    );
    app.handle_event(key(KC::PageUp)).expect("page up");
    assert_eq!(selected(&app), 13);
    // PageUp clamps at the first item instead of wrapping.
    for _ in 0..3 {
        app.handle_event(key(KC::PageUp)).expect("page up clamps");
    }
    assert_eq!(selected(&app), 0);
    assert_eq!(app.buffer_text(), "orig", "paging must not edit");
    app.handle_event(key(KC::Esc)).expect("esc closes");
    assert!(!app.is_palette_open());
}

#[test]
fn palette_paging_with_no_matches_is_a_noop() {
    let mut app = make_app("orig");
    app.handle_event(ctrl_key('p')).expect("open");
    assert!(
        app.view()
            .overlay
            .palette
            .as_ref()
            .expect("p")
            .items
            .is_empty()
    );
    app.handle_event(key(KC::PageDown))
        .expect("page down on empty");
    app.handle_event(key(KC::PageUp)).expect("page up on empty");
    let palette = app.view().overlay.palette.clone().expect("p");
    assert_eq!(palette.selected, 0);
    assert_eq!(palette.scroll_offset, 0);
    assert_eq!(app.buffer_text(), "orig", "paging must not edit");
    app.handle_event(key(KC::Esc)).expect("esc closes");
    assert!(!app.is_palette_open());
}

#[test]
fn palette_click_on_item_opens_it() {
    // `make_app` is 40x10 (body height 9). With 3 matches the
    // centred palette box is 24x6 at (8, 1): border row 1, prompt
    // row 2, items on rows 3..=5 (see `palette_box_geometry`).
    let dir = unique_temp_dir("palette-click");
    let alpha = dir.join("alpha.md");
    let alpine = dir.join("alpine.md");
    let beta = dir.join("beta.md");
    std::fs::write(&alpha, "alpha body").expect("write alpha");
    std::fs::write(&alpine, "alpine body").expect("write alpine");
    std::fs::write(&beta, "beta body").expect("write beta");
    let mut app = make_app("orig").with_files(vec![alpha, alpine.clone(), beta]);
    app.handle_event(ctrl_key('p')).expect("open palette");
    // Second drawn item (row 4) is not the keyboard selection (0).
    app.handle_event(mouse_down(10, 4)).expect("click alpine");
    assert!(!app.is_palette_open());
    assert_eq!(app.buffer_text(), "alpine body");
    assert_eq!(app.path(), Some(&alpine));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn palette_clicks_off_items_are_noops() {
    let dir = unique_temp_dir("palette-click-noop");
    let alpha = dir.join("alpha.md");
    std::fs::write(&alpha, "alpha body").expect("write alpha");
    let mut app = make_app("orig").with_files(vec![alpha.clone()]);
    app.handle_event(ctrl_key('p')).expect("open palette");
    // 1 match: box is 24x4 at (8, 2) — border row 2, prompt
    // row 3, the single item on row 4, bottom border row 5.
    for (column, row) in [(0, 0), (10, 3), (2, 4), (10, 5), (39, 9)] {
        assert_eq!(
            app.handle_event(mouse_down(column, row)).expect("click"),
            Action::None,
            "click at ({column}, {row}) must not act"
        );
        assert!(app.is_palette_open(), "palette stays open");
        assert_eq!(app.buffer_text(), "orig", "no-op click must not edit");
        assert_eq!(app.view().overlay.palette.as_ref().expect("p").selected, 0);
    }
    // The one drawn item still opens.
    app.handle_event(mouse_down(10, 4)).expect("click alpha");
    assert!(!app.is_palette_open());
    assert_eq!(app.buffer_text(), "alpha body");
    assert_eq!(app.path(), Some(&alpha));
    let _ = std::fs::remove_dir_all(&dir);

    // An empty palette ignores clicks at the would-be item row.
    let mut app = make_app("orig");
    app.handle_event(ctrl_key('p')).expect("open empty palette");
    assert_eq!(
        app.handle_event(mouse_down(20, 4)).expect("click empty"),
        Action::None
    );
    assert!(app.is_palette_open());
    assert_eq!(app.buffer_text(), "orig");
}

#[test]
fn palette_click_uses_scrolled_window() {
    // 20 matches in a 40x10 terminal: the box fills the body
    // (height 9 at y = 0), showing 6 items from row 2. One
    // PageDown moves the selection to 6 and scrolls the window
    // to start at 1, so the first drawn row is item 1, not 0.
    let dir = unique_temp_dir("palette-click-window");
    let mut files = Vec::new();
    for i in 0..20 {
        let path = dir.join(format!("f{i:02}.md"));
        std::fs::write(&path, format!("body {i:02}")).expect("write");
        files.push(path);
    }
    let mut app = make_app("orig").with_files(files);
    app.handle_event(ctrl_key('p')).expect("open palette");
    app.handle_event(key(KC::PageDown)).expect("page down");
    {
        let palette = app.view().overlay.palette.clone().expect("p");
        assert_eq!(palette.selected, 6);
        assert_eq!(palette.scroll_offset, 1);
    }
    app.handle_event(mouse_down(10, 2))
        .expect("click first visible");
    assert!(!app.is_palette_open());
    assert_eq!(
        app.buffer_text(),
        "body 01",
        "first visible row is filtered[1] in the scrolled window"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn palette_uses_attached_matcher() {
    struct ReverseMatcher;
    impl tide_search_api::FuzzyMatcher for ReverseMatcher {
        fn search(&self, query: &str, items: &[&str]) -> Vec<tide_search_api::FuzzyMatch> {
            // Match everything containing the query, reversed order.
            items
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, item)| item.contains(query))
                .map(|(index, _)| tide_search_api::FuzzyMatch {
                    index,
                    score: 0,
                    matched_indices: Vec::new(),
                })
                .collect()
        }
    }
    let files = vec![
        PathBuf::from("/x/one.md"),
        PathBuf::from("/x/two.md"),
        PathBuf::from("/x/three.md"),
    ];
    let mut app = make_app("")
        .with_files(files)
        .with_fuzzy_matcher(std::sync::Arc::new(ReverseMatcher));
    app.handle_event(ctrl_key('p')).expect("open");
    for c in ".md".chars() {
        app.handle_event(key(KC::Char(c))).expect("type");
    }
    let palette = app.view().overlay.palette.clone().expect("palette");
    assert_eq!(
        palette.items,
        vec![
            "\u{E73E} /x/three.md",
            "\u{E73E} /x/two.md",
            "\u{E73E} /x/one.md"
        ],
        "matcher order must be honoured"
    );
}

fn outline_data(app: &App<CropBuffer, PulldownParser>) -> tide_render_model::OutlineData {
    app.view().overlay.outline.clone().expect("outline open")
}

#[test]
fn outline_ctrl_o_collects_headings_in_order_with_levels_and_labels() {
    let mut app = make_app("# Title\n\nintro\n\n## First\n\n### Deep\n\n## Second\n");
    app.handle_event(ctrl_key('o')).expect("open outline");
    assert!(app.is_outline_open());
    let data = outline_data(&app);
    assert_eq!(
        data.items
            .iter()
            .map(|item| (item.label.as_str(), item.level))
            .collect::<Vec<_>>(),
        vec![("Title", 1), ("First", 2), ("Deep", 3), ("Second", 2)],
        "document order, clamped levels, plain labels"
    );
    assert_eq!(data.selected, 0, "cursor at 0 selects the first heading");
}

#[test]
fn outline_selection_starts_at_nearest_heading_at_or_after_cursor() {
    let source = "# A\n## B\n### C\n";
    let mut app = make_app(source);
    // Two visual lines down, then Home: the cursor sits at the start
    // of `### C` (the unnamed buffer starts in Insert mode, where Down
    // preserves the column instead of snapping to the line start).
    move_cursor(&mut app, KC::Down, 2);
    app.handle_event(key(KC::Home)).expect("line start");
    assert_eq!(app.cursor_byte(), 9, "cursor at the start of `### C`");
    app.handle_event(ctrl_key('o')).expect("open outline");
    assert_eq!(outline_data(&app).selected, 2);
    app.handle_event(key(KC::Esc)).expect("close");
    // Past the last heading there is no entry at/after the cursor:
    // the first entry is selected instead.
    app.handle_event(ctrl_special(KC::End))
        .expect("document end");
    app.handle_event(ctrl_key('o')).expect("reopen outline");
    assert_eq!(outline_data(&app).selected, 0);
}

#[test]
fn outline_up_down_page_keys_clamp() {
    let source = "# A\n## B\n### C\n#### D\n";
    let mut app = make_app(source);
    app.handle_event(ctrl_key('o')).expect("open");
    app.handle_event(key(KC::Up)).expect("up clamps at first");
    assert_eq!(outline_data(&app).selected, 0);
    app.handle_event(key(KC::Down)).expect("j down");
    assert_eq!(outline_data(&app).selected, 1);
    app.handle_event(key(KC::Up)).expect("k up");
    assert_eq!(outline_data(&app).selected, 0);
    for _ in 0..10 {
        app.handle_event(key(KC::Down))
            .expect("down clamps at last");
    }
    assert_eq!(outline_data(&app).selected, 3);
    // PageDown/PageUp move by one visible page (clamped).
    app.handle_event(key(KC::PageUp)).expect("page up");
    assert_eq!(outline_data(&app).selected, 0);
    app.handle_event(key(KC::PageDown))
        .expect("page down clamps");
    assert_eq!(outline_data(&app).selected, 3);
}

#[test]
fn outline_enter_jumps_to_heading_source_and_closes() {
    let source = "# A\n\ntext\n\n## B\n\nmore\n";
    let mut app = make_app(source);
    app.handle_event(ctrl_key('o')).expect("open");
    app.handle_event(key(KC::Down)).expect("select B");
    app.handle_event(key(KC::Enter)).expect("jump");
    assert!(!app.is_outline_open());
    assert_eq!(app.cursor_byte(), source.find("## B").expect("B start"));
    assert_eq!(app.buffer_text(), source, "jump never edits");
}

#[test]
fn outline_esc_closes_without_moving_cursor_and_ctrl_o_does_not_close() {
    let mut app = make_app("# A\n\n## B\n");
    app.handle_event(ctrl_key('o')).expect("open");
    assert!(app.is_outline_open());
    app.handle_event(key(KC::Down)).expect("move selection");
    app.handle_event(key(KC::Esc)).expect("close");
    assert!(!app.is_outline_open());
    assert_eq!(app.cursor_byte(), 0, "Esc must not move the cursor");
    // Ctrl+O while open does not close (Esc is the only close key).
    app.handle_event(ctrl_key('o')).expect("open again");
    assert!(app.is_outline_open());
    app.handle_event(ctrl_key('o')).expect("ctrl+o while open");
    assert!(app.is_outline_open(), "only Esc closes the outline");
    app.handle_event(key(KC::Esc)).expect("esc closes");
    assert!(!app.is_outline_open());
}

#[test]
fn outline_without_headings_reports_status_and_stays_closed() {
    let mut app = make_app("just a paragraph\n");
    app.handle_event(ctrl_key('o')).expect("open outline");
    assert!(!app.is_outline_open());
    assert_eq!(app.status(), "No headings in document");
}

#[test]
fn outline_click_maps_through_scrolled_window() {
    // 20 headings in a 40x10 terminal: the box fills the body
    // (height 9 at y = 0) and shows 6 items from row 2. One PageDown
    // moves the selection to 6 and scrolls the window to start at 1,
    // so the first drawn row is heading 1, not 0.
    let source: String = (0..20).map(|i| format!("## H{i:02}\n")).collect();
    let mut app = make_app(&source);
    app.handle_event(ctrl_key('o')).expect("open");
    app.handle_event(key(KC::PageDown)).expect("page down");
    {
        let data = outline_data(&app);
        assert_eq!(data.selected, 6);
        assert_eq!(data.scroll_offset, 1);
    }
    app.handle_event(mouse_down(10, 2))
        .expect("click first visible");
    assert!(!app.is_outline_open());
    assert_eq!(app.cursor_byte(), source.find("## H01").expect("H01 start"));
}

#[test]
fn outline_wheel_moves_selection_and_clamps() {
    let mut app = make_app("# A\n## B\n### C\n");
    app.handle_event(ctrl_key('o')).expect("open");
    let wheel = |kind| mouse(kind, 0, 0);
    app.handle_event(wheel(tide_terminal_api::MouseEventKind::ScrollDown))
        .expect("wheel down");
    assert_eq!(outline_data(&app).selected, 1);
    app.handle_event(wheel(tide_terminal_api::MouseEventKind::ScrollDown))
        .expect("wheel down");
    app.handle_event(wheel(tide_terminal_api::MouseEventKind::ScrollDown))
        .expect("wheel down clamps");
    assert_eq!(outline_data(&app).selected, 2);
    app.handle_event(wheel(tide_terminal_api::MouseEventKind::ScrollUp))
        .expect("wheel up");
    assert_eq!(outline_data(&app).selected, 1);
    assert!(app.is_outline_open(), "wheel never closes the outline");
}

fn find_data(app: &App<CropBuffer, PulldownParser>) -> tide_render_model::FindBarData {
    app.view().overlay.find.clone().expect("find open")
}

#[test]
fn find_opens_via_ctrl_f_in_both_modes() {
    let mut app = make_named_app("one two");
    app.handle_event(ctrl_key('f')).expect("ctrl+f opens");
    assert!(app.is_find_open());
    assert_eq!(find_data(&app).query, "", "opens with an empty query");
    app.handle_event(key(KC::Esc)).expect("cancel");

    // Insert mode: '/' still inserts text; Ctrl+F opens the bar.
    let mut app = make_app("one two");
    assert_eq!(app.mode(), EditorMode::Insert);
    app.handle_event(key(KC::Char('/'))).expect("slash inserts");
    assert!(!app.is_find_open());
    assert_eq!(app.buffer_text(), "/one two");
    app.handle_event(ctrl_key('f')).expect("ctrl+f opens");
    assert!(app.is_find_open());
    assert_eq!(app.mode(), EditorMode::Insert, "find does not change mode");
    app.handle_event(key(KC::Esc)).expect("cancel");
    assert!(!app.is_find_open());
}

#[test]
fn find_typing_updates_match_count_without_moving_cursor() {
    let mut app = make_named_app("one two one");
    for _ in 0..5 {
        app.handle_event(key(KC::Right)).expect("right");
    }
    let cursor = app.cursor_byte();
    app.handle_event(ctrl_key('f')).expect("open");
    type_chars(&mut app, "one");
    let data = find_data(&app);
    assert_eq!(data.query, "one");
    assert_eq!(data.match_count, 2);
    assert_eq!(app.cursor_byte(), cursor, "typing never moves the cursor");
    assert_eq!(app.buffer_text(), "one two one", "typing never edits");
    // Backspace narrows the query again, still without moving.
    app.handle_event(key(KC::Backspace)).expect("backspace");
    assert_eq!(find_data(&app).query, "on");
    assert_eq!(app.cursor_byte(), cursor);
}

#[test]
fn find_backspace_removes_last_grapheme() {
    let mut app = make_named_app("aé");
    app.handle_event(ctrl_key('f')).expect("open");
    type_chars(&mut app, "aé");
    assert_eq!(find_data(&app).query, "aé");
    app.handle_event(key(KC::Backspace)).expect("backspace");
    assert_eq!(find_data(&app).query, "a", "é removed as one grapheme");
}

#[test]
fn find_current_starts_at_nearest_match_at_or_after_cursor() {
    let mut app = make_named_app("ab ab ab");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(key(KC::Right)).expect("right");
    assert_eq!(app.cursor_byte(), 2);
    app.handle_event(ctrl_key('f')).expect("open");
    type_chars(&mut app, "ab");
    // Matches start at 0, 3 and 6: cursor 2 selects the one at 3.
    assert_eq!(find_data(&app).current, Some(1));
    app.handle_event(key(KC::Esc)).expect("cancel");

    // Past the last match start, selection wraps to the first.
    for _ in 0..5 {
        app.handle_event(key(KC::Right)).expect("right");
    }
    assert_eq!(app.cursor_byte(), 7);
    app.handle_event(ctrl_key('f')).expect("open");
    type_chars(&mut app, "ab");
    assert_eq!(find_data(&app).current, Some(0));
}

#[test]
fn find_down_up_cycle_with_wrap_and_keep_cursor() {
    let mut app = make_named_app("x x x");
    let cursor = app.cursor_byte();
    app.handle_event(ctrl_key('f')).expect("open");
    type_chars(&mut app, "x");
    assert_eq!(find_data(&app).current, Some(0));
    app.handle_event(key(KC::Down)).expect("down");
    assert_eq!(find_data(&app).current, Some(1));
    app.handle_event(key(KC::Down)).expect("down");
    assert_eq!(find_data(&app).current, Some(2));
    app.handle_event(key(KC::Down)).expect("down wraps");
    assert_eq!(find_data(&app).current, Some(0));
    app.handle_event(key(KC::Up)).expect("up wraps");
    assert_eq!(find_data(&app).current, Some(2));
    // Ctrl+N/Ctrl+P are unbound inside the find bar (arrows only).
    app.handle_event(ctrl_key('n')).expect("ctrl+n ignored");
    assert_eq!(find_data(&app).current, Some(2));
    assert_eq!(app.cursor_byte(), cursor, "cycling never moves the cursor");
}

#[test]
fn find_enter_accepts_match_start_and_clears_selection() {
    let mut app = make_named_app("abc abc");
    app.handle_event(shift_key(KC::Right)).expect("select");
    assert_eq!(
        app.selection(),
        Some(SourceRange {
            start: ByteOffset(0),
            end: ByteOffset(1),
        })
    );
    app.handle_event(ctrl_key('f')).expect("open");
    type_chars(&mut app, "abc");
    // Saved cursor is 1: the nearest match at/after it starts at 4.
    assert_eq!(find_data(&app).current, Some(1));
    app.handle_event(key(KC::Enter)).expect("accept");
    assert!(!app.is_find_open());
    assert_eq!(app.cursor_byte(), 4, "cursor at the accepted match start");
    assert_eq!(app.selection(), None, "accept collapses the selection");
}

#[test]
fn find_esc_restores_cursor_and_anchor() {
    let mut app = make_named_app("hello world");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(shift_key(KC::Right)).expect("select");
    assert_eq!(app.cursor_byte(), 3);
    assert_eq!(
        app.selection(),
        Some(SourceRange {
            start: ByteOffset(2),
            end: ByteOffset(3),
        })
    );
    app.handle_event(ctrl_key('f')).expect("open");
    type_chars(&mut app, "world");
    assert_eq!(find_data(&app).current, Some(0));
    app.handle_event(key(KC::Esc)).expect("cancel");
    assert!(!app.is_find_open());
    assert_eq!(app.cursor_byte(), 3, "cursor restored");
    assert_eq!(
        app.selection(),
        Some(SourceRange {
            start: ByteOffset(2),
            end: ByteOffset(3),
        }),
        "anchor restored"
    );
}

#[test]
fn find_n_and_shift_n_repeat_after_accept_with_wrap() {
    let mut app = make_named_app("a b a b a");
    app.handle_event(ctrl_key('f')).expect("open");
    type_chars(&mut app, "a");
    app.handle_event(key(KC::Enter)).expect("accept first");
    assert_eq!(app.cursor_byte(), 0);
    app.handle_event(key(KC::Char('n'))).expect("n");
    assert_eq!(app.cursor_byte(), 4);
    app.handle_event(key(KC::Char('n'))).expect("n");
    assert_eq!(app.cursor_byte(), 8);
    app.handle_event(key(KC::Char('n'))).expect("n wraps");
    assert_eq!(app.cursor_byte(), 0);
    app.handle_event(key(KC::Char('N'))).expect("N wraps");
    assert_eq!(app.cursor_byte(), 8);
    app.handle_event(key(KC::Char('N'))).expect("N");
    assert_eq!(app.cursor_byte(), 4);
}

#[test]
fn find_no_previous_search_status() {
    let mut app = make_named_app("abc");
    app.handle_event(key(KC::Char('n'))).expect("n");
    assert_eq!(app.status(), "No previous search");
    // A remembered query with no matches reports the same.
    app.handle_event(ctrl_key('f')).expect("open");
    type_chars(&mut app, "zzz");
    app.handle_event(key(KC::Enter)).expect("accept empty");
    assert!(!app.is_find_open());
    app.handle_event(key(KC::Char('n'))).expect("n");
    assert_eq!(app.status(), "No previous search");
}

#[test]
fn find_empty_query_has_no_matches() {
    let mut app = make_named_app("abc");
    app.handle_event(ctrl_key('f')).expect("open");
    let data = find_data(&app);
    assert_eq!(data.match_count, 0);
    assert_eq!(data.current, None);
}

#[test]
fn find_matches_are_ascii_case_insensitive_and_non_overlapping() {
    let mut app = make_named_app("AbC abc ABC aaa é É");
    app.handle_event(ctrl_key('f')).expect("open");
    type_chars(&mut app, "abc");
    let matches = app.find.as_ref().expect("find").matches.clone();
    assert_eq!(
        matches.iter().map(|r| r.start.get()).collect::<Vec<_>>(),
        vec![0, 4, 8],
        "ASCII case folded, document order"
    );
    app.handle_event(key(KC::Esc)).expect("cancel");
    app.handle_event(ctrl_key('f')).expect("open");
    type_chars(&mut app, "aa");
    let matches = app.find.as_ref().expect("find").matches.clone();
    assert_eq!(
        matches.iter().map(|r| r.start.get()).collect::<Vec<_>>(),
        vec![12],
        "non-overlapping left to right"
    );
    app.handle_event(key(KC::Esc)).expect("cancel");
    app.handle_event(ctrl_key('f')).expect("open");
    type_chars(&mut app, "é");
    let matches = app.find.as_ref().expect("find").matches.clone();
    assert_eq!(
        matches.iter().map(|r| r.start.get()).collect::<Vec<_>>(),
        vec![16],
        "non-ASCII bytes match exactly (é never matches É)"
    );
}

#[test]
fn find_paste_appends_sanitized_query_without_editing_buffer() {
    let mut app = make_named_app("alpha");
    app.handle_event(ctrl_key('f')).expect("open");
    app.handle_event(TerminalEvent::Paste("al\npha\r\n".to_owned()))
        .expect("paste");
    assert_eq!(find_data(&app).query, "alpha");
    assert_eq!(find_data(&app).match_count, 1);
    assert_eq!(app.buffer_text(), "alpha", "paste never edits the buffer");
}

#[test]
fn find_palette_and_outline_are_mutually_exclusive() {
    let mut app = make_named_app("# H\n\nbody").with_files(vec![PathBuf::from("/x/a.md")]);
    app.open_find().expect("open find");
    assert!(app.is_find_open());
    app.open_palette();
    assert!(app.is_palette_open());
    assert!(!app.is_find_open(), "palette opening closes find");
    app.open_find().expect("open find");
    assert!(!app.is_palette_open(), "find opening closes palette");
    app.open_outline();
    assert!(app.is_outline_open());
    assert!(!app.is_find_open(), "outline opening closes find");
    app.open_find().expect("open find");
    assert!(!app.is_outline_open(), "find opening closes outline");
}

#[test]
fn explorer_toggle_navigate_and_enter_opens_file() {
    let dir = unique_temp_dir("explorer");
    let a = dir.join("a.md");
    let b = dir.join("b.md");
    std::fs::write(&a, "aaa").expect("write a");
    std::fs::write(&b, "bbb").expect("write b");
    let tree =
        tide_explorer::ExplorerTree::build(dir.clone(), [(a.clone(), false), (b.clone(), false)]);
    let mut app = make_app("start").with_explorer(tree).with_files(vec![a, b]);

    app.handle_event(ctrl_key('e')).expect("open explorer");
    assert!(app.is_explorer_open());
    // FLIP (Phase 1): opening the explorer leaves focus on the
    // document; navigation keys go to the explorer only once its
    // pane is focused.
    assert_eq!(app.focus(), PaneFocus::Document);
    app.focus_explorer();
    {
        let view = app.view();
        // FLIP (Phase 5 rich rows): file rows gain a 2-cell guide
        // spacer aligned with the directory chevron.
        assert_eq!(
            view.overlay
                .sidebar
                .iter()
                .map(SidebarRow::text)
                .collect::<Vec<_>>(),
            vec!["  \u{E73E} a.md", "  \u{E73E} b.md"]
        );
        assert_eq!(view.overlay.sidebar_selected, 0);
    }
    app.handle_event(key(KC::Down)).expect("down");
    assert_eq!(app.view().overlay.sidebar_selected, 1);
    app.handle_event(key(KC::Enter)).expect("enter opens b");
    // Opening a file keeps the sidebar open (and focused), still
    // listing the entries, with the selection on the opened entry.
    assert!(app.is_explorer_open());
    assert_eq!(app.focus(), PaneFocus::Explorer);
    assert_eq!(app.buffer_text(), "bbb");
    assert_eq!(app.path(), Some(&dir.join("b.md")));
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec!["  \u{E73E} a.md", "  \u{E73E} b.md"]
    );
    assert_eq!(app.view().overlay.sidebar_selected, 1);
    // FLIP (Phase 1): Esc in the explorer pane returns focus to the
    // document (sidebar stays open, no quit); Ctrl+E closes it.
    assert_eq!(
        app.handle_event(key(KC::Esc))
            .expect("esc focuses document"),
        Action::Redraw
    );
    assert_eq!(app.focus(), PaneFocus::Document);
    assert!(app.is_explorer_open(), "Esc must not close the sidebar");
    app.handle_event(ctrl_key('e')).expect("close");
    assert!(!app.is_explorer_open());
    app.handle_event(ctrl_key('e')).expect("reopen");
    assert!(app.is_explorer_open());
    assert_eq!(app.focus(), PaneFocus::Document);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn explorer_reflows_prose_to_the_visible_document_width() {
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(root.clone(), [(root.join("a.md"), false)]);
    let mut app = App::new(
        CropBuffer::from_text("one two three four five six seven"),
        PulldownParser::new(),
        Some(root.join("a.md")),
        40,
        10,
    )
    .expect("app")
    .with_explorer(tree)
    .with_explorer_open(true);
    assert_eq!(app.model.width, 40 - app.sidebar_width());
    assert!(app.model.lines.len() > 1);
    for line in &app.model.lines {
        assert!(tide_text::display_width(&line.text()) < app.model.width);
    }
    app.handle_event(ctrl_key('e')).expect("hide");
    assert_eq!(app.model.width, 40);
    assert_eq!(app.model.lines.len(), 1);
    app.handle_event(ctrl_key('e')).expect("show");
    assert!(app.model.lines.len() > 1);
}

#[test]
fn explorer_can_start_open_with_explorer_open() {
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [(root.join("a.txt"), false), (root.join("b.txt"), false)],
    );
    let mut app = make_app("start")
        .with_explorer(tree)
        .with_explorer_open(true);
    assert!(app.is_explorer_open());
    // Startup-open leaves focus on the document pane.
    assert_eq!(app.focus(), PaneFocus::Document);
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec![
            format!("  {} a.txt", txt_file_icon()),
            format!("  {} b.txt", txt_file_icon())
        ]
    );
    // Ctrl+E toggles it closed from the startup-open state.
    app.handle_event(ctrl_key('e')).expect("close explorer");
    assert!(!app.is_explorer_open());
    assert!(app.view().overlay.sidebar.is_empty());
}

#[test]
fn explorer_sidebar_indents_and_marks_directories() {
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [
            (root.join("src/main.rs"), false),
            (root.join("a.txt"), false),
        ],
    );
    let mut app = make_app("").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open");
    // Collapsed default: only the root's direct children are visible.
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        // FLIP (Phase 5 rich rows): dirs gain a ▾/▸ chevron segment,
        // files gain the aligned 2-cell guide spacer.
        vec![
            "▸ \u{F07B} src/".to_string(),
            format!("  {} a.txt", txt_file_icon())
        ]
    );
    // Expanding the directory reveals its children, indented.
    app.focus_explorer();
    app.handle_event(key(KC::Right)).expect("expand src");
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec![
            "▾ \u{F07C} src/".to_string(),
            format!("    {} main.rs", rs_file_icon()),
            format!("  {} a.txt", txt_file_icon())
        ]
    );
}

#[test]
fn external_change_reloads_unmodified_buffer() {
    let dir = unique_temp_dir("external");
    let path = dir.join("note.md");
    std::fs::write(&path, "one\n").expect("seed");
    let mut app = App::new(
        CropBuffer::from_text("one\n"),
        PulldownParser::new(),
        Some(path.clone()),
        40,
        10,
    )
    .expect("app");
    for _ in 0..3 {
        app.handle_event(key(KC::Right)).expect("right");
    }
    assert_eq!(app.cursor_byte(), 3);
    std::fs::write(&path, "x\n").expect("external edit");
    app.handle_external_change().expect("reload");
    assert_eq!(app.buffer_text(), "x\n");
    assert_eq!(app.cursor_byte(), 2, "cursor clamped to new length");
    assert!(!app.is_modified());
    assert_eq!(app.status(), "Reloaded (changed on disk)");
    // History was cleared: undo is a no-op and keeps new content.
    app.handle_event(ctrl_key('z')).expect("undo noop");
    assert_eq!(app.buffer_text(), "x\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn external_change_never_clobbers_modified_buffer() {
    let dir = unique_temp_dir("external-modified");
    let path = dir.join("note.md");
    std::fs::write(&path, "one\n").expect("seed");
    let mut app = App::new(
        CropBuffer::from_text("one\n"),
        PulldownParser::new(),
        Some(path.clone()),
        40,
        10,
    )
    .expect("app");
    // FLIP (Phase 1): bound file starts Normal; 'i' enters Insert.
    assert_eq!(app.mode(), EditorMode::Normal);
    app.handle_event(key(KC::Char('i'))).expect("enter insert");
    app.handle_event(key(KC::Char('!'))).expect("type");
    assert!(app.is_modified());
    std::fs::write(&path, "external\n").expect("external edit");
    app.handle_external_change().expect("warn only");
    assert_eq!(app.buffer_text(), "!one\n", "buffer must not be clobbered");
    assert!(app.is_modified());
    assert!(
        app.status().contains("changed on disk") && !app.status().contains("Reloaded"),
        "status: {}",
        app.status()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn external_change_with_same_content_preserves_history() {
    // E.g. the watcher firing for our own save: identical on-disk
    // contents must not clear the undo history.
    let dir = unique_temp_dir("external-same");
    let path = dir.join("note.md");
    std::fs::write(&path, "one\n").expect("seed");
    let mut app = App::new(
        CropBuffer::from_text("one\n"),
        PulldownParser::new(),
        Some(path.clone()),
        40,
        10,
    )
    .expect("app");
    // FLIP (Phase 1): bound file starts Normal; 'i' enters Insert.
    app.handle_event(key(KC::Char('i'))).expect("enter insert");
    app.handle_event(key(KC::Char('!'))).expect("type");
    app.handle_event(ctrl_key('s')).expect("save");
    app.handle_external_change().expect("same content noop");
    assert_eq!(app.buffer_text(), "!one\n");
    app.handle_event(ctrl_key('z')).expect("undo still works");
    assert_eq!(app.buffer_text(), "one\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn external_change_without_path_is_noop() {
    let mut app = make_app("x");
    app.handle_external_change().expect("noop");
    assert_eq!(app.buffer_text(), "x");
}

#[test]
fn mouse_click_places_cursor_and_clamps_overshoot() {
    let mut app = make_app("hello\nworld");
    // Markdown content starts after one pad cell, so cell 3 is 'l'.
    app.handle_event(mouse_down(3, 0)).expect("click");
    assert_eq!(app.cursor_byte(), 2);
    app.handle_event(mouse_up(3, 0)).expect("release");
    assert_eq!(app.selection(), None, "plain click selects nothing");
    // Past the last line/column: clamps to the last grapheme end.
    app.handle_event(mouse_down(99, 99))
        .expect("click past end");
    assert_eq!(app.cursor_byte(), "hello\nworld".len());
    app.handle_event(mouse_up(99, 99)).expect("release");
    // Click on the status row (row == body rows) is ignored.
    let before = app.cursor_byte();
    app.handle_event(mouse_down(0, 9)).expect("status click");
    assert_eq!(app.cursor_byte(), before);
}

#[test]
fn mouse_drag_extends_selection_from_press_anchor() {
    let mut app = make_app("hello");
    // One pad cell shifts the content: 'h' is cell 1, 'e' cell 2.
    app.handle_event(mouse_down(2, 0)).expect("press");
    // Dragging to cell 5 ('o') spans "ell" (cells 2..=5).
    app.handle_event(mouse_drag(5, 0)).expect("drag");
    assert_eq!(app.cursor_byte(), 4);
    assert_eq!(app.selected_text(), "ell");
    app.handle_event(mouse_up(5, 0)).expect("release");
    assert_eq!(app.selected_text(), "ell", "release keeps selection");
    // Drag events after release are ignored.
    app.handle_event(mouse_drag(0, 0)).expect("stray drag");
    assert_eq!(app.cursor_byte(), 4);
    assert_eq!(app.selected_text(), "ell");
}

#[test]
fn shift_click_extends_existing_selection() {
    let mut app = make_app("hello");
    app.handle_event(shift_key(KC::Right)).expect("extend h");
    assert_eq!(app.selected_text(), "h");
    let shift_click = TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
        kind: tide_terminal_api::MouseEventKind::Down(tide_terminal_api::MouseButton::Left),
        // One pad cell shifts the content: cell 5 is 'o'.
        column: 5,
        row: 0,
        modifiers: tide_terminal_api::Modifiers::SHIFT,
    });
    app.handle_event(shift_click).expect("shift-click");
    assert_eq!(app.selected_text(), "hell");
}

#[test]
fn mouse_wheel_scrolls_document_without_moving_cursor() {
    let source: String = (0..20).map(|i| format!("line{i:02}\n")).collect();
    let mut app = make_app(&source);
    app.handle_event(key(KC::Char('x'))).expect("type");
    let cursor = app.cursor_byte();
    app.handle_event(mouse(tide_terminal_api::MouseEventKind::ScrollDown, 0, 0))
        .expect("wheel down");
    assert_eq!(app.view().scroll_line, 3);
    assert_eq!(app.cursor_byte(), cursor);
    app.handle_event(mouse(tide_terminal_api::MouseEventKind::ScrollDown, 0, 0))
        .expect("wheel down");
    app.handle_event(mouse(tide_terminal_api::MouseEventKind::ScrollUp, 0, 0))
        .expect("wheel up");
    assert_eq!(app.view().scroll_line, 3);
    // FLIP (Phase 5): wheel over the sidebar scrolls its offset
    // instead of moving the explorer selection.
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [(root.join("a.txt"), false), (root.join("b.txt"), false)],
    );
    let mut app = make_app("text").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // Clicking a body cell past the sidebar places the cursor at
    // the body-relative column; the sidebar starts at column 0.
    let sidebar_w = u16::try_from(app.sidebar_width()).expect("width");
    app.handle_event(mouse_down(sidebar_w, 0))
        .expect("body click");
    assert_eq!(app.cursor_byte(), 0);
    app.handle_event(mouse(tide_terminal_api::MouseEventKind::ScrollDown, 0, 0))
        .expect("wheel over sidebar");
    // Selection unchanged (2 entries fit the page, so the offset
    // cannot move either); the header-row click below also leaves
    // it alone. An entry click on row 2 (b.txt, row 1 is a.txt)
    // selects it.
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    assert_eq!(app.view().overlay.sidebar_scroll, 0);
    app.handle_event(mouse_down(0, 2))
        .expect("sidebar entry click");
    assert_eq!(app.view().overlay.sidebar_selected, 1);
}

#[test]
fn palette_scroll_offset_follows_selection() {
    let files: Vec<PathBuf> = (0..20)
        .map(|i| PathBuf::from(format!("/x/file{i:02}.md")))
        .collect();
    let mut app = make_app("").with_files(files);
    app.handle_event(ctrl_key('p')).expect("open palette");
    // Height 10 -> body 9 rows -> palette shows 9 - 3 = 6 items.
    let visible = app.palette_visible_rows();
    assert_eq!(visible, 6);
    for _ in 0..10 {
        app.handle_event(key(KC::Down)).expect("down");
    }
    {
        let palette = app.view().overlay.palette.clone().expect("palette");
        assert_eq!(palette.selected, 10);
        assert_eq!(palette.scroll_offset, 10 + 1 - visible);
        assert!(
            palette.selected >= palette.scroll_offset
                && palette.selected < palette.scroll_offset + visible,
            "selected must be inside the window: {palette:?}"
        );
    }
    // Typing reset the selection back to the top window.
    for _ in 0..10 {
        app.handle_event(key(KC::Up)).expect("up");
    }
    let palette = app.view().overlay.palette.clone().expect("palette");
    assert_eq!(palette.scroll_offset, 0);
    // Query changes reset both selection and offset.
    app.handle_event(key(KC::Char('f'))).expect("type query");
    let palette = app.view().overlay.palette.clone().expect("palette");
    assert_eq!(palette.selected, 0);
    assert_eq!(palette.scroll_offset, 0);
}

#[test]
fn explorer_left_collapses_right_expands_and_enter_toggles() {
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [
            (root.join("src/main.rs"), false),
            (root.join("src/lib.rs"), false),
            (root.join("a.txt"), false),
        ],
    );
    let mut app = make_app("hello").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open");
    // FLIP (Phase 1): focus the explorer pane before its keys apply.
    app.focus_explorer();
    // Collapsed default: only top-level entries, `src` first.
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec![
            "▸ \u{F07B} src/".to_string(),
            format!("  {} a.txt", txt_file_icon())
        ]
    );
    assert!(!app.explorer_expansion().is_expanded(&root.join("src")));
    // Right expands the selected directory.
    app.handle_event(key(KC::Right)).expect("expand");
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec![
            "▾ \u{F07C} src/".to_string(),
            format!("    {} lib.rs", rs_file_icon()),
            format!("    {} main.rs", rs_file_icon()),
            format!("  {} a.txt", txt_file_icon())
        ]
    );
    assert!(app.explorer_expansion().is_expanded(&root.join("src")));
    // Left collapses it again.
    app.handle_event(key(KC::Left)).expect("collapse");
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec![
            "▸ \u{F07B} src/".to_string(),
            format!("  {} a.txt", txt_file_icon())
        ]
    );
    assert!(!app.explorer_expansion().is_expanded(&root.join("src")));
    // Enter toggles a directory without closing the sidebar.
    app.handle_event(key(KC::Enter)).expect("toggle");
    assert!(app.is_explorer_open());
    assert_eq!(app.view().overlay.sidebar_len(), 4);
    app.handle_event(key(KC::Enter)).expect("toggle back");
    assert_eq!(app.view().overlay.sidebar_len(), 2);
    // Re-expand so the file rows are reachable, then go down to a file.
    app.handle_event(key(KC::Enter)).expect("expand again");
    // Down onto a file: FLIP (Phase 1) — while explorer-focused,
    // Left/Right on a file are ignored (no fall-through to document
    // cursor movement, which was the pre-modal behaviour).
    app.handle_event(key(KC::Down)).expect("down to lib.rs");
    app.handle_event(key(KC::Down)).expect("down to main.rs");
    app.handle_event(key(KC::Down)).expect("down to a.txt");
    assert_eq!(app.view().overlay.sidebar_selected, 3);
    let cursor = app.cursor_byte();
    app.handle_event(key(KC::Right))
        .expect("right on file ignored");
    assert_eq!(app.cursor_byte(), cursor, "no fall-through while focused");
    app.handle_event(key(KC::Left))
        .expect("left on file ignored");
    assert_eq!(app.cursor_byte(), cursor, "no fall-through while focused");
}

#[test]
fn explorer_page_up_down_move_by_visible_page_and_clamp() {
    // `make_app` is 40x10: body height 9, so one page step in the
    // sidebar is 9 entries (the same `body_rows()` page the
    // palette and document paging use).
    let root = PathBuf::from("/root");
    let entries: Vec<(PathBuf, bool)> = (0..20)
        .map(|i| (root.join(format!("f{i:02}.md")), false))
        .collect();
    let tree = tide_explorer::ExplorerTree::build(root.clone(), entries);
    let mut app = make_app("hello").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // FLIP (Phase 1): explorer keys apply only when it is focused.
    app.focus_explorer();
    assert_eq!(app.view().overlay.sidebar_len(), 20);
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    app.handle_event(key(KC::PageDown)).expect("page down");
    assert_eq!(app.view().overlay.sidebar_selected, 9);
    app.handle_event(key(KC::PageDown)).expect("page down");
    assert_eq!(app.view().overlay.sidebar_selected, 18);
    // PageDown clamps at the last entry instead of wrapping.
    app.handle_event(key(KC::PageDown))
        .expect("page down clamps");
    app.handle_event(key(KC::PageDown))
        .expect("page down stays clamped");
    assert_eq!(app.view().overlay.sidebar_selected, 19);
    app.handle_event(key(KC::PageUp)).expect("page up");
    assert_eq!(app.view().overlay.sidebar_selected, 10);
    // PageUp clamps at the first entry instead of wrapping.
    for _ in 0..3 {
        app.handle_event(key(KC::PageUp)).expect("page up clamps");
    }
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    // Paging the sidebar must not move the document cursor,
    // open anything, or close the sidebar.
    assert_eq!(app.buffer_text(), "hello", "paging must not edit");
    assert_eq!(app.cursor_byte(), 0, "paging must not move cursor");
    assert!(app.is_explorer_open());
}

#[test]
fn explorer_paging_with_no_entries_is_a_noop() {
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(root, []);
    let mut app = make_app("hello").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // FLIP (Phase 1): focus the (empty) explorer pane explicitly.
    app.focus_explorer();
    assert!(app.view().overlay.sidebar.is_empty());
    app.handle_event(key(KC::PageDown))
        .expect("page down on empty");
    app.handle_event(key(KC::PageUp)).expect("page up on empty");
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    assert_eq!(app.buffer_text(), "hello", "paging must not edit");
    assert_eq!(app.cursor_byte(), 0, "paging must not move cursor");
    assert!(app.is_explorer_open());
}

#[test]
fn explorer_single_click_on_file_opens_it() {
    let dir = unique_temp_dir("explorer-click");
    let other = dir.join("other.md");
    std::fs::write(&other, "other body").expect("write other");
    let tree = tide_explorer::ExplorerTree::build(
        dir.clone(),
        [(other.clone(), false), (dir.join("a.txt"), false)],
    );
    let mut app = make_app("orig").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // a.txt sorts before other.md; selection starts on a.txt.
    // FLIP (Phase 5): row 0 is the header, so other.md is drawn on
    // row 2 (a.txt on row 1). A single click selects AND opens it
    // (2026-12-13 single-click ruling), leaving the sidebar open
    // and focusing the document.
    app.handle_event(mouse_down(0, 2)).expect("single click");
    assert_eq!(app.view().overlay.sidebar_selected, 1);
    assert_eq!(
        app.buffer_text(),
        "other body",
        "single click must open, not just select"
    );
    assert_eq!(app.path(), Some(&other));
    assert!(app.is_explorer_open());
    assert_eq!(
        app.focus(),
        PaneFocus::Document,
        "opening a file focuses the document"
    );
    // A second click on the now-bound row is harmless: focus only,
    // no re-open/reload.
    app.handle_event(mouse_down(0, 2)).expect("second click");
    assert_eq!(app.buffer_text(), "other body");
    assert_eq!(app.path(), Some(&other));
    assert_eq!(app.focus(), PaneFocus::Document);
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec![
            format!("  {} a.txt", txt_file_icon()),
            "  \u{E73E} other.md".to_string()
        ]
    );
    assert_eq!(app.view().overlay.sidebar_selected, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn explorer_opening_file_keeps_sidebar_open_for_enter_and_single_click() {
    // Regression: opening a file from the explorer must not close
    // the sidebar, via either Enter or a single click on its row.
    // The sidebar still lists its entries, the selection stays on
    // the opened entry, and only the buffer switches to the opened
    // file (mouse opening also focuses the document).
    let dir = unique_temp_dir("explorer-open-keeps-sidebar");
    let a = dir.join("a.md");
    let b = dir.join("b.md");
    std::fs::write(&a, "aaa").expect("write a");
    std::fs::write(&b, "bbb").expect("write b");
    let tree =
        tide_explorer::ExplorerTree::build(dir.clone(), [(a.clone(), false), (b.clone(), false)]);
    let mut app = make_app("start")
        .with_explorer(tree)
        .with_files(vec![a.clone(), b.clone()]);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // FLIP (Phase 1): focus the explorer pane before its keys apply.
    app.focus_explorer();
    // Enter path: Down selects b.md, Enter opens it.
    app.handle_event(key(KC::Down)).expect("down to b");
    app.handle_event(key(KC::Enter)).expect("enter opens b");
    assert!(
        app.is_explorer_open(),
        "Enter-opening a file must keep the sidebar open"
    );
    assert_eq!(app.buffer_text(), "bbb");
    assert_eq!(app.path(), Some(&b));
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec!["  \u{E73E} a.md", "  \u{E73E} b.md"]
    );
    assert_eq!(app.view().overlay.sidebar_selected, 1);
    // Single-click path: one click on a.md's row selects and opens
    // it (2026-12-13 ruling), keeping the sidebar open.
    // FLIP (Phase 5): a.md is drawn on row 1 (row 0 is the header).
    app.handle_event(mouse_down(0, 1))
        .expect("single click on a");
    assert!(
        app.is_explorer_open(),
        "single-click-opening a file must keep the sidebar open"
    );
    assert_eq!(
        app.focus(),
        PaneFocus::Document,
        "mouse opening focuses the document"
    );
    assert_eq!(app.buffer_text(), "aaa");
    assert_eq!(app.path(), Some(&a));
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec!["  \u{E73E} a.md", "  \u{E73E} b.md"]
    );
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn explorer_click_on_directory_toggles_it() {
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [
            (root.join("src/main.rs"), false),
            (root.join("a.txt"), false),
        ],
    );
    let mut app = make_app("hello").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // Collapsed default: only the top-level entries are drawn.
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec![
            "▸ \u{F07B} src/".to_string(),
            format!("  {} a.txt", txt_file_icon())
        ]
    );
    // FLIP (Phase 5): `src/` is drawn on row 1 (row 0 is the
    // header). A single click toggles it (2026-12-13 ruling):
    // expands without closing the sidebar, explorer keeps focus.
    app.handle_event(mouse_down(0, 1)).expect("click dir");
    assert!(app.is_explorer_open());
    assert_eq!(
        app.focus(),
        PaneFocus::Explorer,
        "dir toggle keeps explorer focus"
    );
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec![
            "▾ \u{F07C} src/".to_string(),
            format!("    {} main.rs", rs_file_icon()),
            format!("  {} a.txt", txt_file_icon())
        ]
    );
    assert!(app.explorer_expansion().is_expanded(&root.join("src")));
    // Clicking it again (still selected) collapses it back.
    app.handle_event(mouse_down(0, 1)).expect("click again");
    assert_eq!(app.view().overlay.sidebar_len(), 2);
    assert!(!app.explorer_expansion().is_expanded(&root.join("src")));
    assert_eq!(app.buffer_text(), "hello", "toggling must not edit");
}

#[test]
fn layout_cache_hits_on_unchanged_refresh_and_misses_after_edit() {
    let mut app = make_app("hello world");
    let after_new = app.layout_cache_stats();
    assert_eq!(
        after_new.misses, 1,
        "initial layout in new(): {after_new:?}"
    );
    assert_eq!(after_new.hits, 0);

    // Second refresh with unchanged inputs: same source, document,
    // cursor, options and syntax epoch -> cache hit, no new miss.
    app.refresh().expect("unchanged refresh");
    let after_hit = app.layout_cache_stats();
    assert_eq!(after_hit.hits, after_new.hits + 1, "{after_hit:?}");
    assert_eq!(after_hit.misses, after_new.misses, "{after_hit:?}");

    // An edit changes source/revision, so the next layout misses.
    app.handle_event(key(KC::Char('!'))).expect("type");
    let after_edit = app.layout_cache_stats();
    assert_eq!(after_edit.misses, after_hit.misses + 1, "{after_edit:?}");
    assert_eq!(after_edit.hits, after_hit.hits, "{after_edit:?}");
}

#[test]
fn parse_cache_hits_on_unchanged_refresh_and_misses_after_edit() {
    let mut app = make_app("hello world");
    let after_new = app.parse_cache_stats();
    assert_eq!(after_new.misses, 1, "initial parse in new(): {after_new:?}");
    assert_eq!(after_new.hits, 0);

    // An unchanged refresh (same revision, same source allocation) now
    // reuses the live document without consulting the parse cache at
    // all (perf-and-bugs-2 step 3): neither a hit nor a miss.
    app.refresh().expect("unchanged refresh");
    let after_hit = app.parse_cache_stats();
    assert_eq!(after_hit.hits, after_new.hits, "{after_hit:?}");
    assert_eq!(after_hit.misses, after_new.misses, "{after_hit:?}");

    app.handle_event(key(KC::Char('!'))).expect("type");
    let after_edit = app.parse_cache_stats();
    assert_eq!(after_edit.misses, after_hit.misses + 1, "{after_edit:?}");
    assert_eq!(after_edit.hits, after_hit.hits, "{after_edit:?}");
}

#[test]
fn source_cache_hits_on_cursor_move_refresh_and_misses_after_edit() {
    let mut app = make_app("hello world");
    // (hits, misses): the initial layout in new() snapshots once.
    let after_new = app.source_cache_stats();
    assert_eq!(
        after_new,
        (0, 1),
        "initial snapshot in new(): {after_new:?}"
    );
    // Markdown content is padded by one cell, so source 0 is at column 1.
    assert_eq!(app.view().cursor, Some((0, 1)));

    // A cursor move refreshes without changing the revision, so
    // the cached source snapshot is reused (no new miss), and the
    // view cursor reflects the move exactly as the linear lookup
    // would place it.
    app.handle_event(key(KC::Right)).expect("right");
    let after_move = app.source_cache_stats();
    assert_eq!(after_move.0, after_new.0 + 1, "{after_move:?}");
    assert_eq!(after_move.1, after_new.1, "{after_move:?}");
    assert_eq!(app.cursor_byte(), 1);
    assert_eq!(app.view().cursor, Some((0, 2)));

    // An unchanged refresh hits again, and rebuilding the source
    // index from the same model does not move the cursor.
    let cursor_before = app.view().cursor;
    app.refresh().expect("unchanged refresh");
    let after_hit = app.source_cache_stats();
    assert_eq!(after_hit.0, after_move.0 + 1, "{after_hit:?}");
    assert_eq!(after_hit.1, after_move.1, "{after_hit:?}");
    assert_eq!(app.view().cursor, cursor_before);

    // An edit bumps the revision: the next refresh misses,
    // re-snapshots, and parses/lays out the new text.
    app.handle_event(key(KC::Char('!'))).expect("type");
    let after_edit = app.source_cache_stats();
    assert_eq!(after_edit.1, after_hit.1 + 1, "{after_edit:?}");
    assert_eq!(after_edit.0, after_hit.0, "{after_edit:?}");
    assert_eq!(app.buffer_text(), "h!ello world");
    assert_eq!(app.view().model.lines[0].text(), " h!ello world");
    // Status line/col comes from the new snapshot (insert mode
    // reveals the block, cursor rests after the inserted '!').
    assert!(
        app.status().contains("Ln 1, Col 3"),
        "status: {}",
        app.status()
    );
}

#[test]
fn source_cache_misses_after_external_reload() {
    let dir = unique_temp_dir("source-cache-external");
    let path = dir.join("note.md");
    std::fs::write(&path, "one\n").expect("seed");
    let mut app = App::new(
        CropBuffer::from_text("one\n"),
        PulldownParser::new(),
        Some(path.clone()),
        40,
        10,
    )
    .expect("app");
    let after_new = app.source_cache_stats();
    assert_eq!(
        after_new,
        (0, 1),
        "initial snapshot in new(): {after_new:?}"
    );

    std::fs::write(&path, "x\n").expect("external edit");
    app.handle_external_change().expect("reload");
    assert_eq!(app.buffer_text(), "x\n");
    // The reload replaces the buffer (new revision) before its
    // refresh, so that refresh misses and stores the new text.
    let after_reload = app.source_cache_stats();
    assert_eq!(after_reload.1, after_new.1 + 1, "{after_reload:?}");
    assert_eq!(after_reload.0, after_new.0, "{after_reload:?}");

    // The reloaded snapshot is the one now cached: a further
    // unchanged refresh hits.
    app.refresh().expect("unchanged refresh");
    let after_hit = app.source_cache_stats();
    assert_eq!(after_hit.0, after_reload.0 + 1, "{after_hit:?}");
    assert_eq!(after_hit.1, after_reload.1, "{after_hit:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn session_save_prunes_paths_that_no_longer_exist() {
    let dir = unique_temp_dir("session-prune");
    let real = dir.join("real.md");
    let ghost = dir.join("ghost.md");
    std::fs::write(&real, "abcd").expect("write real");
    let session_path = dir.join("session.toml");

    let mut session = Session::new();
    session.open(ghost.clone());
    session.open(real.clone());
    let _ = session.set_active(&real);
    session.set_view_state(DocumentViewState::new(ghost.clone()));

    let mut app = App::new(
        CropBuffer::from_text("abcd"),
        PulldownParser::new(),
        Some(real.clone()),
        40,
        10,
    )
    .expect("app")
    .with_restored_session(session);

    app.save_session_to(&session_path).expect("save session");
    let loaded = tide_session::load_session(&session_path)
        .expect("load session")
        .expect("session present");
    assert_eq!(loaded.open, vec![real.clone()], "{loaded:?}");
    assert!(!loaded.mru.contains(&ghost), "{loaded:?}");
    assert_eq!(loaded.active, Some(real.clone()), "{loaded:?}");
    assert!(
        loaded.views.iter().all(|view| view.path == real),
        "ghost view state must be pruned: {loaded:?}"
    );
    // The live session is untouched by persisting a pruned snapshot.
    assert!(app.session().is_open(&ghost), "{:?}", app.session());
}

#[test]
fn workspace_defaults_empty_and_add_root_dedupes() {
    let mut app = make_app("hi");
    assert!(app.workspace().is_empty(), "fresh app has no roots yet");
    assert!(app.add_workspace_root("/work/a"));
    assert!(!app.add_workspace_root("/work/a/"), "trailing-slash dup");
    assert!(app.add_workspace_root("/work/b"));
    assert_eq!(
        app.workspace().roots(),
        [PathBuf::from("/work/a"), PathBuf::from("/work/b")].as_slice()
    );
    // Builder wiring replaces the workspace wholesale.
    let app = make_app("hi").with_workspace(Workspace::with_roots(["/only"]));
    assert_eq!(app.workspace().primary_root(), Some(Path::new("/only")));
}

#[test]
fn workspace_save_prunes_missing_roots_and_round_trips() {
    let dir = unique_temp_dir("workspace-prune");
    let real = dir.join("real-root");
    let ghost = dir.join("ghost-root");
    std::fs::create_dir_all(&real).expect("mkdir real root");
    let workspace_path = dir.join("workspace.toml");

    let app = make_app("hi").with_workspace(Workspace::with_roots([ghost.clone(), real.clone()]));

    app.save_workspace_to(&workspace_path)
        .expect("save workspace");
    let loaded = tide_workspace::load_workspace_snapshot(&workspace_path)
        .expect("load workspace")
        .expect("workspace present");
    assert_eq!(loaded.roots, vec![real.clone()], "{loaded:?}");
    assert_eq!(
        tide_workspace::load_restored_workspace(&workspace_path)
            .expect("load restored")
            .expect("workspace present"),
        Workspace::with_roots([real.clone()])
    );
    // The live workspace is untouched by persisting a pruned snapshot.
    assert!(app.workspace().contains(&ghost), "{:?}", app.workspace());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn session_save_restore_round_trip_reopens_active_with_cursor() {
    let dir = unique_temp_dir("session");
    let a = dir.join("a.md");
    let b = dir.join("b.md");
    std::fs::write(&a, "abcd").expect("write a");
    std::fs::write(&b, "wxyz").expect("write b");
    let session_path = dir.join("session.toml");

    let mut app = App::new(
        CropBuffer::from_text("abcd"),
        PulldownParser::new(),
        Some(a.clone()),
        40,
        10,
    )
    .expect("app a");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(key(KC::Right)).expect("right");
    assert_eq!(app.cursor_byte(), 2);

    // Opening b captures a's view state before switching.
    app.open_file(b.clone()).expect("open b");
    assert_eq!(app.session().active_path(), Some(b.as_path()));
    assert_eq!(
        app.session()
            .view_state(&a)
            .expect("a view captured")
            .cursor_byte,
        ByteOffset(2)
    );
    for _ in 0..3 {
        app.handle_event(key(KC::Right)).expect("right");
    }
    assert_eq!(app.cursor_byte(), 3);

    app.save_session_to(&session_path).expect("save session");
    let restored = tide_session::load_restored_session(&session_path)
        .expect("load session")
        .expect("session present");
    assert_eq!(restored.active_path(), Some(b.as_path()));

    let mut app = App::new(
        CropBuffer::from_text("wxyz"),
        PulldownParser::new(),
        Some(b.clone()),
        40,
        10,
    )
    .expect("app restored")
    .with_restored_session(restored);
    assert_eq!(app.path(), Some(&b));
    assert_eq!(app.cursor_byte(), 3, "cursor restored for active doc");
    assert_eq!(app.session().active_path(), Some(b.as_path()));
    assert_eq!(
        app.session()
            .view_state(&a)
            .expect("a view survives")
            .cursor_byte,
        ByteOffset(2)
    );
    let _ = &mut app;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn restored_view_state_snaps_mid_grapheme_and_clamps() {
    // Graphemes: "e\u{301}" is one cluster (bytes 0..3), then x, y.
    let text = "e\u{301}xy";
    let dir = unique_temp_dir("session-snap");
    let path = dir.join("doc.md");
    std::fs::write(&path, text).expect("seed doc");

    // Hand-built persisted session: mid-grapheme cursor (byte 2 is
    // inside the combining cluster), mid-grapheme anchor (byte 1),
    // and a scroll line far past the single-line model.
    let mut session = Session::new();
    session.open(path.clone());
    let mut view = DocumentViewState::new(path.clone());
    view.cursor_byte = ByteOffset(2);
    view.anchor_byte = Some(ByteOffset(1));
    view.scroll_line = 999;
    assert!(session.set_view_state(view));
    let session_path = dir.join("session.toml");
    tide_session::save_session(&session_path, &session.snapshot()).expect("save");

    let restored = tide_session::load_restored_session(&session_path)
        .expect("load")
        .expect("present");
    let app = App::new(
        CropBuffer::from_text(text),
        PulldownParser::new(),
        Some(path.clone()),
        40,
        10,
    )
    .expect("app")
    .with_restored_session(restored);
    // Both bytes snap DOWN to the cluster start (0)...
    assert_eq!(app.cursor_byte(), 0);
    assert_eq!(app.selection(), None, "anchor snapped onto cursor");
    // ...and the wild scroll line clamps to the 1-line model.
    assert_eq!(app.view().scroll_line, 0);

    // Past-the-end cursor clamps to text length (EOF is a valid
    // grapheme boundary).
    let mut session = Session::new();
    session.open(path.clone());
    let mut view = DocumentViewState::new(path.clone());
    view.cursor_byte = ByteOffset(9999);
    view.anchor_byte = Some(ByteOffset(4)); // boundary before 'y'
    assert!(session.set_view_state(view));
    let app = App::new(
        CropBuffer::from_text(text),
        PulldownParser::new(),
        Some(path.clone()),
        40,
        10,
    )
    .expect("app 2")
    .with_restored_session(session);
    assert_eq!(app.cursor_byte(), text.len());
    assert_eq!(app.selected_text(), "y");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn explorer_down_uses_visible_entries_after_expand() {
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [
            (root.join("src/main.rs"), false),
            (root.join("a.txt"), false),
            (root.join("b.txt"), false),
        ],
    );
    let mut app = make_app("").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open");
    // FLIP (Phase 1): focus the explorer pane before its keys apply.
    app.focus_explorer();
    // Collapsed default, then expand src so its child joins the list.
    app.handle_event(key(KC::Enter)).expect("expand src");
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec![
            "▾ \u{F07C} src/".to_string(),
            format!("    {} main.rs", rs_file_icon()),
            format!("  {} a.txt", txt_file_icon()),
            format!("  {} b.txt", txt_file_icon())
        ]
    );
    // Down walks only visible rows and clamps at the last one.
    for _ in 0..5 {
        app.handle_event(key(KC::Down)).expect("down");
    }
    assert_eq!(app.view().overlay.sidebar_selected, 3);
}

#[test]
fn ctrl_t_toggles_task_marker_back_and_forth_with_undo() {
    let mut app = make_app("- [ ] todo\n- [x] done\n");
    // Cursor starts at byte 0, inside the first (unchecked) task.
    let cursor = app.cursor_byte();
    app.handle_event(ctrl_key('t')).expect("toggle on");
    assert_eq!(app.buffer_text(), "- [x] todo\n- [x] done\n");
    assert_eq!(app.cursor_byte(), cursor, "cursor preserved");
    assert!(app.is_modified(), "toggle is a normal edit (dirty)");
    assert_eq!(app.status(), "Task checked");
    // Toggling again (cursor now inside the task text) flips back.
    app.handle_event(ctrl_key('t')).expect("toggle off");
    assert_eq!(app.buffer_text(), "- [ ] todo\n- [x] done\n");
    assert_eq!(app.cursor_byte(), cursor, "cursor preserved");
    assert_eq!(app.status(), "Task unchecked");
    // Undo restores the checked state, redo flips it back: the
    // toggle went through the ordinary history path.
    app.handle_event(ctrl_key('z')).expect("undo");
    assert_eq!(app.buffer_text(), "- [x] todo\n- [x] done\n");
    app.handle_event(ctrl_key('Z')).expect("redo");
    assert_eq!(app.buffer_text(), "- [ ] todo\n- [x] done\n");
    // The second task toggles independently, checked -> unchecked.
    app.handle_event(key(KC::Down)).expect("down to done");
    app.handle_event(ctrl_key('t')).expect("toggle done off");
    assert_eq!(app.buffer_text(), "- [ ] todo\n- [ ] done\n");
}

#[test]
fn ctrl_t_outside_task_is_noop_with_status() {
    let mut app = make_app("plain text\n- [ ] todo\n");
    // Cursor at 0 is in the plain paragraph, not a task block.
    app.handle_event(ctrl_key('t')).expect("toggle noop");
    assert_eq!(app.buffer_text(), "plain text\n- [ ] todo\n");
    assert!(!app.is_modified(), "no-op must not dirty the buffer");
    assert_eq!(app.status(), "No task at cursor");
    // And undo has nothing from the no-op to revert.
    app.handle_event(ctrl_key('z')).expect("undo noop");
    assert_eq!(app.buffer_text(), "plain text\n- [ ] todo\n");
}

#[test]
fn alt_enter_copies_link_destination_to_clipboard_and_status() {
    let shared = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let mut app = make_app("see [link](https://example.com) end\n")
        .with_clipboard(SharedClipboard(shared.clone()));
    // Move onto the link text ("see [" is 5 bytes).
    for _ in 0..5 {
        app.handle_event(key(KC::Right)).expect("right");
    }
    assert_eq!(app.cursor_byte(), 5);
    app.handle_event(alt_enter()).expect("copy link");
    assert_eq!(*shared.lock().expect("lock"), "https://example.com");
    assert_eq!(app.yanked_text(), "https://example.com");
    assert_eq!(app.status(), "https://example.com");
    assert_eq!(
        app.buffer_text(),
        "see [link](https://example.com) end\n",
        "copy-link must not edit the buffer (no newline inserted)"
    );
    assert!(!app.is_modified());
}

#[test]
fn alt_enter_copies_image_destination_with_yank_fallback() {
    // No provider: the internal yank buffer is the fallback, as
    // for Ctrl+C.
    let mut app = make_app("![alt](img.png)\n");
    for _ in 0..2 {
        app.handle_event(key(KC::Right)).expect("right onto alt");
    }
    app.handle_event(alt_enter()).expect("copy image src");
    assert_eq!(app.yanked_text(), "img.png");
    assert_eq!(app.status(), "img.png");

    // A failing provider still leaves yank + status correct.
    let mut app = make_app("[x](https://plain.example)\n").with_clipboard(FailingClipboard);
    app.handle_event(key(KC::Right)).expect("right onto [");
    app.handle_event(key(KC::Right)).expect("right onto x");
    app.handle_event(alt_enter()).expect("copy link");
    assert_eq!(app.yanked_text(), "https://plain.example");
    assert_eq!(app.status(), "https://plain.example");
}

#[test]
fn alt_enter_without_link_sets_no_link_status() {
    let mut app = make_app("plain text\n");
    app.handle_event(alt_enter()).expect("copy link noop");
    assert_eq!(app.status(), "No link at cursor");
    assert_eq!(app.yanked_text(), "");
    assert_eq!(app.buffer_text(), "plain text\n");
    assert!(!app.is_modified());
}

#[test]
fn watcher_listings_and_file_index_preserve_collapsed_state_and_stay_functional() {
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [
            (root.join("src/main.rs"), false),
            (root.join("a.txt"), false),
        ],
    );
    let mut app = make_app("start")
        .with_explorer(tree)
        .with_files(vec![root.join("a.txt")]);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // FLIP (Phase 1): focus the explorer pane before its keys apply.
    app.focus_explorer();
    // The default is collapsed: expand `src` first so the collapse
    // below is a real state change worth preserving across refresh.
    app.handle_event(key(KC::Right)).expect("expand src");
    // Collapse `src` (selected row 0) via the explorer keys.
    app.handle_event(key(KC::Left)).expect("collapse src");
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec![
            "▸ \u{F07B} src/".to_string(),
            format!("  {} a.txt", txt_file_icon())
        ]
    );
    assert!(!app.explorer_expansion().is_expanded(&root.join("src")));

    // A watcher-style refresh via the current APIs (the former
    // wholesale-replacement shim is gone):
    // the root is invalidated and re-listed (new top-level `b.txt`
    // appears; `src` stays collapsed because expansion state is
    // separate from the tree), and the created files are inserted
    // into the palette index as the watcher path does.
    assert!(app.invalidate_dir(&root), "root re-list queued");
    let [root_req] = app
        .drain_dir_listing_requests()
        .try_into()
        .expect("exactly one root request");
    assert!(app.apply_dir_listing(
        &root,
        Ok(tide_explorer::DirListing {
            entries: vec![
                tide_explorer::ListingEntry {
                    path: root.join("src"),
                    is_dir: true,
                },
                tide_explorer::ListingEntry {
                    path: root.join("a.txt"),
                    is_dir: false,
                },
                tide_explorer::ListingEntry {
                    path: root.join("b.txt"),
                    is_dir: false,
                },
            ],
            truncation: tide_explorer::DirTruncation::Complete,
        }),
        root_req.request_id,
    ));
    let new_files = vec![
        root.join("src/main.rs"),
        root.join("src/new.rs"),
        root.join("a.txt"),
        root.join("b.txt"),
    ];
    for created in &new_files {
        app.index_file_created(created);
    }

    // Previously-collapsed `src` stays collapsed (new.rs hidden),
    // selection stays on `src/` (row 0), sidebar still shown.
    assert!(app.is_explorer_open());
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec![
            "▸ \u{F07B} src/".to_string(),
            format!("  {} a.txt", txt_file_icon()),
            format!("  {} b.txt", txt_file_icon())
        ]
    );
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    // The app remains functional: editing works once the document
    // pane is focused again (FLIP: while explorer-focused, typing
    // is ignored; Esc returns focus to the document but no longer
    // closes the sidebar).
    app.handle_event(key(KC::Char('!')))
        .expect("type while explorer-focused is ignored");
    assert_eq!(app.buffer_text(), "start");
    app.handle_event(key(KC::Esc))
        .expect("esc focuses document");
    assert_eq!(app.focus(), PaneFocus::Document);
    assert!(app.is_explorer_open(), "Esc must not close the sidebar");
    app.handle_event(key(KC::Char('!')))
        .expect("type after refresh");
    assert!(app.buffer_text().starts_with('!'));
    // ...and the palette now offers the refreshed file list.
    app.handle_event(ctrl_key('p')).expect("open palette");
    let palette = app.view().overlay.palette.clone().expect("palette");
    assert_eq!(palette.items.len(), new_files.len());
    assert!(
        palette.items.iter().any(|item| item.ends_with("new.rs")),
        "refreshed file must be in the palette: {:?}",
        palette.items
    );
}

#[test]
fn with_explorer_without_previous_explorer_starts_collapsed() {
    let root = PathBuf::from("/root");
    let tree =
        tide_explorer::ExplorerTree::build(root.clone(), [(root.join("src/main.rs"), false)]);
    // With no previous explorer the startup builders are the current
    // equivalent of the former shim's no-previous-explorer path:
    // everything starts collapsed, selection on the first row.
    let mut app = make_app("")
        .with_explorer(tree)
        .with_files(vec![root.join("src/main.rs")]);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec!["▸ \u{F07B} src/".to_string()]
    );
    // Expanding still reveals the child.
    app.focus_explorer();
    app.handle_event(key(KC::Right)).expect("expand src");
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec![
            "▾ \u{F07C} src/".to_string(),
            format!("    {} main.rs", rs_file_icon())
        ]
    );
}

#[test]
fn explorer_click_on_blank_or_status_row_is_noop() {
    // Bug fix: sidebar clicks used to clamp any row onto the last
    // entry, so a click on a blank row below the entries (or on the
    // status row, which the renderer draws full-width below the
    // body) selected/activated the last entry.
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [(root.join("a.txt"), false), (root.join("b.txt"), false)],
    );
    let mut app = make_app("orig").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // FLIP (Phase 5): two entries on rows 1..=2 (row 0 is the
    // header); body height is 9 (40x10 terminal).
    assert_eq!(
        app.handle_event(mouse_down(0, 5)).expect("blank click"),
        Action::None,
        "blank sidebar row must not clamp-select the last entry"
    );
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    // Status row is row 9 == body_rows, in the sidebar column too.
    assert_eq!(
        app.handle_event(mouse_down(0, 9)).expect("status click"),
        Action::None,
        "status-row click in sidebar column must be ignored"
    );
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    assert_eq!(
        app.buffer_text(),
        "orig",
        "no-op clicks must not open files"
    );
    assert!(app.is_explorer_open());
    // A real entry row still selects (b.txt on row 2, a.txt row 1).
    app.handle_event(mouse_down(0, 2)).expect("click b.txt");
    assert_eq!(app.view().overlay.sidebar_selected, 1);
}

#[test]
fn explorer_click_maps_through_windowed_sidebar() {
    // Bug fix: the renderer windows the sidebar, but sidebar clicks
    // used the screen row directly as the entry index. Clicking the
    // first drawn row therefore selected entry 0 instead of the
    // entry actually drawn there. Clicks must map through the same
    // window the renderer drew (like palette clicks already did),
    // and a single click on the drawn row activates it
    // (2026-12-13 ruling).
    //
    // FLIP (Phase 5): the window now comes from the independent
    // scroll offset (`ensure_explorer_visible` after keyboard
    // paging) and row 0 is the header, so entry rows are 1-based
    // offsets into that window.
    //
    // `make_app` is 40x10 (body height 9, entry capacity 8). Twenty
    // empty directories sort d00..d19 (directories first, then
    // name); empty dirs make activation observable as a collapse
    // toggle with no disk access.
    let root = PathBuf::from("/root");
    let entries: Vec<(PathBuf, bool)> = (0..20)
        .map(|i| (root.join(format!("d{i:02}")), true))
        .collect();
    let tree = tide_explorer::ExplorerTree::build(root.clone(), entries);
    let mut app = make_app("orig").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // FLIP (Phase 1): focus the explorer pane before its keys apply.
    app.focus_explorer();
    assert_eq!(app.view().overlay.sidebar_len(), 20);
    // Page twice to entry 18 (a page is `body_rows()` = 9 entries).
    // Keyboard paging keeps the selection visible in the 8-entry
    // window: scroll ends at 11 (`visible_window(20, 18, .., 8)`),
    // so the drawn window is entries 11..19, with d11 on row 1.
    app.handle_event(key(KC::PageDown)).expect("page down");
    app.handle_event(key(KC::PageDown)).expect("page down");
    assert_eq!(app.view().overlay.sidebar_selected, 18);
    assert_eq!(app.view().overlay.sidebar_scroll, 11);
    app.handle_event(mouse_down(0, 1))
        .expect("click first drawn row");
    assert_eq!(
        app.view().overlay.sidebar_selected,
        11,
        "row 1 draws d11 in the scrolled window, not entry 0"
    );
    assert!(app.is_explorer_open());
    assert_eq!(app.buffer_text(), "orig");
    // Single-click activation (2026-12-13 ruling): that one click
    // already toggled the drawn directory open, explorer focused.
    assert_eq!(app.view().overlay.sidebar_selected, 11);
    assert!(
        app.explorer_expansion().is_expanded(&root.join("d11")),
        "clicking the drawn row must activate it (expand d11)"
    );
    assert_eq!(
        app.focus(),
        PaneFocus::Explorer,
        "dir toggle keeps explorer focus"
    );
    assert!(app.is_explorer_open());
    assert_eq!(app.buffer_text(), "orig", "toggling must not edit");
}

#[test]
fn explorer_reopen_preserves_selection() {
    // Bug fix: Ctrl+E reopening used to reset the selection to row 0.
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [
            (root.join("a.txt"), false),
            (root.join("b.txt"), false),
            (root.join("c.txt"), false),
        ],
    );
    let mut app = make_app("orig").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open");
    // FLIP (Phase 1): focus the explorer pane before its keys apply.
    app.focus_explorer();
    app.handle_event(key(KC::Down)).expect("down");
    app.handle_event(key(KC::Down)).expect("down");
    assert_eq!(app.view().overlay.sidebar_selected, 2);
    app.handle_event(ctrl_key('e')).expect("close");
    assert!(!app.is_explorer_open());
    app.handle_event(ctrl_key('e')).expect("reopen");
    assert!(app.is_explorer_open());
    assert_eq!(
        app.view().overlay.sidebar_selected,
        2,
        "reopening must keep the previous selection"
    );
}

#[test]
fn paste_while_palette_open_edits_query_not_buffer() {
    // Bug fix: bracketed paste bypassed the modal palette and
    // inserted into the buffer.
    let mut app = make_app("orig").with_files(vec![
        PathBuf::from("/x/alpha.md"),
        PathBuf::from("/x/beta.md"),
    ]);
    app.handle_event(ctrl_key('p')).expect("open palette");
    app.handle_event(TerminalEvent::Paste("alp\nha\r\n".to_owned()))
        .expect("paste into palette");
    assert_eq!(app.buffer_text(), "orig", "paste must not edit the buffer");
    assert!(!app.is_modified());
    let palette = app.view().overlay.palette.clone().expect("palette");
    assert_eq!(palette.query, "alpha", "CR/LF stripped, rest appended");
    assert_eq!(palette.items, vec!["\u{E73E} /x/alpha.md"]);
    // Paste with the palette closed still inserts into the buffer.
    app.handle_event(key(KC::Esc)).expect("close palette");
    app.handle_event(TerminalEvent::Paste("!".to_owned()))
        .expect("paste into buffer");
    assert!(app.buffer_text().starts_with('!'));
}

#[test]
fn external_change_snaps_cursor_out_of_grapheme_cluster() {
    // Bug fix: refresh/external-reload snapped the cursor only to a
    // char boundary, leaving it inside a grapheme cluster (between
    // a base char and its combining mark); it now snaps down to the
    // cluster start, like session restore.
    let dir = unique_temp_dir("external-grapheme");
    let path = dir.join("doc.md");
    std::fs::write(&path, "abcd").expect("seed");
    let mut app = App::new(
        CropBuffer::from_text("abcd"),
        PulldownParser::new(),
        Some(path.clone()),
        40,
        10,
    )
    .expect("app");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(key(KC::Right)).expect("right");
    assert_eq!(app.cursor_byte(), 2);
    // New text: "e" + combining acute (bytes 0..3, one grapheme), "x".
    // Byte 2 is a char boundary but inside the cluster.
    std::fs::write(&path, "e\u{301}x").expect("external edit");
    app.handle_external_change().expect("reload");
    assert_eq!(app.buffer_text(), "e\u{301}x");
    assert_eq!(app.cursor_byte(), 0, "cursor snapped to cluster start");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn key_repeat_behaves_exactly_like_press() {
    // Wave-1 split `KeyEvent` into Press/Repeat (releases never reach
    // the app: the backend drops them). The app's decision is to treat
    // Repeat as Press everywhere, preserving the pre-wave-1 behaviour
    // where holding a key down kept typing/moving (the backend then
    // conflated the two). Pin that here at the clean seam:
    // `handle_event` with a Repeat event, in normal and modal mode.
    fn repeat(code: KC) -> TerminalEvent {
        TerminalEvent::Key(KE::repeat(code, tide_terminal_api::Modifiers::from_bits(0)))
    }
    let mut app = make_app("ab");
    app.handle_event(repeat(KC::Char('x')))
        .expect("repeat type");
    assert_eq!(app.buffer_text(), "xab", "autorepeat inserts like a press");
    app.handle_event(repeat(KC::Right)).expect("repeat right");
    assert_eq!(app.cursor_byte(), 2, "autorepeat moves like a press");
    app.handle_event(repeat(KC::Backspace))
        .expect("repeat backspace");
    // Cursor was after "xa" (byte 2), so Backspace deletes "a".
    assert_eq!(app.buffer_text(), "xb");

    // Modal (palette) dispatch sees repeats the same way.
    let mut app =
        make_app("orig").with_files(vec![PathBuf::from("/x/a.md"), PathBuf::from("/x/b.md")]);
    app.handle_event(ctrl_key('p')).expect("open palette");
    app.handle_event(repeat(KC::Down))
        .expect("repeat down in palette");
    assert_eq!(
        app.view().overlay.palette.as_ref().expect("p").selected,
        1,
        "autorepeat moves the palette selection like a press"
    );
}

#[test]
fn palette_click_on_tiny_borderless_box_hits_first_item_row() {
    // Geometry adoption (wave 2): a 40x3 terminal has a 2-row body, so
    // the shared `palette_box` is borderless (prompt row 0, first item
    // row 1, capacity 1). Hit-testing must use
    // `first_item_row()`/`capacity()` — the old bordered offsets
    // (first item at y+2) would never hit anything here.
    let dir = unique_temp_dir("palette-tiny");
    let alpha = dir.join("alpha.md");
    std::fs::write(&alpha, "alpha body").expect("write alpha");
    let mut app = App::new(
        CropBuffer::from_text("orig"),
        PulldownParser::new(),
        None,
        40,
        3,
    )
    .expect("app")
    .with_files(vec![alpha.clone()]);
    app.handle_event(ctrl_key('p')).expect("open palette");
    // Prompt row (borderless row 0) is not an item.
    assert_eq!(
        app.handle_event(mouse_down(10, 0)).expect("click prompt"),
        Action::None
    );
    assert!(app.is_palette_open());
    // First (and only capacity-1) item row opens the file.
    app.handle_event(mouse_down(10, 1)).expect("click item");
    assert!(!app.is_palette_open());
    assert_eq!(app.buffer_text(), "alpha body");
    assert_eq!(app.path(), Some(&alpha));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn width_one_terminal_has_no_sidebar_so_click_lands_in_body() {
    // Geometry adoption (wave 2): the shared `sidebar_width(1, true)`
    // is 0 (body-only), where the former app-local copy returned 1.
    // Hit-testing must match: a click at column 0 is a body click,
    // not a sidebar click that would toggle the selected directory.
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [
            (root.join("src/main.rs"), false),
            (root.join("a.txt"), false),
        ],
    );
    let mut app = App::new(
        CropBuffer::from_text("hello"),
        PulldownParser::new(),
        None,
        1,
        10,
    )
    .expect("app")
    .with_explorer(tree)
    .with_explorer_open(true);
    assert_eq!(app.sidebar_width(), 0, "1-cell terminal: no sidebar");
    app.handle_event(key(KC::Char('x'))).expect("type");
    assert_eq!(app.cursor_byte(), 1);
    app.handle_event(mouse_down(0, 0))
        .expect("body click at col 0");
    assert_eq!(app.cursor_byte(), 0, "click placed the body cursor");
    assert!(app.is_explorer_open());
    assert!(
        !app.explorer_expansion().is_expanded(&root.join("src")),
        "sidebar row must not have been toggled by the body click"
    );
}

#[test]
fn file_icons_on_by_default_sidebar_uses_nerd_font_glyphs() {
    // Nerd Font icons are on by default (`Config::default()`): an
    // expanded directory shows U+F07C (folder-open), a collapsed one
    // U+F07B (folder), and a Markdown file U+E73E (dev-markdown).
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [
            (root.join("src/main.rs"), false),
            (root.join("note.md"), false),
        ],
    );
    let mut app = make_app("").with_explorer(tree);
    assert!(app.config().editor.file_icons, "icons on by default");
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // Collapsed default: the directory shows the closed glyph and its
    // child is hidden.
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec![
            "▸ \u{F07B} src/".to_string(),
            "  \u{E73E} note.md".to_string()
        ]
    );
    // Expanding (then collapsing) `src` (selected row 0) flips the
    // glyph; FLIP (Phase 1): focus the explorer pane first.
    app.focus_explorer();
    app.handle_event(key(KC::Right)).expect("expand src");
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec![
            "▾ \u{F07C} src/".to_string(),
            format!("    {} main.rs", rs_file_icon()),
            "  \u{E73E} note.md".to_string()
        ]
    );
    app.handle_event(key(KC::Left)).expect("collapse src");
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec![
            "▸ \u{F07B} src/".to_string(),
            "  \u{E73E} note.md".to_string()
        ]
    );
    assert!(
        app.view().overlay.sidebar[0]
            .text()
            .starts_with("▸ \u{F07B}"),
        "collapsed dir line must start with the ▸ chevron then U+F07B: {:?}",
        app.view().overlay.sidebar
    );
}

#[test]
fn file_icons_off_sidebar_shows_plain_names() {
    // Opt-out (`[editor] file_icons = false`): no icon glyphs, but
    // FLIP (Phase 5 rich rows) the chevron/guide alignment segments
    // remain, so names stay aligned with directories.
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [
            (root.join("src/main.rs"), false),
            (root.join("note.md"), false),
        ],
    );
    let mut config = tide_config_model::Config::default();
    config.editor.file_icons = false;
    let mut app = make_app("").with_config(config).with_explorer(tree);
    assert!(!app.config().editor.file_icons);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // Collapsed default, then expand to see the aligned child row.
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec!["▸ src/", "  note.md"]
    );
    // FLIP (Phase 1): focus the explorer pane before its keys apply.
    app.focus_explorer();
    app.handle_event(key(KC::Right)).expect("expand src");
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec!["▾ src/", "    main.rs", "  note.md"]
    );
    app.handle_event(key(KC::Left)).expect("collapse src");
    assert_eq!(
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>(),
        vec!["▸ src/", "  note.md"]
    );
}

#[test]
fn palette_items_are_icon_prefixed_when_on_and_plain_when_off() {
    let dir = unique_temp_dir("palette-icons");
    let alpha = dir.join("alpha.md");
    let beta = dir.join("beta.md");
    std::fs::write(&alpha, "alpha body").expect("write alpha");
    std::fs::write(&beta, "beta body").expect("write beta");
    let files = vec![alpha.clone(), beta.clone()];

    // Default (icons on): each item is "{icon} {path}".
    let mut app = make_app("").with_files(files.clone());
    app.handle_event(ctrl_key('p')).expect("open palette");
    assert_eq!(
        app.view().overlay.palette.as_ref().expect("palette").items,
        vec![
            format!("\u{E73E} {}", alpha.display()),
            format!("\u{E73E} {}", beta.display())
        ]
    );
    app.handle_event(key(KC::Esc)).expect("close palette");

    // Opt-out: items are exactly the plain paths, unchanged.
    let mut config = tide_config_model::Config::default();
    config.editor.file_icons = false;
    let mut app = make_app("").with_config(config).with_files(files);
    app.handle_event(ctrl_key('p')).expect("open palette");
    assert_eq!(
        app.view().overlay.palette.as_ref().expect("palette").items,
        vec![alpha.display().to_string(), beta.display().to_string()]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn toggling_expansion_flips_folder_glyph_in_sidebar_view() {
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [
            (root.join("src/main.rs"), false),
            (root.join("a.txt"), false),
        ],
    );
    let mut app = make_app("").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // FLIP (Phase 1): focus the explorer pane before its keys apply.
    app.focus_explorer();
    // Collapsed default: `src` starts closed (folder glyph).
    assert_eq!(
        app.view().overlay.sidebar[0].text(),
        "▸ \u{F07B} src/".to_string(),
        "collapsed dir must use the ▸ chevron then U+F07B"
    );
    // Enter toggles the selected directory: folder -> folder-open.
    app.handle_event(key(KC::Enter)).expect("toggle expand");
    assert!(app.is_explorer_open());
    assert_eq!(
        app.view().overlay.sidebar[0].text(),
        "▾ \u{F07C} src/".to_string(),
        "expanded dir must use the ▾ chevron then U+F07C"
    );
    // Toggling again flips back to folder.
    app.handle_event(key(KC::Enter)).expect("toggle collapse");
    assert_eq!(
        app.view().overlay.sidebar[0].text(),
        "▸ \u{F07B} src/".to_string(),
        "re-collapsed dir must use the ▸ chevron then U+F07B again"
    );
}

// ---- Phase 1: modes, pane focus, mode-aware keymap ----

#[test]
fn startup_mode_depends_on_bound_path_and_restored_session() {
    // No path (empty unnamed buffer): Insert, document focus.
    let unnamed = make_app("abcd");
    assert_eq!(unnamed.mode(), EditorMode::Insert);
    assert_eq!(unnamed.focus(), PaneFocus::Document);
    assert_eq!(unnamed.view().cursor_shape, Some(TerminalCursorShape::Bar));

    // Bound file: Normal, document focus.
    let named = make_named_app("abcd");
    assert_eq!(named.mode(), EditorMode::Normal);
    assert_eq!(named.focus(), PaneFocus::Document);
    assert_eq!(named.view().cursor_shape, Some(TerminalCursorShape::Block));

    // with_restored_session on a bound path returns to Normal even
    // after entering Insert.
    let mut app = make_named_app("abcd");
    app.handle_event(key(KC::Char('i'))).expect("enter insert");
    assert_eq!(app.mode(), EditorMode::Insert);
    let app = app.with_restored_session(Session::new());
    assert_eq!(app.mode(), EditorMode::Normal);
    assert!(app.path().is_some());
}

#[test]
fn normal_printable_keys_never_insert_and_arrows_navigate() {
    let source = "ab\n\ncd\n\nef";
    let mut app = make_named_app(source);
    assert_eq!(app.mode(), EditorMode::Normal);
    // Printable keys that are not Normal commands (note: "hello"
    // would be a poor probe here — h/l navigate and o opens a line,
    // so it is not inert; `/` and n/N are find commands since Phase 7,
    // covered by the find tests) never edit the buffer.
    type_chars(&mut app, "exzq:");
    assert_eq!(
        app.buffer_text(),
        source,
        "Normal printables must not insert"
    );
    assert_eq!(app.cursor_byte(), 0);
    // `/` opens the find bar instead of inserting; Esc closes it
    // without touching the buffer or cursor.
    app.handle_event(ctrl_key('f')).expect("open find");
    app.handle_event(key(KC::Esc)).expect("close find");
    assert_eq!(app.buffer_text(), source);
    assert_eq!(app.cursor_byte(), 0);
    // Backspace/Delete are ignored in Normal mode too.
    app.handle_event(key(KC::Backspace))
        .expect("backspace ignored");
    app.handle_event(key(KC::Delete)).expect("delete ignored");
    assert_eq!(app.buffer_text(), source);

    // Left/Right move by grapheme; Down/Up move visually (here:
    // paragraph to paragraph, skipping the blank separator line).
    app.handle_event(key(KC::Right)).expect("l right");
    assert_eq!(app.cursor_byte(), 1);
    app.handle_event(key(KC::Left)).expect("h left");
    assert_eq!(app.cursor_byte(), 0);
    app.handle_event(key(KC::Down)).expect("j down");
    assert_eq!(app.cursor_byte(), 4, "start of the cd paragraph");
    app.handle_event(key(KC::Up)).expect("k up");
    assert_eq!(app.cursor_byte(), 0);

    // Ctrl+End / Ctrl+Home are document end/start.
    app.handle_event(ctrl_special(KC::End)).expect("ctrl+end");
    assert_eq!(app.cursor_byte(), source.len());
    app.handle_event(ctrl_special(KC::Home)).expect("ctrl+home");
    assert_eq!(app.cursor_byte(), 0);

    // Shift+arrows extend the selection.
    app.handle_event(shift_key(KC::Right))
        .expect("shift+l extend");
    assert_eq!(app.selected_text(), "a");
    app.handle_event(shift_key(KC::Right))
        .expect("shift+right extend");
    assert_eq!(app.selected_text(), "ab");
}

#[test]
fn normal_insert_entry_keys_place_cursor_for_typing() {
    // i: Insert at the cursor.
    let mut app = make_named_app("abcd");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(key(KC::Char('i'))).expect("i");
    assert_eq!(app.mode(), EditorMode::Insert);
    assert_eq!(app.cursor_byte(), 1);
    type_chars(&mut app, "X");
    assert_eq!(app.buffer_text(), "aXbcd");
    assert_eq!(app.cursor_byte(), 2);

    // a: one grapheme right, then Insert.
    let mut app = make_named_app("abcd");
    app.handle_event(key(KC::Char('a'))).expect("a");
    assert_eq!(app.mode(), EditorMode::Insert);
    assert_eq!(app.cursor_byte(), 1);
    type_chars(&mut app, "X");
    assert_eq!(app.buffer_text(), "aXbcd");

    // a at the line end clamps to the line end (before the newline).
    let mut app = make_named_app("ab\ncd");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(key(KC::Right)).expect("right to line end");
    assert_eq!(app.cursor_byte(), 2);
    app.handle_event(key(KC::Char('a'))).expect("a clamped");
    assert_eq!(app.cursor_byte(), 2);
    type_chars(&mut app, "X");
    assert_eq!(app.buffer_text(), "abX\ncd");

    // I: line start + Insert.
    let mut app = make_named_app("abcd");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(key(KC::Char('I'))).expect("I");
    assert_eq!(app.cursor_byte(), 0);
    type_chars(&mut app, "X");
    assert_eq!(app.buffer_text(), "Xabcd");

    // A: line end + Insert.
    let mut app = make_named_app("ab\ncd");
    app.handle_event(key(KC::Char('A'))).expect("A");
    assert_eq!(app.cursor_byte(), 2);
    type_chars(&mut app, "X");
    assert_eq!(app.buffer_text(), "abX\ncd");

    // o: open a line below; cursor on the new line.
    let mut app = make_named_app("ab\ncd");
    app.handle_event(key(KC::Char('o'))).expect("o");
    assert_eq!(app.mode(), EditorMode::Insert);
    assert_eq!(app.buffer_text(), "ab\n\ncd");
    assert_eq!(app.cursor_byte(), 3, "cursor on the new blank line");
    type_chars(&mut app, "X");
    assert_eq!(app.buffer_text(), "ab\nX\ncd");

    // O: open a line above; cursor on the new blank line.
    let mut app = make_named_app("ab\ncd");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(key(KC::Char('O'))).expect("O");
    assert_eq!(app.buffer_text(), "\nab\ncd");
    assert_eq!(app.cursor_byte(), 0, "cursor on the new blank line");
    type_chars(&mut app, "X");
    assert_eq!(app.buffer_text(), "X\nab\ncd");

    // O from the second line opens above that line.
    let mut app = make_named_app("ab\ncd");
    for _ in 0..3 {
        app.handle_event(key(KC::Right))
            .expect("right over newline");
    }
    assert_eq!(app.cursor_byte(), 3);
    app.handle_event(key(KC::Char('O')))
        .expect("O on second line");
    assert_eq!(app.buffer_text(), "ab\n\ncd");
    assert_eq!(app.cursor_byte(), 3);
    type_chars(&mut app, "X");
    assert_eq!(app.buffer_text(), "ab\nX\ncd");
}

#[test]
fn esc_switches_modes_clears_selection_and_never_quits() {
    let mut app = make_app("hello"); // Insert
    app.handle_event(shift_key(KC::Right)).expect("extend");
    app.handle_event(shift_key(KC::Right)).expect("extend");
    assert_eq!(app.selected_text(), "he");
    // Esc in Insert -> Normal, cursor/selection kept, no quit.
    assert_eq!(
        app.handle_event(key(KC::Esc)).expect("esc to normal"),
        Action::Redraw
    );
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(app.cursor_byte(), 2);
    assert_eq!(app.selected_text(), "he", "selection kept across Esc");
    assert_eq!(app.buffer_text(), "hello");
    // Esc in Normal clears the selection, no quit.
    assert_eq!(
        app.handle_event(key(KC::Esc)).expect("esc clears"),
        Action::Redraw
    );
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(app.selection(), None);
    assert_eq!(app.cursor_byte(), 2);
    // Esc again is still harmless.
    assert_ne!(
        app.handle_event(key(KC::Esc)).expect("esc again"),
        Action::Quit
    );
}

#[test]
fn esc_closes_open_file_and_autosaves_by_default() {
    let dir = unique_temp_dir("esc-close-autosave");
    let file = dir.join("note.md");
    std::fs::write(&file, "one\n").expect("seed");
    let mut app = App::new(
        CropBuffer::from_text("one\n"),
        PulldownParser::new(),
        Some(file.clone()),
        40,
        10,
    )
    .expect("app");
    app.handle_event(key(KC::Char('i'))).expect("insert");
    app.handle_event(key(KC::Char('!'))).expect("type");
    app.handle_event(key(KC::Esc)).expect("to normal");
    assert!(app.is_modified());
    assert_eq!(app.path(), Some(&file), "Insert Esc never closes");
    // Normal Esc with no selection: auto-save, then close.
    app.handle_event(key(KC::Esc)).expect("close");
    assert_eq!(
        std::fs::read_to_string(&file).expect("read back"),
        "!one\n",
        "auto-save wrote the buffer before closing"
    );
    assert_eq!(app.path(), None, "document closed");
    assert_eq!(app.buffer_text(), "");
    assert!(!app.is_modified());
    assert_eq!(app.mode(), EditorMode::Normal);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn esc_refuses_to_close_modified_file_when_autosave_is_off() {
    let file = PathBuf::from("/work/doc.md");
    let mut app = make_named_app("one\n");
    app.handle_event(key(KC::Char('i'))).expect("insert");
    app.handle_event(key(KC::Char('!'))).expect("type");
    app.handle_event(key(KC::Esc)).expect("to normal");
    app.handle_event(key(KC::Char('s'))).expect("autosave off");
    assert!(
        app.status().contains("Autosave on close: off"),
        "{}",
        app.status()
    );
    app.handle_event(key(KC::Esc)).expect("refused close");
    assert_eq!(app.path(), Some(&file), "path kept");
    assert_eq!(app.buffer_text(), "!one\n", "buffer kept");
    assert!(app.status().contains("Unsaved changes"), "{}", app.status());
    // Toggling back on lets the same Esc close it (the fake path's
    // save fails, so the document stays with the save status).
    app.handle_event(key(KC::Char('s'))).expect("autosave on");
    assert!(
        app.status().contains("Autosave on close: on"),
        "{}",
        app.status()
    );
}

#[test]
fn esc_closes_clean_file_without_saving() {
    let mut app = make_named_app("one\n");
    app.handle_event(key(KC::Esc)).expect("close");
    assert_eq!(app.path(), None);
    assert_eq!(app.buffer_text(), "");
}

#[test]
fn esc_clears_selection_before_closing() {
    let mut app = make_named_app("abc\n");
    app.handle_event(shift_key(KC::Right)).expect("extend");
    assert!(app.selection().is_some());
    app.handle_event(key(KC::Esc)).expect("clear selection");
    assert_eq!(app.selection(), None);
    assert_eq!(
        app.path().map(PathBuf::as_path),
        Some(Path::new("/work/doc.md")),
        "not closed yet"
    );
    app.handle_event(key(KC::Esc)).expect("close");
    assert_eq!(app.path(), None);
}

#[test]
fn esc_on_modified_unnamed_buffer_opens_save_as_when_autosave_on() {
    let mut app = make_app("hello"); // unnamed, Insert
    type_chars(&mut app, "!");
    app.handle_event(key(KC::Esc)).expect("to normal");
    assert!(app.is_modified());
    app.handle_event(key(KC::Esc)).expect("close attempt");
    assert!(
        app.is_newfile_open(),
        "nowhere to auto-save: the Save-As prompt opens"
    );
    assert_eq!(app.buffer_text(), "!hello");
}

#[test]
fn esc_closes_clean_unnamed_buffer() {
    let mut app = make_app("hello");
    app.handle_event(key(KC::Esc)).expect("to normal");
    app.handle_event(key(KC::Esc)).expect("close");
    assert_eq!(app.buffer_text(), "");
    assert_eq!(app.selection(), None);
}

#[test]
fn ctrl_c_quits_in_both_modes_and_either_focus() {
    let mut normal = make_named_app("x");
    assert_eq!(
        normal.handle_event(ctrl_key('c')).expect("quit normal"),
        Action::Quit
    );
    let mut insert = make_app("x");
    assert_eq!(
        insert.handle_event(ctrl_key('c')).expect("quit insert"),
        Action::Quit
    );
    // Global interception also applies while the explorer is focused.
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(root.clone(), [(root.join("a.txt"), false)]);
    let mut app = make_named_app("x").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    app.focus_explorer();
    assert_eq!(
        app.handle_event(ctrl_key('c'))
            .expect("quit explorer-focused"),
        Action::Quit
    );
}

#[test]
fn reveal_active_block_follows_editor_mode() {
    let mut app = make_app("a *bold* word\n\nsecond\n"); // Insert: revealed
    assert_eq!(app.mode(), EditorMode::Insert);
    let revealed = app.view().model.lines[0].text();
    assert!(
        revealed.contains("*bold*"),
        "Insert reveals the active block source: {revealed:?}"
    );
    // Normal: the active block renders (markup hidden).
    app.handle_event(key(KC::Esc)).expect("to normal");
    assert_eq!(app.mode(), EditorMode::Normal);
    let rendered = app.view().model.lines[0].text();
    assert!(
        rendered.contains("bold") && !rendered.contains("*bold*"),
        "Normal renders the active block: {rendered:?}"
    );
    // Back to Insert: revealed again; Esc hides again.
    app.handle_event(key(KC::Char('i'))).expect("to insert");
    let revealed = app.view().model.lines[0].text();
    assert!(revealed.contains("*bold*"), "revealed again: {revealed:?}");
    app.handle_event(key(KC::Esc)).expect("to normal again");
    let rendered = app.view().model.lines[0].text();
    assert!(!rendered.contains("*bold*"), "hidden again: {rendered:?}");
}

#[test]
fn undo_across_mode_switch_and_normal_selection_extend() {
    let mut app = make_named_app("ab");
    app.handle_event(key(KC::Char('i'))).expect("insert");
    type_chars(&mut app, "X");
    assert_eq!(app.buffer_text(), "Xab");
    app.handle_event(key(KC::Esc)).expect("normal");
    // Ctrl+Z undoes in Normal; Ctrl+Shift+Z redoes globally.
    app.handle_event(ctrl_key('z')).expect("ctrl+z undo");
    assert_eq!(app.buffer_text(), "ab");
    assert_eq!(app.mode(), EditorMode::Normal);
    app.handle_event(ctrl_key('Z')).expect("redo");
    assert_eq!(app.buffer_text(), "Xab");
    app.handle_event(ctrl_key('z')).expect("undo global");
    assert_eq!(app.buffer_text(), "ab");

    // Shift+arrows extend the selection in Normal mode.
    let mut app = make_named_app("héllo");
    app.handle_event(shift_key(KC::Right)).expect("extend h");
    app.handle_event(shift_key(KC::Right)).expect("extend é");
    assert_eq!(app.selected_text(), "hé");
    assert_eq!(
        app.selection(),
        Some(SourceRange {
            start: ByteOffset(0),
            end: ByteOffset("hé".len())
        })
    );
}

#[test]
fn tab_switches_focus_only_in_normal_mode() {
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [(root.join("a.txt"), false), (root.join("b.txt"), false)],
    );
    let mut app = make_app("hello").with_explorer(tree); // Insert
    app.handle_event(ctrl_key('e')).expect("open explorer");
    assert_eq!(app.focus(), PaneFocus::Document);

    // Tab in Insert inserts a tab (no focus change, no mode change).
    app.handle_event(key(KC::Tab)).expect("tab inserts");
    assert_eq!(app.buffer_text(), "\thello");
    assert_eq!(app.cursor_byte(), 1);
    assert_eq!(app.mode(), EditorMode::Insert);
    assert_eq!(app.focus(), PaneFocus::Document);

    app.handle_event(key(KC::Esc)).expect("to normal");
    let cursor = app.cursor_byte();

    // Tab in Normal focuses the shown explorer; nothing is edited.
    app.handle_event(key(KC::Tab))
        .expect("tab focuses explorer");
    assert_eq!(app.focus(), PaneFocus::Explorer);
    assert_eq!(app.buffer_text(), "\thello");
    assert_eq!(app.cursor_byte(), cursor);
    assert_eq!(app.view().cursor, None, "document cursor hidden");

    // Tab again (explorer-focused) is ignored — Esc returns focus.
    app.handle_event(key(KC::Tab))
        .expect("tab in explorer ignored");
    assert_eq!(app.focus(), PaneFocus::Explorer);
    assert_eq!(app.buffer_text(), "\thello");

    // BackTab is likewise unbound.
    app.handle_event(key(KC::BackTab)).expect("backtab ignored");
    assert_eq!(app.focus(), PaneFocus::Explorer);
    app.handle_event(key(KC::Esc))
        .expect("esc focuses document");
    assert_eq!(app.focus(), PaneFocus::Document);

    // With the sidebar closed, Tab in Normal is a no-op hint.
    app.handle_event(ctrl_key('e')).expect("close explorer");
    app.handle_event(key(KC::Tab))
        .expect("tab with closed explorer");
    assert_eq!(app.focus(), PaneFocus::Document);
    assert_eq!(app.buffer_text(), "\thello");
    assert!(
        app.status().contains("Explorer is closed"),
        "{}",
        app.status()
    );
}

#[test]
fn explorer_focused_keys_never_edit_and_esc_returns_focus() {
    let source = "hello\n\nworld\n";
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [
            (root.join("src/main.rs"), false),
            (root.join("a.txt"), false),
            (root.join("b.txt"), false),
        ],
    );
    let mut app = make_named_app(source).with_explorer(tree); // Normal
    app.handle_event(ctrl_key('e')).expect("open explorer");
    assert_eq!(app.focus(), PaneFocus::Document);

    // While merely shown but document-focused, arrows move the
    // document cursor (and leave the explorer selection alone).
    app.handle_event(key(KC::Down)).expect("document down");
    assert_eq!(app.cursor_byte(), 7, "start of the world paragraph");
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    app.handle_event(key(KC::Up)).expect("document up");
    assert_eq!(app.cursor_byte(), 0);

    app.focus_explorer();
    // Explorer-focused arrows/hjkl navigate the explorer only.
    app.handle_event(key(KC::Down)).expect("explorer down");
    assert_eq!(app.view().overlay.sidebar_selected, 1);
    assert_eq!(app.cursor_byte(), 0, "document cursor unmoved");
    app.handle_event(key(KC::Up)).expect("k up in explorer");
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    app.handle_event(key(KC::Down)).expect("j down in explorer");
    assert_eq!(app.view().overlay.sidebar_selected, 1);
    app.handle_event(key(KC::Up)).expect("up in explorer");
    assert_eq!(app.view().overlay.sidebar_selected, 0);

    // h/Left collapse, l/Right expand (selected row 0 is src/).
    app.handle_event(key(KC::Left)).expect("h collapse");
    assert_eq!(app.view().overlay.sidebar_len(), 3);
    app.handle_event(key(KC::Right)).expect("l expand");
    assert_eq!(app.view().overlay.sidebar_len(), 4);
    app.handle_event(key(KC::Left)).expect("left collapse");
    assert_eq!(app.view().overlay.sidebar_len(), 3);
    app.handle_event(key(KC::Right)).expect("right expand");
    assert_eq!(app.view().overlay.sidebar_len(), 4);
    // Enter activates (toggles the directory here); Space does not.
    app.handle_event(key(KC::Enter)).expect("enter toggles");
    assert_eq!(app.view().overlay.sidebar_len(), 3);
    app.handle_event(key(KC::Char(' '))).expect("space ignored");
    assert_eq!(app.view().overlay.sidebar_len(), 3);
    app.handle_event(key(KC::Enter))
        .expect("enter toggles back");
    assert_eq!(app.view().overlay.sidebar_len(), 4);

    // Printable non-navigation keys are ignored: no edits, no mode
    // change (i/u would otherwise enter Insert / undo).
    for c in ['x', 'i', 'u', 'q'] {
        app.handle_event(key(KC::Char(c)))
            .expect("printable ignored");
    }
    assert_eq!(app.buffer_text(), source);
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(app.cursor_byte(), 0);
    assert!(app.status().contains("Explorer"), "{}", app.status());

    // Esc returns focus to the document; the sidebar stays open and
    // document arrows work again while it is shown.
    app.handle_event(key(KC::Esc)).expect("esc to document");
    assert_eq!(app.focus(), PaneFocus::Document);
    assert!(app.is_explorer_open());
    app.handle_event(key(KC::Down))
        .expect("document down again");
    assert_eq!(app.cursor_byte(), 7);
}

#[test]
fn ctrl_home_end_in_both_modes() {
    let source: String = (0..30).map(|i| format!("line{i:02}\n\n")).collect();
    let mut app = make_named_app(&source); // Normal; body is 9 rows

    // Ctrl+End/Ctrl+Home in Normal: document end/start.
    app.handle_event(ctrl_special(KC::End)).expect("ctrl+end");
    assert_eq!(app.cursor_byte(), source.len());
    app.handle_event(ctrl_special(KC::Home)).expect("ctrl+home");
    assert_eq!(app.cursor_byte(), 0);

    // Same in Insert; unbound Ctrl+D is a no-op there.
    let mut app = make_app("ab\ncd");
    app.handle_event(ctrl_special(KC::End))
        .expect("insert ctrl+end");
    assert_eq!(app.cursor_byte(), 5);
    app.handle_event(ctrl_special(KC::Home))
        .expect("insert ctrl+home");
    assert_eq!(app.cursor_byte(), 0);
    app.handle_event(ctrl_key('d')).expect("insert ctrl+d noop");
    assert_eq!(app.cursor_byte(), 0);
    assert_eq!(app.buffer_text(), "ab\ncd");
}

#[test]
fn normal_enter_on_task_is_noop_and_plain_text_stays_normal() {
    // Task toggling is Ctrl+T only; Enter on a task does nothing.
    let mut app = make_named_app("- [ ] todo\n- [x] done\n");
    assert_eq!(
        app.handle_event(key(KC::Enter)).expect("enter on task"),
        Action::None
    );
    assert_eq!(app.buffer_text(), "- [ ] todo\n- [x] done\n");
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(app.cursor_byte(), 0);

    // Plain text: Enter does not enter Insert (that is `i`) and
    // inserts nothing; Space is an ignored printable in Normal.
    let mut app = make_named_app("plain text\n");
    assert_eq!(
        app.handle_event(key(KC::Enter)).expect("enter plain"),
        Action::None
    );
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(app.buffer_text(), "plain text\n");
    app.handle_event(key(KC::Char(' '))).expect("space ignored");
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(app.buffer_text(), "plain text\n", "no space inserted");
}

fn details_view_texts(app: &App<CropBuffer, PulldownParser>) -> Vec<String> {
    app.view()
        .model
        .lines
        .iter()
        .map(|line| line.text())
        .collect()
}

const DETAILS_APP_SOURCE: &str =
    "<details>\n<summary>Title</summary>\n\nBody text.\n\n</details>\n\nAfter.\n";

#[test]
fn normal_enter_on_details_summary_toggles_fold_without_editing() {
    let mut app = make_named_app(DETAILS_APP_SOURCE); // Normal mode
    assert_eq!(app.mode(), EditorMode::Normal);
    assert!(app.collapsed_details().is_empty());
    let expanded = details_view_texts(&app);
    assert!(
        expanded.iter().any(|line| line == " ▾ Title")
            && expanded.iter().any(|line| line == " Body text."),
        "expanded by default: {expanded:?}"
    );

    // Move onto the summary title (inside the Summary block).
    let title_at = DETAILS_APP_SOURCE.find("Title").expect("title offset");
    for _ in 0..title_at {
        app.handle_event(key(KC::Right)).expect("right to title");
    }
    assert_eq!(app.cursor_byte(), title_at);
    app.handle_event(key(KC::Enter)).expect("enter folds");
    assert!(
        app.collapsed_details().contains(&1),
        "summary Enter must collapse details id 1: {:?}",
        app.collapsed_details()
    );
    assert_eq!(app.mode(), EditorMode::Normal, "toggle keeps Normal mode");
    assert_eq!(
        app.buffer_text(),
        DETAILS_APP_SOURCE,
        "toggle must preserve the buffer exactly"
    );
    let collapsed = details_view_texts(&app);
    assert!(
        collapsed.iter().any(|line| line == " ▸ Title")
            && !collapsed.iter().any(|line| line.contains("Body text.")),
        "collapsed projection: {collapsed:?}"
    );

    // Enter again on the same summary unfolds.
    app.handle_event(key(KC::Enter)).expect("enter unfolds");
    assert!(app.collapsed_details().is_empty());
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(app.buffer_text(), DETAILS_APP_SOURCE);
    let reexpanded = details_view_texts(&app);
    assert!(
        reexpanded.iter().any(|line| line == " ▾ Title")
            && reexpanded.iter().any(|line| line == " Body text."),
        "re-expanded: {reexpanded:?}"
    );

    // The Open line (document start) toggles too: Ctrl+Home jumps
    // to 0, which is inside the `<details>` Open block.
    app.handle_event(ctrl_special(KC::Home))
        .expect("ctrl+home to start");
    assert_eq!(app.cursor_byte(), 0);
    app.handle_event(key(KC::Enter))
        .expect("enter on open folds");
    assert!(app.collapsed_details().contains(&1));
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(app.buffer_text(), DETAILS_APP_SOURCE);
    assert!(
        !details_view_texts(&app)
            .iter()
            .any(|line| line.contains("Body text."))
    );
}

#[test]
fn normal_enter_on_details_body_does_not_toggle() {
    let mut app = make_named_app(DETAILS_APP_SOURCE); // Normal mode
    // Move onto the body text (a Body block, not Summary/Open).
    let body_at = DETAILS_APP_SOURCE.find("Body").expect("body offset");
    for _ in 0..body_at {
        app.handle_event(key(KC::Right)).expect("right to body");
    }
    assert_eq!(app.cursor_byte(), body_at);
    app.handle_event(key(KC::Enter)).expect("enter on body");
    // No summary fold and no link under the cursor: Enter is a
    // no-op (Insert entry is `i`) and nothing is folded.
    assert!(
        app.collapsed_details().is_empty(),
        "body Enter must not fold"
    );
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(app.buffer_text(), DETAILS_APP_SOURCE);
    assert!(
        details_view_texts(&app)
            .iter()
            .any(|line| line == " ▾ Title"),
        "details stays expanded"
    );
}

#[test]
fn normal_enter_on_local_link_opens_fragment_heading() {
    let dir = unique_temp_dir("link-local");
    let a = dir.join("a.md");
    let b = dir.join("b.md");
    let b_content = "# Intro\n\ntext\n\n## Section One\n\nbody\n";
    let a_content = "go [to b](b.md#section-one) end\n";
    std::fs::write(&b, b_content).expect("write b");
    std::fs::write(&a, a_content).expect("write a");
    let mut app = App::new(
        CropBuffer::from_text(a_content),
        PulldownParser::new(),
        Some(a.clone()),
        40,
        10,
    )
    .expect("app a");
    assert_eq!(app.mode(), EditorMode::Normal);
    for _ in 0..3 {
        app.handle_event(key(KC::Right)).expect("right onto link");
    }
    assert_eq!(app.cursor_byte(), 3);
    app.handle_event(key(KC::Enter))
        .expect("enter follows link");
    assert_eq!(app.path(), Some(&b));
    assert_eq!(app.buffer_text(), b_content);
    assert_eq!(
        app.cursor_byte(),
        b_content.find("## Section One").expect("heading in b"),
        "cursor jumps to the fragment heading"
    );
    assert_eq!(app.mode(), EditorMode::Normal);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn normal_enter_on_same_buffer_anchor_jumps_to_heading() {
    let text = "go [x](#my-heading) end\n\n## My Heading\n\nbody\n";
    let mut app = make_app(text); // Insert
    app.handle_event(key(KC::Esc)).expect("to normal");
    for _ in 0..3 {
        app.handle_event(key(KC::Right)).expect("right onto link");
    }
    app.handle_event(key(KC::Enter))
        .expect("enter follows anchor");
    assert_eq!(app.buffer_text(), text, "anchor jump must not edit/reload");
    assert_eq!(app.path(), None);
    assert_eq!(
        app.cursor_byte(),
        text.find("## My Heading").expect("heading")
    );
}

#[test]
fn normal_enter_on_external_link_uses_opener_and_never_touches_buffer() {
    let recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let recorder = recorded.clone();
    let opener = move |url: &str| {
        recorder.lock().expect("record lock").push(url.to_owned());
        Ok(())
    };
    let source = "see [x](https://example.com/path#frag) end\n";
    let mut app = make_named_app(source).with_link_opener(std::sync::Arc::new(opener));
    for _ in 0..5 {
        app.handle_event(key(KC::Right)).expect("right onto link");
    }
    app.handle_event(key(KC::Enter))
        .expect("enter opens external");
    assert_eq!(
        *recorded.lock().expect("lock"),
        vec!["https://example.com/path#frag".to_owned()],
        "opener receives the full destination exactly once"
    );
    assert_eq!(app.buffer_text(), source);
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(app.status(), "opening link…");

    // Without an opener: an explanatory status error, buffer intact.
    let mut app = make_named_app(source);
    for _ in 0..5 {
        app.handle_event(key(KC::Right)).expect("right onto link");
    }
    app.handle_event(key(KC::Enter))
        .expect("enter without opener");
    assert!(app.status().contains("opener"), "{}", app.status());
    assert_eq!(app.buffer_text(), source);
}

#[test]
fn normal_enter_on_missing_link_target_errors_without_editing() {
    let dir = unique_temp_dir("link-missing");
    let a = dir.join("a.md");
    let a_content = "go [x](missing.md) end\n";
    std::fs::write(&a, a_content).expect("write a");
    let mut app = App::new(
        CropBuffer::from_text(a_content),
        PulldownParser::new(),
        Some(a.clone()),
        40,
        10,
    )
    .expect("app a");
    for _ in 0..3 {
        app.handle_event(key(KC::Right)).expect("right onto link");
    }
    app.handle_event(key(KC::Enter))
        .expect("enter missing target");
    assert!(
        app.status().contains("not found"),
        "status: {}",
        app.status()
    );
    assert_eq!(app.buffer_text(), a_content, "buffer untouched");
    assert_eq!(app.path(), Some(&a));
    assert_eq!(app.cursor_byte(), 3, "cursor unmoved");

    // A relative link from an unnamed buffer cannot resolve.
    let mut app = make_app("go [x](other.md) end\n");
    app.handle_event(key(KC::Esc)).expect("to normal");
    for _ in 0..3 {
        app.handle_event(key(KC::Right)).expect("right onto link");
    }
    app.handle_event(key(KC::Enter))
        .expect("enter unbound link");
    assert!(app.status().contains("unnamed"), "{}", app.status());
    assert_eq!(app.buffer_text(), "go [x](other.md) end\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn normal_enter_on_image_span_is_not_activated() {
    let mut app = make_named_app("![alt](img.png)\n");
    app.handle_event(key(KC::Right)).expect("right");
    app.handle_event(key(KC::Right)).expect("right onto alt");
    app.handle_event(key(KC::Enter))
        .expect("enter on image falls through");
    // Images are not activated: Enter falls through to a no-op
    // (Insert entry is `i`), and nothing is opened or edited.
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(app.buffer_text(), "![alt](img.png)\n");
    assert_eq!(app.path(), Some(&PathBuf::from("/work/doc.md")));
}

#[test]
fn normal_y_is_unbound() {
    // `y` was dropped: copying a selection is Ctrl+C (covered by
    // `ctrl_c_copies_with_selection_and_quits_without`).
    let mut app = make_named_app("hello");
    app.handle_event(shift_key(KC::Right)).expect("extend");
    app.handle_event(shift_key(KC::Right)).expect("extend");
    app.handle_event(key(KC::Char('y'))).expect("y ignored");
    assert_eq!(app.yanked_text(), "", "y copies nothing");
    assert_eq!(app.buffer_text(), "hello");
    assert_eq!(app.selected_text(), "he", "selection untouched");
}

#[test]
fn cursor_shape_and_position_follow_mode_focus_and_palette() {
    let mut app = make_named_app("hello");
    let view = app.view();
    assert_eq!(view.cursor_shape, Some(TerminalCursorShape::Block));
    assert_eq!(view.cursor, Some((0, 1)));
    app.handle_event(key(KC::Char('i'))).expect("to insert");
    assert_eq!(app.view().cursor_shape, Some(TerminalCursorShape::Bar));
    assert_eq!(app.view().cursor, Some((0, 1)));
    app.handle_event(key(KC::Esc)).expect("to normal");
    assert_eq!(app.view().cursor_shape, Some(TerminalCursorShape::Block));

    // Palette open: shape and position both hidden.
    app.handle_event(ctrl_key('p')).expect("open palette");
    assert!(app.is_palette_open());
    assert_eq!(app.view().cursor_shape, None);
    assert_eq!(app.view().cursor, None);
    app.handle_event(key(KC::Esc)).expect("close palette");
    assert_eq!(app.view().cursor_shape, Some(TerminalCursorShape::Block));
    assert_eq!(app.view().cursor, Some((0, 1)));

    // Explorer-focused: hidden; back to document: restored.
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(root.clone(), [(root.join("a.txt"), false)]);
    let mut app = make_named_app("hello").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    assert_eq!(app.view().cursor, Some((0, 1)));
    app.focus_explorer();
    assert_eq!(app.view().cursor_shape, None);
    assert_eq!(app.view().cursor, None);
    app.handle_event(key(KC::Esc)).expect("esc to document");
    assert_eq!(app.view().cursor_shape, Some(TerminalCursorShape::Block));
    assert_eq!(app.view().cursor, Some((0, 1)));
}

#[test]
fn mouse_clicks_and_wheel_switch_pane_focus() {
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [(root.join("a.txt"), false), (root.join("b.txt"), false)],
    );
    let mut app = make_app("hello").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    assert_eq!(app.focus(), PaneFocus::Document);

    // Sidebar click focuses the explorer (and selects the row).
    // FLIP (Phase 5): b.txt is drawn on row 2 (row 0 header, row 1 a.txt).
    app.handle_event(mouse_down(0, 2)).expect("sidebar click");
    assert_eq!(app.focus(), PaneFocus::Explorer);
    assert_eq!(app.view().overlay.sidebar_selected, 1);

    // Document click focuses the document and places the cursor.
    let sidebar_w = u16::try_from(app.sidebar_width()).expect("width");
    app.handle_event(mouse_down(sidebar_w, 0))
        .expect("body click");
    assert_eq!(app.focus(), PaneFocus::Document);
    assert_eq!(app.cursor_byte(), 0);
    assert_eq!(app.view().overlay.sidebar_selected, 1, "selection kept");

    // FLIP (Phase 5): wheel over the sidebar focuses it and scrolls
    // its offset; the selection is unchanged.
    app.handle_event(mouse(tide_terminal_api::MouseEventKind::ScrollUp, 0, 0))
        .expect("wheel over sidebar");
    assert_eq!(app.focus(), PaneFocus::Explorer);
    assert_eq!(app.view().overlay.sidebar_selected, 1);
}

// ---- Phase 5: explorer independent scroll, header/divider ----
// ---- mouse geometry, hover, and rich sidebar rows ----

fn many_files_tree(count: usize) -> tide_explorer::ExplorerTree {
    let root = PathBuf::from("/root");
    let entries: Vec<(PathBuf, bool)> = (0..count)
        .map(|i| (root.join(format!("f{i:02}.md")), false))
        .collect();
    tide_explorer::ExplorerTree::build(root, entries)
}

#[test]
fn explorer_wheel_scrolls_offset_without_moving_selection() {
    // `make_app` is 40x10 (body 9 rows): entry capacity 8, so 20
    // entries clamp the scroll offset to 20 - 8 = 12.
    let mut app = make_app("orig").with_explorer(many_files_tree(20));
    app.handle_event(ctrl_key('e')).expect("open explorer");
    assert_eq!(app.focus(), PaneFocus::Document);
    assert_eq!(app.explorer_scroll_offset(), 0);

    let wheel_down = || mouse(tide_terminal_api::MouseEventKind::ScrollDown, 0, 1);
    app.handle_event(wheel_down()).expect("wheel down 1");
    assert_eq!(app.focus(), PaneFocus::Explorer, "sidebar wheel focuses");
    assert_eq!(app.explorer_scroll_offset(), 3);
    assert_eq!(app.view().overlay.sidebar_scroll, 3);
    assert_eq!(
        app.view().overlay.sidebar_selected,
        0,
        "wheel scrolls without moving the selection"
    );
    app.handle_event(wheel_down()).expect("wheel down 2");
    assert_eq!(app.explorer_scroll_offset(), 6);
    app.handle_event(mouse(tide_terminal_api::MouseEventKind::ScrollUp, 0, 1))
        .expect("wheel up");
    assert_eq!(app.explorer_scroll_offset(), 3);
    assert_eq!(app.view().overlay.sidebar_selected, 0);

    // Wheel past the end clamps to the last full page.
    for _ in 0..10 {
        app.handle_event(wheel_down()).expect("wheel down past end");
    }
    assert_eq!(app.explorer_scroll_offset(), 12);
    assert_eq!(app.view().overlay.sidebar_selected, 0);

    // A taller terminal fits more entries: resize clamps the
    // stored offset to the new last page (20 - 14 = 6; the sidebar
    // starts at `pane_top`, one row above the editor body, and its
    // bottom row is the pinned Source Control bar).
    app.handle_event(TerminalEvent::Resize {
        width: 40,
        height: 20,
    })
    .expect("resize");
    assert_eq!(app.explorer_scroll_offset(), 6);
    assert_eq!(app.view().overlay.sidebar_scroll, 6);
}

#[test]
fn tall_terminal_mouse_coordinates_account_for_pane_and_footer_padding() {
    let mut app = make_app("abc");
    app.handle_event(TerminalEvent::Resize {
        width: 80,
        height: 24,
    })
    .expect("resize");
    app.handle_event(mouse_down(3, 2)).expect("click body");
    assert_eq!(app.cursor_byte(), 1);
    for row in [1, 21, 22, 23] {
        app.handle_event(mouse_down(4, row))
            .expect("click padding or footer");
        assert_eq!(app.cursor_byte(), 1, "row {row}");
    }
}

#[test]
fn explorer_keyboard_down_past_capacity_scrolls_selection_into_view() {
    // Capacity 8 (40x10): the selected entry is visible while
    // scroll <= selected < scroll + 8.
    let mut app = make_app("orig").with_explorer(many_files_tree(20));
    app.handle_event(ctrl_key('e')).expect("open explorer");
    app.focus_explorer();
    for _ in 0..7 {
        app.handle_event(key(KC::Down)).expect("down");
    }
    assert_eq!(app.view().overlay.sidebar_selected, 7);
    assert_eq!(app.view().overlay.sidebar_scroll, 0, "still on first page");
    app.handle_event(key(KC::Down)).expect("down past capacity");
    assert_eq!(app.view().overlay.sidebar_selected, 8);
    assert_eq!(app.view().overlay.sidebar_scroll, 1);
    for _ in 0..4 {
        app.handle_event(key(KC::Down)).expect("down");
    }
    assert_eq!(app.view().overlay.sidebar_selected, 12);
    assert_eq!(app.view().overlay.sidebar_scroll, 5);
    assert_eq!(app.explorer_scroll_offset(), 5);
    let scroll = app.view().overlay.sidebar_scroll;
    assert!(
        scroll <= 12 && 12 < scroll + 8,
        "selected entry inside the drawn window"
    );
    // Up past the top of the window scrolls back to the start.
    for _ in 0..12 {
        app.handle_event(key(KC::Up)).expect("up");
    }
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    assert_eq!(app.view().overlay.sidebar_scroll, 0);
}

#[test]
fn explorer_click_mapping_uses_scroll_header_and_blank_rows() {
    let mut app = make_app("orig").with_explorer(many_files_tree(20));
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // Wheel once: effective scroll k = 3, selection stays 0.
    app.handle_event(mouse(tide_terminal_api::MouseEventKind::ScrollDown, 0, 1))
        .expect("wheel over sidebar");
    assert_eq!(app.explorer_scroll_offset(), 3);
    // Row 1 is the first drawn entry: it selects entry k = 3.
    app.handle_event(mouse_down(0, 1)).expect("click row 1");
    assert_eq!(app.view().overlay.sidebar_selected, 3);
    assert_eq!(app.buffer_text(), "orig", "selecting must not open");

    // Header row (row 0): focus only, no selection change.
    let sidebar_w = u16::try_from(app.sidebar_width()).expect("width");
    app.handle_event(mouse_down(sidebar_w, 0))
        .expect("body click");
    assert_eq!(app.focus(), PaneFocus::Document);
    assert_eq!(
        app.handle_event(mouse_down(0, 0)).expect("header click"),
        Action::Redraw
    );
    assert_eq!(app.focus(), PaneFocus::Explorer);
    assert_eq!(app.view().overlay.sidebar_selected, 3);
    assert_eq!(app.buffer_text(), "orig");

    // Blank row below the last drawn entry (small tree): ignored.
    let mut app = make_app("orig").with_explorer(many_files_tree(2));
    app.handle_event(ctrl_key('e')).expect("open explorer");
    assert_eq!(
        app.handle_event(mouse_down(0, 5)).expect("blank click"),
        Action::None
    );
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    assert_eq!(
        app.focus(),
        PaneFocus::Document,
        "blank click must not focus"
    );
}

#[test]
fn explorer_divider_drag_resizes_and_document_drag_still_works() {
    // 40-wide terminal: automatic sidebar width 13, divider at
    // column 12; explicit widths clamp to 12..=20 (term/2).
    let mut app = make_app("hello").with_explorer(many_files_tree(3));
    app.handle_event(ctrl_key('e')).expect("open explorer");
    assert_eq!(app.sidebar_width(), 13);
    assert_eq!(app.explorer_width_cells(), None);

    // Press on the divider starts a drag but does not set a width
    // yet and does not steal keyboard focus.
    assert_eq!(
        app.handle_event(mouse_down(12, 1)).expect("divider press"),
        Action::Redraw
    );
    assert_eq!(app.focus(), PaneFocus::Document);
    assert_eq!(app.explorer_width_cells(), None);

    // Drag to column 19 => width 20 (column + 1, within bounds).
    assert_eq!(
        app.handle_event(mouse_drag(19, 1)).expect("divider drag"),
        Action::Redraw
    );
    assert_eq!(app.explorer_width_cells(), Some(20));
    assert_eq!(app.sidebar_width(), 20);
    assert_eq!(app.view().overlay.explicit_sidebar_width, Some(20));

    // Dragging past half the terminal clamps to term/2; dragging
    // back to column 2 clamps to the 12-cell minimum.
    app.handle_event(mouse_drag(39, 1)).expect("drag past half");
    assert_eq!(app.explorer_width_cells(), Some(20));
    assert_eq!(app.sidebar_width(), 20);
    app.handle_event(mouse_drag(2, 1)).expect("drag below min");
    assert_eq!(app.explorer_width_cells(), Some(12));
    assert_eq!(app.sidebar_width(), 12);
    app.handle_event(mouse_drag(19, 1))
        .expect("drag back to 20");
    assert_eq!(app.explorer_width_cells(), Some(20));

    // Release ends the divider drag; a stray drag then does nothing.
    assert_eq!(
        app.handle_event(mouse_up(19, 1)).expect("divider release"),
        Action::Redraw
    );
    assert_eq!(
        app.handle_event(mouse_drag(10, 1)).expect("stray drag"),
        Action::None
    );
    assert_eq!(app.explorer_width_cells(), Some(20));

    // Document click/drag still works at the new sidebar offset.
    app.handle_event(mouse_down(20, 0)).expect("body press");
    // Body column 0 is the pad cell; column 3 is 'l' (source byte 2).
    app.handle_event(mouse_drag(23, 0)).expect("body drag");
    assert_eq!(app.cursor_byte(), 2);
    assert_eq!(app.selected_text(), "he");
    app.handle_event(mouse_up(23, 0)).expect("body release");
}

#[test]
fn explorer_hover_move_tracks_entries_without_side_effects() {
    let mut app = make_app("orig").with_explorer(many_files_tree(3));
    app.handle_event(ctrl_key('e')).expect("open explorer");
    assert_eq!(app.focus(), PaneFocus::Document);
    assert_eq!(app.explorer_hovered(), None);

    // Row 2 draws entry 1 (row 0 header, row 1 entry 0).
    assert_eq!(
        app.handle_event(mouse_move(0, 2)).expect("move to entry 1"),
        Action::Redraw
    );
    assert_eq!(app.explorer_hovered(), Some(1));
    assert_eq!(app.view().overlay.sidebar_hovered, Some(1));
    assert_eq!(app.focus(), PaneFocus::Document, "hover must not focus");
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    assert_eq!(app.cursor_byte(), 0);

    // Same move again: no change, no redraw (move floods are cheap).
    assert_eq!(
        app.handle_event(mouse_move(0, 2)).expect("same move"),
        Action::None
    );
    assert_eq!(app.explorer_hovered(), Some(1));

    // Header row hovers nothing (and does not focus).
    assert_eq!(
        app.handle_event(mouse_move(0, 0)).expect("move to header"),
        Action::Redraw
    );
    assert_eq!(app.explorer_hovered(), None);
    assert_eq!(app.focus(), PaneFocus::Document);

    // Entry 0, then outside the sidebar clears the hover.
    assert_eq!(
        app.handle_event(mouse_move(0, 1)).expect("move to entry 0"),
        Action::Redraw
    );
    assert_eq!(app.explorer_hovered(), Some(0));
    assert_eq!(
        app.handle_event(mouse_move(30, 1)).expect("move outside"),
        Action::Redraw
    );
    assert_eq!(app.explorer_hovered(), None);
    assert_eq!(
        app.handle_event(mouse_move(30, 1)).expect("still outside"),
        Action::None
    );
    // Blank row below the entries also hovers nothing.
    assert_eq!(
        app.handle_event(mouse_move(0, 5))
            .expect("move to blank row"),
        Action::None
    );
    assert_eq!(app.explorer_hovered(), None);

    // While the palette is open, moves are ignored entirely.
    app.handle_event(ctrl_key('p')).expect("open palette");
    assert_eq!(
        app.handle_event(mouse_move(0, 1)).expect("move in palette"),
        Action::None
    );
    assert_eq!(app.explorer_hovered(), None);
    assert!(app.is_palette_open());
    app.handle_event(key(KC::Esc)).expect("close palette");
}

#[test]
fn explorer_collapse_shrinks_list_and_clamps_scroll() {
    let root = PathBuf::from("/root");
    let mut entries: Vec<(PathBuf, bool)> = (0..20)
        .map(|i| (root.join(format!("src/f{i:02}.md")), false))
        .collect();
    entries.push((root.join("a.txt"), false));
    let tree = tide_explorer::ExplorerTree::build(root.clone(), entries);
    let mut app = make_app("orig").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // The default is collapsed: expand src first so all 22 entries
    // (src + 20 files + a.txt) are visible.
    app.focus_explorer();
    app.handle_event(key(KC::Right)).expect("expand src");
    // Capacity 8: wheel to the last page (offset 14).
    for _ in 0..5 {
        app.handle_event(mouse(tide_terminal_api::MouseEventKind::ScrollDown, 0, 1))
            .expect("wheel over sidebar");
    }
    assert_eq!(app.explorer_scroll_offset(), 14);
    assert_eq!(app.view().overlay.sidebar_selected, 0, "selection is src/");
    // Collapse src/ (the selected directory): 2 entries remain, so
    // the effective scroll clamps to 0.
    app.handle_event(key(KC::Left)).expect("collapse src");
    assert_eq!(app.view().overlay.sidebar_len(), 2);
    assert_eq!(app.explorer_scroll_offset(), 0);
    assert_eq!(app.view().overlay.sidebar_scroll, 0);
    assert_eq!(app.view().overlay.sidebar_selected, 0);
}

#[test]
fn explorer_rich_rows_style_chevron_icons_and_modified_marker() {
    let dir = unique_temp_dir("explorer-rich-rows");
    let note = dir.join("note.md");
    std::fs::write(&note, "hello").expect("write note");
    let build_tree = |dir: &Path| {
        tide_explorer::ExplorerTree::build(
            dir.to_path_buf(),
            [
                (dir.join("src/main.rs"), false),
                (dir.join("note.md"), false),
            ],
        )
    };
    let has_segment = |row: &SidebarRow, text: &str, style: &str| {
        row.segments.iter().any(|(t, s)| t == text && s == style)
    };

    // Icons on (default) + active file with unsaved edits.
    let mut app = App::new(
        CropBuffer::from_text("hello"),
        PulldownParser::new(),
        Some(note.clone()),
        40,
        10,
    )
    .expect("app")
    .with_explorer(build_tree(&dir));
    app.handle_event(key(KC::Char('i'))).expect("enter insert");
    app.handle_event(key(KC::Char('X')))
        .expect("edit active file");
    assert!(app.is_modified());
    app.handle_event(ctrl_key('e')).expect("open explorer");
    let overlay = app.view().overlay.clone();
    // Directory row: ▸ chevron (guide) + folder icon/name (dir);
    // the default expansion state is collapsed.
    let src_row = &overlay.sidebar[0];
    assert!(src_row.is_dir);
    assert!(has_segment(src_row, "▸ ", "explorer_guide"), "{src_row:?}");
    assert!(
        has_segment(
            src_row,
            &format!("{} ", tide_explorer::folder_icon(false)),
            "explorer_dir"
        ),
        "{src_row:?}"
    );
    assert!(has_segment(src_row, "src/", "explorer_dir"), "{src_row:?}");
    // Active modified .md row: guide spacer, markdown icon style,
    // active-file name, and the ● modified marker segment.
    let note_row = overlay
        .sidebar
        .iter()
        .find(|row| row.is_active)
        .expect("active row");
    assert!(note_row.is_modified);
    assert!(
        has_segment(note_row, "  ", "explorer_guide"),
        "{note_row:?}"
    );
    assert!(
        has_segment(
            note_row,
            &format!("{} ", tide_explorer::file_icon(&note)),
            "icon_markdown"
        ),
        "{note_row:?}"
    );
    assert!(
        has_segment(note_row, "note.md", "explorer_active_file"),
        "{note_row:?}"
    );
    assert!(
        has_segment(note_row, " ●", "explorer_modified"),
        "{note_row:?}"
    );
    assert!(note_row.text().ends_with(" ●"), "{}", note_row.text());

    // Icons off: no icon_* segment anywhere; rows keep their
    // chevron/spacer alignment and styled names.
    let mut config = tide_config_model::Config::default();
    config.editor.file_icons = false;
    let mut app = App::new(
        CropBuffer::from_text("hello"),
        PulldownParser::new(),
        Some(note.clone()),
        40,
        10,
    )
    .expect("app icons off")
    .with_config(config)
    .with_explorer(build_tree(&dir));
    app.handle_event(ctrl_key('e')).expect("open explorer");
    let overlay = app.view().overlay.clone();
    assert!(
        overlay.sidebar.iter().all(|row| row
            .segments
            .iter()
            .all(|(_, style)| !style.starts_with("icon_"))),
        "icons off must emit no icon segments: {:?}",
        overlay.sidebar
    );
    assert!(has_segment(&overlay.sidebar[0], "▸ ", "explorer_guide"));
    assert!(has_segment(&overlay.sidebar[0], "src/", "explorer_dir"));
    let note_row = overlay
        .sidebar
        .iter()
        .find(|row| row.is_active)
        .expect("active row");
    assert!(!note_row.is_modified, "unmodified buffer: no marker");
    assert_eq!(note_row.text(), "  note.md");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- Phase 4: block-image resolution + cache behind `ImageLoader` ----

/// Fake loader counting its invocations and returning a fixed-size
/// solid image whose red shade encodes the (1-based) call number,
/// so a reload is observable in the slot pixels, not just the count.
fn fake_image_loader(
    counter: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) -> crate::types::ImageLoader {
    std::sync::Arc::new(move |_source, max_w, max_h| {
        let call = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let shade = u8::try_from(call).unwrap_or(u8::MAX);
        let width = max_w.clamp(1, 4);
        let height = max_h.clamp(1, 2);
        let pixel_count =
            usize::try_from(width).unwrap_or(0) * usize::try_from(height).unwrap_or(0);
        let mut rgba = Vec::with_capacity(pixel_count * 4);
        for _ in 0..pixel_count {
            rgba.extend_from_slice(&[shade, 30, 60, 255]);
        }
        Ok(tide_render_model::DecodedPixels {
            width,
            height,
            rgba,
        })
    })
}

/// App bound to `dir/doc.md` (the file itself need not exist; image
/// destinations resolve against `dir`). Bound apps start in Normal
/// mode, so the image block renders (no source reveal).
fn bound_image_app(dir: &Path, source: &str) -> App<CropBuffer, PulldownParser> {
    App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        Some(dir.join("doc.md")),
        40,
        10,
    )
    .expect("bound image app")
}

fn first_image_slot_pixels(
    app: &App<CropBuffer, PulldownParser>,
) -> Option<tide_render_model::DecodedPixels> {
    app.view()
        .model
        .images
        .first()
        .and_then(|slot| slot.pixels.clone())
}

fn first_image_slot_is_card(app: &App<CropBuffer, PulldownParser>) -> bool {
    let view = app.view();
    view.model
        .images
        .first()
        .is_some_and(|slot| slot.pixels.is_none())
}

fn image_loader_calls(counter: &std::sync::Arc<std::sync::atomic::AtomicUsize>) -> usize {
    counter.load(std::sync::atomic::Ordering::SeqCst)
}

#[test]
fn lone_image_loads_once_and_cache_serves_second_refresh() {
    let dir = unique_temp_dir("image-lone");
    std::fs::write(dir.join("pic.png"), b"").expect("placeholder");
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut app = bound_image_app(&dir, "![a](pic.png)\n")
        .with_image_loader(fake_image_loader(counter.clone()));

    assert_eq!(image_loader_calls(&counter), 1, "first refresh decodes");
    let pixels = first_image_slot_pixels(&app).expect("slot pixels");
    assert_eq!(pixels.pixel(0, 0), [1, 30, 60, 255]);

    // A cursor move runs another refresh; the cache serves it.
    app.handle_event(key(KC::Right)).expect("cursor move");
    assert_eq!(
        image_loader_calls(&counter),
        1,
        "unchanged file not re-decoded"
    );
    assert_eq!(
        first_image_slot_pixels(&app)
            .expect("slot pixels")
            .pixel(0, 0),
        [1, 30, 60, 255]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn image_file_growth_reloads_and_new_pixels_are_used() {
    let dir = unique_temp_dir("image-grow");
    let pic = dir.join("pic.png");
    std::fs::write(&pic, b"").expect("placeholder");
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut app = bound_image_app(&dir, "![a](pic.png)\n")
        .with_image_loader(fake_image_loader(counter.clone()));
    assert_eq!(image_loader_calls(&counter), 1);
    assert_eq!(
        first_image_slot_pixels(&app)
            .expect("slot pixels")
            .pixel(0, 0),
        [1, 30, 60, 255]
    );

    // Growing the file changes its length, invalidating the cache key.
    std::fs::write(&pic, b"12345").expect("grow placeholder");
    app.handle_event(key(KC::Right))
        .expect("cursor move refresh");
    assert_eq!(image_loader_calls(&counter), 2, "grown file re-decodes");
    assert_eq!(
        first_image_slot_pixels(&app)
            .expect("slot pixels")
            .pixel(0, 0),
        [2, 30, 60, 255],
        "reload's pixels reach the slot"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_image_file_slots_as_card_without_calling_loader() {
    let dir = unique_temp_dir("image-missing");
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = bound_image_app(&dir, "![a](pic.png)\n")
        .with_image_loader(fake_image_loader(counter.clone()));

    assert_eq!(
        image_loader_calls(&counter),
        0,
        "metadata fails before loader"
    );
    assert!(first_image_slot_is_card(&app), "missing file = card slot");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn remote_image_destination_slots_as_card_without_calling_loader() {
    let dir = unique_temp_dir("image-remote");
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = bound_image_app(&dir, "![a](https://example.com/pic.png)\n")
        .with_image_loader(fake_image_loader(counter.clone()));

    assert_eq!(
        image_loader_calls(&counter),
        0,
        "remote destinations never load"
    );
    assert!(first_image_slot_is_card(&app), "remote image = card slot");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn card_image_mode_never_calls_loader() {
    let dir = unique_temp_dir("image-card-mode");
    std::fs::write(dir.join("pic.png"), b"").expect("placeholder");
    let mut config = tide_config_model::Config::default();
    config.editor.image_mode = "card".to_owned();
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // Config first: attaching the loader afterwards must still not
    // decode, because card mode skips resolution entirely.
    let app = bound_image_app(&dir, "![a](pic.png)\n")
        .with_config(config)
        .with_image_loader(fake_image_loader(counter.clone()));

    assert_eq!(image_loader_calls(&counter), 0);
    assert!(first_image_slot_is_card(&app));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unnamed_buffer_relative_image_slots_as_card_without_calling_loader() {
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut app = make_app("![a](pic.png)\n").with_image_loader(fake_image_loader(counter.clone()));
    assert_eq!(
        image_loader_calls(&counter),
        0,
        "no bound path to resolve against"
    );

    // Insert mode reveals the block's source (no slot at all); switch
    // to Normal so the block renders and the card slot appears.
    app.handle_event(key(KC::Esc)).expect("to normal");
    assert_eq!(image_loader_calls(&counter), 0);
    assert!(first_image_slot_is_card(&app));
}

#[test]
fn mixed_prose_image_never_calls_loader() {
    let dir = unique_temp_dir("image-mixed");
    std::fs::write(dir.join("i.png"), b"").expect("placeholder");
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = bound_image_app(&dir, "See ![a](i.png) end\n")
        .with_image_loader(fake_image_loader(counter.clone()));

    assert_eq!(
        image_loader_calls(&counter),
        0,
        "mixed prose is not a block image"
    );
    assert!(
        app.view().model.images.is_empty(),
        "no slot for mixed prose"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn image_cache_evicts_down_to_cap_with_many_distinct_images() {
    let dir = unique_temp_dir("image-many");
    let mut source = String::new();
    for i in 0..20 {
        std::fs::write(dir.join(format!("pic{i:02}.png")), b"").expect("placeholder");
        source.push_str(&format!("![a{i}](pic{i:02}.png)\n\n"));
    }
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = bound_image_app(&dir, &source).with_image_loader(fake_image_loader(counter.clone()));

    assert_eq!(
        image_loader_calls(&counter),
        20,
        "each distinct file decodes once"
    );
    assert!(
        app.cached_image_count() <= 16,
        "cache must be capped, holds {}",
        app.cached_image_count()
    );
    assert_eq!(app.cached_image_count(), 16);
    // Eviction bounds the retained cache, not this pass's result:
    // every slot of the current model still carries pixels.
    let view = app.view();
    assert_eq!(view.model.images.len(), 20);
    assert!(view.model.images.iter().all(|slot| slot.pixels.is_some()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn broken_image_is_negative_cached_until_file_changes() {
    let dir = unique_temp_dir("image-broken");
    std::fs::write(dir.join("pic.png"), b"bad").expect("placeholder");
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counting = counter.clone();
    let failing_loader: crate::types::ImageLoader = std::sync::Arc::new(move |_s, _w, _h| {
        counting.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err("nope".to_string())
    });
    let mut app = bound_image_app(&dir, "![a](pic.png)\n").with_image_loader(failing_loader);
    assert_eq!(
        image_loader_calls(&counter),
        1,
        "first refresh tries decode"
    );
    assert!(first_image_slot_is_card(&app));
    // A second refresh must not re-decode the same broken bytes.
    app.handle_event(key(KC::Right)).expect("move");
    assert_eq!(image_loader_calls(&counter), 1, "failure memoized");
    // Changing the file (length) invalidates the failure entry.
    std::fs::write(dir.join("pic.png"), b"bad-but-longer").expect("rewrite");
    app.handle_event(key(KC::Left)).expect("move back");
    assert_eq!(image_loader_calls(&counter), 2, "changed file retries");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn subdir_image_destination_resolves_relative_to_document_dir() {
    let dir = unique_temp_dir("image-subdir");
    std::fs::create_dir_all(dir.join("img")).expect("img dir");
    std::fs::write(dir.join("img").join("pic.png"), b"").expect("placeholder");
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = bound_image_app(&dir, "![a](img/pic.png)\n")
        .with_image_loader(fake_image_loader(counter.clone()));

    assert_eq!(
        image_loader_calls(&counter),
        1,
        "subdir destination decoded"
    );
    assert_eq!(
        first_image_slot_pixels(&app)
            .expect("slot pixels")
            .pixel(0, 0),
        [1, 30, 60, 255]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- file kinds, plain rendering, read-only code files ----

#[test]
fn file_kind_classifies_markdown_extensions_case_insensitively() {
    for extension in [
        "md", "markdown", "mdown", "mkd", "mdx", "mdwn", "mdtxt", "mdtext", "rmd", "MD", "Markdown",
    ] {
        let path = PathBuf::from(format!("note.{extension}"));
        assert_eq!(
            FileKind::from_path(Some(&path)),
            FileKind::Markdown,
            "{extension}"
        );
    }
    assert_eq!(
        FileKind::from_path(None),
        FileKind::Markdown,
        "an unnamed buffer is a Markdown scratch document"
    );
    for path in [
        "script.sh",
        "main.rs",
        "data.json",
        "notes.txt",
        "Makefile",
        "archive.md.bak",
    ] {
        let path = PathBuf::from(path);
        assert_eq!(FileKind::from_path(Some(&path)), FileKind::Code, "{path:?}");
    }
}

#[test]
fn code_file_renders_plain_source_read_only_and_reopens_markdown() {
    let dir = unique_temp_dir("code-plain");
    let path = dir.join("script.sh");
    let source = "# not a heading\n![x](y.png)\n";
    std::fs::write(&path, source).expect("write script");
    let mut app = App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        Some(path),
        40,
        10,
    )
    .expect("code app");
    assert!(app.is_read_only());
    assert!(!app.is_markdown());
    assert_eq!(app.mode(), EditorMode::Normal);
    {
        let view = app.view();
        let first = view.model.lines[0].text();
        assert_eq!(first, "1 # not a heading", "line-number gutter");
        let texts: Vec<String> = view.model.lines.iter().map(|line| line.text()).collect();
        assert!(
            texts.iter().any(|text| text == "2 ![x](y.png)"),
            "image syntax stays literal: {texts:?}"
        );
        assert!(
            !view
                .model
                .lines
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| span.style.starts_with("heading")),
            "plain mode must not style Markdown headings"
        );
        assert!(view.model.images.is_empty(), "no image slot in plain mode");
    }
    // Selection is still allowed; it is not an edit.
    app.handle_event(ctrl_key('a')).expect("select all");
    assert_eq!(app.selected_text(), source);
    app.handle_event(key(KC::Esc)).expect("clear selection");

    // 'i' is refused: the mode stays Normal and the status explains it.
    app.handle_event(key(KC::Char('i'))).expect("i refused");
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(app.status(), "Read-only: code file");
    type_chars(&mut app, "X");
    assert_eq!(app.buffer_text(), source);
    // Backspace, paste and Ctrl+T are blocked as well.
    app.handle_event(key(KC::Backspace)).expect("backspace");
    app.handle_event(TerminalEvent::Paste("X".to_owned()))
        .expect("paste");
    assert_eq!(app.status(), "Read-only: code file");
    app.handle_event(ctrl_key('t')).expect("toggle task");
    assert_eq!(app.status(), "Read-only: code file");
    assert_eq!(app.buffer_text(), source);
    assert!(!app.is_modified());

    // Find still works over the plain source.
    app.handle_event(ctrl_key('f')).expect("find opens");
    type_chars(&mut app, "heading");
    assert!(find_data(&app).match_count > 0, "find in a code file");
    app.handle_event(key(KC::Esc)).expect("cancel find");

    // Opening a Markdown file clears read-only and pads the content.
    let markdown = dir.join("note.md");
    std::fs::write(&markdown, "# Heading\n").expect("write md");
    app.open_file(markdown).expect("open md");
    assert!(!app.is_read_only());
    assert!(app.is_markdown());
    let first = app.view().model.lines[0].text();
    assert!(
        first.starts_with(' '),
        "Markdown gets one leading pad cell: {first:?}"
    );
    assert_eq!(first.trim_start(), "Heading");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- explorer collapsed default and Home/End ----

#[test]
fn explorer_starts_collapsed_and_expands_on_demand() {
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [
            (root.join("src/main.rs"), false),
            (root.join("src/lib.rs"), false),
            (root.join("docs/readme.md"), false),
            (root.join("a.txt"), false),
        ],
    );
    let mut app = make_app("").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open");
    let texts = |app: &App<CropBuffer, PulldownParser>| {
        app.view()
            .overlay
            .sidebar
            .iter()
            .map(SidebarRow::text)
            .collect::<Vec<_>>()
    };
    // Only the root's direct children: both dirs collapsed, no files
    // from inside them.
    assert_eq!(
        texts(&app),
        vec![
            "▸ \u{F07B} docs/".to_string(),
            "▸ \u{F07B} src/".to_string(),
            format!("  {} a.txt", txt_file_icon())
        ]
    );
    app.focus_explorer();
    app.handle_event(key(KC::Down)).expect("down to src");
    app.handle_event(key(KC::Right)).expect("expand src");
    assert_eq!(
        texts(&app),
        vec![
            "▸ \u{F07B} docs/".to_string(),
            "▾ \u{F07C} src/".to_string(),
            format!("    {} lib.rs", rs_file_icon()),
            format!("    {} main.rs", rs_file_icon()),
            format!("  {} a.txt", txt_file_icon())
        ]
    );
}

#[test]
fn explorer_refresh_keeps_expanded_dir_and_new_dir_collapsed() {
    let root = PathBuf::from("/root");
    let tree = tide_explorer::ExplorerTree::build(
        root.clone(),
        [
            (root.join("src/main.rs"), false),
            (root.join("a.txt"), false),
        ],
    );
    let mut app = make_app("").with_explorer(tree);
    app.handle_event(ctrl_key('e')).expect("open");
    app.focus_explorer();
    // Expand the selected `src` manually.
    app.handle_event(key(KC::Right)).expect("expand src");
    assert!(app.explorer_expansion().is_expanded(&root.join("src")));

    // Watcher-style refresh via per-directory listings (the former
    // wholesale-replacement shim is deleted): the root
    // is re-listed with the new `new/` directory, and the expanded
    // `src` — reset to `Unloaded` by the root splice — re-ensures
    // its listing through the expansion funnel and lands `new.rs`.
    // Expansion state itself is untouched by splices, which is what
    // the assertions below pin.
    assert!(app.invalidate_dir(&root), "root re-list queued");
    let [root_req] = app
        .drain_dir_listing_requests()
        .try_into()
        .expect("exactly one root request");
    assert!(app.apply_dir_listing(
        &root,
        Ok(tide_explorer::DirListing {
            entries: vec![
                tide_explorer::ListingEntry {
                    path: root.join("src"),
                    is_dir: true,
                },
                tide_explorer::ListingEntry {
                    path: root.join("new"),
                    is_dir: true,
                },
                tide_explorer::ListingEntry {
                    path: root.join("a.txt"),
                    is_dir: false,
                },
            ],
            truncation: tide_explorer::DirTruncation::Complete,
        }),
        root_req.request_id,
    ));
    let src = root.join("src");
    app.set_explorer_dir_expanded(&src, true);
    let [src_req] = app
        .drain_dir_listing_requests()
        .try_into()
        .expect("exactly one src request");
    assert!(app.apply_dir_listing(
        &src,
        Ok(tide_explorer::DirListing {
            entries: vec![
                tide_explorer::ListingEntry {
                    path: src.join("main.rs"),
                    is_dir: false,
                },
                tide_explorer::ListingEntry {
                    path: src.join("new.rs"),
                    is_dir: false,
                },
            ],
            truncation: tide_explorer::DirTruncation::Complete,
        }),
        src_req.request_id,
    ));
    for created in [src.join("new.rs"), root.join("new/thing.rs")] {
        app.index_file_created(&created);
    }
    assert!(
        app.explorer_expansion().is_expanded(&root.join("src")),
        "a manually expanded directory stays expanded across refresh"
    );
    assert!(
        !app.explorer_expansion().is_expanded(&root.join("new")),
        "a directory new to the tree stays collapsed"
    );
    let texts: Vec<String> = app
        .view()
        .overlay
        .sidebar
        .iter()
        .map(SidebarRow::text)
        .collect();
    assert!(texts.contains(&"▾ \u{F07C} src/".to_string()), "{texts:?}");
    assert!(
        texts.contains(&format!("    {} main.rs", rs_file_icon())),
        "{texts:?}"
    );
    assert!(
        texts.contains(&format!("    {} new.rs", rs_file_icon())),
        "the refreshed file is visible under the expanded dir: {texts:?}"
    );
    assert!(texts.contains(&"▸ \u{F07B} new/".to_string()), "{texts:?}");
    assert!(
        !texts.iter().any(|text| text.contains("thing.rs")),
        "the new directory's child is hidden: {texts:?}"
    );
}

#[test]
fn explorer_home_end_jump_and_scroll_follow() {
    let mut app = make_app("orig").with_explorer(many_files_tree(20));
    app.handle_event(ctrl_key('e')).expect("open explorer");
    app.focus_explorer();
    app.handle_event(key(KC::PageDown)).expect("page down");
    app.handle_event(key(KC::PageDown)).expect("page down");
    assert_eq!(app.view().overlay.sidebar_selected, 18);
    assert_eq!(app.view().overlay.sidebar_scroll, 11);
    app.handle_event(key(KC::End)).expect("end");
    assert_eq!(app.view().overlay.sidebar_selected, 19);
    assert_eq!(app.view().overlay.sidebar_scroll, 12);
    app.handle_event(key(KC::Home)).expect("home");
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    assert_eq!(app.view().overlay.sidebar_scroll, 0);
}

// ---------------------------------------------------------------------
// Bug-hunt regression tests (docs/bug-log.md, 2026-12-12/13). Each
// `bug_bNN_*` pins the CORRECT behaviour for one hunted item.
// ---------------------------------------------------------------------

#[test]
fn bug_b01_palette_enter_on_non_utf8_must_not_error() {
    let dir = unique_temp_dir("b01-palette");
    let bin = dir.join("pic.md");
    std::fs::write(&bin, [0xff, 0xfe, 0x00, 0x80]).expect("write binary");
    let mut app = make_app("x").with_files(vec![bin]);
    app.handle_event(ctrl_key('p')).expect("open palette");
    let result = app.handle_event(key(KC::Enter));
    assert!(
        result.is_ok(),
        "handle_event returned Err (would quit the editor): {result:?}"
    );
    assert_eq!(
        app.buffer_text(),
        "x",
        "failed open leaves buffer untouched"
    );
    assert!(
        app.is_palette_open(),
        "palette stays open on a refused open"
    );
    assert!(app.status().contains("Cannot open"), "{}", app.status());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bug_b01_save_into_missing_dir_must_not_error() {
    let path = PathBuf::from("/nonexistent-dir-tide-b01/probe.md");
    let mut app = App::new(
        CropBuffer::from_text("x"),
        PulldownParser::new(),
        Some(path),
        40,
        10,
    )
    .expect("app");
    app.handle_event(key(KC::Char('i'))).expect("enter insert");
    app.handle_event(key(KC::Char('x'))).expect("type");
    let result = app.handle_event(ctrl_key('s'));
    assert!(result.is_ok(), "save failure returned Err: {result:?}");
    assert!(app.is_modified(), "failed save stays modified");
    assert!(app.status().contains("Cannot save"), "{}", app.status());
}

#[test]
fn bug_b02_open_file_must_not_discard_unsaved_edits() {
    let dir = unique_temp_dir("b02");
    let other = dir.join("other.md");
    std::fs::write(&other, "other\n").expect("write other");
    let mut app = make_app(""); // unnamed => Insert mode
    type_chars(&mut app, "precious");
    assert!(app.is_modified());
    // Opening another file parks the dirty document in its own tab
    // instead of refusing or discarding it.
    let opened = app.open_file(other.clone()).expect("open_file");
    assert!(opened, "open succeeds in a new tab");
    assert_eq!(app.tab_count(), 2);
    assert_eq!(app.path(), Some(&other));
    assert!(!app.is_modified());
    assert!(app.any_tab_modified(), "the parked tab keeps its edit");
    app.activate_tab(0).expect("switch back");
    assert!(
        app.buffer_text().contains("precious"),
        "unsaved edit discarded; buffer = {:?}",
        app.buffer_text()
    );
    assert_eq!(app.path(), None);
    assert!(app.is_modified());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bug_b03_external_change_deleted_file_must_not_error() {
    let dir = unique_temp_dir("b03");
    let file = dir.join("n.md");
    std::fs::write(&file, "hi\n").expect("write");
    let mut app = App::new(
        CropBuffer::from_text("hi\n"),
        PulldownParser::new(),
        Some(file.clone()),
        40,
        10,
    )
    .expect("app");
    std::fs::remove_file(&file).expect("delete bound file");
    let result = app.handle_external_change();
    assert!(
        result.is_ok(),
        "reload of deleted file returned Err: {result:?}"
    );
    assert_eq!(app.buffer_text(), "hi\n", "buffer kept");
    assert!(app.status().contains("removed"), "{}", app.status());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bug_b04_save_writes_content_and_leaves_no_temp_files() {
    let dir = unique_temp_dir("b04");
    let file = dir.join("note.md");
    std::fs::write(&file, "one\n").expect("seed");
    let mut app = App::new(
        CropBuffer::from_text("one\n"),
        PulldownParser::new(),
        Some(file.clone()),
        40,
        10,
    )
    .expect("app");
    app.handle_event(key(KC::Char('i'))).expect("insert mode");
    app.handle_event(key(KC::Char('!'))).expect("type");
    app.handle_event(ctrl_key('s')).expect("save");
    assert_eq!(std::fs::read_to_string(&file).expect("read back"), "!one\n");
    let names: Vec<String> = std::fs::read_dir(&dir)
        .expect("read dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, ["note.md"], "no temp siblings left: {names:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn bug_b04_save_preserves_permissions_and_symlink() {
    use std::os::unix::fs::PermissionsExt;

    let dir = unique_temp_dir("b04-unix");
    let target = dir.join("real.md");
    let link = dir.join("link.md");
    std::fs::write(&target, "one\n").expect("seed target");
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600))
        .expect("chmod target");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");
    let mut app = App::new(
        CropBuffer::from_text("one\n"),
        PulldownParser::new(),
        Some(link.clone()),
        40,
        10,
    )
    .expect("app");
    app.handle_event(key(KC::Char('i'))).expect("insert mode");
    app.handle_event(key(KC::Char('!'))).expect("type");
    app.handle_event(ctrl_key('s'))
        .expect("save through symlink");

    assert!(
        std::fs::symlink_metadata(&link)
            .expect("link metadata")
            .file_type()
            .is_symlink(),
        "save must not replace the symlink with a regular file"
    );
    assert_eq!(
        std::fs::read_to_string(&target).expect("read target"),
        "!one\n"
    );
    let mode = std::fs::metadata(&target)
        .expect("target metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "save must preserve the file's mode");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bug_b05_resize_taller_must_clamp_scroll() {
    let src: String = (0..60).map(|i| format!("line {i}\n\n")).collect();
    let mut app = App::new(
        CropBuffer::from_text(&src),
        PulldownParser::new(),
        Some(PathBuf::from("/work/d.md")),
        40,
        10,
    )
    .expect("app");
    let wheel = mouse(tide_terminal_api::MouseEventKind::ScrollDown, 30, 3);
    for _ in 0..100 {
        app.handle_event(wheel.clone()).expect("wheel");
    }
    assert!(app.scroll_line > 0, "setup: scrolled to bottom");
    app.handle_event(TerminalEvent::Resize {
        width: 40,
        height: 200,
    })
    .expect("resize taller");
    let max = app.model.line_count().saturating_sub(app.body_rows());
    assert!(
        app.scroll_line <= max,
        "scroll_line {} > max {} after resize",
        app.scroll_line,
        max
    );
}

#[test]
fn bug_b05_resize_shorter_keeps_cursor_visible() {
    let src: String = (0..60).map(|i| format!("line {i}\n\n")).collect();
    let mut app = App::new(
        CropBuffer::from_text(&src),
        PulldownParser::new(),
        Some(PathBuf::from("/work/d.md")),
        40,
        40,
    )
    .expect("app");
    app.handle_event(ctrl_special(KC::Home)).expect("doc start");
    for _ in 0..30 {
        app.handle_event(key(KC::Down)).expect("down");
    }
    app.handle_event(TerminalEvent::Resize {
        width: 40,
        height: 5,
    })
    .expect("resize shorter");
    let pos = tide_hit_test::position_of_source_snapped(&app.model, app.cursor).expect("pos");
    let rows = app.body_rows();
    assert!(
        pos.line >= app.scroll_line && pos.line < app.scroll_line + rows,
        "cursor line {} outside window [{}, {})",
        pos.line,
        app.scroll_line,
        app.scroll_line + rows
    );
}

#[test]
fn bug_b06_find_open_blocks_mouse_cursor_moves() {
    let mut app = make_app("alpha\n\nbeta\n\ngamma\n");
    app.handle_event(key(KC::Esc)).expect("normal mode");
    app.handle_event(ctrl_key('f')).expect("open find");
    assert!(app.is_find_open());
    let before = app.cursor;
    app.handle_event(mouse_down(5, 4)).expect("click");
    assert_eq!(
        app.cursor, before,
        "mouse click moved cursor while find open"
    );
    app.handle_event(mouse_drag(1, 1)).expect("drag");
    assert_eq!(
        app.cursor, before,
        "mouse drag moved cursor while find open"
    );
}

#[test]
fn bug_b06_open_file_clears_find_and_outline_state() {
    let dir = unique_temp_dir("b06-open");
    let other = dir.join("other.md");
    std::fs::write(&other, "other\n").expect("write other");

    let mut app = make_app("# Heading\n\nalpha\n");
    app.handle_event(ctrl_key('f')).expect("open find");
    assert!(app.is_find_open());
    assert!(app.open_file(other.clone()).expect("open"));
    assert!(
        !app.is_find_open(),
        "find state must not survive into new file"
    );

    let mut app = make_app("# Heading\n\nalpha\n");
    app.handle_event(ctrl_key('o')).expect("open outline");
    assert!(app.is_outline_open());
    assert!(app.open_file(other).expect("open"));
    assert!(
        !app.is_outline_open(),
        "outline must not survive into new file"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bug_b08_code_file_outline_does_not_list_comments() {
    let mut app = App::new(
        CropBuffer::from_text("# a shell comment\necho hi\n"),
        PulldownParser::new(),
        Some(PathBuf::from("/work/s.sh")),
        40,
        10,
    )
    .expect("app");
    app.handle_event(ctrl_key('o')).expect("ctrl+o");
    assert!(!app.is_outline_open(), "outline opened for a code file");
    assert!(app.status().contains("code"), "{}", app.status());
}

#[test]
fn bug_b08_code_file_enter_does_not_activate_link_text() {
    let source = "echo [x](y)\n";
    let mut app = App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        Some(PathBuf::from("/work/s.sh")),
        40,
        10,
    )
    .expect("app");
    // Bound file starts in Normal; walk onto the `[x](y)` text.
    for _ in 0..7 {
        app.handle_event(key(KC::Right)).expect("right");
    }
    app.handle_event(key(KC::Enter)).expect("enter");
    assert_eq!(app.buffer_text(), source);
    assert_eq!(app.path(), Some(&PathBuf::from("/work/s.sh")));
    assert_eq!(app.mode(), EditorMode::Normal);
    // Enter does not activate the link text; Insert entry is refused.
    app.handle_event(key(KC::Char('i'))).expect("i refused");
    assert_eq!(app.mode(), EditorMode::Normal);
    assert!(app.status().contains("Read-only"), "{}", app.status());
}

#[test]
fn bug_b09_new_txt_file_is_editable() {
    let mut app = App::new(
        CropBuffer::from_text(""),
        PulldownParser::new(),
        Some(PathBuf::from("/work/todo.txt")),
        40,
        10,
    )
    .expect("app");
    assert!(!app.is_read_only(), "empty new code file must be editable");
    app.handle_event(key(KC::Char('i'))).expect("insert mode");
    app.handle_event(key(KC::Char('x'))).expect("type");
    assert_eq!(app.buffer_text(), "x", "new non-markdown file is read-only");
}

#[test]
fn bug_b09_existing_nonempty_code_file_stays_read_only() {
    let mut app = App::new(
        CropBuffer::from_text("echo hi\n"),
        PulldownParser::new(),
        Some(PathBuf::from("/work/s.sh")),
        40,
        10,
    )
    .expect("app");
    assert!(app.is_read_only());
    app.handle_event(key(KC::Char('i'))).expect("i refused");
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(app.buffer_text(), "echo hi\n");
}

#[test]
fn bug_b12_ctrl_c_with_unsaved_changes_asks_first() {
    let mut app = make_app("");
    type_chars(&mut app, "x");
    assert!(app.is_modified());
    let first = app.handle_event(ctrl_key('c')).expect("first ctrl+c");
    assert_eq!(first, Action::Redraw, "first Ctrl+C must not quit");
    assert!(app.status().contains("Ctrl+C again"), "{}", app.status());
    let second = app.handle_event(ctrl_key('c')).expect("second ctrl+c");
    assert_eq!(second, Action::Quit, "second consecutive Ctrl+C quits");

    // Clean buffers quit immediately.
    let mut clean = make_named_app("hi\n");
    assert!(!clean.is_modified());
    assert_eq!(
        clean.handle_event(ctrl_key('c')).expect("ctrl+c"),
        Action::Quit
    );
}

#[test]
fn bug_b13_save_over_external_change_needs_confirm() {
    let dir = unique_temp_dir("b13");
    let file = dir.join("note.md");
    std::fs::write(&file, "one\n").expect("seed");
    let mut app = App::new(
        CropBuffer::from_text("one\n"),
        PulldownParser::new(),
        Some(file.clone()),
        40,
        10,
    )
    .expect("app");
    app.handle_event(key(KC::Char('i'))).expect("insert mode");
    app.handle_event(key(KC::Char('!'))).expect("type");
    // External actor rewrites the file (different length).
    std::fs::write(&file, "external longer\n").expect("external edit");

    app.handle_event(ctrl_key('s')).expect("first save");
    assert_eq!(
        std::fs::read_to_string(&file).expect("read"),
        "external longer\n",
        "first Ctrl+S must not overwrite the external change"
    );
    assert!(app.status().contains("Ctrl+S again"), "{}", app.status());
    assert!(app.is_modified());

    app.handle_event(ctrl_key('s')).expect("second save");
    assert_eq!(
        std::fs::read_to_string(&file).expect("read"),
        "!one\n",
        "second consecutive Ctrl+S overwrites"
    );
    assert!(!app.is_modified());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bug_b14_undo_to_saved_state_is_clean() {
    let dir = unique_temp_dir("b14");
    let file = dir.join("n.md");
    std::fs::write(&file, "").expect("seed");
    let mut app = App::new(
        CropBuffer::from_text(""),
        PulldownParser::new(),
        Some(file),
        40,
        10,
    )
    .expect("app");
    app.handle_event(key(KC::Char('i'))).expect("insert mode");
    app.handle_event(key(KC::Char('x'))).expect("type x");
    app.handle_event(ctrl_key('s')).expect("save");
    assert!(!app.is_modified());
    app.handle_event(key(KC::Char('y'))).expect("type y");
    assert!(app.is_modified());
    app.handle_event(ctrl_key('z')).expect("undo");
    assert_eq!(app.buffer_text(), "x");
    assert!(
        !app.is_modified(),
        "undo back to saved text still reports modified"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bug_b15_typing_word_is_one_undo_step() {
    let mut app = make_app("");
    type_chars(&mut app, "hello");
    app.handle_event(ctrl_key('z')).expect("undo");
    assert_eq!(
        app.buffer_text(),
        "",
        "one undo should remove the typed word"
    );
}

#[test]
fn bug_b15_backspaces_coalesce_and_break_from_typing() {
    let mut app = make_app("");
    type_chars(&mut app, "hello");
    app.handle_event(key(KC::Backspace)).expect("backspace");
    app.handle_event(key(KC::Backspace)).expect("backspace");
    assert_eq!(app.buffer_text(), "hel");
    app.handle_event(ctrl_key('z')).expect("undo backspaces");
    assert_eq!(app.buffer_text(), "hello", "backspace run is one undo step");
    app.handle_event(ctrl_key('z')).expect("undo typing");
    assert_eq!(app.buffer_text(), "", "typing run is its own undo step");
}

#[test]
fn bug_b16_paste_cr_normalised() {
    let mut app = make_app("");
    app.handle_event(TerminalEvent::Paste("a\r\nb\rc".to_owned()))
        .expect("paste");
    assert!(
        !app.buffer_text().contains('\r'),
        "CR kept verbatim: {:?}",
        app.buffer_text()
    );
    assert_eq!(app.buffer_text(), "a\nb\nc");
}

#[test]
fn bug_b18_link_target_percent_decoded_and_query_stripped() {
    let dir = unique_temp_dir("b18");
    let note = dir.join("my note.md");
    std::fs::write(&note, "# Hi\n\nbody\n").expect("write note");
    let a_content = "go [x](my%20note.md?plain=1#hi) end\n";
    let a = dir.join("a.md");
    std::fs::write(&a, a_content).expect("write a");
    let mut app = App::new(
        CropBuffer::from_text(a_content),
        PulldownParser::new(),
        Some(a),
        40,
        10,
    )
    .expect("app");
    // Bound file starts in Normal; walk onto the link text.
    for _ in 0..5 {
        app.handle_event(key(KC::Right)).expect("right onto link");
    }
    app.handle_event(key(KC::Enter))
        .expect("enter follows link");
    assert_eq!(app.path(), Some(&note), "{}", app.status());
    assert_eq!(app.buffer_text(), "# Hi\n\nbody\n");
    assert_eq!(app.cursor_byte(), 0, "fragment jumps to the heading");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bug_b19_own_save_echo_after_typing_does_not_warn() {
    let dir = unique_temp_dir("b19");
    let file = dir.join("note.md");
    std::fs::write(&file, "one\n").expect("seed");
    let mut app = App::new(
        CropBuffer::from_text("one\n"),
        PulldownParser::new(),
        Some(file.clone()),
        40,
        10,
    )
    .expect("app");
    app.handle_event(key(KC::Char('i'))).expect("insert mode");
    app.handle_event(key(KC::Char('!'))).expect("type");
    app.handle_event(ctrl_key('s')).expect("save");
    // User types again before the watcher drains our own save event.
    app.handle_event(key(KC::Char('?')))
        .expect("type after save");
    assert!(app.is_modified());
    app.handle_external_change().expect("own-save echo");
    assert!(
        !app.status().contains("changed on disk"),
        "spurious warning: {}",
        app.status()
    );
    assert_eq!(app.buffer_text(), "!?one\n");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- large-Markdown guard (editor.max_markdown_bytes) ----

#[test]
fn large_markdown_file_kind_downgrades_only_above_limit() {
    use tide_config_model::DEFAULT_MAX_MARKDOWN_BYTES;

    let md = PathBuf::from("/work/note.md");
    // At the limit: still Markdown. One byte over: plain Code.
    assert_eq!(
        FileKind::from_path_and_len(
            Some(&md),
            DEFAULT_MAX_MARKDOWN_BYTES,
            DEFAULT_MAX_MARKDOWN_BYTES
        ),
        FileKind::Markdown
    );
    assert!(!FileKind::exceeds_markdown_limit(
        Some(&md),
        DEFAULT_MAX_MARKDOWN_BYTES,
        DEFAULT_MAX_MARKDOWN_BYTES
    ));
    assert_eq!(
        FileKind::from_path_and_len(
            Some(&md),
            DEFAULT_MAX_MARKDOWN_BYTES + 1,
            DEFAULT_MAX_MARKDOWN_BYTES
        ),
        FileKind::Code
    );
    assert!(FileKind::exceeds_markdown_limit(
        Some(&md),
        DEFAULT_MAX_MARKDOWN_BYTES + 1,
        DEFAULT_MAX_MARKDOWN_BYTES
    ));
    // A code path is Code regardless and never "over the Markdown limit".
    let sh = PathBuf::from("/work/script.sh");
    assert_eq!(
        FileKind::from_path_and_len(Some(&sh), usize::MAX / 2, 4),
        FileKind::Code
    );
    assert!(!FileKind::exceeds_markdown_limit(
        Some(&sh),
        usize::MAX / 2,
        4
    ));
    // Limit 0 is defensively "no limit" at the app layer (validated
    // configs reject 0 in tide-config-model; see types.rs docs).
    assert_eq!(
        FileKind::from_path_and_len(Some(&md), 1_000_000, 0),
        FileKind::Markdown
    );
    assert!(!FileKind::exceeds_markdown_limit(Some(&md), 1_000_000, 0));
}

fn config_with_markdown_limit(limit: usize) -> tide_config_model::Config {
    tide_config_model::Config {
        editor: tide_config_model::EditorConfig {
            max_markdown_bytes: limit,
            ..tide_config_model::EditorConfig::default()
        },
        ..tide_config_model::Config::default()
    }
}

#[test]
fn large_markdown_opens_plain_read_only_via_with_config() {
    let source = "# Heading\n\nbody\n";
    // `App::new` classifies under the default 16 MiB limit;
    // `with_config` re-derives under the configured limit.
    let mut app = App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        Some(PathBuf::from("/work/big.md")),
        40,
        10,
    )
    .expect("app")
    .with_config(config_with_markdown_limit(4));
    assert!(!app.is_markdown(), "over-limit Markdown renders plain");
    assert!(app.over_markdown_limit());
    assert!(app.is_read_only(), "over-limit Markdown is read-only");
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(app.buffer_text(), source, "buffer text stays intact");
    assert!(
        app.status().contains("plain") && app.status().contains("4-byte"),
        "status hint names the limit: {}",
        app.status()
    );
    {
        let view = app.view();
        assert_eq!(view.model.lines[0].text(), "1 # Heading", "plain gutter");
        assert!(
            !view
                .model
                .lines
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| span.style.starts_with("heading")),
            "no Markdown heading styling in plain mode"
        );
    }
    // Editing is refused with a limit-specific hint; text untouched.
    app.handle_event(key(KC::Char('i'))).expect("i refused");
    assert_eq!(app.mode(), EditorMode::Normal);
    assert!(
        app.status().contains("Markdown exceeds 4-byte limit"),
        "{}",
        app.status()
    );
    type_chars(&mut app, "X");
    assert_eq!(app.buffer_text(), source);
    assert!(!app.is_modified());
}

#[test]
fn markdown_at_limit_stays_markdown_and_editable() {
    let source = "# Heading\n";
    assert_eq!(source.len(), 10);
    let mut app = App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        Some(PathBuf::from("/work/exact.md")),
        40,
        10,
    )
    .expect("app")
    .with_config(config_with_markdown_limit(10));
    assert!(app.is_markdown());
    assert!(!app.over_markdown_limit());
    assert!(!app.is_read_only());
    assert!(
        !app.status().contains("plain"),
        "no plain hint under the limit: {}",
        app.status()
    );
    let first = app.view().model.lines[0].text();
    assert!(first.starts_with(' '), "Markdown padding kept: {first:?}");
    assert_eq!(first.trim_start(), "Heading");
    app.handle_event(key(KC::Char('i'))).expect("insert mode");
    app.handle_event(key(KC::Char('x'))).expect("type");
    assert_eq!(app.buffer_text(), "x# Heading\n");
}

#[test]
fn raising_limit_via_with_config_restores_markdown() {
    let source = "# Heading\n";
    let mut app = App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        Some(PathBuf::from("/work/big.md")),
        40,
        10,
    )
    .expect("app")
    .with_config(config_with_markdown_limit(4))
    .with_config(config_with_markdown_limit(1024));
    assert!(app.is_markdown());
    assert!(!app.over_markdown_limit());
    assert!(!app.is_read_only());
    app.handle_event(key(KC::Char('i'))).expect("insert mode");
    app.handle_event(key(KC::Char('x'))).expect("type");
    assert_eq!(app.buffer_text(), "x# Heading\n");
}

#[test]
fn open_file_respects_limit_set_via_with_config() {
    let dir = unique_temp_dir("large-md-open");
    let big = dir.join("big.md");
    let big_source = "# Heading\n\nlonger text\n";
    std::fs::write(&big, big_source).expect("write big");
    let small = dir.join("small.md");
    let small_source = "# Hi\n";
    std::fs::write(&small, small_source).expect("write small");

    // Limit configured after construction must govern later opens.
    let mut app = make_app("").with_config(config_with_markdown_limit(10));
    assert!(app.open_file(big).expect("open big"));
    assert!(!app.is_markdown());
    assert!(app.over_markdown_limit());
    assert!(app.is_read_only());
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(app.buffer_text(), big_source, "buffer text stays intact");
    assert!(
        app.status().contains("plain") && app.status().contains("10-byte"),
        "status hint names the limit: {}",
        app.status()
    );

    // Opening an under-limit file afterwards restores Markdown editing.
    assert!(app.open_file(small).expect("open small"));
    assert!(app.is_markdown());
    assert!(!app.over_markdown_limit());
    assert!(!app.is_read_only());
    assert_eq!(app.buffer_text(), small_source);
    assert!(
        !app.status().contains("plain"),
        "no plain hint for the small file: {}",
        app.status()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn external_reload_crossing_markdown_limit_rederives_kind() {
    let dir = unique_temp_dir("large-md-reload");
    let file = dir.join("note.md");
    std::fs::write(&file, "# Hi\n").expect("seed small");
    let mut app = App::new(
        CropBuffer::from_text("# Hi\n"),
        PulldownParser::new(),
        Some(file.clone()),
        40,
        10,
    )
    .expect("app")
    .with_config(config_with_markdown_limit(10));
    assert!(app.is_markdown());

    // External rewrite grows past the limit: plain + read-only.
    let big_source = "# Heading\n\nlonger text\n";
    std::fs::write(&file, big_source).expect("external grow");
    app.handle_external_change().expect("reload big");
    assert!(!app.is_markdown());
    assert!(app.over_markdown_limit());
    assert!(app.is_read_only());
    assert_eq!(app.buffer_text(), big_source);
    assert!(
        app.status().contains("Reloaded")
            && app.status().contains("plain")
            && app.status().contains("10-byte"),
        "{}",
        app.status()
    );

    // External rewrite shrinks back under the limit: Markdown again.
    std::fs::write(&file, "# Hi\n").expect("external shrink");
    app.handle_external_change().expect("reload small");
    assert!(app.is_markdown());
    assert!(!app.over_markdown_limit());
    assert!(!app.is_read_only());
    assert_eq!(app.buffer_text(), "# Hi\n");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------
// Copy-on-select (plan §2 option A, `editor.copy_on_select`):
// mouse-release auto-copy. Appended as one delimited block so parallel
// appends to this file stay separable.
// ---------------------------------------------------------------------

fn config_with_copy_on_select(enabled: bool) -> tide_config_model::Config {
    tide_config_model::Config {
        editor: tide_config_model::EditorConfig {
            copy_on_select: enabled,
            ..tide_config_model::EditorConfig::default()
        },
        ..tide_config_model::Config::default()
    }
}

#[test]
fn copy_on_select_drag_release_copies_yank_and_provider() {
    let shared = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let mut app = make_app("hello").with_clipboard(SharedClipboard(shared.clone()));
    // Press at 'e' (cell 2), drag to 'o' (cell 5): selection "ell".
    app.handle_event(mouse_down(2, 0)).expect("press");
    app.handle_event(mouse_drag(5, 0)).expect("drag");
    assert_eq!(app.selected_text(), "ell");
    assert_eq!(app.yanked_text(), "", "drag alone copies nothing yet");
    assert!(
        shared.lock().expect("lock").is_empty(),
        "provider untouched before release"
    );
    app.handle_event(mouse_up(5, 0)).expect("release");
    assert_eq!(app.yanked_text(), "ell", "release yanks the selection");
    assert_eq!(
        *shared.lock().expect("lock"),
        "ell",
        "release mirrors to the clipboard provider"
    );
    assert_eq!(app.selected_text(), "ell", "release keeps the selection");
    assert_eq!(app.status(), "Copied 3 chars");
}

#[test]
fn copy_on_select_plain_click_keeps_prior_yank() {
    let shared = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let mut app = make_app("hello").with_clipboard(SharedClipboard(shared.clone()));
    // Seed a prior yank/provider value via an explicit copy.
    app.handle_event(ctrl_key('a')).expect("select all");
    app.handle_event(ctrl_key('c')).expect("seed copy");
    assert_eq!(app.yanked_text(), "hello");
    // Plain click (press + release at the same spot): no copy.
    app.handle_event(mouse_down(3, 0)).expect("press");
    app.handle_event(mouse_up(3, 0)).expect("release");
    assert_eq!(app.selection(), None, "plain click selects nothing");
    assert_eq!(app.yanked_text(), "hello", "prior yank untouched");
    assert_eq!(
        *shared.lock().expect("lock"),
        "hello",
        "provider untouched by a plain click"
    );
}

#[test]
fn copy_on_select_disabled_no_copy_on_release() {
    let shared = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let mut app = make_app("hello")
        .with_config(config_with_copy_on_select(false))
        .with_clipboard(SharedClipboard(shared.clone()));
    app.handle_event(mouse_down(2, 0)).expect("press");
    app.handle_event(mouse_drag(5, 0)).expect("drag");
    app.handle_event(mouse_up(5, 0)).expect("release");
    assert_eq!(app.selected_text(), "ell", "selection itself is kept");
    assert_eq!(app.yanked_text(), "", "copy_on_select=false copies nothing");
    assert!(
        shared.lock().expect("lock").is_empty(),
        "provider untouched when disabled"
    );
    assert!(
        !app.status().contains("Copied"),
        "no copy status when disabled: {}",
        app.status()
    );
    // An explicit Ctrl+C still copies.
    app.handle_event(ctrl_key('c')).expect("explicit copy");
    assert_eq!(app.yanked_text(), "ell");
}

#[test]
fn copy_on_select_keyboard_selection_never_auto_copies() {
    let shared = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let mut app = make_app("hello").with_clipboard(SharedClipboard(shared.clone()));
    // Shift+arrows selection: no auto-copy on the selecting events...
    select_range(&mut app, 2);
    assert_eq!(app.selected_text(), "he");
    assert_eq!(app.yanked_text(), "", "Shift+arrows must not auto-copy");
    // ...nor on Ctrl+A...
    app.handle_event(ctrl_key('a')).expect("select all");
    assert_eq!(app.selected_text(), "hello");
    assert_eq!(app.yanked_text(), "", "Ctrl+A must not auto-copy");
    // ...nor on a stray mouse release with no preceding document press.
    app.handle_event(mouse_up(5, 0)).expect("stray release");
    assert_eq!(
        app.yanked_text(),
        "",
        "release without a press copies nothing"
    );
    assert!(
        shared.lock().expect("lock").is_empty(),
        "provider never received a keyboard selection"
    );
}

#[test]
fn copy_on_select_shift_click_release_copies() {
    let shared = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let mut app = make_app("hello").with_clipboard(SharedClipboard(shared.clone()));
    app.handle_event(shift_key(KC::Right)).expect("extend h");
    assert_eq!(app.selected_text(), "h");
    // Shift+click on 'o' (cell 5) extends to "hell" and starts a
    // document press; its release finishes the selection and copies.
    let shift_click = TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
        kind: tide_terminal_api::MouseEventKind::Down(tide_terminal_api::MouseButton::Left),
        column: 5,
        row: 0,
        modifiers: tide_terminal_api::Modifiers::SHIFT,
    });
    app.handle_event(shift_click).expect("shift-click");
    assert_eq!(app.selected_text(), "hell");
    assert_eq!(app.yanked_text(), "", "press alone copies nothing");
    app.handle_event(mouse_up(5, 0)).expect("release");
    assert_eq!(app.yanked_text(), "hell", "Shift+click release copies");
    assert_eq!(*shared.lock().expect("lock"), "hell");
    assert_eq!(app.status(), "Copied 4 chars");
}

#[test]
fn copy_on_select_divider_drag_no_copy() {
    let shared = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let mut app = make_app("hello")
        .with_explorer(many_files_tree(3))
        .with_clipboard(SharedClipboard(shared.clone()));
    app.handle_event(ctrl_key('e')).expect("open explorer");
    // Seed yank/provider with the whole word, then shrink the
    // selection to a *different* range ("hel") so an erroneous
    // copy-on-release would be visible.
    app.handle_event(ctrl_key('a')).expect("select all");
    app.handle_event(ctrl_key('c')).expect("seed copy");
    assert_eq!(app.yanked_text(), "hello");
    app.handle_event(shift_key(KC::Left)).expect("shrink");
    app.handle_event(shift_key(KC::Left)).expect("shrink");
    // Ctrl+A anchored at 0 with cursor at end; the two Shift+Lefts move
    // the cursor back, leaving bytes 0..3 ("hel") selected.
    assert_eq!(app.selected_text(), "hel");
    // Divider press (column 12 at width 13), drag, release.
    assert_eq!(app.sidebar_width(), 13);
    app.handle_event(mouse_down(12, 1)).expect("divider press");
    app.handle_event(mouse_drag(19, 1)).expect("divider drag");
    app.handle_event(mouse_up(19, 1)).expect("divider release");
    assert_eq!(
        app.explorer_width_cells(),
        Some(20),
        "the divider drag really happened"
    );
    assert_eq!(app.selected_text(), "hel", "selection survives the drag");
    assert_eq!(app.yanked_text(), "hello", "divider drag must not copy");
    assert_eq!(
        *shared.lock().expect("lock"),
        "hello",
        "provider untouched by a divider drag"
    );
}

#[test]
fn copy_on_select_palette_click_no_copy() {
    let shared = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let files = vec![PathBuf::from("/x/a.md"), PathBuf::from("/x/b.md")];
    let mut app = make_app("hello")
        .with_files(files)
        .with_clipboard(SharedClipboard(shared.clone()));
    // Seed yank/provider, then leave a *different* keyboard selection
    // ("o") in place so an erroneous copy would be visible.
    app.handle_event(ctrl_key('a')).expect("select all");
    app.handle_event(ctrl_key('c')).expect("seed copy");
    assert_eq!(app.yanked_text(), "hello");
    app.handle_event(key(KC::End)).expect("collapse to end");
    app.handle_event(shift_key(KC::Left)).expect("select o");
    assert_eq!(app.selected_text(), "o");
    app.handle_event(ctrl_key('p')).expect("open palette");
    assert!(app.is_palette_open());
    // Click far outside the palette box, drag, and release: modal
    // mouse handling ignores all of it.
    app.handle_event(mouse_down(0, 0))
        .expect("palette outside press");
    app.handle_event(mouse_drag(5, 0)).expect("palette drag");
    app.handle_event(mouse_up(0, 0)).expect("palette release");
    assert!(app.is_palette_open(), "outside click leaves palette open");
    assert_eq!(
        app.selected_text(),
        "o",
        "selection untouched by modal mouse"
    );
    assert_eq!(app.yanked_text(), "hello", "palette clicks must not copy");
    assert_eq!(
        *shared.lock().expect("lock"),
        "hello",
        "provider untouched by palette clicks"
    );
}

#[test]
fn copy_on_select_status_counts_graphemes_not_bytes() {
    // Two decomposed "é" graphemes (e + combining acute: 3 bytes and
    // 2 chars each) followed by "x": graphemes 3 cells with 1 pad cell,
    // so the graphemes sit at cells 1 and 2 and 'x' at cell 3.
    let source = "e\u{301}e\u{301}x";
    let mut app = make_app(source);
    app.handle_event(mouse_down(1, 0)).expect("press");
    // Dragging onto 'x' (cell 3) puts the cursor at its start byte,
    // selecting both é graphemes.
    app.handle_event(mouse_drag(3, 0)).expect("drag");
    assert_eq!(app.selected_text(), "e\u{301}e\u{301}");
    app.handle_event(mouse_up(3, 0)).expect("release");
    assert_eq!(app.yanked_text(), "e\u{301}e\u{301}");
    assert_eq!(app.yanked_text().len(), 6, "bytes differ from graphemes");
    assert_eq!(
        app.yanked_text().chars().count(),
        4,
        "chars differ from graphemes too"
    );
    assert_eq!(
        app.status(),
        "Copied 2 chars",
        "status counts graphemes, not bytes or chars"
    );
}

#[test]
fn copy_on_select_failing_provider_status_internal_only() {
    let mut app = make_app("hello").with_clipboard(FailingClipboard);
    app.handle_event(mouse_down(2, 0)).expect("press");
    app.handle_event(mouse_drag(5, 0)).expect("drag");
    app.handle_event(mouse_up(5, 0)).expect("release");
    assert_eq!(app.yanked_text(), "ell", "yank still updated on failure");
    assert_eq!(app.status(), "Copied 3 chars (internal only)");
}

// ---------------------------------------------------------------------
// Phase 2a (performance plan): windowed `snap_to_grapheme_boundary`
// + line-index `cursor_line_col` must be result-identical to the
// former from-start scans, and pure cursor moves must never
// re-snapshot the whole buffer. Appended as one delimited block.
// ---------------------------------------------------------------------

/// Former `cursor_line_col` algorithm, verbatim except for the
/// char-boundary snap the old `&text[..cursor]` slice required
/// (it panicked on a mid-char cursor; the new code floors there).
fn oracle_cursor_line_col(text: &str, cursor: usize) -> (usize, usize) {
    let mut upto_len = cursor.min(text.len());
    while upto_len > 0 && !text.is_char_boundary(upto_len) {
        upto_len -= 1;
    }
    let upto = &text[..upto_len];
    let line = upto.matches('\n').count() + 1;
    let line_start = upto.rfind('\n').map_or(0, |i| i + 1);
    let col = tide_text::grapheme_count(&upto[line_start..]) + 1;
    (line, col)
}

#[test]
fn cursor_line_col_matches_former_from_start_scan() {
    let corpora: Vec<String> = vec![
        String::new(),
        "a".to_owned(),
        "\n".to_owned(),
        "a\n".to_owned(),
        "a\nb".to_owned(),
        "a\nb\n".to_owned(),
        "\n\n\n".to_owned(),
        "\r".to_owned(),
        "\r\n".to_owned(),
        "foo\nbär\r\nbaz".to_owned(),
        "a\rb\nc\r\nd".to_owned(),
        "x\r\n\r\ny".to_owned(),
        // Grapheme clusters at line starts, CRLF mid-cluster offsets
        // (between '\r' and '\n'), and a trailing newline.
        "e\u{301}lan\n👨\u{200d}👩\u{200d}👧y\r\nz\n".to_owned(),
        "\u{1F1E6}\u{1F1E7}flag\nnext".to_owned(),
    ];
    for text in &corpora {
        let mut app = make_app(text);
        for at in 0..=text.len() + 2 {
            app.cursor = at;
            assert_eq!(
                app.cursor_line_col(),
                oracle_cursor_line_col(text, at),
                "cursor_line_col mismatch at {at} in {text:?}"
            );
        }
    }
}

#[test]
fn snap_to_grapheme_boundary_matches_former_from_start_scan() {
    fn oracle(text: &str, offset: usize) -> usize {
        let offset = offset.min(text.len());
        if offset == text.len() || text.is_empty() {
            return offset;
        }
        tide_text::grapheme_to_byte(text, tide_text::grapheme_at_byte(text, ByteOffset(offset)))
            .get()
    }
    // The giant corpora exceed the windowed snap's 1024-byte bound,
    // exercising its documented fallback to this oracle's scan.
    let giant_combining = format!("xe{}y\nnext\n", "\u{301}".repeat(800));
    let giant_ri = "\u{1F1E6}".repeat(400);
    let corpora: Vec<String> = vec![
        String::new(),
        "a".to_owned(),
        "hello\nworld\r\n".to_owned(),
        "e\u{301}x€".to_owned(),
        "👨\u{200d}👩\u{200d}👧x".to_owned(),
        "\u{1F1E6}\u{1F1E7}\u{1F1E8}\u{1F1E9}\u{1F1EA}\nmid".to_owned(),
        giant_combining,
        giant_ri,
    ];
    for text in &corpora {
        for at in 0..=text.len() + 2 {
            assert_eq!(
                crate::view::snap_to_grapheme_boundary(text, at),
                oracle(text, at),
                "snap mismatch at {at} in {text:?}"
            );
        }
    }
}

#[test]
fn cursor_moves_do_not_increase_source_cache_misses() {
    // Phase 4 regression: a pure cursor move must reuse the
    // revision-keyed source snapshot, never clone the whole buffer.
    let mut app = make_app("one\ntwo\nthree\n");
    let (hits0, misses0) = app.source_cache_stats();
    assert_eq!((hits0, misses0), (0, 1), "initial snapshot in new()");

    for (step, code) in [
        KC::Right,
        KC::Down,
        KC::Down,
        KC::Left,
        KC::Up,
        KC::End,
        KC::Home,
    ]
    .into_iter()
    .enumerate()
    {
        app.handle_event(key(code)).expect("cursor move");
        let (_, misses) = app.source_cache_stats();
        assert_eq!(misses, misses0, "cursor move #{step} re-snapshotted");
    }
    let (hits, _) = app.source_cache_stats();
    assert!(
        hits > hits0,
        "moves served from the cached snapshot: {hits}"
    );

    // An edit is the only thing that may miss; moves after it hit again.
    app.handle_event(key(KC::Char('!'))).expect("type");
    let (_, misses_edit) = app.source_cache_stats();
    assert_eq!(misses_edit, misses0 + 1, "edit re-snapshots exactly once");

    app.handle_event(key(KC::Right))
        .expect("cursor move after edit");
    app.handle_event(key(KC::Down))
        .expect("cursor move after edit");
    let (_, misses_after) = app.source_cache_stats();
    assert_eq!(misses_after, misses_edit, "moves after edit must hit");
}
