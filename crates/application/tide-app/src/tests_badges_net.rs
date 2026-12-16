//! Phase B badge-network tests (plan §4/§8): policy modes, viewport
//! enqueue + dedupe, allow-listing, result application, the
//! once-per-open hint, and the help-overlay `b` toggle. All results
//! are synthetic — no network, no subprocesses.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use tide_buffer_crop::CropBuffer;
use tide_config_model::{BadgesConfig, Config};
use tide_markdown_pulldown::PulldownParser;
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, Modifiers, TerminalEvent};

use crate::{Action, App, BadgeFetchData, BadgeRequest, BadgeResult, BadgesMode};

const DYNAMIC: &str = "https://img.shields.io/github/v/tag/o/r";
const DYNAMIC2: &str = "https://img.shields.io/npm/v/react";
const STATIC: &str = "https://img.shields.io/badge/build-passing-brightgreen";

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "tide-app-test-badges-net-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir temp dir");
    dir
}

type TestApp = App<CropBuffer, PulldownParser>;

fn bound_app(source: &str) -> (TestApp, PathBuf) {
    let dir = unique_temp_dir("doc");
    let path = dir.join("doc.md");
    std::fs::write(&path, source).expect("write doc");
    let app = App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        Some(path.clone()),
        60,
        12,
    )
    .expect("bound app");
    (app, path)
}

fn key(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(code, Modifiers::from_bits(0)))
}

/// One extra refresh past the first (construction) scan, which is
/// what arms enqueueing — a cursor move.
fn nudge(app: &mut TestApp) {
    app.handle_event(key(KC::Right)).expect("nudge");
    app.handle_event(key(KC::Left)).expect("nudge back");
}

fn ok_result(req: &BadgeRequest, label: &str, message: &str) -> BadgeResult {
    BadgeResult {
        request_id: req.request_id,
        key: req.key.clone(),
        result: Ok(BadgeFetchData {
            label: label.to_string(),
            message: message.to_string(),
            color: Some((0xfe, 0x7d, 0x37)),
            label_color: None,
        }),
    }
}

#[test]
fn strict_enqueues_deduped_after_first_refresh() {
    let source = format!("![a]({DYNAMIC}) ![b]({DYNAMIC}) ![c]({DYNAMIC2})\n");
    let (mut app, _path) = bound_app(&source);
    // Construction scan is the first-refresh skip: nothing queued yet.
    assert!(app.drain_badge_requests().is_empty());
    nudge(&mut app);
    let reqs = app.drain_badge_requests();
    assert_eq!(reqs.len(), 2, "duplicate URL deduped: {reqs:?}");
    assert_eq!(reqs[0].key, DYNAMIC);
    assert_eq!(reqs[0].host, "img.shields.io");
    assert_eq!(reqs[0].path, "/github/v/tag/o/r.json");
    assert_eq!(reqs[1].key, DYNAMIC2);

    // In-flight blocks re-enqueue on further refreshes.
    nudge(&mut app);
    assert!(app.drain_badge_requests().is_empty(), "inflight dedupe");
}

#[test]
fn mode_off_enqueues_nothing_and_renders_lock_marker() {
    let source = format!("![a]({DYNAMIC})\n");
    let (app, _path) = bound_app(&source);
    let config = Config {
        badges: BadgesConfig {
            mode: "off".to_string(),
            ..BadgesConfig::default()
        },
        ..Config::default()
    };
    let mut app = app.with_config(config);
    for _ in 0..3 {
        app.handle_event(key(KC::Right)).expect("move");
        assert!(app.drain_badge_requests().is_empty(), "off never enqueues");
    }
    // Lock placeholder (the default config has file_icons true, so the
    // resolver snapshot in refresh uses the lock glyph; either way,
    // not the pending ellipsis).
    let texts: Vec<String> = app
        .view()
        .model
        .lines
        .iter()
        .flat_map(|line| line.spans.iter().map(|s| s.text.clone()))
        .collect();
    assert!(
        texts
            .iter()
            .any(|t| t.contains(crate::badges::BADGE_LOCK_GLYPH) || t.contains('x')),
        "lock/x blocked marker rendered: {texts:?}"
    );
}

#[test]
fn static_badge_never_enqueues() {
    let source = format!("![a]({STATIC}) ![b]({DYNAMIC})\n");
    let (mut app, _path) = bound_app(&source);
    nudge(&mut app);
    let reqs = app.drain_badge_requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].key, DYNAMIC);
}

#[test]
fn apply_ok_updates_pill_and_bumps_epoch() {
    let source = format!("![a]({DYNAMIC})\n");
    let (mut app, _path) = bound_app(&source);
    nudge(&mut app);
    let req = app
        .drain_badge_requests()
        .into_iter()
        .next()
        .expect("queued");
    let epoch_before = app.badges.epoch;
    assert!(app.apply_badge_result(ok_result(&req, "tag", "v9.9.9")));
    assert_eq!(app.badges.epoch, epoch_before + 1);
    let spec = app.badges.specs.get(DYNAMIC).expect("spec stored");
    assert_eq!(spec.message, "v9.9.9");
    assert_eq!(spec.label.as_deref(), Some("tag"));
    // The laid-out model shows the fetched value after a refresh.
    nudge(&mut app);
    let texts: Vec<String> = app
        .view()
        .model
        .lines
        .iter()
        .flat_map(|line| line.spans.iter().map(|s| s.text.clone()))
        .collect();
    assert!(texts.iter().any(|t| t.contains("v9.9.9")), "{texts:?}");
    // Fresh cache entry: no re-enqueue.
    assert!(app.drain_badge_requests().is_empty());
}

#[test]
fn stale_apply_is_dropped_without_state_change() {
    let source = format!("![a]({DYNAMIC})\n");
    let (mut app, _path) = bound_app(&source);
    nudge(&mut app);
    let req = app
        .drain_badge_requests()
        .into_iter()
        .next()
        .expect("queued");
    let epoch_before = app.badges.epoch;
    // Bogus id.
    let mut bogus = ok_result(&req, "tag", "v0");
    bogus.request_id += 1000;
    assert!(!app.apply_badge_result(bogus));
    // Unknown key.
    let unknown = BadgeResult {
        request_id: req.request_id,
        key: "https://img.shields.io/nope".to_string(),
        result: Ok(BadgeFetchData {
            label: "x".into(),
            message: "y".into(),
            color: None,
            label_color: None,
        }),
    };
    assert!(!app.apply_badge_result(unknown));
    assert_eq!(app.badges.epoch, epoch_before);
    assert!(!app.badges.specs.contains_key(DYNAMIC));
    assert!(app.badges.inflight.contains_key(DYNAMIC), "still inflight");
    // The real result still applies afterwards.
    assert!(app.apply_badge_result(ok_result(&req, "tag", "v1")));
}

#[test]
fn err_apply_memoises_failure_and_shows_question_mark() {
    let source = format!("![a]({DYNAMIC})\n");
    let (mut app, _path) = bound_app(&source);
    nudge(&mut app);
    let req = app
        .drain_badge_requests()
        .into_iter()
        .next()
        .expect("queued");
    assert!(app.apply_badge_result(BadgeResult {
        request_id: req.request_id,
        key: req.key.clone(),
        result: Err("curl not found".to_string()),
    }));
    let spec = app.badges.specs.get(DYNAMIC).expect("failure spec");
    assert_eq!(spec.message, "?");
    assert_eq!(spec.state, tide_badge::BadgeState::Failed);
    // Failure memo: never re-enqueued this session.
    nudge(&mut app);
    assert!(app.drain_badge_requests().is_empty(), "failure memo blocks");
}

#[test]
fn non_allowlisted_dynamic_host_is_blocked() {
    // Blocked rendering, pinned directly on the resolver: with
    // badges off, a recognised dynamic key renders the lock
    // placeholder (`x` without file_icons, the U+F023 lock glyph
    // with them) instead of the pending `…` pill. The host
    // allow-list takes the same code path (`blocked_spec`); every
    // currently-recognised dynamic host is allow-listed by
    // construction, so mode-off is the reachable blocked case today
    // (custom-endpoint *recognition* is deferred — see badges docs).
    let (mut app, _path) = bound_app("plain text\n");
    app.badges.mode = BadgesMode::Off;
    let spec = tide_layout::BadgeResolver::badge_spec(&app.badges, DYNAMIC)
        .expect("blocked placeholder spec for dynamic key");
    assert_eq!(
        spec.message, "x",
        "x without file_icons in the stored state"
    );
    assert_eq!(spec.state, tide_badge::BadgeState::Failed);
    assert_eq!(spec.label.as_deref(), Some("tag"));

    let snapshot = app.badges.resolver(true);
    let spec = tide_layout::BadgeResolver::badge_spec(&*snapshot, DYNAMIC).expect("spec");
    assert_eq!(spec.message, crate::badges::BADGE_LOCK_GLYPH.to_string());

    // Static badges are unaffected by the mode.
    let spec = tide_layout::BadgeResolver::badge_spec(&app.badges, STATIC).expect("static");
    assert_eq!(spec.message, "passing");
    assert_eq!(spec.state, tide_badge::BadgeState::Static);
}

#[test]
fn allow_hosts_extends_enqueue_to_custom_endpoint_shape() {
    // Custom endpoint host is not parse-recognised today, so verify
    // the policy predicate the enqueue path uses: with the host in
    // allow_hosts the resolver no longer blocks it.
    let (app, _path) = bound_app("plain\n");
    let app = app.with_badges(
        &BadgesConfig {
            allow_hosts: vec!["badges.example.com".to_string()],
            ..BadgesConfig::default()
        },
        None,
        None,
        Vec::new(),
        None,
    );
    assert!(app.badges.host_allowed("badges.example.com"));
    assert!(!app.badges.host_allowed("evil.example"));
    // And the endpoint host itself is always allowed.
    assert!(app.badges.host_allowed("img.shields.io"));
}

#[test]
fn hint_shows_once_per_open() {
    let source = format!("![a]({DYNAMIC})\n");
    let (mut app, _path) = bound_app(&source);
    assert!(
        app.status()
            .contains("Badges: online (img.shields.io) · b to change"),
        "hint on open status: {:?}",
        app.status()
    );
    nudge(&mut app);
    assert!(
        !app.status().contains("Badges: online"),
        "hint cleared after first post-open refresh: {:?}",
        app.status()
    );
    nudge(&mut app);
    assert!(
        !app.status().contains("Badges: online"),
        "hint does not return"
    );
}

#[test]
fn hint_absent_without_dynamic_badges_or_when_off() {
    let (mut app, _path) = bound_app("no badges here\n");
    assert!(!app.status().contains("Badges: online"));
    nudge(&mut app);
    assert!(!app.status().contains("Badges: online"));

    let source = format!("![a]({DYNAMIC})\n");
    let (app, _path) = bound_app(&source);
    let mut app = app.with_config(Config {
        badges: BadgesConfig {
            mode: "off".to_string(),
            ..BadgesConfig::default()
        },
        ..Config::default()
    });
    assert_eq!(app.badges_mode(), BadgesMode::Off);
    assert!(!app.status().contains("Badges: online"));
    nudge(&mut app);
    assert!(!app.status().contains("Badges: online"));
}

#[test]
fn b_toggle_only_acts_while_help_open() {
    let source = format!("![a]({DYNAMIC})\n");
    let (mut app, _path) = bound_app(&source);
    assert_eq!(app.badges_mode(), BadgesMode::Strict);

    // Help closed: `b` is an ordinary Normal-mode key (ignored),
    // the mode does not flip.
    app.handle_event(key(KC::Char('b'))).expect("b closed");
    assert_eq!(
        app.badges_mode(),
        BadgesMode::Strict,
        "closed-help b ignored"
    );

    // Open help (F1), press b: flips to off.
    let f1 = TerminalEvent::Key(KE::press(KC::F(1), Modifiers::from_bits(0)));
    assert_eq!(app.handle_event(f1).expect("open help"), Action::Redraw);
    assert!(app.is_help_open());
    app.handle_event(key(KC::Char('b'))).expect("b in help");
    assert_eq!(app.badges_mode(), BadgesMode::Off);
    assert!(
        app.status().contains("Badges: off"),
        "toggle status: {:?}",
        app.status()
    );
    // Epoch bumped so pills re-render as lock placeholders.
    let texts: Vec<String> = app
        .view()
        .model
        .lines
        .iter()
        .flat_map(|line| line.spans.iter().map(|s| s.text.clone()))
        .collect();
    assert!(
        texts
            .iter()
            .any(|t| t.contains(crate::badges::BADGE_LOCK_GLYPH) || t.contains('x')),
        "off renders lock marker: {texts:?}"
    );

    // Press b again (help still open): back to strict.
    app.handle_event(key(KC::Char('b'))).expect("b again");
    assert_eq!(app.badges_mode(), BadgesMode::Strict);
}

#[test]
fn b_toggle_persists_workspace_mode_when_wired() {
    let source = format!("![a]({DYNAMIC})\n");
    let (app, _path) = bound_app(&source);
    let dir = unique_temp_dir("ws");
    let ws_path = dir.join("workspace.toml");
    let mut workspace = tide_workspace::Workspace::with_roots([dir.clone()]);
    workspace.add_root(dir.clone());
    let mut app = app.with_workspace(workspace).with_badges(
        &BadgesConfig::default(),
        None,
        None,
        Vec::new(),
        Some(ws_path.clone()),
    );
    let f1 = TerminalEvent::Key(KE::press(KC::F(1), Modifiers::from_bits(0)));
    app.handle_event(f1).expect("open help");
    app.handle_event(key(KC::Char('b'))).expect("b in help");
    assert_eq!(app.badges_mode(), BadgesMode::Off);
    let restored = tide_workspace::load_restored_workspace(&ws_path)
        .expect("load workspace")
        .expect("workspace present");
    assert_eq!(restored.badges_mode(), Some("off"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn github_svg_badge_enqueues_as_svg_kind() {
    let url = "https://github.com/o/r/actions/workflows/ci.yml/badge.svg";
    let source = format!("![ci]({url})\n");
    let (mut app, _path) = bound_app(&source);
    nudge(&mut app);
    let reqs = app.drain_badge_requests();
    assert_eq!(
        reqs.len(),
        1,
        "github badge recognised + enqueued: {reqs:?}"
    );
    assert_eq!(reqs[0].kind, crate::BadgeFetchKind::Svg);
    assert_eq!(reqs[0].host, "github.com");
    assert_eq!(reqs[0].path, "/o/r/actions/workflows/ci.yml/badge.svg");
}

#[test]
fn workspace_override_wins_over_config_mode() {
    let source = format!("![a]({DYNAMIC})\n");
    let (app, _path) = bound_app(&source);
    // Config off, workspace strict: strict wins (workspace > config).
    let mut app = app.with_badges(
        &BadgesConfig {
            mode: "off".to_string(),
            ..BadgesConfig::default()
        },
        Some("strict"),
        None,
        Vec::new(),
        None,
    );
    assert_eq!(app.badges_mode(), BadgesMode::Strict);
    nudge(&mut app);
    assert_eq!(app.drain_badge_requests().len(), 1);
}

#[test]
fn toggle_off_retracts_forwarded_result() {
    let source = format!("![a]({DYNAMIC})\n");
    let (mut app, _path) = bound_app(&source);
    nudge(&mut app);
    let reqs = app.drain_badge_requests();
    assert_eq!(reqs.len(), 1);
    // Toggle off via help: forwarded result must now stale-drop
    // (in-flight cleared), storing no spec.
    let f1 = TerminalEvent::Key(KE::press(KC::F(1), Modifiers::from_bits(0)));
    app.handle_event(f1).expect("open help");
    app.handle_event(key(KC::Char('b'))).expect("b in help");
    assert_eq!(app.badges_mode(), BadgesMode::Off);
    assert!(
        !app.apply_badge_result(ok_result(&reqs[0], "tag", "v9")),
        "forwarded result dropped"
    );
    // Toggling back on re-enqueues on the next refresh.
    app.handle_event(key(KC::Char('b'))).expect("b back on");
    assert_eq!(app.badges_mode(), BadgesMode::Strict);
    app.handle_event(key(KC::Esc)).expect("close help");
    nudge(&mut app);
    let reqs2 = app.drain_badge_requests();
    assert_eq!(
        reqs2.len(),
        1,
        "re-enqueued after toggle back on: {reqs2:?}"
    );
}

#[test]
fn per_refresh_enqueue_cap_bounds_backlog() {
    let mut source = String::new();
    for i in 0..100 {
        source.push_str(&format!("![a{i}](https://img.shields.io/npm/v/pkg{i})\n\n"));
    }
    let (mut app, _path) = bound_app(&source);
    nudge(&mut app);
    let reqs = app.drain_badge_requests();
    assert!(
        reqs.len() <= crate::badges::MAX_BADGE_REQUESTS_PER_REFRESH,
        "one refresh enqueued {} > cap",
        reqs.len()
    );
    assert!(!reqs.is_empty());
}
