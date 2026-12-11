//! Headless vertical-slice test (directive Phase 3):
//! open a Markdown fixture → buffer → parse → layout → render (TestBackend)
//! → edit → save → assert exact saved bytes. Source is never reconstructed
//! from rendered output.

use ratatui::{Terminal, backend::TestBackend};
use tide_bootstrap::{Action, build_app, builtin_theme, draw_frame};
use tide_terminal_api::{KeyCode, KeyEvent, Modifiers, TerminalEvent};

fn key(code: KeyCode) -> TerminalEvent {
    TerminalEvent::Key(KeyEvent::press(code, Modifiers::from_bits(0)))
}

fn ctrl(c: char) -> TerminalEvent {
    TerminalEvent::Key(KeyEvent::press(KeyCode::Char(c), Modifiers::CONTROL))
}

fn row_text(buffer: &ratatui::buffer::Buffer, y: u16, width: u16) -> String {
    (0..width)
        .map(|x| buffer[(x, y)].symbol().chars().next().unwrap_or(' '))
        .collect()
}

#[test]
fn open_render_edit_save_round_trip() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../tests/fixtures/markdown/sample.md"
    );
    let dir = std::env::temp_dir().join(format!("tide-slice-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("sample.md");
    let original = std::fs::read_to_string(fixture).expect("fixture");
    std::fs::write(&path, &original).expect("seed file");

    let mut app = build_app(Some(path.clone()), 40, 12).expect("build app");
    assert_eq!(app.buffer_text(), original);

    // Render headlessly. A bound file opens in Normal mode, so the heading
    // renders without its raw `#` marker (source revealed only in Insert).
    assert_eq!(app.mode(), tide_app::EditorMode::Normal);
    let theme = builtin_theme();
    let backend = TestBackend::new(40, 12);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| {
            let view = app.view();
            draw_frame(frame, &view, &theme);
        })
        .expect("draw");
    let buf = terminal.backend().buffer().clone();
    let row0 = row_text(&buf, 0, 40);
    assert!(
        row0.contains("Tide sample"),
        "heading drawn in Normal mode, row0={row0:?}"
    );

    // Edit: End of heading line, enter Insert, append an exclamation mark.
    app.handle_event(key(KeyCode::End)).expect("end");
    app.handle_event(key(KeyCode::Char('i')))
        .expect("insert mode");
    app.handle_event(key(KeyCode::Char('!'))).expect("type !");

    // Undo/redo sanity through the public key mapping.
    app.handle_event(ctrl('z')).expect("undo");
    assert!(!app.buffer_text().contains('!'));
    app.handle_event(ctrl('y')).expect("redo");
    assert!(app.buffer_text().contains("sample!"));

    // Save and assert exact bytes: original source plus the one insertion,
    // byte for byte — nothing lossy-reconstructed.
    assert_eq!(app.handle_event(ctrl('s')).expect("save"), Action::Redraw);
    let saved = std::fs::read_to_string(&path).expect("saved file");
    let expected = original.replacen("# Tide sample", "# Tide sample!", 1);
    assert_eq!(saved, expected);
    assert!(!app.is_modified());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn directory_argument_opens_empty_unbound_buffer_rooted_there() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "tide-bootstrap-test-directory-arg-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("note.md"), "# Note\n").expect("seed note");

    // A directory argument must not be read as a file (regression:
    // it used to fail startup with an "Is a directory" I/O error).
    // It roots the explorer at that directory and opens an empty,
    // unbound buffer.
    let app = build_app(Some(dir.clone()), 80, 24).expect("build app for directory argument");
    assert!(
        app.path().is_none(),
        "directory argument must leave the buffer unbound: {:?}",
        app.path()
    );
    assert_eq!(
        app.buffer_text(),
        "",
        "directory argument opens an empty buffer"
    );

    let view = app.view();
    let sidebar = &view.overlay.sidebar;
    assert!(
        sidebar.iter().any(|line| line.text().contains("note.md")),
        "sidebar must contain the seeded file: {sidebar:?}"
    );
    assert_eq!(
        app.explorer_tree().map(|tree| tree.root()),
        Some(dir.as_path()),
        "explorer root must be the directory argument"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
