//! Tide command-line entry point.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use tide_app::Action;
use tide_bootstrap::{build_app_with_config, build_terminal_with_config, theme_for_config};
use tide_terminal_api::{Support, Terminal, TerminalCursorShape};
use usage_rs::Cli;

/// Tide — a lightweight, Markdown-first terminal workspace.
#[derive(Debug, Cli)]
#[usage(bin = "tide", version = env!("CARGO_PKG_VERSION"))]
struct TideCli {
    /// Markdown file or directory to open.
    #[usage(arg, value_hint = usage_rs::ValueHint::FilePath)]
    file: Option<PathBuf>,

    /// Configuration file to load as an overlay over the per-user config
    /// ($XDG_CONFIG_HOME/tide/config.toml or ~/.config/tide/config.toml
    /// when present) and the built-in defaults.
    #[usage(long, value_hint = usage_rs::ValueHint::FilePath)]
    config: Option<PathBuf>,
}

/// Renders a usage-rs parse outcome (help / version / failure) and returns
/// the process exit code: 0 for help and version, 2 for parse failures.
fn report_cli_error(err: &usage_rs::Error<'_, '_>, argv: &[&std::ffi::OsStr]) -> i32 {
    match err {
        usage_rs::Error::Help { cmd, long } => {
            if let Some(text) = usage_rs::help::render(TideCli::spec(), cmd, *long) {
                print!("{text}");
            }
            0
        }
        usage_rs::Error::HelpAll { cmd } => {
            if let Some(text) = usage_rs::help::render_all(TideCli::spec(), cmd) {
                print!("{text}");
            }
            0
        }
        usage_rs::Error::MissingArgsHelp { cmd } => {
            if let Some(text) = usage_rs::help::render(TideCli::spec(), cmd, false) {
                print!("{text}");
            }
            0
        }
        usage_rs::Error::Version { .. } => {
            println!("tide {}", env!("CARGO_PKG_VERSION"));
            0
        }
        other => {
            eprint!("{}", usage_rs::render_failure(TideCli::spec(), argv, other));
            2
        }
    }
}

/// Resolves the effective configuration as layered overlays, lowest
/// precedence first:
///
/// 1. the built-in defaults,
/// 2. the per-user config file (`user`) when present,
/// 3. the explicit `--config` file (`flag`) when given.
///
/// Keys a layer sets replace the lower layers'; keys it omits keep the
/// lower layers' values. The per-user layer loads via
/// `tide_config_toml::load` (a missing file yields the defaults), the
/// `--config` layer via `tide_config_toml::load_merged_over` (a missing
/// file contributes no layer, leaving the per-user config in effect —
/// unlike the pre-layering behaviour, where an explicit `--config`
/// path replaced the per-user config entirely). An unreadable,
/// malformed, or invalid file in any layer is an error naming that
/// layer's path, so a broken per-user config surfaces even when
/// `--config` is given.
fn layered_config(
    flag: Option<&Path>,
    user: Option<&Path>,
) -> anyhow::Result<tide_config_toml::Config> {
    let base = match user {
        Some(path) => tide_config_toml::load(path)
            .with_context(|| format!("failed to load config {}", path.display()))?,
        None => tide_config_toml::Config::default(),
    };
    match flag {
        Some(path) => tide_config_toml::load_merged_over(path, &base)
            .with_context(|| format!("failed to load config {}", path.display())),
        None => Ok(base),
    }
}

/// Resolves the effective configuration for startup: [`layered_config`]
/// with the `--config` flag over the per-user config file when it
/// exists (`$XDG_CONFIG_HOME/tide/config.toml`, or
/// `~/.config/tide/config.toml`), else over the defaults alone.
fn resolve_config(flag: Option<PathBuf>) -> anyhow::Result<tide_config_toml::Config> {
    let user = default_config_path().filter(|p| p.exists());
    layered_config(flag.as_deref(), user.as_deref())
}

/// `$XDG_CONFIG_HOME/tide/config.toml` when `XDG_CONFIG_HOME` is set and
/// non-empty, else `$HOME/.config/tide/config.toml`.
fn default_config_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("tide").join("config.toml"));
    }
    let home = std::env::var_os("HOME")?;
    if home.is_empty() {
        return None;
    }
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("tide")
            .join("config.toml"),
    )
}

/// Directory watched for `file`: its parent, or `.` when the parent
/// is empty (a bare relative filename) or absent.
fn watched_dir_for(file: &Path) -> PathBuf {
    file.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

/// The directory to watch, as `(path, recursive)`: the explorer tree
/// root watched recursively when a tree is wired (it is fixed at
/// startup, so this normally never changes after the first aim);
/// otherwise the bound file's parent directory watched
/// non-recursively (the legacy fallback, see [`watched_dir_for`]);
/// otherwise nothing.
fn watcher_target(
    tree_root: Option<&Path>,
    current_file: Option<&Path>,
) -> Option<(PathBuf, bool)> {
    if let Some(root) = tree_root {
        return Some((root.to_path_buf(), true));
    }
    current_file.map(|file| (watched_dir_for(file), false))
}

/// Re-aims `watcher` at `desired` (see [`watcher_target`]).
///
/// `watched` tracks the `(path, recursive)` pair currently being
/// watched (`None` when nothing is watched). When the desired pair
/// differs — including a recursiveness-only change for the same path —
/// the old path is unwatched and the new one watched. Watch/unwatch
/// failures are non-fatally ignored — exactly like startup — and a
/// failed `watch` leaves `watched` as `None` so the next loop
/// iteration retries it. When the desired pair is unchanged
/// (including a different file under the same tree root, or no target
/// and nothing watched) this is a no-op.
fn reaim_watcher<W: tide_watch_api::Watcher>(
    watcher: &mut W,
    watched: &mut Option<(PathBuf, bool)>,
    desired: Option<(PathBuf, bool)>,
) {
    if desired == *watched {
        return;
    }
    if let Some((old, _)) = watched.take() {
        let _ = watcher.unwatch(&old);
    }
    if let Some((path, recursive)) = desired
        && watcher.watch(&path, recursive).is_ok()
    {
        *watched = Some((path, recursive));
    }
}

/// Whether any (coalesced) watch event concerns `current`, using the
/// same path-match semantics as before coalescing was introduced:
/// any event path denoting the same file as `current` counts.
fn events_match_current(events: &[tide_watch_api::WatchEvent], current: &Path) -> bool {
    events
        .iter()
        .flat_map(|event| event.paths.iter())
        .any(|path| same_path(path, current))
}

/// Whether an event path and the app's current path denote the same
/// file: exact equality, or equal canonical paths (watchers may report
/// absolute/canonicalised paths for a relatively-opened file).
fn same_path(event_path: &Path, current: &Path) -> bool {
    if event_path == current {
        return true;
    }
    match (event_path.canonicalize(), current.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn main() -> anyhow::Result<()> {
    let argv: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let arg_refs: Vec<&std::ffi::OsStr> = argv.iter().map(|a| a.as_os_str()).collect();
    let cli = match TideCli::parse_from(&arg_refs[1..]) {
        Ok(cli) => cli,
        Err(err) => std::process::exit(report_cli_error(&err, &arg_refs)),
    };
    let path = cli.file;
    let config = resolve_config(cli.config)?;
    // Initialise logging (stderr writer, inside the composition root)
    // before the terminal starts, so no log output can corrupt the TUI
    // on stdout. A double-initialisation error is ignored there.
    tide_bootstrap::init_logging(&config);
    // Restore the terminal if anything panics from here on (before
    // the backtrace would be printed into the alternate screen).
    tide_bootstrap::install_panic_hook();

    let mut terminal =
        build_terminal_with_config(&config).context("failed to initialise terminal")?;
    terminal.start().context("failed to start terminal")?;

    let result = run(&mut terminal, path, config);
    let stop_result = terminal.stop().context("failed to restore terminal");

    // Clean exit (the run loop returned the app via Ctrl+Q):
    // persist the session and workspace once the terminal stop has
    // been attempted. A failed save is a warning on stderr only — it
    // must never fail the exit code — and a failed stop must not lose
    // either either: `finish_after_stop` saves first, then propagates
    // the stop error. An editor error from `run` itself still
    // propagates first (no save on failure, as before).
    let app = result?;
    finish_after_stop(stop_result, app, |app| {
        if let Err(err) = app.save_session_to(&tide_bootstrap::default_session_path()) {
            eprintln!("warning: failed to save session: {err}");
        }
        if let Err(err) = app.save_workspace_to(&tide_bootstrap::default_workspace_path()) {
            eprintln!("warning: failed to save workspace: {err}");
        }
    })
}

/// Saves the session and workspace (via `save`) when the run loop
/// exited cleanly, then propagates the terminal-stop result: a stop
/// failure is reported to the caller but never prevents the saves
/// that precede it.
fn finish_after_stop<F>(
    stop_result: anyhow::Result<()>,
    app: Option<tide_bootstrap::EditorApp>,
    save: F,
) -> anyhow::Result<()>
where
    F: FnOnce(&mut tide_bootstrap::EditorApp),
{
    if let Some(mut app) = app {
        save(&mut app);
    }
    stop_result
}

/// Idle-redraw gate for the `run` loop (guide §10.4).
///
/// The loop polls with a 200 ms timeout so watcher events drain
/// promptly while the user is idle, but a poll timeout by itself
/// changes nothing on screen. Drawing every iteration rebuilt the
/// whole view (explorer sidebar rows included) five times a second
/// forever, so the loop now draws only while this gate is pending:
/// initially (the first frame), when the event handler reports
/// [`Action::Redraw`] — its contract is that `Action::None` means
/// "nothing changed visibly" — or when a coalesced watcher batch
/// arrived. The external-reload path reports no `Action`, so any
/// non-empty batch conservatively arms a draw (at most one frame per
/// burst, however the reload itself turns out).
struct RedrawGate {
    pending: bool,
}

impl RedrawGate {
    /// A gate with the first frame pending.
    fn new() -> Self {
        Self { pending: true }
    }

    /// Takes the pending flag, clearing it: `true` means draw now.
    fn take_pending(&mut self) -> bool {
        std::mem::replace(&mut self.pending, false)
    }

    /// Records a handled event's requested follow-up: only
    /// [`Action::Redraw`] arms a frame (`Quit` breaks the loop before
    /// any further draw).
    fn note_action(&mut self, action: Action) {
        if action == Action::Redraw {
            self.pending = true;
        }
    }

    /// Records one drained watcher batch by its event count: a
    /// non-empty batch arms a frame, an empty drain (the usual idle
    /// iteration) does not.
    fn note_watcher_events(&mut self, count: usize) {
        if count > 0 {
            self.pending = true;
        }
    }
}

/// Runs the editor loop. Returns the app on a clean exit (Ctrl+Q)
/// so the caller can persist the session after the terminal stop;
/// editor errors propagate via `?` and no session save is attempted
/// on failure.
fn run(
    terminal: &mut tide_bootstrap::CrosstermTerminal,
    path: Option<PathBuf>,
    config: tide_config_toml::Config,
) -> anyhow::Result<Option<tide_bootstrap::EditorApp>> {
    let (width, height) = terminal.size().context("failed to query terminal size")?;
    let theme = theme_for_config(&config);
    let mut app = build_app_with_config(path.clone(), config, width, height)
        .context("failed to build editor")?;

    // Filesystem watcher: created when the backend is available,
    // filtered for the explorer root it will watch, then aimed at
    // that root recursively (see `watcher_target` for the fallback
    // when no tree is wired). The root is the startup tree's root, or
    // `explorer_root` of the bound file (the cwd when unbound).
    // Creation/watch failures are non-fatal — editing continues
    // without auto-reload. `watched_target` tracks what is actually
    // being watched so the loop below can re-aim when the target
    // changes (the tree root is fixed at startup, so normally it
    // does not; the bound-file fallback can move when a file is
    // opened from the palette/explorer in another directory).
    let watch_root = app
        .explorer_tree()
        .map(|tree| tree.root().to_path_buf())
        .unwrap_or_else(|| tide_bootstrap::explorer_root(app.path().map(PathBuf::as_path)));
    let (mut watcher, receiver) = match tide_bootstrap::watcher_for_root(&watch_root) {
        Ok((watcher, receiver)) => (Some(watcher), Some(receiver)),
        Err(_) => (None, None),
    };
    let mut watched_target: Option<(PathBuf, bool)> = None;
    // Watch events are coalesced per loop iteration: all currently
    // queued events are pushed in and drained once, so a burst of
    // backend events for one logical change triggers at most one
    // reload check instead of one per event. The receiver is a plain
    // `std::sync::mpsc::Receiver` (`tide_watch_api::WatchReceiver`),
    // so `try_recv` draining composes directly with the coalescer.
    // Burst coalescing therefore rides the 200 ms poll timeout below
    // rather than a dedicated debounce timer (guide §10.6 suggests
    // ~75 ms as a starting point); no extra sleep is added for it.
    let mut coalescer = tide_watch_api::EventCoalescer::new();
    // Draws happen only while the gate is pending (see `RedrawGate`):
    // the first frame, event-handler redraw requests, and watcher
    // batches arm it; idle 200 ms poll timeouts do not.
    let mut redraw_gate = RedrawGate::new();

    loop {
        // Re-aim each iteration from current app state, in case the
        // event handler changed the bound path. The tree root is
        // fixed at startup, so with a tree wired this is a no-op
        // after the first aim.
        if let Some(watcher) = &mut watcher {
            let target = watcher_target(
                app.explorer_tree().map(|tree| tree.root()),
                app.path().map(PathBuf::as_path),
            );
            reaim_watcher(watcher, &mut watched_target, target);
        }
        if redraw_gate.take_pending() {
            let view = app.view();
            // `cursor_shape` is `Copy`, so capture it from this view
            // before drawing and apply it after the draw (ratatui may
            // show/move its own cursor during `draw`, so the requested
            // shape only takes effect once applied). The view borrows
            // `app`, which is disjoint from `terminal`, and is dropped
            // at the end of this block as before, before any event
            // handling mutates the app.
            let shape = view.cursor_shape;
            let mut body = None;
            terminal
                .draw(|frame| {
                    body = Some(tide_bootstrap::draw_frame_with_body(frame, &view, &theme));
                })
                .context("failed to draw frame")?;
            // OSC 8 hyperlinks: only when positively detected or
            // explicitly configured (`[terminal] osc8 = true`); the
            // presenter itself also no-ops unless enabled. Runs are
            // presented after the draw so the terminal associates
            // them with the cells just written.
            if terminal.capabilities().osc8_hyperlinks == Support::Yes
                && let Some(body) = body
            {
                let runs = tide_bootstrap::osc8_links_for_view(&view, body);
                if let Err(err) = terminal.present_links(&runs) {
                    tracing::warn!(error = %err, "failed to present hyperlinks");
                }
            }
            if let Err(err) =
                terminal.set_cursor_shape(shape.unwrap_or(TerminalCursorShape::Hidden))
            {
                tracing::warn!(error = %err, "failed to set cursor shape");
            }
        }

        // Poll with a timeout so watcher events are drained promptly
        // even while the user is idle. A timeout arms no redraw by
        // itself (see `RedrawGate`); only the handler's `Redraw` and
        // watcher batches below do.
        let event = terminal
            .next_event_timeout(Duration::from_millis(200))
            .context("failed to read terminal event")?;
        if let Some(event) = event {
            let action = app.handle_event(event).context("editor error")?;
            if action == Action::Quit {
                break;
            }
            redraw_gate.note_action(action);
        }

        // Drain whenever a receiver exists, even with no file bound
        // (e.g. a directory launch): tree/list refresh below is not
        // gated on `app.path()`, so bursts cannot accumulate unseen
        // in the channel until a file is opened.
        if let Some(receiver) = &receiver {
            while let Ok(watch_event) = receiver.try_recv() {
                coalescer.push(watch_event);
            }
            let events = coalescer.drain();
            // Any non-empty batch may have changed the tree, the
            // file list, or the bound buffer (the reload path reports
            // no `Action`), so it arms the next frame; an empty drain
            // is the idle case and arms nothing.
            redraw_gate.note_watcher_events(events.len());
            if !events.is_empty() {
                // Any path in the watched tree (not just the current
                // file) may have been created/deleted/renamed, so
                // rebuild the explorer tree + palette file list and
                // apply them, preserving expansion/selection (see
                // `App::refresh_explorer_and_files`). The existing
                // tree's root is the startup root (cwd / directory /
                // file-parent chosen at launch) and is preserved
                // across refreshes — only when no tree is wired does
                // the refresh fall back to `explorer_root` of the
                // bound file (or the cwd when unbound). A failed
                // rebuild (`None`) is non-fatal: the old lists are
                // kept.
                let root = app
                    .explorer_tree()
                    .map(|tree| tree.root().to_path_buf())
                    .unwrap_or_else(|| {
                        tide_bootstrap::explorer_root(app.path().map(PathBuf::as_path))
                    });
                if let Some((tree, files)) = tide_bootstrap::rebuild_explorer_and_files(&root) {
                    app.refresh_explorer_and_files(tree, files);
                }
                // Current-file reload semantics are unchanged: only
                // a bound file, and only on a current-file match.
                if let Some(current) = app.path().cloned()
                    && events_match_current(&events, &current)
                {
                    app.handle_external_change()
                        .context("failed to reload externally changed file")?;
                }
            }
        }
    }
    Ok(Some(app))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use tide_watch_api::WatchError;

    #[derive(Default)]
    struct StubWatcher {
        watching: BTreeSet<PathBuf>,
        calls: Vec<String>,
        fail_watch: bool,
    }

    impl tide_watch_api::Watcher for StubWatcher {
        fn watch(&mut self, path: &Path, recursive: bool) -> Result<(), WatchError> {
            self.calls
                .push(format!("watch {} recursive={recursive}", path.display()));
            if self.fail_watch {
                return Err(WatchError::failed("boom"));
            }
            self.watching.insert(path.to_path_buf());
            Ok(())
        }

        fn unwatch(&mut self, path: &Path) -> Result<(), WatchError> {
            self.calls.push(format!("unwatch {}", path.display()));
            if self.watching.remove(path) {
                Ok(())
            } else {
                Err(WatchError::NotWatching(path.to_path_buf()))
            }
        }
    }

    #[test]
    fn coalesced_burst_matches_current_once_with_same_path_semantics() {
        use tide_watch_api::{EventCoalescer, WatchEvent, WatchKind};

        // A burst of queued events for the bound file folds into one
        // coalesced event, and the match helper still recognises it.
        let mut coalescer = EventCoalescer::new();
        for kind in [WatchKind::Created, WatchKind::Changed, WatchKind::Changed] {
            coalescer.push(WatchEvent::new(kind, vec![PathBuf::from("/a/note.md")]));
        }
        coalescer.push(WatchEvent::new(
            WatchKind::Changed,
            vec![PathBuf::from("/a/other.md")],
        ));
        let events = coalescer.drain();
        assert_eq!(events.len(), 2, "burst folds per path: {events:?}");
        assert!(events_match_current(&events, Path::new("/a/note.md")));
        assert!(events_match_current(&events, Path::new("/a/other.md")));
        assert!(!events_match_current(&events, Path::new("/a/missing.md")));
        assert!(!events_match_current(&[], Path::new("/a/note.md")));
    }

    #[test]
    fn watched_dir_for_bare_filename_is_current_dir() {
        assert_eq!(watched_dir_for(Path::new("note.md")), PathBuf::from("."));
        assert_eq!(
            watched_dir_for(Path::new("/a/b/note.md")),
            PathBuf::from("/a/b")
        );
    }

    #[test]
    fn watcher_target_matrix_tree_wins_then_file_parent_then_none() {
        // Tree root wins over any bound file, watched recursively.
        assert_eq!(
            watcher_target(
                Some(Path::new("/root")),
                Some(Path::new("/elsewhere/note.md"))
            ),
            Some((PathBuf::from("/root"), true))
        );
        assert_eq!(
            watcher_target(Some(Path::new("/root")), None),
            Some((PathBuf::from("/root"), true))
        );
        // No tree: the bound file's parent, non-recursively (bare
        // relative filenames still root at `.` via `watched_dir_for`).
        assert_eq!(
            watcher_target(None, Some(Path::new("/a/b/note.md"))),
            Some((PathBuf::from("/a/b"), false))
        );
        assert_eq!(
            watcher_target(None, Some(Path::new("note.md"))),
            Some((PathBuf::from("."), false))
        );
        // Neither: nothing to watch.
        assert_eq!(watcher_target(None, None), None);
    }

    #[test]
    fn reaim_watches_tree_root_recursively() {
        let mut watcher = StubWatcher::default();
        let mut watched: Option<(PathBuf, bool)> = None;

        reaim_watcher(
            &mut watcher,
            &mut watched,
            watcher_target(
                Some(Path::new("/root")),
                Some(Path::new("/elsewhere/note.md")),
            ),
        );
        assert_eq!(watched, Some((PathBuf::from("/root"), true)));
        assert_eq!(watcher.calls, vec!["watch /root recursive=true"]);

        // A different bound file does not move the target: the tree
        // root is fixed, so re-aiming is a no-op (no calls).
        reaim_watcher(
            &mut watcher,
            &mut watched,
            watcher_target(
                Some(Path::new("/root")),
                Some(Path::new("/root/src/other.md")),
            ),
        );
        assert_eq!(watcher.calls.len(), 1);

        // No tree and no file: unwatches and watches nothing.
        reaim_watcher(&mut watcher, &mut watched, watcher_target(None, None));
        assert_eq!(
            watcher.calls.last().map(String::as_str),
            Some("unwatch /root")
        );
        assert_eq!(watched, None);
    }

    #[test]
    fn reaim_watches_file_parent_non_recursively_when_no_tree() {
        let mut watcher = StubWatcher::default();
        let mut watched: Option<(PathBuf, bool)> = None;

        reaim_watcher(
            &mut watcher,
            &mut watched,
            watcher_target(None, Some(Path::new("/a/note.md"))),
        );
        assert_eq!(watched, Some((PathBuf::from("/a"), false)));
        assert_eq!(watcher.calls, vec!["watch /a recursive=false"]);

        // Same directory, different file: no calls.
        reaim_watcher(
            &mut watcher,
            &mut watched,
            watcher_target(None, Some(Path::new("/a/other.md"))),
        );
        assert_eq!(watcher.calls.len(), 1);

        // New directory: unwatch old, watch new.
        reaim_watcher(
            &mut watcher,
            &mut watched,
            watcher_target(None, Some(Path::new("/b/note.md"))),
        );
        assert_eq!(
            watcher.calls,
            vec![
                "watch /a recursive=false",
                "unwatch /a",
                "watch /b recursive=false"
            ]
        );
        assert_eq!(watched, Some((PathBuf::from("/b"), false)));

        // No path: unwatches and watches nothing.
        reaim_watcher(&mut watcher, &mut watched, watcher_target(None, None));
        assert_eq!(watcher.calls.last().map(String::as_str), Some("unwatch /b"));
        assert_eq!(watched, None);
    }

    #[test]
    fn reaim_rewatches_when_recursiveness_changes_for_same_path() {
        let mut watcher = StubWatcher::default();
        let mut watched: Option<(PathBuf, bool)> = None;

        // Legacy fallback first: /a non-recursively.
        reaim_watcher(
            &mut watcher,
            &mut watched,
            watcher_target(None, Some(Path::new("/a/note.md"))),
        );
        // The same path as a tree root must be re-watched recursively.
        reaim_watcher(
            &mut watcher,
            &mut watched,
            watcher_target(Some(Path::new("/a")), Some(Path::new("/a/note.md"))),
        );
        assert_eq!(
            watcher.calls,
            vec![
                "watch /a recursive=false",
                "unwatch /a",
                "watch /a recursive=true"
            ]
        );
        assert_eq!(watched, Some((PathBuf::from("/a"), true)));
    }

    #[test]
    fn reaim_failed_watch_is_nonfatal_and_retried_next_iteration() {
        let mut watcher = StubWatcher {
            fail_watch: true,
            ..StubWatcher::default()
        };
        let mut watched: Option<(PathBuf, bool)> = None;
        reaim_watcher(
            &mut watcher,
            &mut watched,
            watcher_target(Some(Path::new("/root")), None),
        );
        assert_eq!(watched, None, "failed watch must not mark watched");
        watcher.fail_watch = false;
        reaim_watcher(
            &mut watcher,
            &mut watched,
            watcher_target(Some(Path::new("/root")), None),
        );
        assert_eq!(watched, Some((PathBuf::from("/root"), true)));
    }

    #[test]
    fn stop_failure_still_persists_session_and_propagates_error() {
        // Bug fix: a failed terminal stop used to abort `main` before
        // the session save, losing the session on an otherwise clean
        // exit. The save now happens first; the stop error propagates.
        let dir = std::env::temp_dir().join(format!(
            "tide-cli-test-stop-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let app = tide_bootstrap::build_app(Some(dir.join("note.md")), 40, 10).expect("build app");
        let session_path = dir.join("session.toml");
        let result = finish_after_stop(Err(anyhow::anyhow!("stop boom")), Some(app), |app| {
            app.save_session_to(&session_path).expect("save session");
        });
        assert!(result.is_err(), "stop error must propagate: {result:?}");
        assert!(
            session_path.exists(),
            "session must be persisted despite the stop failure"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn config_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tide-cli-test-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    fn write_config(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).expect("write config fixture");
        path
    }

    #[test]
    fn layered_flag_overrides_user_which_overrides_defaults() {
        let dir = config_temp_dir("layered");
        let user = write_config(
            &dir,
            "user.toml",
            "theme = \"light\"\n[editor]\ntab_width = 2\nscroll_off = 9\n",
        );
        let flag = write_config(&dir, "flag.toml", "[editor]\ntab_width = 8\n");

        let config = layered_config(Some(&flag), Some(&user)).expect("layered config");
        // Set by the flag layer, by the user layer, and by neither.
        assert_eq!(config.editor.tab_width, 8, "flag layer wins");
        assert_eq!(config.editor.scroll_off, 9, "user layer kept");
        assert_eq!(config.theme, "light", "user layer kept");
        assert!(config.editor.file_icons, "falls back to the default");
        assert_eq!(config.log_level, "info", "falls back to the default");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn layered_without_flag_uses_user_over_defaults() {
        let dir = config_temp_dir("layered-no-flag");
        let user = write_config(&dir, "user.toml", "theme = \"light\"\n");

        let config = layered_config(None, Some(&user)).expect("layered config");
        assert_eq!(config.theme, "light");
        assert_eq!(config.editor.tab_width, 4, "missing keys keep defaults");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn layered_missing_flag_file_keeps_user_layer() {
        let dir = config_temp_dir("layered-missing-flag");
        let user = write_config(&dir, "user.toml", "theme = \"light\"\n");

        // A missing `--config` file contributes no layer (it does not
        // reset the configuration to the defaults).
        let config =
            layered_config(Some(&dir.join("nope.toml")), Some(&user)).expect("layered config");
        assert_eq!(config.theme, "light");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn layered_flag_over_defaults_when_no_user_layer() {
        let dir = config_temp_dir("layered-no-user");
        let flag = write_config(&dir, "flag.toml", "[editor]\ntab_width = 7\n");

        let config = layered_config(Some(&flag), None).expect("layered config");
        assert_eq!(config.editor.tab_width, 7);
        assert_eq!(config.theme, "default");
        assert_eq!(
            layered_config(None, None).expect("defaults only"),
            tide_config_toml::Config::default()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn layered_invalid_flag_errors_naming_flag_path() {
        let dir = config_temp_dir("layered-bad-flag");
        let flag = write_config(&dir, "flag.toml", "theme = [\n");

        let err = layered_config(Some(&flag), None).expect_err("malformed flag must fail");
        let message = format!("{err:#}");
        assert!(
            message.contains(&flag.display().to_string()),
            "error must name the flag path: {message}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn layered_invalid_user_errors_even_with_valid_flag() {
        let dir = config_temp_dir("layered-bad-user");
        let user = write_config(&dir, "user.toml", "theme = [\n");
        let flag = write_config(&dir, "flag.toml", "[editor]\ntab_width = 8\n");

        // The user layer loads first, so its failure surfaces even
        // though the flag layer is fine.
        let err = layered_config(Some(&flag), Some(&user)).expect_err("malformed user must fail");
        let message = format!("{err:#}");
        assert!(
            message.contains(&user.display().to_string()),
            "error must name the user path: {message}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn redraw_gate_first_frame_pending_exactly_once() {
        let mut gate = RedrawGate::new();
        assert!(gate.take_pending(), "first frame must draw");
        assert!(!gate.take_pending(), "pending clears after one draw");
    }

    #[test]
    fn redraw_gate_idle_polls_never_rearm() {
        // Ten empty loop iterations at the 200 ms poll timeout (2 s
        // idle): before the gate, every one of them redrew.
        let mut gate = RedrawGate::new();
        assert!(gate.take_pending());
        for _ in 0..10 {
            assert!(!gate.take_pending(), "idle poll timeout must not redraw");
        }
    }

    #[test]
    fn redraw_gate_rearms_only_on_redraw_action() {
        let mut gate = RedrawGate::new();
        assert!(gate.take_pending());
        // `Action::None` means nothing changed visibly.
        gate.note_action(Action::None);
        assert!(!gate.take_pending());
        // Quit breaks the loop before any further draw; the gate
        // must not resurrect a frame for it either.
        gate.note_action(Action::Quit);
        assert!(!gate.take_pending());
        gate.note_action(Action::Redraw);
        assert!(gate.take_pending());
        assert!(!gate.take_pending());
    }

    #[test]
    fn redraw_gate_watcher_batch_rearms_without_action() {
        // The external-change path reports no `Action`, so a
        // non-empty coalesced batch arms a draw by itself; an empty
        // drain (the usual idle iteration) does not.
        let mut gate = RedrawGate::new();
        assert!(gate.take_pending());
        gate.note_watcher_events(0);
        assert!(!gate.take_pending());
        gate.note_action(Action::None);
        gate.note_watcher_events(3);
        assert!(gate.take_pending());
        assert!(!gate.take_pending());
    }

    #[test]
    fn redraw_gate_coalesces_multiple_arms_into_one_frame() {
        let mut gate = RedrawGate::new();
        assert!(gate.take_pending());
        gate.note_action(Action::Redraw);
        gate.note_watcher_events(2);
        gate.note_action(Action::Redraw);
        assert!(gate.take_pending(), "coalesced arms draw once");
        assert!(!gate.take_pending());
    }

    #[test]
    fn layered_invalid_overlay_value_errors() {
        let dir = config_temp_dir("layered-bad-value");
        let user = write_config(&dir, "user.toml", "theme = \"light\"\n");
        let flag = write_config(&dir, "flag.toml", "[editor]\ntab_width = 0\n");

        let err = layered_config(Some(&flag), Some(&user)).expect_err("tab_width 0 must fail");
        let message = format!("{err:#}");
        assert!(
            message.contains("tab_width"),
            "error must name the field: {message}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
