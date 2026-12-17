//! S4 palette-index tests (doc `docs/architecture/lazy-explorer.md`
//! §3/§5): the generation-tagged batch lifecycle in `App` —
//! `begin_files_reindex`/`apply_files_batch`/`finish_files_reindex`,
//! sorted-dedupe append against the seed and mid-index watcher
//! patches, selection preservation across batch applies, the
//! truncation verdict, and the indexing state exposed through the
//! view overlay. Kept separate from `tests.rs`/`tests_lazy.rs`.

use std::path::PathBuf;

use tide_buffer_crop::CropBuffer;
use tide_markdown_pulldown::PulldownParser;
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, TerminalEvent};

use crate::App;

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

fn root() -> PathBuf {
    PathBuf::from("/root")
}

fn path(name: &str) -> PathBuf {
    root().join(name)
}

fn seeded(names: &[&str]) -> App<CropBuffer, PulldownParser> {
    make_app("start").with_files(names.iter().map(|name| path(name)).collect())
}

fn key(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(code, tide_terminal_api::Modifiers::from_bits(0)))
}

fn ctrl_p() -> TerminalEvent {
    TerminalEvent::Key(KE::press(
        KC::Char('p'),
        tide_terminal_api::Modifiers::CONTROL,
    ))
}

fn palette_items(app: &App<CropBuffer, PulldownParser>) -> Vec<String> {
    app.view()
        .overlay
        .palette
        .clone()
        .expect("palette open")
        .items
}

fn palette_selected_label(app: &App<CropBuffer, PulldownParser>) -> String {
    let palette = app.view().overlay.palette.clone().expect("palette open");
    palette
        .item(palette.selected)
        .expect("selected in window")
        .clone()
}

fn files_sorted(app: &App<CropBuffer, PulldownParser>) -> Vec<PathBuf> {
    // The sorted-ascending invariant the binary-search inserts rely on.
    let mut sorted = app.files.clone();
    sorted.sort();
    assert_eq!(app.files, sorted, "files must stay sorted ascending");
    app.files.clone()
}

#[test]
fn stale_batch_and_finish_are_dropped_without_state_change() {
    let mut app = seeded(&["a.md", "b.md"]);
    assert_eq!(app.files_generation(), 0, "legacy seed generation");
    assert!(!app.palette_indexing());

    app.begin_files_reindex(1, false);
    let before = app.files.clone();

    assert!(
        !app.apply_files_batch(2, vec![path("stale.md")]),
        "stale batch"
    );
    assert_eq!(app.files, before, "stale batch changes nothing");
    assert!(app.palette_indexing(), "stale batch must not end indexing");

    assert!(
        !app.finish_files_reindex(2, true),
        "stale finish must be dropped"
    );
    assert!(app.palette_indexing());
    assert!(!app.files_truncated(), "stale finish sets no verdict");

    assert!(app.apply_files_batch(1, vec![path("c.md")]));
    assert!(app.finish_files_reindex(1, false));
    assert!(!app.palette_indexing());
    assert_eq!(
        files_sorted(&app),
        [path("a.md"), path("b.md"), path("c.md")]
    );

    // A late batch from the pre-restart generation is stale too,
    // even after a newer generation has begun.
    app.begin_files_reindex(2, true);
    assert!(!app.apply_files_batch(1, vec![path("late.md")]));
    assert!(app.files.is_empty(), "gen-1 batch must not refill gen 2");
}

#[test]
fn batches_append_sorted_and_dedupe_against_seed_and_themselves() {
    // Seed deliberately unsorted: `begin_files_reindex` normalizes
    // a kept seed to the sorted invariant (the startup root
    // listing is directories-first, not path order).
    let mut app = seeded(&["b.md", "a.md"]);
    app.begin_files_reindex(1, false);
    assert_eq!(files_sorted(&app), [path("a.md"), path("b.md")]);

    // Unsorted batch with a seed duplicate and a within-batch
    // duplicate: both dedupe, the result stays sorted.
    assert!(app.apply_files_batch(
        1,
        vec![path("c.md"), path("a.md"), path("b.md"), path("c.md")],
    ));
    assert_eq!(
        files_sorted(&app),
        [path("a.md"), path("b.md"), path("c.md")]
    );

    // A later batch inserts in the middle, not just at the end.
    assert!(app.apply_files_batch(1, vec![path("a0.md")]));
    assert_eq!(
        files_sorted(&app),
        [path("a.md"), path("a0.md"), path("b.md"), path("c.md")]
    );
    assert!(app.palette_indexing(), "batches arrive mid-index");
}

#[test]
fn begin_clear_empties_and_resets_truncation() {
    let mut app = seeded(&["a.md"]);
    app.begin_files_reindex(1, false);
    assert!(app.finish_files_reindex(1, true));
    assert!(app.files_truncated());

    // Rescan restart: clear empties the list, restarts indexing,
    // and forgets the old truncation verdict.
    app.begin_files_reindex(2, true);
    assert!(app.files.is_empty());
    assert!(app.palette_indexing());
    assert!(!app.files_truncated());
    assert_eq!(app.files_generation(), 2);
}

#[test]
fn watcher_patches_during_indexing_dedupe_against_batches() {
    let mut app = seeded(&[]);
    app.begin_files_reindex(1, true);

    // Created before its batch arrives: the batch copy dedupes.
    app.index_file_created(&path("patched.md"));
    assert!(app.apply_files_batch(1, vec![path("patched.md"), path("walked.md")]));
    assert_eq!(files_sorted(&app), [path("patched.md"), path("walked.md")]);

    // Removed mid-index: gone, and a later duplicate removal is a
    // no-op. Indexing continues (patches never finish a crawl).
    app.index_file_removed(&path("patched.md"));
    app.index_file_removed(&path("patched.md"));
    assert_eq!(files_sorted(&app), [path("walked.md")]);
    assert!(app.palette_indexing());
}

#[test]
fn selection_preserved_by_path_across_batch_but_reset_on_typing() {
    let mut app = seeded(&["a.md", "b.md", "c.md"]);
    app.handle_event(ctrl_p()).expect("open palette");
    app.handle_event(key(KC::Down)).expect("select b.md");
    assert!(
        palette_selected_label(&app).ends_with("b.md"),
        "precondition"
    );

    // Index-driven updates must not yank the selection, even when
    // the batch inserts a match above the selected path.
    app.begin_files_reindex(1, false);
    assert!(palette_selected_label(&app).ends_with("b.md"));
    assert!(app.apply_files_batch(1, vec![path("a0.md"), path("d.md")]));
    assert!(
        palette_selected_label(&app).ends_with("b.md"),
        "selection preserved by path across batch apply"
    );
    let palette = app.view().overlay.palette.clone().expect("palette open");
    assert!(palette.indexing);
    assert_eq!(palette.indexed_files, 5);

    // User typing keeps today's reset behaviour: query "m" still
    // matches every path, and the selection returns to the first.
    app.handle_event(key(KC::Char('m'))).expect("type query");
    let palette = app.view().overlay.palette.clone().expect("palette open");
    assert_eq!(palette.selected, 0, "typing resets selection: {palette:?}");
}

#[test]
fn indexing_state_exposed_in_view_overlay() {
    let mut app = seeded(&["a.md", "b.md"]);
    app.handle_event(ctrl_p()).expect("open palette");
    let palette = app.view().overlay.palette.clone().expect("palette open");
    assert!(!palette.indexing, "legacy seed is not indexing");
    assert_eq!(palette.indexed_files, 2);

    // Beginning a reindex while open flips the overlay flag; a
    // batch grows `indexed_files` (the whole index, not the
    // filtered match count).
    app.begin_files_reindex(1, false);
    let palette = app.view().overlay.palette.clone().expect("palette open");
    assert!(palette.indexing);
    assert_eq!(palette.indexed_files, 2);

    assert!(app.apply_files_batch(1, vec![path("c.md")]));
    let palette = app.view().overlay.palette.clone().expect("palette open");
    assert!(palette.indexing);
    assert_eq!(palette.indexed_files, 3);

    assert!(app.finish_files_reindex(1, true));
    let palette = app.view().overlay.palette.clone().expect("palette open");
    assert!(!palette.indexing);
    assert_eq!(palette.indexed_files, 3);
    assert!(app.files_truncated());
}

#[test]
fn open_palette_during_indexing_shows_partial_results() {
    let mut app = seeded(&["a.md", "b.md"]);
    // Rescan-style clear: the palette opens over an empty partial
    // index and still reports indexing with zero files so far.
    app.begin_files_reindex(1, true);
    app.handle_event(ctrl_p()).expect("open palette");
    let palette = app.view().overlay.palette.clone().expect("palette open");
    assert!(palette.items.is_empty());
    assert!(palette.indexing);
    assert_eq!(palette.indexed_files, 0);

    // Batches stream matches into the open palette; typing over
    // the partial index filters what has arrived so far.
    assert!(app.apply_files_batch(1, vec![path("a.md"), path("b.md")]));
    assert_eq!(palette_items(&app).len(), 2);
    app.handle_event(key(KC::Char('b'))).expect("type b");
    let items = palette_items(&app);
    assert_eq!(items.len(), 1, "{items:?}");
    assert!(items[0].ends_with("b.md"), "{items:?}");

    // Enter on an empty filtered list stays a no-op while indexing.
    app.handle_event(key(KC::Char('z')))
        .expect("type z (no matches)");
    assert!(palette_items(&app).is_empty());
    let action = app.handle_event(key(KC::Enter)).expect("enter empty");
    assert_eq!(action, crate::Action::Redraw);
    assert!(
        app.is_palette_open(),
        "empty Enter must not close the palette"
    );
}

#[test]
fn finish_with_zero_files_clears_indexing() {
    let mut app = make_app("");
    app.begin_files_reindex(1, true);
    assert!(app.palette_indexing());
    assert!(app.finish_files_reindex(1, false));
    assert!(!app.palette_indexing());
    assert!(app.files.is_empty());
}

#[test]
fn a_long_palette_sends_only_the_visible_window_and_keeps_indices_absolute() {
    let names: Vec<String> = (0..500).map(|i| format!("f{i:04}.md")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut app = seeded(&refs);
    app.handle_event(ctrl_p()).expect("open");
    let palette = app.view().overlay.palette.clone().expect("palette");
    assert_eq!(palette.total, 500);
    assert!(
        palette.items.len() < 40,
        "only visible rows: {}",
        palette.items.len()
    );
    assert_eq!(palette.len(), 500);
    for _ in 0..300 {
        app.handle_event(key(KC::Down)).expect("down");
    }
    let palette = app.view().overlay.palette.clone().expect("palette");
    assert_eq!(palette.selected, 300);
    assert!(palette.window_start <= 300 && 300 < palette.window_start + palette.items.len());
    assert!(palette_selected_label(&app).ends_with("f0300.md"));
    // Enter opens the absolute selection, not a window-relative one.
    assert_eq!(
        palette
            .item(300)
            .map(String::as_str)
            .map(|s| s.ends_with("f0300.md")),
        Some(true)
    );
}
