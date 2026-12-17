//! Commit/diff viewer tests: nothing is requested at launch, `Ctrl+G`
//! queues exactly one log request, replies drive the sidebar views,
//! opening a file opens a read-only unbound diff tab, stale replies are
//! ignored and failures set a status instead of erroring.

use std::path::PathBuf;

use tide_buffer_crop::CropBuffer;
use tide_explorer::ExplorerTree;
use tide_markdown_pulldown::PulldownParser;
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, Modifiers, TerminalEvent};
use tide_vcs_api::{ChangedFile, Commit, DiffTarget, VcsQuery, VcsReply, VcsRequest, VcsResponse};

use crate::{App, PaneFocus};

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

fn mouse_down(column: u16, row: u16) -> TerminalEvent {
    TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
        kind: tide_terminal_api::MouseEventKind::Down(tide_terminal_api::MouseButton::Left),
        column,
        row,
        modifiers: Modifiers::from_bits(0),
    })
}

fn app() -> (TestApp, PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("tide-vcs-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("a.md"), "# a\n").expect("write");
    let app = TestApp::new_file_editor(
        CropBuffer::from_text(""),
        PulldownParser::new(),
        None,
        80,
        30,
    )
    .expect("app")
    .with_explorer(ExplorerTree::build(
        dir.clone(),
        [(dir.join("a.md"), false)],
    ))
    .with_explorer_open(true);
    (app, dir)
}

fn commit(n: u8, subject: &str, agent: bool) -> Commit {
    let hash = format!("{n:07x}{}", "a".repeat(33));
    Commit {
        short: hash.chars().take(7).collect(),
        hash,
        author: "A".into(),
        date: "2026-12-17".into(),
        subject: subject.into(),
        refs: if n == 1 {
            vec!["main".into()]
        } else {
            Vec::new()
        },
        is_agent: agent,
    }
}

fn respond(app: &mut TestApp, request: &VcsRequest, reply: VcsReply) -> bool {
    app.apply_vcs_response(VcsResponse {
        id: request.id,
        reply: Ok(reply),
    })
}

/// Left text, then the right-aligned segments after a `|`.
fn full(row: &tide_render_model::SidebarRow) -> String {
    let right: String = row.right.iter().map(|(t, _)| t.as_str()).collect();
    if right.is_empty() {
        row.text()
    } else {
        format!("{}|{right}", row.text())
    }
}

fn rows(app: &TestApp) -> Vec<String> {
    app.view().overlay.sidebar.iter().map(full).collect()
}

fn file(path: &str, added: usize, removed: usize) -> ChangedFile {
    ChangedFile {
        path: path.into(),
        added: Some(added),
        removed: Some(removed),
        untracked: false,
    }
}

/// `Ctrl+G` on a fresh app: returns the (working status, log) requests.
fn open_source_control(app: &mut TestApp) -> (VcsRequest, VcsRequest) {
    app.handle_event(ctrl_key('g')).expect("ctrl+g");
    let mut requests = app.drain_vcs_requests();
    assert_eq!(requests.len(), 2, "first open: working status + log");
    let log = requests.remove(1);
    let work = requests.remove(0);
    assert_eq!(work.query, VcsQuery::Files(DiffTarget::Working));
    assert_eq!(
        log.query,
        VcsQuery::Log {
            skip: 0,
            limit: 100
        }
    );
    (work, log)
}

#[test]
fn launch_and_ordinary_use_queue_no_vcs_requests() {
    let (mut app, dir) = app();
    assert!(app.drain_vcs_requests().is_empty(), "no git work at launch");
    app.handle_event(key(KC::Tab)).ok();
    app.handle_event(key(KC::Down)).ok();
    app.handle_event(ctrl_key('e')).ok();
    app.handle_event(ctrl_key('e')).ok();
    assert!(app.drain_vcs_requests().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

fn sheet_rows(app: &TestApp) -> Vec<String> {
    app.view()
        .overlay
        .sidebar_sheet
        .expect("sheet")
        .rows
        .iter()
        .map(full)
        .collect()
}

#[test]
fn pinned_bar_opens_source_control_and_graph_sheet_grows_upward() {
    let (mut app, dir) = app();
    // File tree view: the pinned bottom bar is the Source Control button.
    let bar = app.view().overlay.sidebar_sheet.expect("pinned bar");
    assert!(!bar.open);
    assert_eq!(bar.title[1].0, "Source Control");
    assert!(
        app.drain_vcs_requests().is_empty(),
        "bar alone queues nothing"
    );
    // Clicking the bar (last sidebar row) opens Source Control.
    let (main_rows, _) = app.sidebar_split_now();
    let click_row = u16::try_from(main_rows).unwrap() + 1; // + pane_top
    app.handle_event(mouse_down(2, click_row))
        .expect("click bar");
    assert_eq!(app.view().overlay.sidebar_header, "Source Control");
    let requests = app.drain_vcs_requests();
    assert_eq!(requests.len(), 2);
    let work = requests
        .iter()
        .find(|r| matches!(r.query, VcsQuery::Files(_)))
        .unwrap()
        .clone();
    let log = requests
        .iter()
        .find(|r| matches!(r.query, VcsQuery::Log { .. }))
        .unwrap()
        .clone();
    // Closed Graph bar is pinned below the Changes list.
    let sheet = app.view().overlay.sidebar_sheet.expect("graph bar");
    assert!(!sheet.open);
    assert_eq!(sheet.title[1].0, "Graph");
    let main_closed = app.sidebar_split_now().0;
    respond(
        &mut app,
        &work,
        VcsReply::Files(DiffTarget::Working, vec![file("src/a.rs", 2, 1)]),
    );
    respond(
        &mut app,
        &log,
        VcsReply::Log {
            skip: 0,
            commits: vec![commit(1, "human", false), commit(2, "agent", true)],
        },
    );
    assert!(rows(&app)[0].starts_with("  Changes|"), "{:?}", rows(&app));
    assert!(rows(&app)[1].contains("a.rs"), "{:?}", rows(&app));
    // `g` opens the sheet upward: the main list shrinks, the sheet gets rows.
    app.handle_event(key(KC::Char('g'))).expect("g");
    let (main_open, sheet_open_rows) = app.sidebar_split_now();
    assert!(main_open < main_closed && sheet_open_rows > 1);
    let sheet = app.view().overlay.sidebar_sheet.expect("sheet");
    assert!(sheet.open && sheet.focused);
    let lines = sheet_rows(&app);
    assert!(
        lines[0].contains("human") && lines[0].contains("main"),
        "{lines:?}"
    );
    assert!(
        lines[1].contains("0000001") && lines[1].contains("2026-12-17"),
        "{lines:?}"
    );
    assert!(
        lines[2].contains("agent") && lines[2].contains('✦'),
        "{lines:?}"
    );
    // The two lists scroll independently: Down in the sheet moves the
    // graph selection (a commit = 2 lines), not the Changes list.
    app.handle_event(key(KC::Down)).expect("down in graph");
    assert_eq!(app.view().overlay.sidebar_sheet.unwrap().selected, 2);
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    // Tab hands focus to the Changes list; Down moves there instead.
    app.handle_event(key(KC::Tab)).expect("tab");
    app.handle_event(key(KC::Down)).expect("down in changes");
    assert_eq!(app.view().overlay.sidebar_selected, 1);
    assert_eq!(app.view().overlay.sidebar_sheet.unwrap().selected, 2);
    // Ctrl+G returns to the file tree and closes the sheet.
    app.handle_event(ctrl_key('g')).expect("back");
    assert!(!app.view().overlay.sidebar_sheet.expect("bar").open);
    assert_eq!(
        app.view().overlay.sidebar_header,
        dir.file_name().unwrap().to_string_lossy()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn commits_expand_inline_and_files_open_readonly_diff_tabs() {
    let (mut app, dir) = app();
    let (work, log) = open_source_control(&mut app);
    respond(
        &mut app,
        &work,
        VcsReply::Files(DiffTarget::Working, vec![]),
    );
    let c = commit(7, "feat: x", false);
    respond(
        &mut app,
        &log,
        VcsReply::Log {
            skip: 0,
            commits: vec![c.clone()],
        },
    );
    assert_eq!(rows(&app)[1], "    Working tree clean");
    app.handle_event(key(KC::Char('g'))).expect("open graph");
    app.handle_event(key(KC::Enter)).expect("expand commit");
    let files_req = app.drain_vcs_requests().remove(0);
    assert_eq!(
        files_req.query,
        VcsQuery::Files(DiffTarget::Commit(c.hash.clone()))
    );
    assert!(sheet_rows(&app).last().unwrap().contains("Loading"));
    respond(
        &mut app,
        &files_req,
        VcsReply::Files(
            DiffTarget::Commit(c.hash.clone()),
            vec![file("src/a.rs", 2, 1)],
        ),
    );
    let last = sheet_rows(&app).last().unwrap().clone();
    assert!(
        last.contains("a.rs") && last.contains("src") && last.contains("+2"),
        "{last}"
    );
    app.handle_event(key(KC::Down)).expect("down to file");
    app.handle_event(key(KC::Enter)).expect("open diff");
    let diff_req = app.drain_vcs_requests().remove(0);
    assert_eq!(
        diff_req.query,
        VcsQuery::Diff(DiffTarget::Commit(c.hash.clone()), "src/a.rs".into())
    );
    let tabs_before = app.tab_count();
    respond(
        &mut app,
        &diff_req,
        VcsReply::Diff {
            target: DiffTarget::Commit(c.hash.clone()),
            path: "src/a.rs".into(),
            text: "diff --git a/src/a.rs b/src/a.rs\n+new\n-old\n".into(),
        },
    );
    // The live document was the blank landing buffer, so the diff
    // replaces it instead of stacking a second tab.
    assert_eq!(app.tab_count(), tabs_before);
    assert!(app.buffer_text().contains("+new"));
    assert!(app.path().is_none(), "diff tab is unbound");
    assert_eq!(app.focus(), PaneFocus::Document);
    let view = app.view();
    let label = &view.overlay.tabs.last().expect("tab").label;
    assert!(label.starts_with("0000007"), "label {label}");
    app.handle_event(key(KC::Char('i'))).ok();
    app.handle_event(key(KC::Char('z'))).ok();
    assert!(!app.is_modified());
    assert!(!app.buffer_text().starts_with('z'));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sidebar_resizes_from_the_keyboard_and_from_a_wide_grab_zone() {
    let (mut app, dir) = app();
    let before = app.sidebar_width();
    app.focus_explorer();
    app.handle_event(TerminalEvent::Key(KE::press(
        KC::Right,
        Modifiers::from_bits(0).union(Modifiers::CONTROL),
    )))
    .expect("ctrl+right");
    assert_eq!(app.sidebar_width(), before + 2);
    // A press two cells left of the divider line, on the header row,
    // still grabs it.
    let divider = app.sidebar_width() - 1;
    app.handle_event(mouse_down(u16::try_from(divider - 2).unwrap(), 1))
        .expect("press grab zone");
    app.handle_event(TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
        kind: tide_terminal_api::MouseEventKind::Drag(tide_terminal_api::MouseButton::Left),
        column: u16::try_from(divider).unwrap() + 6,
        row: 1,
        modifiers: Modifiers::from_bits(0),
    }))
    .expect("drag");
    assert!(app.sidebar_width() > before + 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sidebar_toggles_with_ctrl_b_and_cmd_b_and_resizes_with_angle_keys() {
    let (mut app, dir) = app();
    assert!(app.sidebar_width() > 0);
    app.handle_event(ctrl_key('b')).expect("ctrl+b");
    assert_eq!(app.sidebar_width(), 0, "Ctrl+B hides the sidebar");
    app.handle_event(TerminalEvent::Key(KE::press(
        KC::Char('b'),
        Modifiers::from_bits(0).union(Modifiers::SUPER),
    )))
    .expect("cmd+b");
    assert!(app.sidebar_width() > 0, "Cmd+B shows it again");
    let before = app.sidebar_width();
    app.focus_explorer();
    app.handle_event(key(KC::Char('>'))).expect(">");
    assert_eq!(app.sidebar_width(), before + 2);
    app.handle_event(key(KC::Char('<'))).expect("<");
    assert_eq!(app.sidebar_width(), before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn divider_drag_also_follows_plain_motion_events() {
    let (mut app, dir) = app();
    let before = app.sidebar_width();
    let divider = u16::try_from(before).unwrap() - 1;
    app.handle_event(mouse_down(divider, 0))
        .expect("press on the top gutter row");
    app.handle_event(TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
        kind: tide_terminal_api::MouseEventKind::Move,
        column: divider + 5,
        row: 4,
        modifiers: Modifiers::from_bits(0),
    }))
    .expect("motion");
    assert!(app.sidebar_width() > before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn graph_node_and_rail_share_a_column() {
    let (mut app, dir) = app();
    let (_, log) = open_source_control(&mut app);
    respond(
        &mut app,
        &log,
        VcsReply::Log {
            skip: 0,
            commits: vec![commit(1, "a", false), commit(2, "b", false)],
        },
    );
    app.handle_event(key(KC::Char('g'))).expect("open graph");
    let sheet = app.view().overlay.sidebar_sheet.expect("sheet");
    let col = |row: &tide_render_model::SidebarRow, glyph: char| {
        let text = row.text();
        text.chars().take_while(|c| *c != glyph).count()
    };
    assert_eq!(col(&sheet.rows[0], '◉'), col(&sheet.rows[1], '│'));
    // The last commit ends the rail (nothing below it).
    assert_eq!(col(&sheet.rows[2], '●'), 2);
    assert!(!sheet.rows[3].text().contains('│'));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sidebar_stays_resizable_in_source_control_view() {
    let (mut app, dir) = app();
    open_source_control(&mut app);
    let before = app.sidebar_width();
    let divider = u16::try_from(before).unwrap() - 1;
    app.handle_event(mouse_down(divider, 3))
        .expect("press divider");
    app.handle_event(TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
        kind: tide_terminal_api::MouseEventKind::Drag(tide_terminal_api::MouseButton::Left),
        column: divider + 8,
        row: 3,
        modifiers: Modifiers::from_bits(0),
    }))
    .expect("drag");
    assert!(
        app.sidebar_width() > before,
        "{} > {before}",
        app.sidebar_width()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stale_and_failed_replies_are_ignored_or_reported() {
    let (mut app, dir) = app();
    let (work, log) = open_source_control(&mut app);
    assert!(!app.apply_vcs_response(VcsResponse {
        id: log.id + 99,
        reply: Ok(VcsReply::Log {
            skip: 0,
            commits: vec![commit(1, "x", false)]
        }),
    }));
    assert!(app.apply_vcs_response(VcsResponse {
        id: log.id,
        reply: Err("not a git repository".into()),
    }));
    assert!(app.status().contains("not a git repository"));
    // The same reply cannot be applied twice, and "Loading…" is gone.
    assert!(!app.apply_vcs_response(VcsResponse {
        id: log.id,
        reply: Err("x".into())
    }));
    assert!(!rows(&app).iter().any(|r| r.contains("Loading")));
    let _ = work;
    let _ = std::fs::remove_dir_all(&dir);
}
