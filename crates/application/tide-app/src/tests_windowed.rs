//! Windowed-layout app integration tests (slices 2–3,
//! `docs/architecture/windowed-layout.md` §3/§6). Every fixture here
//! exceeds the activation threshold (estimated total over 512 lines
//! and over 8 × body rows at 40×10), so the app runs on the windowed path:
//! the model is a materialized slice and all scroll bounds come from
//! the height index's virtual total. Small-document behaviour is
//! pinned by `tests.rs` on the untouched full path.
//!
//! Fixture shape: paragraphs `Para NNNN abcdefghij.` separated by
//! blank lines — one visual line per paragraph plus one separator
//! line, so paragraph *i* sits at absolute line `2*i` and the
//! virtual total for N paragraphs is `2*N - 1`. The terminal is
//! 40×10 (9 body rows), so 600 paragraphs give 1199 virtual lines.

use std::path::PathBuf;

use tide_buffer_api::ByteOffset;
use tide_buffer_crop::CropBuffer;
use tide_markdown_pulldown::PulldownParser;
use tide_session::{DocumentViewState, Session};
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, TerminalEvent};

use crate::App;

fn key(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(code, tide_terminal_api::Modifiers::from_bits(0)))
}

fn ctrl_key(c: char) -> TerminalEvent {
    TerminalEvent::Key(KE::press(
        KC::Char(c),
        tide_terminal_api::Modifiers::from_bits(0).union(tide_terminal_api::Modifiers::CONTROL),
    ))
}

fn ctrl_special(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(
        code,
        tide_terminal_api::Modifiers::from_bits(0).union(tide_terminal_api::Modifiers::CONTROL),
    ))
}

fn shift_key(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(
        code,
        tide_terminal_api::Modifiers::from_bits(0).union(tide_terminal_api::Modifiers::SHIFT),
    ))
}

fn wheel_down() -> TerminalEvent {
    TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
        kind: tide_terminal_api::MouseEventKind::ScrollDown,
        column: 5,
        row: 2,
        modifiers: tide_terminal_api::Modifiers::from_bits(0),
    })
}

/// `paras` short paragraphs, paragraph *i* at absolute line `2*i`.
fn big_doc(paras: usize) -> String {
    (0..paras)
        .map(|i| format!("Para {i:04} abcdefghij."))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn big_app(source: &str) -> App<CropBuffer, PulldownParser> {
    App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        Some(PathBuf::from("/work/big.md")),
        40,
        10,
    )
    .expect("app")
}

fn send(app: &mut App<CropBuffer, PulldownParser>, event: TerminalEvent) {
    app.handle_event(event).expect("event");
}

fn cursor_line(app: &App<CropBuffer, PulldownParser>) -> usize {
    app.view()
        .cursor
        .expect("cursor must be drawn (visible and materialized)")
        .0
}

/// The slice-2 invariants after a cursor move/edit/resize: the
/// cursor is drawn, lies inside the visible window, and every
/// visible line is materialized (I1/I2); the stored scroll is
/// within `[0, virtual - rows]`.
fn assert_cursor_visible(app: &App<CropBuffer, PulldownParser>) {
    let line = cursor_line(app);
    let rows = app.body_rows();
    let scroll = app.view().scroll_line;
    assert!(
        (scroll..scroll + rows).contains(&line),
        "cursor line {line} outside visible [{scroll}, {})",
        scroll + rows
    );
    assert!(
        scroll <= app.max_scroll(),
        "scroll {scroll} past virtual max {}",
        app.max_scroll()
    );
    let offset = app.model.line_offset;
    assert!(
        scroll >= offset
            && (scroll + rows).min(app.virtual_line_count()) <= offset + app.model.lines.len(),
        "visible window [{scroll}, {}) not fully materialized \
         (slice starts {offset}, len {})",
        scroll + rows,
        app.model.lines.len()
    );
    assert!(
        app.cursor_unit_materialized(),
        "cursor unit must be materialized after a move/edit/resize"
    );
}

#[test]
fn windowed_activation_bounds_the_slice() {
    let source = big_doc(600);
    let app = big_app(&source);
    assert!(
        app.height_index.is_some(),
        "1199 estimated lines must activate windowed mode"
    );
    assert_eq!(app.model.line_offset, 0);
    assert_eq!(app.model.virtual_line_count(), 1199);
    assert_eq!(app.virtual_line_count(), 1199);
    assert!(
        app.model.lines.len() < 300,
        "only a hull is materialized, got {} lines",
        app.model.lines.len()
    );
    assert!(
        app.model.lines.len() > app.body_rows(),
        "hull covers the visible window plus margin"
    );
    assert_cursor_visible(&app);

    // Below the threshold the full path is untouched: no index, no
    // slice offset, virtual == slice length.
    let small = App::new(
        CropBuffer::from_text("one\n\ntwo"),
        PulldownParser::new(),
        Some(PathBuf::from("/work/small.md")),
        40,
        10,
    )
    .expect("small app");
    assert!(small.height_index.is_none());
    assert_eq!(small.model.line_offset, 0);
    assert_eq!(small.model.virtual_line_count(), small.model.lines.len());
}

#[test]
fn windowed_ctrl_home_end_jumps_land_exactly() {
    let source = big_doc(600);
    let mut app = big_app(&source);

    send(&mut app, ctrl_special(KC::End));
    assert_eq!(app.cursor_byte(), source.len(), "G lands at EOF");
    assert_eq!(cursor_line(&app), 1198, "last paragraph line");
    assert_cursor_visible(&app);
    assert!(app.model.line_offset > 0, "slice moved to the end");
    assert!(app.model.lines.len() < 300);

    send(&mut app, ctrl_special(KC::Home));
    assert_eq!(app.cursor_byte(), 0);
    assert_eq!(cursor_line(&app), 0);
    assert_cursor_visible(&app);
    assert_eq!(app.model.line_offset, 0);

    // Round-trip again: byte-exactness must survive re-materializing
    // the far end a second time.
    send(&mut app, ctrl_special(KC::End));
    assert_eq!(app.cursor_byte(), source.len());
    assert_eq!(cursor_line(&app), 1198);
    assert_cursor_visible(&app);
}

#[test]
fn windowed_home_end_on_last_line() {
    let source = big_doc(600);
    let mut app = big_app(&source);
    send(&mut app, ctrl_special(KC::End));

    send(&mut app, key(KC::Home));
    let last_para = source.rfind("Para 0599").expect("last para");
    assert_eq!(app.cursor_byte(), last_para, "Home = first source cell");
    assert_eq!(cursor_line(&app), 1198);
    assert_cursor_visible(&app);

    send(&mut app, key(KC::End));
    assert_eq!(app.cursor_byte(), source.len(), "End = line end (EOF)");
    assert_cursor_visible(&app);
}

#[test]
fn windowed_page_materialize_destination() {
    let source = big_doc(600);
    let mut app = big_app(&source);

    // Establish a goal column (padding 1 + 3 cells of "Par").
    for _ in 0..3 {
        send(&mut app, key(KC::Right));
    }
    let column = app.view().cursor.expect("cursor").1;
    assert_eq!(column, 4);

    // PageDown = 9 sourced-line steps: para 0 -> para 9 (line 18),
    // column preserved. The destination unit starts beyond the
    // initial hull, so this only works if it is materialized first.
    send(&mut app, key(KC::PageDown));
    assert_eq!(cursor_line(&app), 18);
    assert_eq!(app.view().cursor.expect("cursor").1, column);
    assert_cursor_visible(&app);

    // Further pages keep crossing hull edges.
    for expected_para in [18usize, 27, 36, 45] {
        send(&mut app, key(KC::PageDown));
        assert_eq!(cursor_line(&app), 2 * expected_para);
        assert_eq!(app.view().cursor.expect("cursor").1, column);
        assert_cursor_visible(&app);
    }
    assert!(
        app.model.lines.len() < 300,
        "slice stays hull-sized across pages: {}",
        app.model.lines.len()
    );

    send(&mut app, key(KC::PageUp));
    assert_eq!(cursor_line(&app), 72, "para 36");
    assert_cursor_visible(&app);
}

#[test]
fn windowed_down_steps_over_hull_edge() {
    let source = big_doc(600);
    let mut app = big_app(&source);
    for step in 1..=40 {
        send(&mut app, key(KC::Down));
        assert_eq!(cursor_line(&app), 2 * step, "step {step}");
        assert_cursor_visible(&app);
    }
    // And back up over the edge the same way.
    for step in (0..40).rev() {
        send(&mut app, key(KC::Up));
        assert_eq!(cursor_line(&app), 2 * step);
        assert_cursor_visible(&app);
    }
}

#[test]
fn windowed_resize_clamps_scroll_both_ways() {
    let source = big_doc(600);
    let mut app = big_app(&source);
    send(&mut app, ctrl_special(KC::End));
    assert_cursor_visible(&app);
    let total = app.virtual_line_count();

    // Taller: scroll must clamp to the last full (virtual) window.
    send(
        &mut app,
        TerminalEvent::Resize {
            width: 40,
            height: 30,
        },
    );
    assert_cursor_visible(&app);
    // 25 body rows, minus the 2-row bottom pad past the last line.
    assert_eq!(app.view().scroll_line, total - 23);
    assert_eq!(cursor_line(&app), 1198);

    // Shorter: cursor stays visible, scroll re-clamps.
    send(
        &mut app,
        TerminalEvent::Resize {
            width: 40,
            height: 5,
        },
    );
    assert_cursor_visible(&app);
    assert_eq!(app.view().scroll_line, total - 4);

    // Narrower width re-wraps (index rebuild): still visible.
    send(
        &mut app,
        TerminalEvent::Resize {
            width: 20,
            height: 10,
        },
    );
    assert_cursor_visible(&app);
    assert!(
        app.virtual_line_count() > total,
        "narrower width wraps paragraphs onto more lines"
    );
}

#[test]
fn windowed_selection_renders_across_the_slice() {
    let source = big_doc(600);
    let mut app = big_app(&source);

    // Shift+Down extends over the first paragraphs; the selected
    // source text is buffer-based and unaffected by windowing.
    for _ in 0..3 {
        send(&mut app, shift_key(KC::Down));
    }
    assert_eq!(cursor_line(&app), 6, "para 3");
    let selected = app.selected_text();
    assert!(selected.contains("Para 0000"), "{selected:?}");
    assert!(selected.contains("Para 0002"), "{selected:?}");
    assert!(
        !selected.contains("Para 0003"),
        "cursor rests at para 3's first byte: {selected:?}"
    );

    // Ctrl+A selects everything; the visible (end-of-document)
    // lines must carry selection styling even though the selection
    // anchor is far above the slice.
    send(&mut app, ctrl_key('a'));
    assert_eq!(app.selected_text().len(), source.len());
    assert_cursor_visible(&app);
    let offset = app.model.line_offset;
    let scroll = app.view().scroll_line;
    let rows = app.body_rows();
    let visible_has_selection = (scroll..scroll + rows).any(|line| {
        app.model.lines[line - offset]
            .spans
            .iter()
            .any(|span| span.style == "selection")
    });
    assert!(
        visible_has_selection,
        "visible lines at EOF must render the selection"
    );
}

#[test]
fn windowed_find_accept_and_repeat_land() {
    // "needle" at paragraphs 10 and 500 only.
    let source = (0..600)
        .map(|i| {
            if i == 10 || i == 500 {
                format!("Para {i:04} needle here.")
            } else {
                format!("Para {i:04} abcdefghij.")
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let first = source.find("needle").expect("first needle");
    let second = source[first + 1..]
        .find("needle")
        .map(|at| at + first + 1)
        .expect("second needle");

    let mut app = big_app(&source);
    send(&mut app, ctrl_key('f'));
    for c in "needle".chars() {
        send(&mut app, key(KC::Char(c)));
    }
    // While the bar is open the cursor never moves (unchanged
    // behaviour, §3.4) — and the windowed refresh behind it must
    // not have mandated the match unit.
    assert_eq!(app.cursor_byte(), 0);
    send(&mut app, key(KC::Enter));
    assert_eq!(app.cursor_byte(), first, "accept lands on first match");
    assert_eq!(cursor_line(&app), 20, "para 10");
    assert_cursor_visible(&app);

    send(&mut app, key(KC::Char('n')));
    assert_eq!(app.cursor_byte(), second, "n lands on the far match");
    assert_eq!(cursor_line(&app), 1000, "para 500");
    assert_cursor_visible(&app);

    send(&mut app, key(KC::Char('N')));
    assert_eq!(app.cursor_byte(), first);
    assert_eq!(cursor_line(&app), 20);
    assert_cursor_visible(&app);
}

#[test]
fn windowed_edit_at_top_then_jump_to_end() {
    let source = big_doc(600);
    let mut app = big_app(&source);
    let before = app.virtual_line_count();
    assert_eq!(before, 1199);

    // Jump to the end (window at the bottom), back to the top, and
    // insert a whole new paragraph at the end of paragraph 0. The
    // revision change rebuilds the height index; the following G
    // must still land exactly at the new EOF.
    send(&mut app, ctrl_special(KC::End));
    assert_cursor_visible(&app);
    send(&mut app, ctrl_special(KC::Home));
    send(&mut app, key(KC::End));
    send(&mut app, key(KC::Char('A'))); // Insert at line end
    send(&mut app, key(KC::Enter));
    send(&mut app, key(KC::Enter));
    for c in "Inserted brand new paragraph.".chars() {
        send(&mut app, key(KC::Char(c)));
    }
    send(&mut app, key(KC::Esc));
    assert_cursor_visible(&app);
    assert_eq!(
        app.virtual_line_count(),
        before + 2,
        "one new block = separator + content line"
    );
    assert!(
        app.height_index.is_some(),
        "still windowed after the edit rebuild"
    );

    send(&mut app, ctrl_special(KC::End));
    assert_eq!(cursor_line(&app), before + 1, "new last line");
    assert_cursor_visible(&app);
    let text = app.buffer_text();
    assert_eq!(app.cursor_byte(), text.len());
    assert!(text.contains("Inserted brand new paragraph."));
}

#[test]
fn windowed_details_toggle_above_window() {
    let source = format!(
        "<details>\n<summary>FoldTitle</summary>\n\nHidden body words here.\n\n</details>\n\n{}",
        big_doc(600)
    );
    let mut app = big_app(&source);
    let expanded = app.virtual_line_count();
    assert!(
        app.height_index.is_some(),
        "fixture must exceed the activation threshold"
    );
    assert_cursor_visible(&app);

    // Cursor is on the <details> Open line: Enter folds it. The
    // body block (content + its separator) leaves the virtual total.
    send(&mut app, key(KC::Enter));
    assert_eq!(app.status(), "Details collapsed");
    assert_eq!(app.virtual_line_count(), expanded - 2);
    assert_cursor_visible(&app);

    // Jump to the end and back; the summary must rematerialize.
    send(&mut app, ctrl_special(KC::End));
    assert_cursor_visible(&app);
    send(&mut app, ctrl_special(KC::Home));
    assert_eq!(cursor_line(&app), 0);
    assert_cursor_visible(&app);
    assert!(
        app.model
            .lines
            .iter()
            .any(|line| line.text().contains("FoldTitle")),
        "summary rematerialized at the top: {:?}",
        app.model
    );

    send(&mut app, key(KC::Enter));
    assert_eq!(app.status(), "Details expanded");
    assert_eq!(app.virtual_line_count(), expanded);
    assert_cursor_visible(&app);
}

#[test]
fn windowed_wheel_materializes_and_move_recovers_cursor() {
    let source = big_doc(600);
    let mut app = big_app(&source);

    // Ten notches = 30 lines: the visible window is materialized
    // around the new scroll position, slice stays bounded.
    for _ in 0..10 {
        send(&mut app, wheel_down());
    }
    assert_eq!(app.view().scroll_line, 30);
    let offset = app.model.line_offset;
    assert!(
        offset <= 30 && 30 + app.body_rows() <= offset + app.model.lines.len(),
        "visible window materialized after wheel (offset {offset})"
    );
    assert!(app.model.lines.len() < 300);

    // Wheel far away from the cursor (past the hull cap of
    // 6*9+200 = 254 lines): the cap prioritizes the visible window
    // and the caret hides (no wrong-position draw).
    for _ in 0..100 {
        send(&mut app, wheel_down());
    }
    assert_eq!(app.view().scroll_line, 330);
    assert_eq!(
        app.view().cursor,
        None,
        "cursor scrolled far off-window is hidden, not misplaced"
    );
    let offset = app.model.line_offset;
    assert!(
        offset <= 330 && 330 + app.body_rows() <= offset + app.model.lines.len(),
        "visible window still materialized (offset {offset})"
    );

    // The next vertical move materializes the cursor unit first and
    // lands exactly one sourced line down.
    send(&mut app, key(KC::Down));
    assert_eq!(cursor_line(&app), 2, "para 1");
    assert_cursor_visible(&app);
}

#[test]
fn windowed_session_restore_clamps_to_virtual() {
    let source = big_doc(600);
    let dir = std::env::temp_dir().join(format!("tide-windowed-session-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("doc.md");
    std::fs::write(&path, &source).expect("seed doc");

    let mut session = Session::new();
    session.open(path.clone());
    let mut view = DocumentViewState::new(path.clone());
    view.cursor_byte = ByteOffset(source.len());
    view.scroll_line = 999_999;
    assert!(session.set_view_state(view));

    let app = App::new(
        CropBuffer::from_text(&source),
        PulldownParser::new(),
        Some(path),
        40,
        10,
    )
    .expect("app")
    .with_restored_session(session);

    assert!(app.height_index.is_some());
    assert_eq!(app.cursor_byte(), source.len());
    // Wild scroll clamps against the virtual total (1199), not the
    // materialized slice length.
    assert_eq!(app.view().scroll_line, 1199 - 9);
    assert_eq!(cursor_line(&app), 1198);
    assert_cursor_visible(&app);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn windowed_scroll_keeps_the_bottom_padding() {
    let source = big_doc(700);
    let mut app = App::new(
        CropBuffer::from_text(&source),
        PulldownParser::new(),
        Some(PathBuf::from("/work/big.md")),
        140,
        40,
    )
    .expect("app");
    // Wheeling to the end (the cursor stays at the top) must reach the
    // padded bottom, not stop at the unpadded `total - rows`.
    for _ in 0..4000 {
        send(&mut app, wheel_down());
    }
    let total = app.virtual_line_count();
    let rows = app.body_rows();
    let want = app.max_scroll();
    assert!(want > total - rows, "padding is part of the range");
    assert_eq!(app.view().scroll_line, want, "total={total}");
}
