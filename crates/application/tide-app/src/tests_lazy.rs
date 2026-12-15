//! S2 lazy-explorer tests (doc `docs/architecture/lazy-explorer.md`
//! §5/S2): the app-side outbox plumbing with a simulated worker —
//! tests drain requests and hand results back via `apply_dir_listing`,
//! exactly as the CLI pump will in S3. Kept separate from `tests.rs`
//! (which must stay unmodified for this slice).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use tide_buffer_crop::CropBuffer;
use tide_explorer::{
    DirListing, DirTruncation, ExplorerEntryKind, ExplorerTree, ListingEntry, NodeLoadState,
};
use tide_markdown_pulldown::PulldownParser;
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, TerminalEvent};

use crate::{App, DirListingRequest};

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

fn key(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(code, tide_terminal_api::Modifiers::from_bits(0)))
}

fn mouse_down(column: u16, row: u16) -> TerminalEvent {
    TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
        kind: tide_terminal_api::MouseEventKind::Down(tide_terminal_api::MouseButton::Left),
        column,
        row,
        modifiers: tide_terminal_api::Modifiers::from_bits(0),
    })
}

fn listing(parent: &Path, entries: &[(&str, bool)], truncation: DirTruncation) -> DirListing {
    DirListing {
        entries: entries
            .iter()
            .map(|(name, is_dir)| ListingEntry {
                path: parent.join(name),
                is_dir: *is_dir,
            })
            .collect(),
        truncation,
    }
}

/// Root-only lazy tree at `/root`: `src/` (Unloaded) + `README.md`.
fn lazy_root_tree() -> (PathBuf, ExplorerTree) {
    let root = PathBuf::from("/root");
    let tree = ExplorerTree::from_listing(
        root.clone(),
        &[
            ListingEntry {
                path: root.join("src"),
                is_dir: true,
            },
            ListingEntry {
                path: root.join("README.md"),
                is_dir: false,
            },
        ],
        DirTruncation::Complete,
    );
    (root, tree)
}

fn lazy_app() -> (PathBuf, App<CropBuffer, PulldownParser>) {
    let (root, tree) = lazy_root_tree();
    let app = make_app("start")
        .with_explorer(tree)
        .with_explorer_open(true);
    (root, app)
}

fn sidebar_texts(app: &App<CropBuffer, PulldownParser>) -> Vec<String> {
    app.view()
        .overlay
        .sidebar
        .iter()
        .map(|row| row.text())
        .collect()
}

fn unique_temp_dir(label: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let tick = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "tide-lazy-{label}-{}-{nanos}-{tick}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn expand_queues_exactly_one_request_and_dedupes() {
    let (root, mut app) = lazy_app();
    app.focus_explorer();
    // src/ is Unloaded: Right expands and queues one listing request.
    app.handle_event(key(KC::Right)).expect("expand src");
    let drained: Vec<DirListingRequest> = app.drain_dir_listing_requests();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].path, root.join("src"));
    assert_eq!(drained[0].request_id, 1, "ids start at 1");
    assert!(matches!(
        app.explorer_tree().unwrap().load_state(&root.join("src")),
        Some(NodeLoadState::Loading { request_id: 1 })
    ));
    // Expanding again while Loading queues nothing and reports the
    // in-flight id.
    app.handle_event(key(KC::Right)).expect("expand again");
    assert_eq!(app.request_listing(&root.join("src")), Some(1));
    assert!(app.drain_dir_listing_requests().is_empty());
}

#[test]
fn loaded_tree_expand_queues_nothing() {
    // Production full-snapshot trees are all Loaded: expanding must
    // stay instant and queue no work (byte-identical 1-lite world).
    let root = PathBuf::from("/root");
    let tree = ExplorerTree::build(
        root.clone(),
        [
            (root.join("src/main.rs"), false),
            (root.join("a.txt"), false),
        ],
    );
    let mut app = make_app("").with_explorer(tree).with_explorer_open(true);
    app.focus_explorer();
    app.handle_event(key(KC::Right)).expect("expand loaded src");
    assert!(app.drain_dir_listing_requests().is_empty());
    assert!(sidebar_texts(&app).iter().any(|t| t.contains("main.rs")));
}

#[test]
fn stale_apply_is_dropped_without_state_change() {
    let (root, mut app) = lazy_app();
    let src = root.join("src");
    app.focus_explorer();
    app.handle_event(key(KC::Right)).expect("expand src");
    let [first] = app.drain_dir_listing_requests().try_into().unwrap();
    // Watcher-style invalidation supersedes the in-flight id.
    assert!(app.invalidate_dir(&src));
    let [second] = app.drain_dir_listing_requests().try_into().unwrap();
    assert_ne!(first.request_id, second.request_id);
    let before = sidebar_texts(&app);
    // The stale completion is dropped silently.
    let accepted = app.apply_dir_listing(
        &src,
        Ok(listing(&src, &[("x.txt", false)], DirTruncation::Complete)),
        first.request_id,
    );
    assert!(!accepted);
    assert_eq!(sidebar_texts(&app), before);
    // The current id lands.
    assert!(app.apply_dir_listing(
        &src,
        Ok(listing(&src, &[("x.txt", false)], DirTruncation::Complete)),
        second.request_id,
    ));
    assert!(sidebar_texts(&app).iter().any(|t| t.contains("x.txt")));
}

#[test]
fn collapse_during_loading_caches_the_result() {
    let (root, mut app) = lazy_app();
    let src = root.join("src");
    app.focus_explorer();
    app.handle_event(key(KC::Right)).expect("expand src");
    let [req] = app.drain_dir_listing_requests().try_into().unwrap();
    app.handle_event(key(KC::Left))
        .expect("collapse src mid-load");
    // Collapsing does not cancel: the result still lands (cached
    // under the collapsed dir).
    assert!(app.apply_dir_listing(
        &src,
        Ok(listing(&src, &[("lib.rs", false)], DirTruncation::Complete)),
        req.request_id,
    ));
    assert!(!sidebar_texts(&app).iter().any(|t| t.contains("lib.rs")));
    // Re-expanding finds Loaded children instantly, queues nothing.
    app.handle_event(key(KC::Right)).expect("re-expand src");
    assert!(sidebar_texts(&app).iter().any(|t| t.contains("lib.rs")));
    assert!(app.drain_dir_listing_requests().is_empty());
}

#[test]
fn loading_row_renders_and_is_selectable_but_inert() {
    let (root, mut app) = lazy_app();
    app.focus_explorer();
    app.handle_event(key(KC::Right)).expect("expand src");
    let _ = app.drain_dir_listing_requests();
    // Loading row: guide indent + "…", no active/modified flags.
    let rows = &app.view().overlay.sidebar;
    let loading_row = rows
        .iter()
        .find(|row| row.text().contains('…'))
        .expect("loading row drawn");
    assert_eq!(loading_row.text(), "  …");
    assert!(!loading_row.is_dir && !loading_row.is_active && !loading_row.is_modified);
    // Q1 default: keyboard may rest on the synthetic row...
    app.handle_event(key(KC::Down))
        .expect("down onto loading row");
    assert_eq!(app.view().overlay.sidebar_selected, 1);
    assert_eq!(
        app.selected_explorer_entry().unwrap().kind,
        ExplorerEntryKind::Loading
    );
    // ...but Enter only reports, and Left/Right are no-ops on it.
    app.handle_event(key(KC::Enter))
        .expect("activate loading row");
    assert_eq!(app.status(), "Loading…");
    app.handle_event(key(KC::Right))
        .expect("right on loading row");
    app.handle_event(key(KC::Left))
        .expect("left on loading row");
    assert!(app.drain_dir_listing_requests().is_empty());
    assert!(matches!(
        app.explorer_tree().unwrap().load_state(&root.join("src")),
        Some(NodeLoadState::Loading { .. })
    ));
}

#[test]
fn selection_preserved_by_path_when_listing_inserts_above() {
    let root = PathBuf::from("/root");
    let tree = ExplorerTree::from_listing(
        root.clone(),
        &[
            ListingEntry {
                path: root.join("mid"),
                is_dir: true,
            },
            ListingEntry {
                path: root.join("zzz.txt"),
                is_dir: false,
            },
        ],
        DirTruncation::Complete,
    );
    let mut app = make_app("").with_explorer(tree).with_explorer_open(true);
    app.focus_explorer();
    app.handle_event(key(KC::Right)).expect("expand mid");
    let [req] = app.drain_dir_listing_requests().try_into().unwrap();
    // Visible: [mid, Loading, zzz.txt]; rest selection on zzz.txt.
    app.handle_event(key(KC::Down)).expect("down");
    app.handle_event(key(KC::Down)).expect("down");
    assert_eq!(app.view().overlay.sidebar_selected, 2);
    app.explorer_hover = Some(0);
    // Two children land above zzz.txt: selection must follow the
    // path to its new index 3, not stay clamped at 2.
    assert!(app.apply_dir_listing(
        &root.join("mid"),
        Ok(listing(
            &root.join("mid"),
            &[("b.txt", false), ("a.txt", false)],
            DirTruncation::Complete,
        )),
        req.request_id,
    ));
    assert_eq!(app.view().overlay.sidebar_selected, 3);
    assert_eq!(
        app.selected_explorer_entry().unwrap().path,
        root.join("zzz.txt")
    );
    assert_eq!(app.explorer_hovered(), None, "hover cleared on apply");
}

#[test]
fn selection_falls_back_to_clamp_when_selected_row_vanishes() {
    let (root, mut app) = lazy_app();
    let src = root.join("src");
    app.focus_explorer();
    app.handle_event(key(KC::Right)).expect("expand src");
    let [req] = app.drain_dir_listing_requests().try_into().unwrap();
    // Rest on the Loading row (index 1); it ceases to exist when the
    // listing lands, so the index clamps to the first child.
    app.handle_event(key(KC::Down))
        .expect("down onto loading row");
    assert!(app.apply_dir_listing(
        &src,
        Ok(listing(&src, &[("lib.rs", false)], DirTruncation::Complete)),
        req.request_id,
    ));
    assert_eq!(app.view().overlay.sidebar_selected, 1);
    assert_eq!(
        app.selected_explorer_entry().unwrap().path,
        src.join("lib.rs")
    );
}

#[test]
fn error_row_activate_retries_with_a_new_id() {
    let (root, mut app) = lazy_app();
    let src = root.join("src");
    app.focus_explorer();
    app.handle_event(key(KC::Right)).expect("expand src");
    let [req] = app.drain_dir_listing_requests().try_into().unwrap();
    assert!(app.apply_dir_listing(&src, Err("boom".to_owned()), req.request_id));
    let texts = sidebar_texts(&app);
    assert!(texts.iter().any(|t| t.contains("⚠ boom")), "{texts:?}");
    assert!(matches!(
        app.explorer_tree().unwrap().load_state(&src),
        Some(NodeLoadState::Error { .. })
    ));
    app.handle_event(key(KC::Down))
        .expect("down onto error row");
    app.handle_event(key(KC::Enter))
        .expect("retry from error row");
    let retried = app.drain_dir_listing_requests();
    assert_eq!(retried.len(), 1);
    assert_eq!(retried[0].path, src);
    assert_ne!(retried[0].request_id, req.request_id);
    assert!(matches!(
        app.explorer_tree().unwrap().load_state(&src),
        Some(NodeLoadState::Loading { request_id }) if *request_id == retried[0].request_id
    ));
}

#[test]
fn mouse_click_on_error_row_retries_without_moving_selection() {
    let (root, mut app) = lazy_app();
    let src = root.join("src");
    app.focus_explorer();
    app.handle_event(key(KC::Right)).expect("expand src");
    let [req] = app.drain_dir_listing_requests().try_into().unwrap();
    assert!(app.apply_dir_listing(&src, Err("boom".to_owned()), req.request_id));
    // Rows: header 0, src/ 1, Error 2, README.md 3. Selection is on
    // src/ (index 0); clicking the Error row must not move it.
    app.handle_event(mouse_down(0, 2)).expect("click error row");
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    assert_eq!(app.focus(), crate::PaneFocus::Explorer);
    let retried = app.drain_dir_listing_requests();
    assert_eq!(retried.len(), 1);
    assert_eq!(retried[0].path, src);
    assert_ne!(retried[0].request_id, req.request_id);
}

#[test]
fn truncated_row_activate_sets_status() {
    let root = PathBuf::from("/root");
    let tree = ExplorerTree::from_listing(
        root.clone(),
        &[ListingEntry {
            path: root.join("a.txt"),
            is_dir: false,
        }],
        DirTruncation::Truncated { omitted: Some(3) },
    );
    let mut app = make_app("").with_explorer(tree).with_explorer_open(true);
    let rows = &app.view().overlay.sidebar;
    assert!(
        rows.iter().any(|r| r.text() == "… 3 more"),
        "{:?}",
        sidebar_texts(&app)
    );
    let trailer = rows.last().unwrap();
    assert!(!trailer.is_active && !trailer.is_modified && !trailer.is_dir);
    app.focus_explorer();
    app.handle_event(key(KC::End)).expect("end onto trailer");
    app.handle_event(key(KC::Enter)).expect("activate trailer");
    assert_eq!(app.status(), "3 more entries in /root not shown");
}

#[test]
fn reveal_chain_across_three_landings() {
    let dir = unique_temp_dir("reveal-chain");
    let deep = dir.join("a/b/c/deep.md");
    std::fs::create_dir_all(dir.join("a/b/c")).expect("mkdirs");
    std::fs::write(&deep, "deep body").expect("write deep");
    let tree = ExplorerTree::from_listing(
        dir.clone(),
        &[ListingEntry {
            path: dir.join("a"),
            is_dir: true,
        }],
        DirTruncation::Complete,
    );
    let mut app = make_app("start")
        .with_explorer(tree)
        .with_explorer_open(true);
    // Open the deep file: buffer switches immediately; the sidebar
    // reveal is resumable, one ancestor listing per landing.
    let opened = app.open_file(deep.clone()).expect("open deep");
    assert!(opened);
    assert_eq!(app.buffer_text(), "deep body");
    assert_eq!(app.pending_reveal.as_deref(), Some(deep.as_path()));
    let [req_a] = app.drain_dir_listing_requests().try_into().unwrap();
    assert_eq!(req_a.path, dir.join("a"));

    assert!(app.apply_dir_listing(
        &req_a.path,
        Ok(listing(
            &dir.join("a"),
            &[("b", true)],
            DirTruncation::Complete
        )),
        req_a.request_id,
    ));
    let [req_b] = app.drain_dir_listing_requests().try_into().unwrap();
    assert_eq!(req_b.path, dir.join("a/b"));

    assert!(app.apply_dir_listing(
        &req_b.path,
        Ok(listing(
            &dir.join("a/b"),
            &[("c", true)],
            DirTruncation::Complete
        )),
        req_b.request_id,
    ));
    let [req_c] = app.drain_dir_listing_requests().try_into().unwrap();
    assert_eq!(req_c.path, dir.join("a/b/c"));

    assert!(app.apply_dir_listing(
        &req_c.path,
        Ok(listing(
            &dir.join("a/b/c"),
            &[("deep.md", false)],
            DirTruncation::Complete,
        )),
        req_c.request_id,
    ));
    assert_eq!(app.pending_reveal, None);
    assert!(app.drain_dir_listing_requests().is_empty());
    // All ancestors expanded, target visible, selection unmoved.
    assert!(
        app.visible_explorer_entries()
            .iter()
            .any(|e| e.path == deep)
    );
    assert_eq!(app.view().overlay.sidebar_selected, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reveal_of_outside_root_path_does_nothing() {
    let (root, mut app) = lazy_app();
    let outside_dir = unique_temp_dir("reveal-outside");
    let outside = outside_dir.join("x.md");
    std::fs::write(&outside, "x").expect("write outside");
    assert!(app.open_file(outside).expect("open outside file"));
    assert_eq!(app.pending_reveal, None);
    assert!(app.drain_dir_listing_requests().is_empty());
    assert!(app.explorer_expansion().expanded_paths().is_empty());
    let _ = root;
    let _ = std::fs::remove_dir_all(&outside_dir);
}

#[test]
fn invalidate_unloaded_is_ignored_and_loaded_queues() {
    let (root, mut app) = lazy_app();
    assert!(
        !app.invalidate_dir(&root.join("src")),
        "Unloaded: nothing to invalidate, no request queued"
    );
    assert!(app.drain_dir_listing_requests().is_empty());

    let tree = ExplorerTree::build(
        root.clone(),
        [
            (root.join("src/main.rs"), false),
            (root.join("a.txt"), false),
        ],
    );
    let mut loaded_app = make_app("").with_explorer(tree);
    assert!(loaded_app.invalidate_dir(&root.join("src")));
    let queued = loaded_app.drain_dir_listing_requests();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].path, root.join("src"));
    assert!(matches!(
        loaded_app
            .explorer_tree()
            .unwrap()
            .load_state(&root.join("src")),
        Some(NodeLoadState::Loading { .. })
    ));
}

#[test]
fn root_relist_via_invalidate_and_root_fail_keeps_roots() {
    let (root, mut app) = lazy_app();
    assert!(app.invalidate_dir(&root));
    let [req] = app.drain_dir_listing_requests().try_into().unwrap();
    assert_eq!(
        app.explorer_tree().unwrap().root_loading_id(),
        Some(req.request_id)
    );
    // S1 root-fail reality: a matching failure only clears the
    // pending root id; stale roots stay.
    assert!(app.apply_dir_listing(&root, Err("nope".to_owned()), req.request_id));
    assert_eq!(app.explorer_tree().unwrap().root_loading_id(), None);
    assert!(sidebar_texts(&app).iter().any(|t| t.contains("README.md")));

    // A fresh root invalidation + successful listing replaces roots.
    assert!(app.invalidate_dir(&root));
    let [req2] = app.drain_dir_listing_requests().try_into().unwrap();
    assert!(app.apply_dir_listing(
        &root,
        Ok(listing(
            &root,
            &[("new.txt", false)],
            DirTruncation::Complete
        )),
        req2.request_id,
    ));
    let texts = sidebar_texts(&app);
    assert!(texts.iter().any(|t| t.contains("new.txt")));
    assert!(!texts.iter().any(|t| t.contains("README.md")));
}

#[test]
fn with_explorer_clears_outbox_and_pending_reveal() {
    let (root, mut app) = lazy_app();
    app.focus_explorer();
    app.handle_event(key(KC::Right))
        .expect("expand src queues a request");
    app.begin_reveal(&root.join("src/deep.md"));
    assert!(app.pending_reveal.is_some());
    let tree = ExplorerTree::build(
        root.clone(),
        [
            (root.join("src/main.rs"), false),
            (root.join("a.txt"), false),
        ],
    );
    // Wholesale replacement is now the `with_explorer` builder (the
    // former wholesale-replacement shim is deleted): a fresh
    // tree retires queued listings and any pending reveal aimed at
    // the old one.
    app = app.with_explorer(tree);
    assert_eq!(app.pending_reveal, None);
    assert!(app.drain_dir_listing_requests().is_empty());
}

#[test]
fn relist_sweep_relists_expanded_descendants_stranded_by_parent_splice() {
    // REVIEW #1: a parent re-list recreates expanded child dirs as
    // fresh `Unloaded` nodes. The accepted listing must sweep new
    // requests for them (cascading level by level) instead of
    // leaving synthetic `Loading…` rows stranded forever.
    let (root, mut app) = lazy_app();
    let src = root.join("src");
    let sub = src.join("sub");
    app.focus_explorer();
    app.handle_event(key(KC::Right)).expect("expand src");
    let [src_req] = app.drain_dir_listing_requests().try_into().unwrap();
    assert!(app.apply_dir_listing(
        &src,
        Ok(listing(
            &src,
            &[("sub", true), ("a.txt", false)],
            DirTruncation::Complete
        )),
        src_req.request_id,
    ));
    app.set_explorer_dir_expanded(&sub, true);
    let [sub_req] = app.drain_dir_listing_requests().try_into().unwrap();
    assert!(app.apply_dir_listing(
        &sub,
        Ok(listing(
            &sub,
            &[("deep.txt", false)],
            DirTruncation::Complete
        )),
        sub_req.request_id,
    ));
    assert!(sidebar_texts(&app).iter().any(|t| t.contains("deep.txt")));

    // Single-dir trigger: `src` is re-listed and `sub` is recreated
    // `Unloaded` while still expanded. The landing must queue a
    // fresh listing for `sub`.
    assert!(app.invalidate_dir(&src));
    let [relist] = app.drain_dir_listing_requests().try_into().unwrap();
    assert!(app.apply_dir_listing(
        &src,
        Ok(listing(
            &src,
            &[("sub", true), ("a.txt", false), ("new.txt", false)],
            DirTruncation::Complete
        )),
        relist.request_id,
    ));
    let swept: Vec<DirListingRequest> = app.drain_dir_listing_requests();
    assert_eq!(swept.len(), 1, "sweep re-requests stranded sub: {swept:?}");
    assert_eq!(swept[0].path, sub);
    assert!(app.apply_dir_listing(
        &sub,
        Ok(listing(
            &sub,
            &[("deep.txt", false)],
            DirTruncation::Complete
        )),
        swept[0].request_id,
    ));
    assert!(sidebar_texts(&app).iter().any(|t| t.contains("deep.txt")));

    // Rescan trigger: root is re-listed first (FIFO), splicing over
    // the descendant nodes the queued src/sub results were for, so
    // those results go stale. The sweep must re-request level by
    // level until the expanded subtree is loaded again.
    assert_eq!(app.invalidate_loaded_dirs(), 3, "root + src + sub");
    let queued: Vec<DirListingRequest> = app.drain_dir_listing_requests();
    assert_eq!(queued.len(), 3);
    let (root_req, stale_src_req, _stale_sub_req) =
        (queued[0].clone(), queued[1].clone(), queued[2].clone());
    assert_eq!(root_req.path, root);
    assert!(app.apply_dir_listing(
        &root,
        Ok(listing(
            &root,
            &[("src", true), ("README.md", false)],
            DirTruncation::Complete
        )),
        root_req.request_id,
    ));
    // The pre-splice src result is stale-dropped by id…
    assert!(!app.apply_dir_listing(
        &src,
        Ok(listing(&src, &[("sub", true)], DirTruncation::Complete)),
        stale_src_req.request_id,
    ));
    // …and the sweep queued a fresh src request instead.
    let swept: Vec<DirListingRequest> = app.drain_dir_listing_requests();
    assert_eq!(swept.len(), 1, "root landing sweeps src: {swept:?}");
    assert_eq!(swept[0].path, src);
    assert!(app.apply_dir_listing(
        &src,
        Ok(listing(
            &src,
            &[("sub", true), ("a.txt", false)],
            DirTruncation::Complete
        )),
        swept[0].request_id,
    ));
    let swept: Vec<DirListingRequest> = app.drain_dir_listing_requests();
    assert_eq!(swept.len(), 1, "src landing sweeps sub: {swept:?}");
    assert_eq!(swept[0].path, sub);
    assert!(app.apply_dir_listing(
        &sub,
        Ok(listing(
            &sub,
            &[("deep.txt", false)],
            DirTruncation::Complete
        )),
        swept[0].request_id,
    ));
    assert!(app.drain_dir_listing_requests().is_empty());
    assert!(
        sidebar_texts(&app).iter().any(|t| t.contains("deep.txt")),
        "expanded subtree fully restored: {:?}",
        sidebar_texts(&app)
    );
}
