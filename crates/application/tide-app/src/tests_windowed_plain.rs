//! Windowed plain-text (code file) app integration tests (slice 4,
//! `docs/architecture/windowed-layout.md` §3.9/§6).
//!
//! Every big fixture here exceeds the activation threshold (virtual
//! total over 512 lines and over 8 × body rows at 40×10), so the app
//! runs on the windowed plain path: the model is a materialized
//! slice of source-row units and scroll bounds come from the plain
//! height index's total. Below-threshold plain behaviour is pinned
//! by `tests.rs` on the untouched full path (and one case here).
//!
//! Fixture shape: rows `fn fNNNN() {}` joined by `\n` with *no*
//! trailing newline — one visual line per row at width 40 (gutter
//! is 4 cells for 600 rows, right padding 1, so the content width
//! is 35 against 13-char rows), so row *i* sits at absolute line
//! *i* and the virtual total equals the row count. The no-trailing-
//! newline shape mirrors `tests_windowed.rs`: a cursor at EOF after
//! a trailing newline snaps to no grapheme on either path
//! (pre-existing hit-test semantics, unchanged by windowing).

use std::path::PathBuf;

use tide_buffer_crop::CropBuffer;
use tide_markdown_pulldown::PulldownParser;
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, TerminalEvent};

use crate::{App, EditorMode};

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

fn mouse_down(column: u16, row: u16) -> TerminalEvent {
    TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
        kind: tide_terminal_api::MouseEventKind::Down(tide_terminal_api::MouseButton::Left),
        column,
        row,
        modifiers: tide_terminal_api::Modifiers::from_bits(0),
    })
}

/// `rows` short code rows, row *i* at absolute line *i* (no trailing
/// newline). Each row is 13 bytes plus its `\n` separator.
fn big_code(rows: usize) -> String {
    (0..rows)
        .map(|i| format!("fn f{i:04}() {{}}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn big_app(source: &str) -> App<CropBuffer, PulldownParser> {
    App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        Some(PathBuf::from("/work/big.rs")),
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

/// The windowed invariants after a cursor move/resize (same shape as
/// `tests_windowed.rs`): cursor drawn inside the visible window,
/// every visible line materialized, scroll within virtual bounds.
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
        "cursor unit must be materialized after a move/resize"
    );
}

/// Byte offset of row `row` in a `big_code` fixture (13 bytes + `\n`).
fn row_start(row: usize) -> usize {
    row * 14
}

#[test]
fn windowed_plain_activation_bounds_the_slice() {
    let source = big_code(600);
    let app = big_app(&source);
    let index = app.height_index.as_ref().expect("plain index active");
    assert!(index.key().plain_text, "index is a plain row index");
    assert_eq!(index.unit_count(), 600, "one unit per source row");
    assert_eq!(app.model.line_offset, 0);
    assert_eq!(app.model.virtual_line_count(), 600);
    assert_eq!(app.virtual_line_count(), 600);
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
    // Absolute line numbers come from the whole-source row count:
    // the first materialized line is row 1 with a 3-digit gutter.
    assert_eq!(app.model.lines[0].text(), "  1 fn f0000() {}");

    // Below the threshold the full plain path is untouched.
    let small_source = big_code(10);
    let small = App::new(
        CropBuffer::from_text(&small_source),
        PulldownParser::new(),
        Some(PathBuf::from("/work/small.rs")),
        40,
        10,
    )
    .expect("small app");
    assert!(small.height_index.is_none());
    assert_eq!(small.model.line_offset, 0);
    assert_eq!(small.model.virtual_line_count(), small.model.lines.len());
    assert_eq!(small.model.lines.len(), 10);
    assert_eq!(small.model.lines[0].text(), " 1 fn f0000() {}");
}

#[test]
fn windowed_plain_ctrl_home_end_jumps_land_exactly() {
    let source = big_code(600);
    let mut app = big_app(&source);

    send(&mut app, ctrl_special(KC::End));
    assert_eq!(app.cursor_byte(), source.len(), "G lands at EOF");
    assert_eq!(cursor_line(&app), 599, "last row line");
    assert_cursor_visible(&app);
    assert!(app.model.line_offset > 0, "slice moved to the end");
    assert!(app.model.lines.len() < 300);

    send(&mut app, ctrl_special(KC::Home));
    assert_eq!(app.cursor_byte(), 0);
    assert_eq!(cursor_line(&app), 0);
    assert_cursor_visible(&app);
    assert_eq!(app.model.line_offset, 0);

    send(&mut app, ctrl_special(KC::End));
    assert_eq!(app.cursor_byte(), source.len());
    assert_eq!(cursor_line(&app), 599);
    assert_cursor_visible(&app);
}

#[test]
fn windowed_plain_home_end_on_last_line() {
    let source = big_code(600);
    let mut app = big_app(&source);
    send(&mut app, ctrl_special(KC::End));

    send(&mut app, key(KC::Home));
    assert_eq!(
        app.cursor_byte(),
        row_start(599),
        "Home = first source cell past the gutter"
    );
    assert_eq!(cursor_line(&app), 599);
    assert_cursor_visible(&app);

    send(&mut app, key(KC::End));
    assert_eq!(app.cursor_byte(), source.len(), "End = row end (EOF)");
    assert_cursor_visible(&app);
}

#[test]
fn windowed_plain_page_materialize_destination() {
    let source = big_code(600);
    let mut app = big_app(&source);

    // Goal column: gutter (4 cells) + 3 cells of "fn ".
    for _ in 0..3 {
        send(&mut app, key(KC::Right));
    }
    let column = app.view().cursor.expect("cursor").1;
    assert_eq!(column, 7, "gutter 4 + 3 content cells");

    // PageDown = 9 visual-line steps (9 body rows): row 0 -> row 9.
    send(&mut app, key(KC::PageDown));
    assert_eq!(cursor_line(&app), 9);
    assert_eq!(app.view().cursor.expect("cursor").1, column);
    assert_cursor_visible(&app);

    for expected_row in [18usize, 27, 36, 45] {
        send(&mut app, key(KC::PageDown));
        assert_eq!(cursor_line(&app), expected_row);
        assert_eq!(app.view().cursor.expect("cursor").1, column);
        assert_cursor_visible(&app);
    }
    assert!(
        app.model.lines.len() < 300,
        "slice stays hull-sized across pages: {}",
        app.model.lines.len()
    );

    send(&mut app, key(KC::PageUp));
    assert_eq!(cursor_line(&app), 36);
    assert_cursor_visible(&app);
}

#[test]
fn windowed_plain_down_steps_over_hull_edge() {
    let source = big_code(600);
    let mut app = big_app(&source);
    for step in 1..=40 {
        send(&mut app, key(KC::Down));
        assert_eq!(cursor_line(&app), step, "step {step}");
        assert_eq!(app.cursor_byte(), row_start(step), "step {step}");
        assert_cursor_visible(&app);
    }
    for step in (0..40).rev() {
        send(&mut app, key(KC::Up));
        assert_eq!(cursor_line(&app), step);
        assert_cursor_visible(&app);
    }
}

#[test]
fn windowed_plain_wrapped_rows_move_by_visual_line() {
    // Each 46-byte row hard-wraps to 2 visual lines at width 40
    // (content width 35): row *i* occupies lines `2*i` and `2*i+1`.
    let source = (0..600)
        .map(|i| format!("{i:04}{}", "x".repeat(42)))
        .collect::<Vec<_>>()
        .join("\n");
    let mut app = big_app(&source);
    assert_eq!(app.virtual_line_count(), 1200);
    assert_cursor_visible(&app);

    // Down walks visual lines, including continuations of the same
    // source row. A cursor byte exactly at a wrap boundary snaps
    // to the end of the previous visual line (the hit-test's
    // end-of-line rule, identical on the full plain path), so the
    // progression is asserted on bytes: 0 -> 35 (row 0 continuation
    // start; view (0, 39)) -> 46 (row 0 end; view line 1) -> 58
    // (row 1, column 15) -> 93 (row 1 end; view line 3).
    send(&mut app, key(KC::Down));
    assert_eq!(app.cursor_byte(), 35, "first grapheme of the continuation");
    assert_eq!(
        app.view().cursor,
        Some((0, 39)),
        "wrap boundary = prev line end"
    );
    assert_cursor_visible(&app);

    send(&mut app, key(KC::Down));
    assert_eq!(app.cursor_byte(), 46, "end of row 0");
    assert_eq!(cursor_line(&app), 1, "continuation line");
    assert_cursor_visible(&app);

    send(&mut app, key(KC::Down));
    assert_eq!(app.cursor_byte(), 47 + 11, "row 1 at goal column 15");
    assert_eq!(cursor_line(&app), 2, "row 1 first line");
    assert_cursor_visible(&app);

    send(&mut app, key(KC::Down));
    assert_eq!(app.cursor_byte(), 47 + 46, "end of row 1");
    assert_eq!(cursor_line(&app), 3, "row 1 continuation line");
    assert_cursor_visible(&app);

    // Further Downs keep advancing monotonically, one visual line
    // at a time, without ever leaving the materialized hull.
    let mut previous_byte = app.cursor_byte();
    for _ in 0..10 {
        send(&mut app, key(KC::Down));
        assert!(app.cursor_byte() > previous_byte, "Down must advance");
        previous_byte = app.cursor_byte();
        assert_cursor_visible(&app);
    }

    send(&mut app, ctrl_special(KC::End));
    assert_eq!(cursor_line(&app), 1199, "last continuation line");
    assert_cursor_visible(&app);
}

#[test]
fn windowed_plain_resize_clamps_scroll_both_ways() {
    let source = big_code(600);
    let mut app = big_app(&source);
    send(&mut app, ctrl_special(KC::End));
    assert_cursor_visible(&app);
    let total = app.virtual_line_count();
    assert_eq!(total, 600);

    // Taller: scroll clamps to the last full (virtual) window.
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
    assert_eq!(cursor_line(&app), 599);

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

    // Narrower width re-wraps every row (content width 5): each
    // 13-byte row takes 3 visual lines, virtual total triples.
    send(
        &mut app,
        TerminalEvent::Resize {
            width: 10,
            height: 10,
        },
    );
    assert_cursor_visible(&app);
    assert_eq!(app.virtual_line_count(), 1800);
    assert_eq!(cursor_line(&app), 1799, "EOF on the last wrapped line");
}

#[test]
fn windowed_plain_selection_renders_across_the_slice() {
    let source = big_code(600);
    let mut app = big_app(&source);

    for _ in 0..3 {
        send(&mut app, shift_key(KC::Down));
    }
    assert_eq!(cursor_line(&app), 3, "row 3");
    let selected = app.selected_text();
    assert!(selected.contains("fn f0000"), "{selected:?}");
    assert!(selected.contains("fn f0002"), "{selected:?}");
    assert!(
        !selected.contains("fn f0003"),
        "cursor rests at row 3's first byte: {selected:?}"
    );

    // Ctrl+A selects everything; the visible (end-of-document)
    // lines must carry selection styling even though the anchor is
    // far above the slice.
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
fn windowed_plain_find_accept_and_repeat_land() {
    // "needle" at rows 10 and 500 only.
    let source = (0..600)
        .map(|i| {
            if i == 10 || i == 500 {
                format!("let needle_{i} = 1;")
            } else {
                format!("let value_{i:04} = 1;")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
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
    // behaviour, §3.4) — the windowed refresh behind it must clip
    // matches to the hull, not mandate the match unit.
    assert_eq!(app.cursor_byte(), 0);
    send(&mut app, key(KC::Enter));
    assert_eq!(app.cursor_byte(), first, "accept lands on first match");
    assert_eq!(cursor_line(&app), 10, "row 10");
    assert_cursor_visible(&app);

    send(&mut app, key(KC::Char('n')));
    assert_eq!(app.cursor_byte(), second, "n lands on the far match");
    assert_eq!(cursor_line(&app), 500, "row 500");
    assert_cursor_visible(&app);

    send(&mut app, key(KC::Char('N')));
    assert_eq!(app.cursor_byte(), first);
    assert_eq!(cursor_line(&app), 10);
    assert_cursor_visible(&app);
}

#[test]
fn windowed_plain_edit_attempts_are_refused_without_corrupting_window() {
    let source = big_code(600);
    let mut app = big_app(&source);
    assert!(app.is_read_only(), "non-empty .rs fixture is read-only");
    let total_before = app.virtual_line_count();

    // Move a little into the slice, then try every Insert-entry the
    // read-only guard covers. Each refusal must leave the buffer,
    // the index and the slice exactly as they were.
    for _ in 0..3 {
        send(&mut app, key(KC::Down));
    }
    for attempt in ['i', 'a', 'A', 'o'] {
        send(&mut app, key(KC::Char(attempt)));
        assert_eq!(app.mode(), EditorMode::Normal, "{attempt:?} refused");
        assert!(
            app.status().contains("Read-only"),
            "{attempt:?} status: {}",
            app.status()
        );
        assert_eq!(app.buffer_text(), source, "{attempt:?} buffer intact");
        assert_eq!(app.virtual_line_count(), total_before);
        assert!(app.height_index.is_some(), "still windowed");
        assert_cursor_visible(&app);
    }

    // Typing while (still) in Normal mode is commands/no-ops, never
    // insertions: unbound letters leave everything untouched.
    for c in ['q', 'Z', '9'] {
        send(&mut app, key(KC::Char(c)));
    }
    assert_eq!(app.buffer_text(), source);
    assert_eq!(app.virtual_line_count(), total_before);
    assert_cursor_visible(&app);

    // The direct edit entry point refuses the same way.
    app.insert_text("ZZZ").expect("refusal is not an error");
    assert_eq!(app.buffer_text(), source);
    assert!(app.height_index.is_some());
    assert_cursor_visible(&app);
}

#[test]
fn windowed_plain_click_after_wheel_materializes_far_row() {
    let source = big_code(600);
    let mut app = big_app(&source);

    // Ten notches = 30 lines: visible window materializes around
    // the new scroll position, slice stays bounded.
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

    // Click body row 0 column 6: gutter is 4 cells, so column 6 is
    // content cell 2 (the space after "fn") of row 30.
    send(&mut app, mouse_down(6, 0));
    assert_eq!(app.cursor_byte(), row_start(30) + 2);
    assert_eq!(cursor_line(&app), 30);
    assert_cursor_visible(&app);

    // Wheel far away from the cursor (past any hull cap): the
    // visible window still materializes and the caret hides rather
    // than misplacing; a click there lands on the drawn row.
    send(&mut app, ctrl_special(KC::Home));
    for _ in 0..200 {
        send(&mut app, wheel_down());
    }
    assert_eq!(
        app.view().scroll_line,
        600 - 9,
        "wheel clamps to virtual max"
    );
    assert_eq!(app.view().cursor, None, "far wheel scroll hides the caret");
    let offset = app.model.line_offset;
    assert!(
        offset <= 591 && 591 + app.body_rows() <= offset + app.model.lines.len(),
        "visible window materialized (offset {offset})"
    );

    // Click the first visible row (row 591) at its first content
    // cell (column 4, just past the gutter).
    send(&mut app, mouse_down(4, 0));
    assert_eq!(app.cursor_byte(), row_start(591));
    assert_eq!(cursor_line(&app), 591);
    assert_cursor_visible(&app);
}

/// Counts highlighter calls; returns the plain fallback.
struct CountingHighlighter(std::sync::atomic::AtomicUsize);

impl tide_syntax_api::SyntaxHighlighter for CountingHighlighter {
    fn highlight(
        &self,
        source: &str,
        _hint: Option<&str>,
    ) -> std::sync::Arc<[tide_syntax_api::HighlightedSpan]> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.highlight_plain(source)
    }
}

#[test]
fn code_files_over_the_syntax_limit_skip_highlighting() {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    let line = "fn main() { let value = 42; }\n";
    let small = line.repeat(10);
    let big = line.repeat(crate::view::SYNTAX_MAX_BYTES / line.len() + 10);
    assert!(big.len() > crate::view::SYNTAX_MAX_BYTES);
    for (source, expect_calls) in [(small, true), (big, false)] {
        let counter = Arc::new(CountingHighlighter(std::sync::atomic::AtomicUsize::new(0)));
        let app = App::new(
            CropBuffer::from_text(&source),
            PulldownParser::new(),
            Some(PathBuf::from("/work/x.rs")),
            80,
            24,
        )
        .expect("app")
        .with_syntax_highlighter(counter.clone());
        assert_eq!(
            counter.0.load(Ordering::SeqCst) > 0,
            expect_calls,
            "len {} highlighted={}",
            source.len(),
            counter.0.load(Ordering::SeqCst)
        );
        assert!(!app.view().model.lines.is_empty());
    }
}

/// Marks every `fn` as a keyword; everything else plain.
struct FnKeywords;

impl tide_syntax_api::SyntaxHighlighter for FnKeywords {
    fn highlight(
        &self,
        source: &str,
        _hint: Option<&str>,
    ) -> std::sync::Arc<[tide_syntax_api::HighlightedSpan]> {
        use tide_types::{ByteOffset, SourceRange};
        let mut spans = Vec::new();
        let mut at = 0;
        for (index, _) in source.match_indices("fn") {
            if index > at {
                spans.push(tide_syntax_api::HighlightedSpan::plain(
                    SourceRange {
                        start: ByteOffset(at),
                        end: ByteOffset(index),
                    },
                    &source[at..index],
                ));
            }
            spans.push(tide_syntax_api::HighlightedSpan {
                range: SourceRange {
                    start: ByteOffset(index),
                    end: ByteOffset(index + 2),
                },
                style: "keyword".to_owned(),
                text: "fn".to_owned(),
            });
            at = index + 2;
        }
        if at < source.len() {
            spans.push(tide_syntax_api::HighlightedSpan::plain(
                SourceRange {
                    start: ByteOffset(at),
                    end: ByteOffset(source.len()),
                },
                &source[at..],
            ));
        }
        std::sync::Arc::from(spans)
    }
}

fn has_keyword_styles(app: &App<CropBuffer, PulldownParser>) -> bool {
    app.view().model.lines.iter().any(|line| {
        line.spans
            .iter()
            .any(|span| span.styles.iter().any(|s| s == "keyword"))
    })
}

#[test]
fn mid_sized_code_files_show_plain_first_then_highlight_from_the_worker() {
    let line = "fn main() { let value = 42; }\n";
    let source = line.repeat(60 * 1024 / line.len());
    let mut app = App::new(
        CropBuffer::from_text(&source),
        PulldownParser::new(),
        Some(PathBuf::from("/work/x.rs")),
        80,
        24,
    )
    .expect("app")
    .with_syntax_highlighter(std::sync::Arc::new(FnKeywords))
    .with_async_highlight(true);

    // Opened plain, with one request outstanding and fast polling on.
    assert!(!has_keyword_styles(&app), "plain until the worker answers");
    assert!(app.has_inflight_work());
    let request = app.drain_highlight_request().expect("queued request");
    assert!(app.drain_highlight_request().is_none(), "queued once");

    // The worker's answer lands and the view gains colours.
    let spans = tide_syntax_api::SyntaxHighlighter::highlight(
        &FnKeywords,
        &request.source,
        request.hint.as_deref(),
    );
    let stale = crate::HighlightResult {
        id: request.id + 99,
        revision: request.revision,
        spans: Ok(std::sync::Arc::from(Vec::new())),
    };
    assert!(!app.apply_highlight_result(&request, stale).expect("stale"));
    let result = crate::HighlightResult {
        id: request.id,
        revision: request.revision,
        spans: Ok(spans),
    };
    assert!(app.apply_highlight_result(&request, result).expect("apply"));
    assert!(has_keyword_styles(&app));
    assert!(!app.has_inflight_work());
    assert!(app.drain_highlight_request().is_none(), "no re-request");
}

#[test]
fn highlight_results_for_another_revision_or_path_are_dropped() {
    let line = "fn main() { let value = 42; }\n";
    let source = line.repeat(60 * 1024 / line.len());
    let mut app = App::new(
        CropBuffer::from_text(&source),
        PulldownParser::new(),
        Some(PathBuf::from("/work/x.rs")),
        80,
        24,
    )
    .expect("app")
    .with_syntax_highlighter(std::sync::Arc::new(FnKeywords))
    .with_async_highlight(true);
    let request = app.drain_highlight_request().expect("request");
    let spans = tide_syntax_api::SyntaxHighlighter::highlight(&FnKeywords, &request.source, None);
    // A result for a different revision than the one awaited.
    let wrong_revision = crate::HighlightResult {
        id: request.id,
        revision: tide_types::Revision(request.revision.0 + 1),
        spans: Ok(spans.clone()),
    };
    assert!(
        !app.apply_highlight_result(&request, wrong_revision)
            .expect("rev")
    );
    assert!(!has_keyword_styles(&app));
    // A request made for another path (tab rebound) is not adopted.
    let mut other = request.clone();
    other.path = Some(PathBuf::from("/work/y.rs"));
    let result = crate::HighlightResult {
        id: request.id,
        revision: request.revision,
        spans: Ok(spans),
    };
    assert!(!app.apply_highlight_result(&other, result).expect("path"));
    assert!(!has_keyword_styles(&app));
}

#[test]
fn a_dead_highlight_worker_stops_waiting_and_stays_plain() {
    let line = "fn main() { let value = 42; }\n";
    let source = line.repeat(60 * 1024 / line.len());
    let mut app = App::new(
        CropBuffer::from_text(&source),
        PulldownParser::new(),
        Some(PathBuf::from("/work/x.rs")),
        80,
        24,
    )
    .expect("app")
    .with_syntax_highlighter(std::sync::Arc::new(FnKeywords))
    .with_async_highlight(true);
    let _ = app.drain_highlight_request();
    assert!(app.has_inflight_work());
    app.abandon_highlight();
    assert!(!app.has_inflight_work());
    app.refresh().expect("refresh");
    assert!(app.drain_highlight_request().is_none(), "no retry loop");
}
