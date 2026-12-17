//! Off-thread render tests (`docs/architecture/off-thread.md` §6
//! slices 1–3): the App-side outbox with a simulated worker —
//! drain via `drain_render_request`, hand results back via
//! `apply_render_result`, exactly as the CLI pump does. Slice 1
//! exercised `submit_render`/`apply_render_result` directly; slice
//! 2 additionally drives the live `refresh` submission above the
//! 512 KiB threshold, the force-sync sites, and the lag budget;
//! slice 3 (§3.5) removes the image gate — loader-wired Auto/
//! HalfBlock/Card documents all submit, and the shared image
//! resolver rides the request so the (simulated) worker resolves
//! pixels against its fresh parse.
//! Kept separate from `tests.rs` (which must stay unmodified).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tide_buffer_api::TextBuffer;
use tide_buffer_crop::CropBuffer;
use tide_hit_test::SourceIndex;
use tide_layout::{LayoutCache, LayoutOptions};
use tide_markdown_api::MarkdownParser;
use tide_markdown_pulldown::PulldownParser;
use tide_render_model::DecodedPixels;
use tide_terminal_api::TerminalEvent;
use tide_types::Revision;

use crate::view::OFF_THREAD_MIN_SOURCE_BYTES;
use crate::{Action, App, ImageLoader, RenderOutcome, RenderRequest, RenderResult};

fn make_app(source: &str) -> App<CropBuffer, PulldownParser> {
    make_app_at(source, None)
}

fn make_app_at(source: &str, path: Option<PathBuf>) -> App<CropBuffer, PulldownParser> {
    App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        path,
        40,
        10,
    )
    .expect("app")
}

/// A Markdown source comfortably above the 4 MiB offload threshold
/// (many short lines, so windowed layout activates).
fn large_markdown() -> String {
    let mut source = String::from("# Title\n\n");
    while source.len() < OFF_THREAD_MIN_SOURCE_BYTES + 100 * 1024 {
        source.push_str("some words here\n");
    }
    source
}

fn make_enabled_app(source: &str) -> App<CropBuffer, PulldownParser> {
    make_app(source).with_render_offload(true)
}

/// Builds the outcome the bootstrap worker would produce for
/// `source` at `revision` with a 40-cell layout (real parser +
/// layout cache + hit-test index, as in `RenderService::render`).
fn outcome_for(source: &str, revision: Revision, cursor: usize) -> RenderOutcome {
    let document = PulldownParser::new()
        .parse(source, revision)
        .expect("parse");
    let mut cache = LayoutCache::new();
    let model = cache.layout_cached(
        &document,
        source,
        Some(cursor),
        LayoutOptions::new(40),
        None,
        0,
    );
    let source_index = SourceIndex::build(&model);
    RenderOutcome {
        document,
        model,
        source_index,
        height_index: None,
    }
}

/// Submits a render for the app's current buffer (as slice 2's
/// `refresh` will) and drains the queued request.
fn submit_and_drain(app: &mut App<CropBuffer, PulldownParser>) -> RenderRequest {
    let source: Arc<str> = Arc::from(app.buffer_text());
    app.submit_render(app.buffer.revision(), source, LayoutOptions::new(40));
    app.drain_render_request().expect("queued request")
}

#[test]
fn drain_empty_and_stats_zero_by_default() {
    let mut app = make_app("# hi");
    assert!(app.drain_render_request().is_none());
    assert_eq!(
        app.render_stats(),
        crate::RenderStats {
            submitted: 0,
            applied: 0,
            dropped_stale: 0,
            forced_sync: 0,
        }
    );
    // Plan perf-and-bugs-2 D1: 4 MiB (worker round trip costs more
    // than sync layout below that; see the constant's doc comment).
    assert_eq!(OFF_THREAD_MIN_SOURCE_BYTES, 4 * 1024 * 1024);
}

#[test]
fn submit_queues_depth1_request_and_drain_takes_it() {
    let loader: ImageLoader = Arc::new(|_, _, _| Err("no loader".to_owned()));
    let mut app = make_app("# hi").with_image_loader(loader);
    let source: Arc<str> = Arc::from(app.buffer_text());
    let mut options = LayoutOptions::new(40);
    // §3.5 slice 3: options ride a request untouched (no clearing
    // at submit — production submits an empty map plus the shared
    // resolver, which the worker fills from its own parse).
    options.images.insert(
        "i.png".to_owned(),
        DecodedPixels {
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 255],
        },
    );
    app.submit_render(app.buffer.revision(), source, options);
    let request = app.drain_render_request().expect("queued request");
    assert_eq!(request.request_id, 1, "ids start at 1");
    assert_eq!(request.revision, app.buffer.revision());
    assert_eq!(&*request.source, "# hi");
    assert_eq!(request.cursor, Some(0));
    assert_eq!(
        request.options.images.len(),
        1,
        "submitted images are no longer cleared (§3.5 slice 3)"
    );
    assert!(
        request.image_resolver.is_some(),
        "shared resolver rides the request (§3.5 slice 3)"
    );
    // Depth 1: the take emptied the outbox; the pending render
    // stays until its result is applied.
    assert!(app.drain_render_request().is_none());
    assert_eq!(app.render_stats().submitted, 1);
}

#[test]
fn apply_with_stale_id_dropped_then_current_applies() {
    let mut app = make_app("# hi");
    let request = submit_and_drain(&mut app);
    let revision = app.buffer.revision();
    let stale = RenderResult {
        request_id: request.request_id + 999,
        revision,
        result: Ok(outcome_for("# hi", revision, 0)),
    };
    assert!(!app.apply_render_result(stale).expect("apply"));
    assert_eq!(app.render_stats().dropped_stale, 1);
    assert_eq!(app.render_stats().applied, 0);

    let current = RenderResult {
        request_id: request.request_id,
        revision,
        result: Ok(outcome_for("# hi", revision, 0)),
    };
    assert!(app.apply_render_result(current).expect("apply"));
    assert_eq!(app.render_stats().applied, 1);
    assert_eq!(app.model.revision, revision);
}

#[test]
fn apply_with_stale_badge_epoch_dropped() {
    let mut app = make_app("# hi");
    let request = submit_and_drain(&mut app);
    let revision = app.buffer.revision();
    app.badges.epoch = app.badges.epoch.saturating_add(1);
    let stale = RenderResult {
        request_id: request.request_id,
        revision,
        result: Ok(outcome_for("# hi", revision, 0)),
    };
    assert!(!app.apply_render_result(stale).expect("apply"));
    assert_eq!(app.render_stats().dropped_stale, 1);
    assert_eq!(app.render_stats().applied, 0);
}

#[test]
fn recover_lost_render_force_syncs_only_for_sent_request() {
    let mut app = make_enabled_app(&large_markdown());
    // Request still sitting unsent in the outbox: nothing lost yet,
    // recovery must not fire (the pump respawns and resends it).
    let source: Arc<str> = Arc::from(app.buffer_text());
    app.submit_render(app.buffer.revision(), source, LayoutOptions::new(40));
    assert!(!app.recover_lost_render().expect("recover"), "unsent kept");

    // Once drained (sent to a worker that then dies), recovery runs
    // one synchronous refresh and clears pending.
    let _ = app.drain_render_request().expect("drain");
    let before = app.render_stats().forced_sync;
    assert!(
        app.recover_lost_render().expect("recover"),
        "sent recovered"
    );
    assert_eq!(app.render_stats().forced_sync, before + 1);
    assert_eq!(app.model.revision, app.buffer.revision());
    assert!(
        !app.recover_lost_render().expect("recover"),
        "pending cleared"
    );
}

#[test]
fn apply_with_stale_revision_dropped() {
    let mut app = make_app("# hi");
    let request = submit_and_drain(&mut app);
    let future = Revision(app.buffer.revision().0 + 1);
    let stale = RenderResult {
        request_id: request.request_id,
        revision: future,
        result: Ok(outcome_for("# hi", future, 0)),
    };
    assert!(!app.apply_render_result(stale).expect("apply"));
    assert_eq!(app.render_stats().dropped_stale, 1);
    assert_eq!(app.render_stats().applied, 0);
}

#[test]
fn apply_without_pending_dropped() {
    // No render was ever submitted, so no render is pending and
    // any result — even with the current revision — is dropped
    // with no state or status change.
    let mut app = make_app("# hi");
    let revision = app.buffer.revision();
    let status_before = app.status().to_owned();
    let unsolicited = RenderResult {
        request_id: 1,
        revision,
        result: Ok(outcome_for("# hi", revision, 0)),
    };
    assert!(!app.apply_render_result(unsolicited).expect("apply"));
    assert_eq!(app.render_stats().dropped_stale, 1);
    assert_eq!(app.status(), status_before);
}

#[test]
fn apply_ok_preserves_transient_status() {
    let mut app = make_app("# hi");
    let request = submit_and_drain(&mut app);
    let revision = app.buffer.revision();
    // A caller-set transient status after submission must survive
    // the late apply (doc fact 7 / §3.3).
    app.status = "saved ok".to_owned();
    let result = RenderResult {
        request_id: request.request_id,
        revision,
        result: Ok(outcome_for("# hi", revision, 0)),
    };
    assert!(app.apply_render_result(result.clone()).expect("apply"));
    assert_eq!(app.status(), "saved ok");
    // Pending cleared: a second completion with the same id drops.
    assert!(!app.apply_render_result(result).expect("apply"));
}

#[test]
fn apply_ok_resets_untouched_status_to_default() {
    let mut app = make_app("# one\nsecond\n");
    let request = submit_and_drain(&mut app);
    let revision = app.buffer.revision();
    let submitted_status = app.status().to_owned();
    // Move the cursor without touching the status text: the
    // untouched submitted status resets to the new default on apply.
    app.cursor = 7;
    let result = RenderResult {
        request_id: request.request_id,
        revision,
        result: Ok(outcome_for("# one\nsecond\n", revision, 0)),
    };
    assert!(app.apply_render_result(result).expect("apply"));
    assert_ne!(app.status(), submitted_status);
    assert_eq!(app.status(), app.default_status());
}

#[test]
fn apply_err_falls_back_sync_and_sets_status() {
    let mut app = make_app("# hi");
    let request = submit_and_drain(&mut app);
    // A worker Err at the submitted revision takes the §3.3
    // fallback: clear pending, sync-refresh, then set the status.
    let result = RenderResult {
        request_id: request.request_id,
        revision: request.revision,
        result: Err("render panicked".to_owned()),
    };
    assert!(app.apply_render_result(result).expect("apply"));
    assert_eq!(app.status(), "render failed, recomputed: render panicked");
    assert_eq!(app.model.revision, app.buffer.revision());
    assert_eq!(app.render_stats().forced_sync, 1);
    assert_eq!(app.render_stats().applied, 0);
    // Pending cleared by the fallback: a retry drops as stale.
    let retry = RenderResult {
        request_id: request.request_id,
        revision: app.buffer.revision(),
        result: Err("render panicked".to_owned()),
    };
    assert!(!app.apply_render_result(retry).expect("apply"));
}

#[test]
fn apply_width_changed_during_flight_dropped() {
    let mut app = make_app("# hi");
    let request = submit_and_drain(&mut app);
    let revision = app.buffer.revision();
    app.width = 80;
    let result = RenderResult {
        request_id: request.request_id,
        revision,
        result: Ok(outcome_for("# hi", revision, 0)),
    };
    assert!(!app.apply_render_result(result).expect("apply"));
    assert_eq!(app.render_stats().dropped_stale, 1);
}

#[test]
fn eligibility_predicate_threshold_and_gates() {
    // Disabled (default): never offloads, at any size.
    let app = make_app("# hi");
    let other = Revision(app.buffer.revision().0 + 1);
    assert!(!app.should_offload(other, OFF_THREAD_MIN_SOURCE_BYTES, false, false));

    // Enabled: exactly at the threshold offloads (no loader wired,
    // Markdown, revision changed, no lag breach); below it does not.
    let app = make_enabled_app("# hi");
    let len = app.buffer.byte_len();
    let current = app.buffer.revision();
    let other = Revision(current.0 + 1);
    assert!(
        app.should_offload(other, OFF_THREAD_MIN_SOURCE_BYTES, false, false),
        "at threshold"
    );
    assert!(
        !app.should_offload(other, OFF_THREAD_MIN_SOURCE_BYTES - 1, false, false),
        "below threshold"
    );
    assert!(
        !app.should_offload(other, len, false, false),
        "small source"
    );
    assert!(
        !app.should_offload(other, OFF_THREAD_MIN_SOURCE_BYTES, true, false),
        "plain-text"
    );
    assert!(
        !app.should_offload(other, OFF_THREAD_MIN_SOURCE_BYTES, false, true),
        "image-preview"
    );
    assert!(
        !app.should_offload(current, OFF_THREAD_MIN_SOURCE_BYTES, false, false),
        "no edit"
    );

    // §3.5 slice 3: the image gate is GONE — a wired loader in
    // Auto (default), HalfBlock, or Card mode all offload at
    // threshold (the shared resolver rides the request; the
    // worker resolves pixels). Loader-none offloads too (asserted
    // above). The plain-text / image-preview terms above remain.
    let loader: ImageLoader = Arc::new(|_, _, _| Err("no loader".to_owned()));
    let mut app = make_enabled_app("# hi").with_image_loader(loader);
    assert!(
        app.should_offload(other, OFF_THREAD_MIN_SOURCE_BYTES, false, false),
        "Auto mode with loader submits (§3.5 slice 3)"
    );
    app.config.editor.image_mode = "halfblock".to_owned();
    assert!(
        app.should_offload(other, OFF_THREAD_MIN_SOURCE_BYTES, false, false),
        "HalfBlock mode with loader submits (§3.5 slice 3)"
    );
    app.config.editor.image_mode = "card".to_owned();
    assert!(
        app.should_offload(other, OFF_THREAD_MIN_SOURCE_BYTES, false, false),
        "Card mode with loader submits"
    );
    // Image-preview force-sync remains (a different mode flag,
    // untouched by slice 3).
    assert!(
        !app.should_offload(other, OFF_THREAD_MIN_SOURCE_BYTES, false, true),
        "image-preview still never submits"
    );
}

#[test]
fn enabled_large_edit_submits_refresh_and_apply_adopts() {
    let mut app = make_enabled_app(&large_markdown());
    let applied_before = app.model.revision;
    app.insert_text("x").expect("insert");
    // Echo deferred: the edit is in the buffer, the model still
    // carries the previous revision, and one request is queued.
    assert_ne!(app.buffer.revision(), applied_before);
    assert_eq!(app.model.revision, applied_before);
    assert_eq!(app.render_stats().submitted, 1);
    let request = app.drain_render_request().expect("queued request");
    assert_eq!(request.revision, app.buffer.revision());
    assert!(request.source.len() >= OFF_THREAD_MIN_SOURCE_BYTES);
    // Production submission carries no pixels itself (the app has
    // not parsed); with no loader wired there is also no resolver
    // (§3.5 slice 3 no-loader parity: worker cards every image).
    assert!(request.options.images.is_empty(), "no pixels submitted");
    assert!(request.image_resolver.is_none(), "no loader wired");
    // The stale frame still draws (cursor clamps, never panics).
    let _ = app.view();

    let result = RenderResult {
        request_id: request.request_id,
        revision: request.revision,
        result: Ok(outcome_for(
            &app.buffer_text(),
            request.revision,
            app.cursor_byte(),
        )),
    };
    assert!(app.apply_render_result(result).expect("apply"));
    assert_eq!(app.model.revision, app.buffer.revision());
    assert_eq!(app.render_stats().applied, 1);
}

#[test]
fn disabled_and_below_threshold_and_plain_edits_never_submit() {
    // Disabled (the default): a large edit stays synchronous.
    let mut app = make_app(&large_markdown());
    app.insert_text("x").expect("insert");
    assert_eq!(app.render_stats().submitted, 0);
    assert_eq!(app.model.revision, app.buffer.revision());
    assert!(app.drain_render_request().is_none());

    // Enabled but below the threshold: synchronous.
    let mut app = make_enabled_app("# hi\n");
    app.insert_text("x").expect("insert");
    assert_eq!(app.render_stats().submitted, 0);
    assert_eq!(app.model.revision, app.buffer.revision());
    assert!(app.drain_render_request().is_none());

    // Plain (code) documents never offload, even above the
    // threshold: a new, still-empty code buffer is editable, so a
    // large first insert exercises the plain gate through `refresh`.
    let mut app = make_app_at("", Some(PathBuf::from("note.txt"))).with_render_offload(true);
    app.insert_text(&large_markdown()).expect("insert");
    assert_eq!(app.render_stats().submitted, 0);
    assert_eq!(app.model.revision, app.buffer.revision());
    assert!(app.drain_render_request().is_none());
}

#[test]
fn loader_wired_large_edit_now_submits() {
    // §3.5 slice 3 (gate removed): a loader-wired large edit in
    // the default Auto mode submits like any other ≥4 MiB edit
    // — the shared resolver rides the request and the worker
    // resolves pixels. (Slices 1–2 pinned the opposite here.)
    let loader: ImageLoader = Arc::new(|_, _, _| Err("no loader".to_owned()));
    let mut app = make_enabled_app(&large_markdown()).with_image_loader(loader.clone());
    let applied_before = app.model.revision;
    app.insert_text("x").expect("insert");
    assert_eq!(app.render_stats().submitted, 1);
    assert_eq!(
        app.model.revision, applied_before,
        "previous model retained"
    );
    let request = app.drain_render_request().expect("queued request");
    assert!(request.image_resolver.is_some(), "resolver rides along");

    // HalfBlock submits too.
    let mut app = make_enabled_app(&large_markdown()).with_image_loader(loader);
    app.config.editor.image_mode = "halfblock".to_owned();
    app.insert_text("x").expect("insert");
    assert_eq!(app.render_stats().submitted, 1, "HalfBlock submits");
}

/// Counting loader stub mirroring `tests.rs`' fake (fixed 1×1
/// pixels, correctly sized RGBA).
fn counting_image_loader(counter: Arc<std::sync::atomic::AtomicUsize>) -> ImageLoader {
    Arc::new(move |_source, _max_w, _max_h| {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(DecodedPixels {
            width: 1,
            height: 1,
            rgba: vec![9, 30, 60, 255],
        })
    })
}

#[test]
fn large_image_edit_submits_and_worker_outcome_carries_image_slot() {
    // §3.5 slice 3 end-to-end (app side, simulated worker): a
    // ≥4 MiB doc with a sole local image submits in Auto mode;
    // the previous model is retained in flight; applying the
    // worker outcome (layout built from the request's resolver,
    // exactly as `RenderService::render` does) adopts a model
    // whose image slot carries pixels.
    let dir = std::env::temp_dir().join(format!(
        "tide-render-offload-img-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(dir.join("pic.png"), b"placeholder").expect("seed image");
    let doc_path = dir.join("doc.md");
    let mut source = String::from("![a](pic.png)\n\n");
    while source.len() < OFF_THREAD_MIN_SOURCE_BYTES + 100 * 1024 {
        source.push_str("some words here\n");
    }
    let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut app = make_app_at(&source, Some(doc_path.clone()))
        .with_image_loader(counting_image_loader(counter.clone()))
        .with_render_offload(true);
    // Wiring the loader force-synced once and decoded the image.
    assert_eq!(counter.load(std::sync::atomic::Ordering::SeqCst), 1);
    let applied_before = app.model.revision;

    // Edit at EOF so the sole-image block stays a sole image.
    app.cursor = app.buffer.byte_len();
    app.insert_text("x").expect("insert");
    assert_eq!(app.render_stats().submitted, 1, "Auto + loader submits");
    assert_eq!(
        app.model.revision, applied_before,
        "previous model retained"
    );
    assert_ne!(app.buffer.revision(), applied_before);

    let request = app.drain_render_request().expect("queued request");
    assert_eq!(request.bound_path.as_deref(), Some(doc_path.as_path()));
    let resolver = request.image_resolver.clone().expect("resolver rides");

    // Simulated worker (mirrors `RenderService::render`): parse,
    // resolve images through the request's shared resolver, lay
    // out, build the index.
    let document = PulldownParser::new()
        .parse(&request.source, request.revision)
        .expect("worker parse");
    let mut options = request.options.clone();
    options.images = resolver.resolve(
        &document,
        0..document.blocks.len(),
        request.bound_path.as_deref(),
        u32::try_from(options.width).unwrap_or(u32::MAX),
    );
    let mut cache = LayoutCache::new();
    let model = cache.layout_cached(
        &document,
        &request.source,
        request.cursor,
        options,
        None,
        request.syntax_epoch,
    );
    let outcome = RenderOutcome {
        source_index: SourceIndex::build(&model),
        document,
        model,
        height_index: None,
    };
    // Same shared cache instance the app decoded through: the
    // worker resolve is a hit, no second decode.
    assert_eq!(
        counter.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "worker resolve served from the shared cache"
    );

    let result = RenderResult {
        request_id: request.request_id,
        revision: request.revision,
        result: Ok(outcome),
    };
    assert!(app.apply_render_result(result).expect("apply"));
    assert_eq!(app.model.revision, app.buffer.revision());
    assert_eq!(app.view().model.images.len(), 1, "one image slot adopted");
    assert_eq!(app.view().model.images[0].destination, "pic.png");
    assert!(
        app.view().model.images[0].pixels.is_some(),
        "worker outcome slot carries pixels, not a card"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn second_edit_supersedes_first_result_dropped() {
    let mut app = make_enabled_app(&large_markdown());
    let applied_before = app.model.revision;
    app.insert_text("x").expect("first insert");
    let first_revision = app.buffer.revision();
    app.insert_text("y").expect("second insert");
    // Depth-1 outbox: only the newest unsent request survives.
    let second = app.drain_render_request().expect("second request");
    assert_eq!(second.request_id, 2);
    assert!(app.drain_render_request().is_none());
    assert_eq!(app.render_stats().submitted, 2);
    assert_eq!(app.model.revision, applied_before);

    // The superseded first result drops by id/revision.
    let stale = RenderResult {
        request_id: 1,
        revision: first_revision,
        result: Ok(outcome_for(&app.buffer_text(), first_revision, 0)),
    };
    assert!(!app.apply_render_result(stale).expect("apply"));
    assert_eq!(app.render_stats().dropped_stale, 1);
    assert_eq!(app.model.revision, applied_before);

    // The current result applies.
    let current = RenderResult {
        request_id: second.request_id,
        revision: second.revision,
        result: Ok(outcome_for(
            &app.buffer_text(),
            second.revision,
            app.cursor_byte(),
        )),
    };
    assert!(app.apply_render_result(current).expect("apply"));
    assert_eq!(app.model.revision, app.buffer.revision());
}

#[test]
fn down_during_flight_forces_sync() {
    let mut app = make_enabled_app(&large_markdown());
    app.insert_text("x").expect("insert");
    assert_eq!(app.render_stats().submitted, 1);
    assert_ne!(app.model.revision, app.buffer.revision());
    // `move_visual` reads the model, so it syncs first (doc §3.2),
    // then steps on the current model — no new submission.
    app.move_visual(1);
    assert_eq!(app.model.revision, app.buffer.revision());
    assert_eq!(app.render_stats().submitted, 1);
    // Cursor left line 0 (`x# Title`) for a later sourced line.
    assert!(app.cursor_byte() > "x# Title\n".len());
}

#[test]
fn lag_budget_breach_forces_sync_on_next_refresh() {
    let mut app = make_enabled_app(&large_markdown());
    app.insert_text("x").expect("insert");
    assert_eq!(app.render_stats().submitted, 1);
    let pending = app.pending_render.as_mut().expect("pending render");
    pending.submitted_at = Instant::now()
        .checked_sub(Duration::from_millis(200))
        .expect("backdate");
    // The next edit's refresh finds the pending render older than
    // the 150 ms budget (§3.6) and syncs instead of resubmitting.
    app.insert_text("y").expect("second insert");
    assert_eq!(app.render_stats().submitted, 1);
    assert_eq!(app.model.revision, app.buffer.revision());
    assert!(app.drain_render_request().is_none());
}

#[test]
fn resize_force_syncs_and_supersedes_pending() {
    let mut app = make_enabled_app(&large_markdown());
    app.insert_text("x").expect("insert");
    let request = app.drain_render_request().expect("queued request");
    assert_ne!(app.model.revision, app.buffer.revision());

    let action = app
        .handle_event(TerminalEvent::Resize {
            width: 80,
            height: 12,
        })
        .expect("resize");
    assert_eq!(action, Action::Redraw);
    // Current model immediately, nothing left pending or queued.
    assert_eq!(app.model.revision, app.buffer.revision());
    assert_eq!(app.render_stats().submitted, 1);
    assert!(app.drain_render_request().is_none());

    // The in-flight result now drops (no pending render).
    let late = RenderResult {
        request_id: request.request_id,
        revision: request.revision,
        result: Ok(outcome_for(&app.buffer_text(), request.revision, 0)),
    };
    assert!(!app.apply_render_result(late).expect("apply"));
    assert_eq!(app.render_stats().dropped_stale, 1);
}

fn temp_markdown_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!(
        "tide-render-offload-{tag}-{}-{nanos}.md",
        std::process::id()
    ))
}

#[test]
fn open_and_external_change_force_sync() {
    let path = temp_markdown_path("open");
    let source = large_markdown();
    std::fs::write(&path, &source).expect("seed file");

    // `open_file`: a large document is current immediately, with
    // no submission and nothing queued (doc §3.2 table).
    let mut app = make_enabled_app("# hi\n");
    assert!(app.open_file(path.clone()).expect("open"));
    assert_eq!(app.buffer_text(), source);
    assert_eq!(app.model.revision, app.buffer.revision());
    assert_eq!(app.render_stats().submitted, 0);
    assert!(app.drain_render_request().is_none());

    // `handle_external_change`: same force-sync on reload.
    let reloaded = format!("{source}extra tail line\n");
    std::fs::write(&path, &reloaded).expect("rewrite file");
    app.handle_external_change().expect("reload");
    assert_eq!(app.buffer_text(), reloaded);
    assert_eq!(app.model.revision, app.buffer.revision());
    assert_eq!(app.render_stats().submitted, 0);
    assert!(app.drain_render_request().is_none());

    let _ = std::fs::remove_file(&path);
}
