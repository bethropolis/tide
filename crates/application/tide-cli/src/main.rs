//! Tide command-line entry point.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use tide_app::Action;
use tide_bootstrap::{build_app_with_config, build_terminal, theme_for_config};
use tide_terminal_api::Terminal;
use usage_rs::Cli;

/// Tide — a lightweight, Markdown-first terminal workspace.
#[derive(Debug, Cli)]
#[usage(bin = "tide", version = env!("CARGO_PKG_VERSION"))]
struct TideCli {
    /// Markdown file or directory to open.
    #[usage(arg, value_hint = usage_rs::ValueHint::FilePath)]
    file: Option<PathBuf>,

    /// Configuration file to load (default: $XDG_CONFIG_HOME/tide/config.toml
    /// or ~/.config/tide/config.toml when present).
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

/// Resolves the effective configuration: the `--config` path when given
/// (a missing file yields defaults via `tide_config_toml::load`), else
/// the per-user config file when it exists
/// (`$XDG_CONFIG_HOME/tide/config.toml`, or `~/.config/tide/config.toml`),
/// else defaults.
fn resolve_config(flag: Option<PathBuf>) -> anyhow::Result<tide_config_toml::Config> {
    // An explicit `--config` path always loads (missing = defaults via
    // `tide_config_toml::load`); otherwise the per-user config loads
    // only when it exists.
    let path = flag.or_else(|| default_config_path().filter(|p| p.exists()));
    match path {
        Some(path) => tide_config_toml::load(&path)
            .with_context(|| format!("failed to load config {}", path.display())),
        None => Ok(tide_config_toml::Config::default()),
    }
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

/// Re-aims `watcher` at `current_path`'s parent directory.
///
/// `watched_dir` tracks the directory currently being watched
/// (`None` when nothing is watched). When the desired directory
/// differs, the old one is unwatched and the new one watched
/// (non-recursive). Watch/unwatch failures are non-fatally ignored —
/// exactly like startup — and a failed `watch` leaves `watched_dir`
/// as `None` so the next loop iteration retries it. When the desired
/// directory is unchanged (including a different file in the same
/// directory, or no path and nothing watched) this is a no-op.
fn reaim_watcher<W: tide_watch_api::Watcher>(
    watcher: &mut W,
    watched_dir: &mut Option<PathBuf>,
    current_path: Option<&Path>,
) {
    let desired = current_path.map(watched_dir_for);
    if desired == *watched_dir {
        return;
    }
    if let Some(old) = watched_dir.take() {
        let _ = watcher.unwatch(&old);
    }
    if let Some(dir) = desired
        && watcher.watch(&dir, false).is_ok()
    {
        *watched_dir = Some(dir);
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

    let mut terminal = build_terminal().context("failed to initialise terminal")?;
    terminal.start().context("failed to start terminal")?;

    let result = run(&mut terminal, path, config);
    let stop_result = terminal.stop().context("failed to restore terminal");

    // Clean exit (the run loop returned the app via Ctrl+Q/Esc):
    // persist the session once the terminal stop has been attempted.
    // A failed save is a warning on stderr only — it must never fail
    // the exit code — and a failed stop must not lose the session
    // either: `finish_after_stop` saves first, then propagates the
    // stop error. An editor error from `run` itself still propagates
    // first (no session save on failure, as before).
    let app = result?;
    finish_after_stop(stop_result, app, |app| {
        if let Err(err) = app.save_session_to(&tide_bootstrap::default_session_path()) {
            eprintln!("warning: failed to save session: {err}");
        }
    })
}

/// Saves the session (via `save`) when the run loop exited cleanly,
/// then propagates the terminal-stop result: a stop failure is
/// reported to the caller but never prevents the session save that
/// precedes it.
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

/// Runs the editor loop. Returns the app on a clean exit (Ctrl+Q/Esc)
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

    // Filesystem watcher: created when the backend is available, then
    // aimed at the opened file's parent directory (non-recursive). Watch
    // failures are non-fatal — editing continues without auto-reload.
    // `watched_dir` tracks what is actually being watched so the loop
    // below can re-aim when `app.path()` changes (e.g. opening a file
    // from the palette/explorer in another directory).
    let (mut watcher, receiver) = match tide_bootstrap::watcher() {
        Ok((watcher, receiver)) => (Some(watcher), Some(receiver)),
        Err(_) => (None, None),
    };
    let mut watched_dir: Option<PathBuf> = None;
    // Watch events are coalesced per loop iteration: all currently
    // queued events are pushed in and drained once, so a burst of
    // backend events for one logical change triggers at most one
    // reload check instead of one per event. The receiver is a plain
    // `std::sync::mpsc::Receiver` (`tide_watch_api::WatchReceiver`),
    // so `try_recv` draining composes directly with the coalescer.
    let mut coalescer = tide_watch_api::EventCoalescer::new();

    loop {
        // Re-aim each iteration in case the event handler (or an
        // external-change reload) changed the bound path.
        if let Some(watcher) = &mut watcher {
            reaim_watcher(watcher, &mut watched_dir, app.path().map(PathBuf::as_path));
        }
        {
            let view = app.view();
            terminal
                .draw(|frame| tide_bootstrap::draw_frame(frame, &view, &theme))
                .context("failed to draw frame")?;
        }

        // Poll with a timeout so watcher events are drained promptly
        // even while the user is idle.
        let event = terminal
            .next_event_timeout(Duration::from_millis(200))
            .context("failed to read terminal event")?;
        if let Some(event) = event {
            match app.handle_event(event).context("editor error")? {
                Action::Quit => break,
                Action::Redraw | Action::None => {}
            }
        }

        if let Some(receiver) = &receiver
            && let Some(current) = app.path().cloned()
        {
            while let Ok(watch_event) = receiver.try_recv() {
                coalescer.push(watch_event);
            }
            let events = coalescer.drain();
            if !events.is_empty() {
                // Any path in the watched directory (not just the
                // current file) may have been created/deleted/renamed,
                // so rebuild the explorer tree + palette file list
                // and apply them, preserving expansion/selection (see
                // `App::refresh_explorer_and_files`). The existing
                // tree's root is the startup root (cwd / directory /
                // file-parent chosen at launch) and is preserved
                // across refreshes — only when no tree is wired does
                // the refresh fall back to the current file's parent.
                // A failed rebuild (`None`) is non-fatal: the old
                // lists are kept.
                let root = app
                    .explorer_tree()
                    .map(|tree| tree.root().to_path_buf())
                    .unwrap_or_else(|| tide_bootstrap::explorer_root(Some(&current)));
                if let Some((tree, files)) = tide_bootstrap::rebuild_explorer_and_files(&root) {
                    app.refresh_explorer_and_files(tree, files);
                }
                // Current-file reload semantics are unchanged and
                // still trigger only on a current-file match.
                if events_match_current(&events, &current) {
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
    fn reaim_watches_initial_then_unwatches_old_and_watches_new() {
        let mut watcher = StubWatcher::default();
        let mut watched: Option<PathBuf> = None;

        reaim_watcher(&mut watcher, &mut watched, Some(Path::new("/a/note.md")));
        assert_eq!(watched, Some(PathBuf::from("/a")));
        assert_eq!(watcher.calls, vec!["watch /a recursive=false"]);

        // Same directory, different file: no calls.
        reaim_watcher(&mut watcher, &mut watched, Some(Path::new("/a/other.md")));
        assert_eq!(watcher.calls.len(), 1);

        // New directory: unwatch old, watch new.
        reaim_watcher(&mut watcher, &mut watched, Some(Path::new("/b/note.md")));
        assert_eq!(
            watcher.calls,
            vec![
                "watch /a recursive=false",
                "unwatch /a",
                "watch /b recursive=false"
            ]
        );
        assert_eq!(watched, Some(PathBuf::from("/b")));

        // No path: unwatches and watches nothing.
        reaim_watcher(&mut watcher, &mut watched, None);
        assert_eq!(watcher.calls.last().map(String::as_str), Some("unwatch /b"));
        assert_eq!(watched, None);
    }

    #[test]
    fn reaim_failed_watch_is_nonfatal_and_retried_next_iteration() {
        let mut watcher = StubWatcher {
            fail_watch: true,
            ..StubWatcher::default()
        };
        let mut watched: Option<PathBuf> = None;
        reaim_watcher(&mut watcher, &mut watched, Some(Path::new("/a/note.md")));
        assert_eq!(watched, None, "failed watch must not mark watched");
        watcher.fail_watch = false;
        reaim_watcher(&mut watcher, &mut watched, Some(Path::new("/a/note.md")));
        assert_eq!(watched, Some(PathBuf::from("/a")));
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
}
