//! Source Control tests: nothing is requested at launch, `Ctrl+G` queues
//! only the working status (the log waits for the History tab), replies
//! drive the Changes / History lists, the bottom strip's buttons mirror
//! their shortcuts, opening a file or a commit opens a read-only unbound
//! diff tab, stale replies are ignored and failures set a status
//! instead of erroring.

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
        timestamp: crate::vcs::unix_now_for_tests() - 2 * 3600,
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

/// `Ctrl+G` on a fresh app: the Changes tab queues only the working
/// status (the log waits for the History tab).
fn open_source_control(app: &mut TestApp) -> VcsRequest {
    app.handle_event(ctrl_key('g')).expect("ctrl+g");
    let mut requests = app.drain_vcs_requests();
    assert_eq!(requests.len(), 1, "first open: working status only");
    let work = requests.remove(0);
    assert_eq!(work.query, VcsQuery::Files(DiffTarget::Working));
    work
}

/// `Tab` to the History tab: queues the first log page.
fn open_history(app: &mut TestApp) -> VcsRequest {
    app.handle_event(key(KC::Tab)).expect("tab");
    let mut requests = app.drain_vcs_requests();
    assert_eq!(requests.len(), 1, "history queues exactly the log");
    let log = requests.remove(0);
    assert_eq!(
        log.query,
        VcsQuery::Log {
            skip: 0,
            limit: 100
        }
    );
    log
}

/// Terminal cell `(column, row)` at the centre of strip button `index`.
fn strip_cell(app: &TestApp, index: usize) -> (u16, u16) {
    let count = app.view().overlay.sidebar_strip.len();
    let (start, width) = tide_render_model::sidebar_cells(app.sidebar_width(), 30, count)[index];
    let row = 1 + app.sidebar_split_now().0; // + pane_top
    (
        u16::try_from(start + width / 2).unwrap(),
        u16::try_from(row).unwrap(),
    )
}

/// Terminal cell at the centre of tab `index` (header row).
fn tab_cell(app: &TestApp, index: usize) -> (u16, u16) {
    let (start, width) = tide_render_model::sidebar_cells(app.sidebar_width(), 30, 2)[index];
    (u16::try_from(start + width / 2).unwrap(), 1)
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

#[test]
fn strip_buttons_switch_views_and_tabs_load_lazily() {
    let (mut app, dir) = app();
    // File tree view: a strip of five buttons, files active, no tab bar.
    let overlay = app.view().overlay;
    assert_eq!(overlay.sidebar_strip.len(), 5);
    assert!(overlay.sidebar_strip[0].active && !overlay.sidebar_strip[1].active);
    assert!(overlay.sidebar_tabs.is_empty());
    assert!(app.drain_vcs_requests().is_empty(), "strip alone is free");
    // The git button opens Source Control on Changes: one request.
    let (col, row) = strip_cell(&app, 1);
    app.handle_event(mouse_down(col, row)).expect("git button");
    let overlay = app.view().overlay;
    assert!(overlay.sidebar_strip[1].active && !overlay.sidebar_strip[0].active);
    assert_eq!(
        overlay
            .sidebar_tabs
            .iter()
            .map(|c| (c.text.as_str(), c.active))
            .collect::<Vec<_>>(),
        vec![("Changes", true), ("History", false)]
    );
    let requests = app.drain_vcs_requests();
    assert_eq!(requests.len(), 1, "Changes tab alone queues no log");
    assert_eq!(requests[0].query, VcsQuery::Files(DiffTarget::Working));
    respond(
        &mut app,
        &requests[0],
        VcsReply::Files(DiffTarget::Working, vec![file("src/a.rs", 2, 1)]),
    );
    assert_eq!(app.view().overlay.sidebar_tabs[0].text, "Changes 1");
    let lines = rows(&app);
    assert!(lines[0].starts_with("  Tracked|"), "{lines:?}");
    assert!(
        lines[1].contains("a.rs") && lines[1].ends_with("|+2 −1 "),
        "{lines:?}"
    );
    // Clicking the History tab loads the log once.
    let (col, row) = tab_cell(&app, 1);
    app.handle_event(mouse_down(col, row)).expect("history tab");
    let log = app.drain_vcs_requests().remove(0);
    assert!(matches!(log.query, VcsQuery::Log { skip: 0, .. }));
    respond(
        &mut app,
        &log,
        VcsReply::Log {
            skip: 0,
            commits: vec![commit(1, "human", false), commit(2, "agent", true)],
        },
    );
    let lines = rows(&app);
    assert!(
        lines[0].contains("human") && !lines[0].contains("main"),
        "subject only, no branch labels: {lines:?}"
    );
    assert!(
        lines[1].contains("A • 2 hours ago • 0000001"),
        "subject over author • time • hash: {lines:?}"
    );
    assert!(
        lines[2].trim().is_empty(),
        "blank spacer row between commits: {lines:?}"
    );
    assert!(
        lines[3].contains("agent") && lines[3].contains('✦'),
        "{lines:?}"
    );
    // Back and forth: the log is not requested again, the status is.
    let (col, row) = tab_cell(&app, 0);
    app.handle_event(mouse_down(col, row)).expect("changes tab");
    let (col, row) = tab_cell(&app, 1);
    app.handle_event(mouse_down(col, row)).expect("history tab");
    let again = app.drain_vcs_requests();
    assert_eq!(again.len(), 1, "{again:?}");
    assert_eq!(again[0].query, VcsQuery::Files(DiffTarget::Working));
    // The files button returns to the tree.
    let (col, row) = strip_cell(&app, 0);
    app.handle_event(mouse_down(col, row))
        .expect("files button");
    assert!(app.view().overlay.sidebar_tabs.is_empty());
    assert_eq!(
        app.view().overlay.sidebar_header,
        dir.file_name().unwrap().to_string_lossy()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn strip_find_and_help_buttons_open_their_overlays() {
    let (mut app, dir) = app();
    let (col, row) = strip_cell(&app, 3);
    app.handle_event(mouse_down(col, row)).expect("find button");
    assert!(
        app.view().overlay.palette.is_some(),
        "find files opens the palette"
    );
    app.handle_event(key(KC::Esc)).expect("esc");
    let (col, row) = strip_cell(&app, 4);
    app.handle_event(mouse_down(col, row)).expect("help button");
    assert!(app.view().overlay.help.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tabs_keep_independent_selection_and_tab_key_switches() {
    let (mut app, dir) = app();
    let work = open_source_control(&mut app);
    respond(
        &mut app,
        &work,
        VcsReply::Files(
            DiffTarget::Working,
            vec![file("a.rs", 1, 0), file("b.rs", 1, 0)],
        ),
    );
    let log = open_history(&mut app);
    respond(
        &mut app,
        &log,
        VcsReply::Log {
            skip: 0,
            commits: vec![commit(1, "one", false), commit(2, "two", false)],
        },
    );
    // Down in History moves by one commit (three display lines).
    app.handle_event(key(KC::Down)).expect("down");
    assert_eq!(app.view().overlay.sidebar_selected, 3);
    // Back on Changes the selection is its own (reset on show).
    app.handle_event(key(KC::Tab)).expect("tab");
    assert!(app.view().overlay.sidebar_tabs[0].active);
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    app.handle_event(key(KC::Down)).expect("down");
    app.handle_event(key(KC::Tab)).expect("tab");
    assert_eq!(
        app.view().overlay.sidebar_selected,
        3,
        "history kept its place"
    );
    // Ctrl+G leaves Source Control and reopens on the same tab.
    app.handle_event(ctrl_key('g')).expect("back");
    assert!(app.view().overlay.sidebar_tabs.is_empty());
    app.handle_event(ctrl_key('g')).expect("reopen");
    assert!(app.view().overlay.sidebar_tabs[1].active);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn files_and_commits_open_readonly_diff_tabs() {
    let (mut app, dir) = app();
    let work = open_source_control(&mut app);
    respond(
        &mut app,
        &work,
        VcsReply::Files(DiffTarget::Working, vec![file("src/a.rs", 2, 1)]),
    );
    // Enter on the file (row 0 is the group label).
    app.handle_event(key(KC::Down)).expect("down to file");
    app.handle_event(key(KC::Enter)).expect("open diff");
    let diff_req = app.drain_vcs_requests().remove(0);
    assert_eq!(
        diff_req.query,
        VcsQuery::Diff(DiffTarget::Working, "src/a.rs".into())
    );
    let tabs_before = app.tab_count();
    respond(
        &mut app,
        &diff_req,
        VcsReply::Diff {
            target: DiffTarget::Working,
            path: "src/a.rs".into(),
            text: "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,2 @@\n keep\n-old\n+new\n".into(),
        },
    );
    // The live document was the blank landing buffer, so the diff
    // replaces it instead of stacking a second tab.
    assert_eq!(app.tab_count(), tabs_before);
    assert!(app.buffer_text().contains("+new"));
    // It is drawn by the diff view: a file header bar plus washed rows.
    let view = app.view();
    let rows: Vec<String> = view
        .model
        .lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.text.as_str()).collect())
        .collect();
    assert!(rows[0].contains("a.rs"), "{rows:?}");
    assert!(
        view.model
            .lines
            .iter()
            .any(|l| l.spans.iter().any(|s| s.style == "diff_added")),
        "added rows carry the diff_added wash"
    );
    assert!(app.path().is_none(), "diff tab is unbound");
    assert_eq!(app.focus(), PaneFocus::Document);
    assert!(
        app.view()
            .overlay
            .tabs
            .last()
            .unwrap()
            .label
            .starts_with("working")
    );
    // Read-only: typing changes nothing.
    app.handle_event(key(KC::Char('i'))).ok();
    app.handle_event(key(KC::Char('z'))).ok();
    assert!(!app.is_modified());
    assert!(!app.buffer_text().starts_with('z'));
    // Editing a diff tab offers "New file"; dismiss that prompt.
    app.handle_event(key(KC::Esc)).expect("close prompt");
    // A commit opens as one whole-commit diff ("View Commit Diff").
    app.focus_explorer();
    let log = open_history(&mut app);
    let c = commit(7, "feat: x", false);
    respond(
        &mut app,
        &log,
        VcsReply::Log {
            skip: 0,
            commits: vec![c.clone()],
        },
    );
    app.handle_event(key(KC::Enter)).expect("open commit");
    let req = app.drain_vcs_requests().remove(0);
    assert_eq!(req.query, VcsQuery::CommitDiff(c.hash.clone()));
    let tabs_before = app.tab_count();
    respond(
        &mut app,
        &req,
        VcsReply::CommitDiff {
            hash: c.hash.clone(),
            text: "commit abc\n\n a.rs | 3 ++-\n".into(),
        },
    );
    assert_eq!(
        app.tab_count(),
        tabs_before + 1,
        "own tab beside the file diff"
    );
    assert!(app.buffer_text().contains("a.rs | 3"));
    let label = app.view().overlay.tabs.last().unwrap().label.clone();
    assert!(label.starts_with("0000007 feat"), "label {label}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn relative_times_read_like_zed() {
    use crate::vcs::relative_time;
    let now = 1_000_000_000;
    let ago = |secs: i64| relative_time(now - secs, now);
    assert_eq!(ago(5), "just now");
    assert_eq!(ago(61), "1 min ago");
    assert_eq!(ago(3 * 60), "3 min ago");
    assert_eq!(ago(3600), "1 hour ago");
    assert_eq!(ago(2 * 3600 + 5), "2 hours ago");
    assert_eq!(ago(30 * 3600), "Yesterday");
    assert_eq!(ago(3 * 86_400), "3 days ago");
    assert_eq!(ago(15 * 86_400), "2 weeks ago");
    assert_eq!(ago(90 * 86_400), "3 months ago");
    assert_eq!(ago(800 * 86_400), "2 years ago");
    assert_eq!(relative_time(now + 500, now), "just now", "clock skew");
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
    let work = open_source_control(&mut app);
    let log = open_history(&mut app);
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

#[test]
fn pointer_turns_into_resize_arrows_over_the_divider_only() {
    use tide_terminal_api::PointerShape;
    let (mut app, dir) = app();
    let divider = u16::try_from(app.sidebar_width()).unwrap() - 1;
    let motion = |column: u16, row: u16| {
        TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
            kind: tide_terminal_api::MouseEventKind::Move,
            column,
            row,
            modifiers: Modifiers::from_bits(0),
        })
    };
    assert_eq!(app.pointer_shape(), PointerShape::Default);
    app.handle_event(motion(divider, 5)).expect("hover divider");
    assert_eq!(app.pointer_shape(), PointerShape::ResizeHorizontal);
    assert!(
        app.view().overlay.divider_hover,
        "divider lights up on hover"
    );
    app.handle_event(motion(divider - 2, 5))
        .expect("hover grab zone");
    assert_eq!(app.pointer_shape(), PointerShape::ResizeHorizontal);
    app.handle_event(motion(4, 5)).expect("hover list");
    assert_eq!(app.pointer_shape(), PointerShape::Default);
    app.handle_event(motion(divider + 8, 5))
        .expect("hover document");
    assert_eq!(app.pointer_shape(), PointerShape::Default);
    // Stays a resize pointer for the whole drag, even past the zone.
    app.handle_event(mouse_down(divider, 5)).expect("press");
    app.handle_event(motion(divider + 12, 5))
        .expect("drag as motion");
    assert_eq!(app.pointer_shape(), PointerShape::ResizeHorizontal);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn diff_tabs_scroll_with_keys_and_jump_between_files() {
    let (mut app, dir) = app();
    let mut text = String::new();
    for file in ["one", "two"] {
        text.push_str(&format!(
            "diff --git a/{file}.txt b/{file}.txt\n--- a/{file}.txt\n+++ b/{file}.txt\n@@ -1,60 +1,60 @@\n"
        ));
        for n in 0..60 {
            text.push_str(&format!(" line {n}\n"));
        }
    }
    app.open_diff_tab("two files".into(), &text).expect("open");
    assert_eq!(app.view().scroll_line, 0);
    app.handle_event(key(KC::Down)).expect("down");
    assert_eq!(
        app.view().scroll_line,
        1,
        "arrows scroll, not move a cursor"
    );
    app.handle_event(key(KC::Char(']'))).expect("next file");
    let second = app
        .view()
        .model
        .lines
        .iter()
        .position(|l| l.spans.iter().any(|s| s.text.contains("two.txt")))
        .expect("second header");
    assert_eq!(app.view().scroll_line, second);
    app.handle_event(key(KC::Char('['))).expect("previous file");
    assert_eq!(app.view().scroll_line, 0);
    app.handle_event(key(KC::End)).expect("end");
    assert!(app.view().scroll_line > 60);
    app.handle_event(key(KC::Home)).expect("home");
    assert_eq!(app.view().scroll_line, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

fn graphics_app() -> (TestApp, PathBuf) {
    let (app, dir) = app();
    let loader: crate::types::ImageLoader = std::sync::Arc::new(|_, _, _| Err("none".to_owned()));
    let resolver = crate::images::ImageResolver::new(loader).with_native_graphics(true);
    (app.with_image_resolver(std::sync::Arc::new(resolver)), dir)
}

#[test]
fn avatars_are_requested_only_with_graphics_and_failures_stay_silent() {
    // Without native graphics the log reply queues nothing further.
    let (mut plain, dir_a) = app();
    open_source_control(&mut plain);
    let log = open_history(&mut plain);
    respond(
        &mut plain,
        &log,
        VcsReply::Log {
            skip: 0,
            commits: vec![commit(1, "one", false)],
        },
    );
    assert!(plain.drain_vcs_requests().is_empty());
    assert!(plain.view().overlay.sidebar_avatars.is_empty());
    let _ = std::fs::remove_dir_all(&dir_a);

    // With graphics: authors → one avatar request per unique URL.
    let (mut app, dir) = graphics_app();
    open_source_control(&mut app);
    let log = open_history(&mut app);
    let one = commit(1, "one", false);
    let two = commit(2, "two", false);
    respond(
        &mut app,
        &log,
        VcsReply::Log {
            skip: 0,
            commits: vec![one.clone(), two.clone()],
        },
    );
    let mut requests = app.drain_vcs_requests();
    assert_eq!(requests.len(), 1);
    let authors = requests.remove(0);
    assert_eq!(
        authors.query,
        VcsQuery::Authors {
            skip: 0,
            limit: 100
        }
    );
    // Before any avatar arrives the initials hold the gutter.
    assert!(rows(&app)[0].contains('A'), "{:?}", rows(&app));
    let url = "https://avatars.githubusercontent.com/u/1?v=4".to_owned();
    let author = |c: &Commit| tide_vcs_api::CommitAuthor {
        sha: c.hash.clone(),
        login: "a".into(),
        avatar_url: url.clone(),
    };
    respond(
        &mut app,
        &authors,
        VcsReply::Authors {
            skip: 0,
            authors: vec![author(&one), author(&two)],
        },
    );
    let mut requests = app.drain_vcs_requests();
    assert_eq!(requests.len(), 1, "shared URL is fetched once");
    let avatar = requests.remove(0);
    assert_eq!(avatar.query, VcsQuery::Avatar(url.clone()));
    assert!(app.view().overlay.sidebar_avatars.is_empty());

    // A failed fetch is silent: no status, no change.
    let before = app.view().status.to_owned();
    assert!(!app.apply_vcs_response(VcsResponse {
        id: avatar.id,
        reply: Err("curl not found".into()),
    }));
    assert_eq!(app.view().status, before);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn arrived_avatars_become_sidebar_placements() {
    let (mut app, dir) = graphics_app();
    open_source_control(&mut app);
    let log = open_history(&mut app);
    let one = commit(1, "one", false);
    let two = commit(2, "two", false);
    respond(
        &mut app,
        &log,
        VcsReply::Log {
            skip: 0,
            commits: vec![one.clone(), two.clone()],
        },
    );
    let authors = app.drain_vcs_requests().remove(0);
    let url = "https://avatars.githubusercontent.com/u/1?v=4".to_owned();
    let entries = [&one, &two]
        .iter()
        .map(|c| tide_vcs_api::CommitAuthor {
            sha: c.hash.clone(),
            login: "a".into(),
            avatar_url: url.clone(),
        })
        .collect();
    respond(
        &mut app,
        &authors,
        VcsReply::Authors {
            skip: 0,
            authors: entries,
        },
    );
    let avatar = app.drain_vcs_requests().remove(0);
    respond(
        &mut app,
        &avatar,
        VcsReply::Avatar {
            url,
            image: tide_vcs_api::AvatarImage {
                width: 1,
                height: 1,
                rgba: vec![255, 0, 0, 255],
            },
        },
    );
    let view = app.view();
    let placed: Vec<usize> = view.overlay.sidebar_avatars.iter().map(|a| a.row).collect();
    assert_eq!(placed, vec![0, 3], "entries are 3 display lines apart");
    // The gutter is blank where an avatar will be drawn.
    assert!(
        rows(&app)[0].trim_start().starts_with("one"),
        "{:?}",
        rows(&app)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ctrl_q_quits_like_ctrl_c() {
    let (mut app, dir) = app();
    let action = app.handle_event(ctrl_key('q')).expect("ctrl+q");
    assert!(matches!(action, crate::Action::Quit));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn strip_buttons_work_under_an_open_search() {
    let (mut app, dir) = app();
    // Find button (index 3 with the file tree showing) opens the palette.
    let find = (0..app.view().overlay.sidebar_strip.len())
        .find(|i| {
            app.view().overlay.sidebar_strip[*i].text.contains('/')
                || app.view().overlay.sidebar_strip[*i]
                    .text
                    .contains('\u{f002}')
        })
        .expect("find button");
    let (c, r) = strip_cell(&app, find);
    app.handle_event(mouse_down(c, r)).expect("click find");
    assert!(app.palette.is_some());
    let help = app.view().overlay.sidebar_strip.len() - 1;
    let (c, r) = strip_cell(&app, help);
    app.handle_event(mouse_down(c, r)).expect("click help");
    assert!(app.palette.is_none(), "search closed");
    assert!(app.help.is_some(), "help opened");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn launch_with_graphics_queues_nothing_and_load_more_reuses_cached_avatars() {
    let (mut app, dir) = graphics_app();
    assert!(app.drain_vcs_requests().is_empty(), "no lookups at launch");
    open_source_control(&mut app);
    let log = open_history(&mut app);
    let page: Vec<Commit> = (1..=100).map(|n| commit(n, "c", false)).collect();
    respond(
        &mut app,
        &log,
        VcsReply::Log {
            skip: 0,
            commits: page.clone(),
        },
    );
    let url = "https://avatars.githubusercontent.com/u/1?v=4".to_owned();
    let author = |c: &Commit| tide_vcs_api::CommitAuthor {
        sha: c.hash.clone(),
        login: "a".into(),
        avatar_url: url.clone(),
    };
    let authors = app.drain_vcs_requests().remove(0);
    assert!(matches!(authors.query, VcsQuery::Authors { skip: 0, .. }));
    respond(
        &mut app,
        &authors,
        VcsReply::Authors {
            skip: 0,
            authors: page.iter().map(&author).collect(),
        },
    );
    let avatar = app.drain_vcs_requests().remove(0);
    assert_eq!(avatar.query, VcsQuery::Avatar(url.clone()));
    respond(
        &mut app,
        &avatar,
        VcsReply::Avatar {
            url: url.clone(),
            image: tide_vcs_api::AvatarImage {
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
            },
        },
    );
    // Scrolling to the bottom loads page two; the same user needs an
    // author lookup but no second download.
    for _ in 0..200 {
        app.vcs_wheel(true, 3);
    }
    let more = app.drain_vcs_requests().remove(0);
    assert!(matches!(more.query, VcsQuery::Log { skip: 100, .. }));
    let next = commit(101, "next", false);
    respond(
        &mut app,
        &more,
        VcsReply::Log {
            skip: 100,
            commits: vec![next.clone()],
        },
    );
    let authors2 = app.drain_vcs_requests().remove(0);
    assert!(matches!(
        authors2.query,
        VcsQuery::Authors { skip: 100, .. }
    ));
    respond(
        &mut app,
        &authors2,
        VcsReply::Authors {
            skip: 100,
            authors: vec![author(&next)],
        },
    );
    assert!(
        app.drain_vcs_requests().is_empty(),
        "avatar came from the cache"
    );
    // Placements are built for the viewport only (the log is scrolled to
    // the bottom here), and all of them come from the cache.
    let placed = app.view().overlay.sidebar_avatars.len();
    assert!(
        (1..=app.pane_capacity() / 3 + 1).contains(&placed),
        "viewport avatars only: {placed}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn history_loads_the_next_page_when_scrolled_to_the_bottom() {
    let (mut app, dir) = app();
    open_source_control(&mut app);
    let log = open_history(&mut app);
    let commits: Vec<Commit> = (1..=100).map(|n| commit(n, "c", false)).collect();
    respond(&mut app, &log, VcsReply::Log { skip: 0, commits });
    assert!(app.drain_vcs_requests().is_empty());
    // Wheel down a lot: exactly one further page is requested.
    for _ in 0..200 {
        app.vcs_wheel(true, 3);
    }
    let requests = app.drain_vcs_requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(
        requests[0].query,
        VcsQuery::Log {
            skip: 100,
            limit: 100
        }
    );
    // A short page ends the list; further scrolling asks for nothing.
    respond(
        &mut app,
        &requests[0],
        VcsReply::Log {
            skip: 100,
            commits: vec![commit(101, "last", false)],
        },
    );
    for _ in 0..200 {
        app.vcs_wheel(true, 3);
    }
    assert!(app.drain_vcs_requests().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failed_diff_or_later_page_does_not_end_history_paging() {
    let (mut app, dir) = app();
    open_source_control(&mut app);
    let log = open_history(&mut app);
    let commits: Vec<Commit> = (1..=100).map(|n| commit(n, "c", false)).collect();
    respond(&mut app, &log, VcsReply::Log { skip: 0, commits });
    // Enter on the first commit queues a CommitDiff; it fails.
    app.handle_event(key(KC::Enter)).expect("enter");
    let diff = app.drain_vcs_requests().remove(0);
    assert!(matches!(diff.query, VcsQuery::CommitDiff(_)));
    app.apply_vcs_response(VcsResponse {
        id: diff.id,
        reply: Err("boom".into()),
    });
    // Paging still works afterwards...
    for _ in 0..200 {
        app.vcs_wheel(true, 3);
    }
    let page = app.drain_vcs_requests().remove(0);
    assert_eq!(
        page.query,
        VcsQuery::Log {
            skip: 100,
            limit: 100
        }
    );
    // ...and a failed page is retryable.
    app.apply_vcs_response(VcsResponse {
        id: page.id,
        reply: Err("net".into()),
    });
    for _ in 0..10 {
        app.vcs_wheel(true, 3);
    }
    let retry = app.drain_vcs_requests();
    assert_eq!(retry.len(), 1, "{retry:?}");
    assert_eq!(
        retry[0].query,
        VcsQuery::Log {
            skip: 100,
            limit: 100
        }
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ctrl_s_on_a_diff_tab_refuses_from_either_pane() {
    let (mut app, dir) = app();
    app.open_diff_tab("d".into(), "diff --git a/x b/x\n")
        .expect("open");
    for explorer in [false, true] {
        if explorer {
            app.focus_explorer();
        } else {
            app.focus_document();
        }
        app.handle_event(ctrl_key('s')).expect("ctrl+s");
        assert!(
            app.newfile.is_none(),
            "no Save As prompt (explorer={explorer})"
        );
        assert_eq!(app.view().status, "Read-only: diff view");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn find_in_a_diff_tab_scrolls_to_rendered_rows() {
    let (mut app, dir) = app();
    let mut text =
        String::from("diff --git a/x.txt b/x.txt\n--- a/x.txt\n+++ b/x.txt\n@@ -1,200 +1,200 @@\n");
    for n in 0..200 {
        if n == 120 || n == 170 {
            text.push_str(" needle here\n");
        } else {
            text.push_str(&format!(" filler {n}\n"));
        }
    }
    app.open_diff_tab("d".into(), &text).expect("open");
    assert_eq!(app.view().scroll_line, 0);
    app.handle_event(ctrl_key('f')).expect("find");
    for c in "needle".chars() {
        app.handle_event(key(KC::Char(c))).expect("type");
    }
    let first = app.view().scroll_line;
    assert!(first > 100, "jumped to the first match: {first}");
    app.handle_event(key(KC::Down)).expect("next");
    let second = app.view().scroll_line;
    assert!(
        second > first,
        "next match scrolls further: {first} -> {second}"
    );
    app.handle_event(key(KC::Up)).expect("prev");
    assert_eq!(app.view().scroll_line, first);
    app.handle_event(key(KC::Enter)).expect("accept");
    assert!(app.find.is_none());
    assert_eq!(app.view().scroll_line, first);
    // n / N repeat the accepted query.
    app.handle_event(key(KC::Char('n'))).expect("n");
    assert_eq!(app.view().scroll_line, second);
    app.handle_event(key(KC::Char('N'))).expect("N");
    assert_eq!(app.view().scroll_line, first);
    // Esc restores the scroll position.
    app.handle_event(key(KC::Home)).expect("home");
    app.handle_event(ctrl_key('f')).expect("find");
    app.handle_event(key(KC::Char('n'))).expect("type");
    app.handle_event(key(KC::Esc)).expect("esc");
    assert_eq!(app.view().scroll_line, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn history_sends_only_the_viewport_rows_and_keeps_absolute_indices() {
    let (mut app, dir) = app();
    open_source_control(&mut app);
    let log = open_history(&mut app);
    let commits: Vec<Commit> = (1..=100).map(|n| commit(n, "c", false)).collect();
    respond(&mut app, &log, VcsReply::Log { skip: 0, commits });
    let overlay = app.view().overlay;
    // 100 commits x 3 lines + "Load more…".
    assert_eq!(overlay.sidebar_len(), 301);
    assert!(overlay.sidebar.len() < 60, "{}", overlay.sidebar.len());
    assert_eq!(overlay.sidebar_window_start, 0);
    // Move the selection down: the window follows and the selected
    // index stays absolute (first line of commit 20 = line 60).
    for _ in 0..20 {
        app.handle_event(key(KC::Down)).expect("down");
    }
    let overlay = app.view().overlay;
    assert_eq!(overlay.sidebar_selected, 60);
    let ws = overlay.sidebar_window_start;
    assert!(
        ws <= overlay.sidebar_scroll,
        "{ws} <= {}",
        overlay.sidebar_scroll
    );
    assert!(
        (ws..ws + overlay.sidebar.len()).contains(&60),
        "selected row is in the window"
    );
    // A click on the first visible row activates the commit drawn there.
    assert_eq!(overlay.sidebar_len(), 301);
    let _ = std::fs::remove_dir_all(&dir);
}
