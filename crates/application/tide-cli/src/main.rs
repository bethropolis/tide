//! Tide command-line entry point.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use anyhow::Context;
use tide_app::Action;
use tide_bootstrap::{build_app_with_graphics, build_terminal_with_config, theme_for_config};
use tide_terminal_api::{PointerShape, Support, Terminal, TerminalCursorShape};
use tide_watch_api::Watcher as _;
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
fn reaim_watcher(
    watcher: &mut dyn tide_watch_api::Watcher,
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

/// Boxed watcher handed from the background setup thread to the run
/// loop (`tide_watch_api::Watcher` is Send).
type BoxedWatcher = Box<dyn tide_watch_api::Watcher + Send>;

/// Message from the background watcher-setup thread: the ready
/// watcher, its event receiver, and the target it actually attached.
type WatcherReady = (
    BoxedWatcher,
    tide_watch_api::WatchReceiver,
    Option<(PathBuf, bool)>,
);

/// Creates the filesystem watcher and performs its initial `watch`
/// on a background thread so a recursive root watch (which walks the
/// whole tree to install inotify watches) never blocks the first
/// frame. Returns the channel that delivers the ready watcher bundle;
/// setup failure drops the sender (the UI simply runs without a
/// watcher, exactly like the synchronous failure path).
fn spawn_watcher_setup(root: PathBuf, target: Option<(PathBuf, bool)>) -> Receiver<WatcherReady> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Ok((mut watcher, receiver)) = tide_bootstrap::watcher_for_root(&root) {
            let mut watched = None;
            if let Some((path, recursive)) = target
                && watcher.watch(&path, recursive).is_ok()
            {
                watched = Some((path, recursive));
            }
            let boxed: BoxedWatcher = Box::new(watcher);
            let _ = ready_tx.send((boxed, receiver, watched));
        }
    });
    ready_rx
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

/// Tree/index actions for one coalesced watcher batch
/// (lazy-explorer doc §4.1): directories to re-list (deduped,
/// first-touch order; the tree root itself for root-level
/// changes), palette files to insert/remove, and the rescan flag
/// for path-less backend notices. Applying `dirs_to_invalidate`
/// through `App::invalidate_dir` re-lists only `Loaded`/`Loading`/
/// `Error` directories — `Unloaded` ones are ignored there (their
/// first expand reads fresh state), which is what keeps a build
/// touching never-opened trees off the worker.
#[derive(Debug, Default, PartialEq, Eq)]
struct WatcherActions {
    dirs_to_invalidate: Vec<PathBuf>,
    files_created: Vec<PathBuf>,
    files_removed: Vec<PathBuf>,
    rescan: bool,
}

fn push_unique(list: &mut Vec<PathBuf>, path: PathBuf) {
    if !list.contains(&path) {
        list.push(path);
    }
}

/// Remaps a watcher-reported path onto the lexical tree `root`:
/// the path itself when already under `root`, else the same path
/// re-joined onto `root` when both canonicalize under a common
/// root (watchers may report canonical/absolute paths for a
/// relatively-rooted tree, §1.3.12). `None` (ignored) when the
/// path is not under the root in either form.
fn remap_under_root(path: &Path, root: &Path) -> Option<PathBuf> {
    if path == root {
        return Some(root.to_path_buf());
    }
    if path.strip_prefix(root).is_ok() {
        return Some(path.to_path_buf());
    }
    let canonical_root = root.canonicalize().ok()?;
    if let Ok(canonical_path) = path.canonicalize() {
        let rel = canonical_path.strip_prefix(&canonical_root).ok()?;
        return if rel.as_os_str().is_empty() {
            Some(root.to_path_buf())
        } else {
            Some(root.join(rel))
        };
    }
    // The path no longer exists (Removed/rename-away cannot
    // canonicalize): canonicalize its parent and re-join the file
    // name so a relatively-rooted tree still maps the deletion.
    let name = path.file_name()?;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty())?;
    let canonical_parent = parent.canonicalize().ok()?;
    let rel_parent = canonical_parent.strip_prefix(&canonical_root).ok()?;
    if rel_parent.as_os_str().is_empty() {
        Some(root.join(name))
    } else {
        Some(root.join(rel_parent).join(name))
    }
}

/// The directory whose listing membership covers `path`: its
/// parent, or the root itself for the root and for parent-less
/// paths.
fn watcher_parent(path: &Path, root: &Path) -> PathBuf {
    if path == root {
        return root.to_path_buf();
    }
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(|| root.to_path_buf(), Path::to_path_buf)
}

fn note_parent_dir(actions: &mut WatcherActions, path: &Path, root: &Path) {
    push_unique(&mut actions.dirs_to_invalidate, watcher_parent(path, root));
}

/// Whether `path` currently exists and is not a directory (the
/// §4.2 stat filter for palette creates: a vanished path between
/// event and check is skipped, a later burst or rescan
/// reconciles).
fn is_non_dir(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| !metadata.is_dir())
}

/// Maps one coalesced watcher batch to its tree/index actions
/// (doc §4.1). Content-only `Changed` events on the bound file
/// (own-save echo / external edit of the open file) map to
/// nothing — the bound-file reload path and its fingerprint
/// check handle content. `Changed` on other paths stats the
/// path (bursts are coalesced): a directory invalidates its
/// parent, a non-directory becomes a (deduped) palette create
/// candidate, and a vanished path is treated as a removal of its
/// parent listing.
fn watcher_actions(
    events: &[tide_watch_api::WatchEvent],
    root: &Path,
    current: Option<&Path>,
) -> WatcherActions {
    use tide_watch_api::WatchKind;

    let mut actions = WatcherActions::default();
    for event in events {
        match event.kind {
            WatchKind::Created => {
                for path in &event.paths {
                    if let Some(path) = remap_under_root(path, root) {
                        note_parent_dir(&mut actions, &path, root);
                        if is_non_dir(&path) {
                            push_unique(&mut actions.files_created, path);
                        }
                    }
                }
            }
            WatchKind::Removed => {
                for path in &event.paths {
                    if let Some(path) = remap_under_root(path, root) {
                        note_parent_dir(&mut actions, &path, root);
                        push_unique(&mut actions.files_removed, path);
                    }
                }
            }
            WatchKind::Renamed => {
                // `[from, to]` when the backend reports both; a
                // lone path is a move out of the tree (removal).
                if let Some(from) = event.paths.first()
                    && let Some(from) = remap_under_root(from, root)
                {
                    note_parent_dir(&mut actions, &from, root);
                    push_unique(&mut actions.files_removed, from);
                }
                if let Some(to) = event.paths.get(1)
                    && let Some(to) = remap_under_root(to, root)
                {
                    note_parent_dir(&mut actions, &to, root);
                    if is_non_dir(&to) {
                        push_unique(&mut actions.files_created, to);
                    }
                }
            }
            WatchKind::Changed => {
                for path in &event.paths {
                    let Some(path) = remap_under_root(path, root) else {
                        continue;
                    };
                    if current.is_some_and(|current| same_path(&path, current)) {
                        continue;
                    }
                    match std::fs::metadata(&path) {
                        Ok(metadata) if metadata.is_dir() => {
                            note_parent_dir(&mut actions, &path, root);
                        }
                        Ok(_) => push_unique(&mut actions.files_created, path),
                        Err(_) => note_parent_dir(&mut actions, &path, root),
                    }
                }
            }
            WatchKind::Other => {
                if event.paths.is_empty() {
                    actions.rescan = true;
                } else {
                    for path in &event.paths {
                        if let Some(path) = remap_under_root(path, root) {
                            note_parent_dir(&mut actions, &path, root);
                        }
                    }
                }
            }
        }
    }
    actions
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
    // Dev-only heap profiling (feature `dhat-heap`, off by default;
    // see docs/architecture/dependency-rules.md). The profiler must
    // live until `main` returns to dump its report.
    #[cfg(feature = "dhat-heap")]
    let _dhat_profiler = dhat::Profiler::new_heap();
    let mut phases = tide_bootstrap::StartupPhases::new();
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
    phases.mark("config_logging");
    // Restore the terminal if anything panics from here on (before
    // the backtrace would be printed into the alternate screen).
    tide_bootstrap::install_panic_hook();

    let mut terminal =
        build_terminal_with_config(&config).context("failed to initialise terminal")?;
    phases.mark("terminal_build");
    terminal.start().context("failed to start terminal")?;
    phases.mark("terminal_start");

    let result = run(&mut terminal, path, config);
    let stop_result = terminal.stop().context("failed to restore terminal");

    // Clean exit (the run loop returned the app via Ctrl+C):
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

/// Quiet period before a coalesced watcher batch is processed
/// (Phase 3 of the performance plan): bursts of filesystem events
/// (an atomic save by another tool, a `git checkout`) are held
/// until they stop arriving for this long, instead of rebuilding
/// the tree/reloading per burst. Because the loop polls with a
/// 200 ms timeout, effective latency is 150–350 ms.
const WATCHER_DEBOUNCE: Duration = Duration::from_millis(150);

/// Upper bound on terminal events handled before yielding to a
/// frame (Phase 3): a typed/paste/autorepeat burst drains into at
/// most one redraw, but a flooded terminal can never starve
/// drawing or watcher handling indefinitely.
const MAX_EVENTS_PER_FRAME: usize = 128;

/// Whether a pending watcher batch is due: it has been pending at
/// least [`WATCHER_DEBOUNCE`] and this drain brought no new events
/// (the burst went quiet).
fn watcher_batch_due(pending_since: Option<Instant>, got_new: bool, now: Instant) -> bool {
    !got_new && pending_since.is_some_and(|since| now.duration_since(since) >= WATCHER_DEBOUNCE)
}

/// Drains the app's listing outbox into the worker channel,
/// spawning the single listing worker on first use (lazy spawn:
/// no thread for sessions that never expand a directory). The
/// worker is one thread running
/// `tide_bootstrap::dir_listing_worker_loop`, so at most one
/// listing executes at a time; the channel queue can hold more,
/// but the app dedupes by node state (`Loading` nodes never
/// double-queue), bounding it by the in-flight nodes. Requests
/// that fail to send (worker died) are retained in `pending` and
/// resent after a respawn on the next pump; their nodes stay
/// `Loading` until then.
fn forward_dir_listing_requests(
    app: &mut tide_bootstrap::EditorApp,
    request_tx: &mut Option<Sender<tide_bootstrap::DirListingRequest>>,
    result_rx: &mut Option<Receiver<tide_bootstrap::DirListingResult>>,
    pending: &mut VecDeque<tide_bootstrap::DirListingRequest>,
    root: &Path,
) {
    pending.extend(app.drain_dir_listing_requests());
    if pending.is_empty() {
        return;
    }
    if request_tx.is_none() {
        let (new_request_tx, request_rx) = std::sync::mpsc::channel();
        let (result_tx, new_result_rx) = std::sync::mpsc::channel();
        let lister = tide_bootstrap::dir_lister(root.to_path_buf());
        std::thread::spawn(move || {
            tide_bootstrap::dir_listing_worker_loop(request_rx, result_tx, lister);
        });
        *request_tx = Some(new_request_tx);
        *result_rx = Some(new_result_rx);
    }
    let Some(sender) = request_tx.as_ref() else {
        return;
    };
    let mut send_failed = false;
    while let Some(request) = pending.pop_front() {
        match sender.send(request) {
            Ok(()) => {}
            Err(error) => {
                pending.push_front(error.0);
                send_failed = true;
                break;
            }
        }
    }
    if send_failed {
        *request_tx = None;
        *result_rx = None;
    }
}

/// One listing-worker pump (lazy-explorer doc §2.2): forward
/// queued requests to the worker, apply every result already
/// back (arming is the caller's `RedrawGate`), then forward
/// again — applying a result can queue follow-up requests (the
/// `open_file` reveal chain steps one ancestor per landing), and
/// those should reach the worker in the same iteration. Returns
/// whether any result was accepted by the app.
fn pump_dir_listings(
    app: &mut tide_bootstrap::EditorApp,
    request_tx: &mut Option<Sender<tide_bootstrap::DirListingRequest>>,
    result_rx: &mut Option<Receiver<tide_bootstrap::DirListingResult>>,
    pending: &mut VecDeque<tide_bootstrap::DirListingRequest>,
    root: &Path,
) -> bool {
    forward_dir_listing_requests(app, request_tx, result_rx, pending, root);
    let mut applied = false;
    let mut disconnected = false;
    if let Some(receiver) = result_rx.as_ref() {
        loop {
            match receiver.try_recv() {
                Ok(result) => {
                    if app.apply_dir_listing(&result.path, result.result, result.request_id) {
                        applied = true;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
    }
    if disconnected {
        *request_tx = None;
        *result_rx = None;
        let keep: Vec<u64> = pending.iter().map(|request| request.request_id).collect();
        app.abandon_dir_listings(&keep);
    }
    forward_dir_listing_requests(app, request_tx, result_rx, pending, root);
    if request_tx.is_none() && result_rx.is_none() && !app.dir_inflight_is_empty() {
        // A failed send dropped the worker: whatever it had been given
        // is lost; only the still-queued requests will be resent.
        let keep: Vec<u64> = pending.iter().map(|request| request.request_id).collect();
        app.abandon_dir_listings(&keep);
    }
    applied
}

/// One lazily spawned VCS worker thread with its channels. Everything is
/// `None`/empty until a request is first forwarded to it.
#[derive(Default)]
struct VcsLane {
    request_tx: Option<Sender<tide_bootstrap::VcsRequest>>,
    result_rx: Option<Receiver<tide_bootstrap::VcsResponse>>,
    pending: VecDeque<tide_bootstrap::VcsRequest>,
    /// Ids sent to this lane's worker and not yet answered.
    inflight: std::collections::HashSet<u64>,
}

impl VcsLane {
    /// Sends what is queued (spawning the worker on first use) and
    /// applies every result already back. Returns `(applied, lost)`.
    fn flush(&mut self, app: &mut tide_bootstrap::EditorApp, root: &Path) -> (bool, bool) {
        if self.pending.is_empty() && self.result_rx.is_none() {
            return (false, false);
        }
        if !self.pending.is_empty() && self.request_tx.is_none() {
            let (new_request_tx, request_rx) = std::sync::mpsc::channel();
            let (result_tx, new_result_rx) = std::sync::mpsc::channel();
            let provider = tide_bootstrap::vcs_provider(root.to_path_buf());
            std::thread::spawn(move || {
                tide_bootstrap::vcs_worker_loop(request_rx, result_tx, provider);
            });
            self.request_tx = Some(new_request_tx);
            self.result_rx = Some(new_result_rx);
        }
        let mut lost = false;
        if let Some(sender) = self.request_tx.as_ref() {
            while let Some(request) = self.pending.pop_front() {
                let id = request.id;
                if let Err(error) = sender.send(request) {
                    self.pending.push_front(error.0);
                    self.request_tx = None;
                    self.result_rx = None;
                    lost = true;
                    break;
                }
                self.inflight.insert(id);
            }
        }
        let mut applied = false;
        let mut disconnected = false;
        if let Some(receiver) = self.result_rx.as_ref() {
            loop {
                match receiver.try_recv() {
                    Ok(response) => {
                        self.inflight.remove(&response.id);
                        applied |= app.apply_vcs_response(response);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        if disconnected {
            self.request_tx = None;
            self.result_rx = None;
            lost = true;
        }
        if lost {
            self.inflight.clear();
        }
        (applied, lost)
    }
}

/// Channel state for the commit/diff viewer. Two workers: `git` runs
/// status, log and diffs; `cosmetic` runs author lookups and avatar
/// downloads, so a slow network call never delays a diff. Neither
/// thread (nor any `git`/`curl` process) exists until its first request.
#[derive(Default)]
struct VcsPump {
    git: VcsLane,
    cosmetic: VcsLane,
}

impl VcsPump {
    /// Routes queued requests to their lane and applies every result
    /// already back. Returns whether any result changed the app.
    /// Requests that fail to send (worker died) wait in `pending` for a
    /// respawn on the next pump.
    fn pump(&mut self, app: &mut tide_bootstrap::EditorApp, root: &Path) -> bool {
        for request in app.drain_vcs_requests() {
            if tide_bootstrap::vcs_request_is_cosmetic(&request) {
                self.cosmetic.pending.push_back(request);
            } else {
                self.git.pending.push_back(request);
            }
        }
        let (mut applied, git_lost) = self.git.flush(app, root);
        let (cosmetic_applied, cosmetic_lost) = self.cosmetic.flush(app, root);
        applied |= cosmetic_applied;
        if git_lost || cosmetic_lost {
            // Requests sent to a dead worker are gone; keep what is
            // still queued (any lane) and what the surviving lane has
            // in flight.
            let mut keep: Vec<u64> = self
                .git
                .pending
                .iter()
                .chain(self.cosmetic.pending.iter())
                .map(|request| request.id)
                .collect();
            keep.extend(self.git.inflight.iter().copied());
            keep.extend(self.cosmetic.inflight.iter().copied());
            app.abandon_vcs_requests(&keep);
            applied = true;
        }
        applied
    }
}

/// Channel state for the syntax-highlight worker (lazy: spawned on the
/// first queued request, like the other workers).
#[derive(Default)]
struct HighlightPump {
    request_tx: Option<Sender<tide_bootstrap::HighlightRequest>>,
    result_rx: Option<
        Receiver<(
            tide_bootstrap::HighlightRequest,
            tide_bootstrap::HighlightResult,
        )>,
    >,
    pending: Option<tide_bootstrap::HighlightRequest>,
}

impl HighlightPump {
    /// Forwards the queued request (spawning the worker on first use) and
    /// applies every result already back. Returns whether the view changed.
    fn pump(&mut self, app: &mut tide_bootstrap::EditorApp) -> bool {
        if let Some(request) = app.drain_highlight_request() {
            self.pending = Some(request);
        }
        if self.pending.is_none() && self.result_rx.is_none() {
            return false;
        }
        if self.pending.is_some() && self.request_tx.is_none() {
            let (new_request_tx, request_rx) = std::sync::mpsc::channel();
            let (result_tx, new_result_rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                tide_bootstrap::highlight_worker_loop(request_rx, result_tx);
            });
            self.request_tx = Some(new_request_tx);
            self.result_rx = Some(new_result_rx);
        }
        let mut lost = false;
        if let Some(sender) = self.request_tx.as_ref()
            && let Some(request) = self.pending.take()
            && let Err(error) = sender.send(request)
        {
            // Worker gone: whatever it held is lost; stay plain.
            let _ = error;
            self.request_tx = None;
            self.result_rx = None;
            lost = true;
        }
        let mut applied = false;
        if let Some(receiver) = self.result_rx.as_ref() {
            loop {
                match receiver.try_recv() {
                    Ok((request, result)) => match app.apply_highlight_result(&request, result) {
                        Ok(changed) => applied |= changed,
                        Err(error) => {
                            tracing::warn!(error = %error, "highlight apply failed (continuing)");
                            applied = true;
                        }
                    },
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.request_tx = None;
                        self.result_rx = None;
                        lost = true;
                        break;
                    }
                }
            }
        }
        if lost {
            app.abandon_highlight();
            applied = true;
        }
        applied
    }
}

/// Drains the app's render outbox into the worker channel,
/// spawning the single render worker on first use (lazy spawn: no
/// thread until a request is actually queued — the app only queues
/// at ≥4 MiB with the composition root's opt-in). Unlike
/// listings the slot is depth-1 `Option`: a newer queued request
/// replaces an unsent one (losing a superseded request is the
/// point, off-thread doc §3.4). A request that fails to send
/// (worker died) is retained and resent after a respawn on the
/// next pump. The worker service is built from the same badges
/// snapshot the app was built with, so badge recognition under a
/// custom `[badges] endpoint` matches the app (sync) parser
/// instead of falling back to the default host off-thread.
fn forward_render_request(
    app: &mut tide_bootstrap::EditorApp,
    request_tx: &mut Option<Sender<tide_bootstrap::RenderRequest>>,
    result_rx: &mut Option<Receiver<tide_bootstrap::RenderResult>>,
    pending: &mut Option<tide_bootstrap::RenderRequest>,
    config: &tide_config_toml::BadgesConfig,
) {
    if let Some(request) = app.drain_render_request() {
        *pending = Some(request);
    }
    if pending.is_none() {
        return;
    }
    if request_tx.is_none() {
        let (new_request_tx, request_rx) = std::sync::mpsc::channel();
        let (result_tx, new_result_rx) = std::sync::mpsc::channel();
        let service = tide_bootstrap::render_service_with_badges_config(config);
        std::thread::spawn(move || {
            tide_bootstrap::render_worker_loop(request_rx, result_tx, service);
        });
        *request_tx = Some(new_request_tx);
        *result_rx = Some(new_result_rx);
    }
    let Some(sender) = request_tx.as_ref() else {
        return;
    };
    if let Some(request) = pending.take()
        && let Err(error) = sender.send(request)
    {
        *pending = Some(error.0);
        *request_tx = None;
        *result_rx = None;
    }
}

/// One render-worker pump (off-thread doc §2.2), cloned
/// from [`pump_dir_listings`]: forward the queued request, apply
/// every result already back (arming is the caller's `RedrawGate`;
/// an `Err` from apply — the synchronous fallback itself failed —
/// is logged and also arms, mirroring the B01 editor-error catch),
/// then forward again. Returns whether any result was accepted
/// (or its fallback ran). The first forward lazily spawns the
/// single worker thread.
fn pump_render_requests(
    app: &mut tide_bootstrap::EditorApp,
    request_tx: &mut Option<Sender<tide_bootstrap::RenderRequest>>,
    result_rx: &mut Option<Receiver<tide_bootstrap::RenderResult>>,
    pending: &mut Option<tide_bootstrap::RenderRequest>,
    config: &tide_config_toml::BadgesConfig,
) -> bool {
    forward_render_request(app, request_tx, result_rx, pending, config);
    let mut applied = false;
    let mut disconnected = false;
    if let Some(receiver) = result_rx.as_ref() {
        loop {
            match receiver.try_recv() {
                Ok(result) => match app.apply_render_result(result) {
                    Ok(true) => applied = true,
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(error = %error, "render fallback failed (continuing)");
                        applied = true;
                    }
                },
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
    }
    if disconnected {
        *request_tx = None;
        *result_rx = None;
        // A request already sent to the dead worker is gone: recover
        // synchronously instead of leaving the stale frame wedged.
        match app.recover_lost_render() {
            Ok(true) => applied = true,
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(error = %error, "render worker-death recovery failed (continuing)");
                applied = true;
            }
        }
    }
    forward_render_request(app, request_tx, result_rx, pending, config);
    applied
}

/// Drains the app's badge outbox into the worker channel, spawning
/// the single badge worker on first use (lazy spawn: no thread until
/// a dynamic badge actually queues). Unlike renders, badge requests
/// are per-key and never superseded, so unsent requests queue in
/// `pending` (FIFO) and are resent after a respawn on the next pump;
/// their keys stay in-flight in the app until a result applies.
fn forward_badge_requests(
    app: &mut tide_bootstrap::EditorApp,
    request_tx: &mut Option<SyncSender<tide_bootstrap::BadgeRequest>>,
    result_rx: &mut Option<Receiver<tide_bootstrap::BadgeResult>>,
    pending: &mut VecDeque<tide_bootstrap::BadgeRequest>,
    sent: &mut VecDeque<tide_bootstrap::BadgeRequest>,
    config: &tide_config_toml::BadgesConfig,
) {
    // Toggling badges off retracts unsent work everywhere: drop
    // anything queued locally (the app already cleared its outbox
    // and in-flight ids, so late results stale-drop). Requests
    // already inside the worker channel cannot be recalled, but
    // the app drops their results without caching.
    if app.badges_mode() == tide_bootstrap::BadgesMode::Off {
        pending.clear();
        let _ = app.drain_badge_requests();
        return;
    }
    pending.extend(app.drain_badge_requests());
    if pending.is_empty() {
        return;
    }
    if request_tx.is_none() {
        // Bounded channels: the worker processes sequentially, so a
        // bounded request channel plus `try_send` below keeps the
        // pump from ever blocking or queueing unboundedly.
        let (new_request_tx, request_rx) = std::sync::mpsc::sync_channel(64);
        let (result_tx, new_result_rx) = std::sync::mpsc::sync_channel(64);
        let service = tide_bootstrap::badge_service(config);
        std::thread::spawn(move || {
            tide_bootstrap::badge_worker_loop(request_rx, result_tx, service);
        });
        *request_tx = Some(new_request_tx);
        *result_rx = Some(new_result_rx);
    }
    let Some(sender) = request_tx.as_ref() else {
        return;
    };
    let mut send_failed = false;
    while let Some(request) = pending.pop_front() {
        match sender.try_send(request.clone()) {
            Ok(()) => sent.push_back(request),
            Err(std::sync::mpsc::TrySendError::Full(_)) => {
                pending.push_front(request);
                break;
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                pending.push_front(request);
                send_failed = true;
                break;
            }
        }
    }
    if send_failed {
        *request_tx = None;
        *result_rx = None;
        // Requests sent to the dead worker are lost unless requeued:
        // put them back ahead of the unsent queue (order preserved)
        // so the respawned worker resends them.
        if !sent.is_empty() {
            let mut resumed: VecDeque<tide_bootstrap::BadgeRequest> = std::mem::take(sent);
            resumed.append(pending);
            *pending = resumed;
        }
    }
}

/// One badge-worker pump (plan §4), cloned from
/// [`pump_render_requests`]: forward queued requests, apply every
/// result already back (an accepted apply arms the caller's redraw
/// gate; stale results are dropped by the app), then forward again.
/// The first forward lazily spawns the single worker thread.
fn pump_badge_requests(
    app: &mut tide_bootstrap::EditorApp,
    request_tx: &mut Option<SyncSender<tide_bootstrap::BadgeRequest>>,
    result_rx: &mut Option<Receiver<tide_bootstrap::BadgeResult>>,
    pending: &mut VecDeque<tide_bootstrap::BadgeRequest>,
    sent: &mut VecDeque<tide_bootstrap::BadgeRequest>,
    config: &tide_config_toml::BadgesConfig,
) -> bool {
    forward_badge_requests(app, request_tx, result_rx, pending, sent, config);
    let mut applied = false;
    let mut disconnected = false;
    if let Some(receiver) = result_rx.as_ref() {
        loop {
            match receiver.try_recv() {
                Ok(result) => {
                    // Answered: no longer the pump's responsibility
                    // if the worker dies later in this batch.
                    if let Some(at) = sent
                        .iter()
                        .position(|r| r.request_id == result.request_id && r.key == result.key)
                    {
                        sent.remove(at);
                    }
                    if app.apply_badge_result(result) {
                        applied = true;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
    }
    if disconnected {
        *request_tx = None;
        *result_rx = None;
        // The worker died: requests sent but never answered would
        // wedge their app in-flight keys forever. Hand them back
        // to the app outbox (it requeues only still-in-flight ids)
        // and clear the pump's sent ledger.
        if !sent.is_empty() {
            let lost: Vec<tide_bootstrap::BadgeRequest> = sent.iter().cloned().collect();
            sent.clear();
            app.requeue_badge_requests(&lost);
        }
    }
    forward_badge_requests(app, request_tx, result_rx, pending, sent, config);
    applied
}

/// One message from the palette-index worker (lazy-explorer doc
/// §3.2): a batch of file paths, or the crawl's completion. Every
/// message carries its crawl generation; the app drops batches and
/// finishes whose generation is not the accepted one, so a
/// superseded worker's late messages are harmless even if they
/// somehow arrive after a restart.
#[derive(Debug, PartialEq, Eq)]
enum IndexMsg {
    Batch {
        generation: u64,
        entries: Vec<PathBuf>,
    },
    Done {
        generation: u64,
        truncated: bool,
    },
}

/// Files per palette-index batch from the worker (doc §3.2: 1,024).
const INDEX_BATCH_SIZE: usize = 1024;
/// Check for worker results promptly while an open palette is loading.
const INDEX_POLL_INTERVAL: Duration = Duration::from_millis(16);
/// Poll interval while any worker result is due (render, listing, git,
/// badge): results show up within a few ms of completing.
const WORKER_POLL_INTERVAL: Duration = Duration::from_millis(8);

/// Owns the palette-index worker lifecycle (doc §3.2): the
/// generation counter, the worker's cancel flag, and its result
/// channel. The worker thread itself is detached (the established
/// no-join pattern): it exits when its sends fail (receiver
/// dropped on restart/shutdown) or the crawl finishes and the
/// `Done` send fails.
///
/// Generations start at 1 (`0` is the app's legacy-seeding
/// generation and never names a crawl). The tree root never
/// changes today, so the only restart trigger is the watcher
/// rescan (§4.3); a future root change would restart exactly the
/// same way (cancel + drop + `begin_files_reindex(clear=true)`).
struct PaletteIndexState {
    generation: u64,
    seed_invalidated: bool,
    cancel: Option<Arc<AtomicBool>>,
    receiver: Option<Receiver<IndexMsg>>,
}

impl PaletteIndexState {
    fn new() -> Self {
        Self {
            generation: 0,
            seed_invalidated: false,
            cancel: None,
            receiver: None,
        }
    }

    /// Spawns the index worker for `generation` (must already be
    /// recorded in the app via `begin_files_reindex`). The thread
    /// streams `tide_bootstrap::for_each_file_batch` chunks over
    /// the channel and finishes with `Done`; the callback stops
    /// the crawl when a send fails (receiver dropped) or the
    /// cancel flag reads true.
    fn spawn(&mut self, root: &Path) {
        let (sender, receiver) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let generation = self.generation;
        let worker_root = root.to_path_buf();
        std::thread::spawn(move || {
            let stats = tide_bootstrap::for_each_file_batch(
                &worker_root,
                &worker_cancel,
                INDEX_BATCH_SIZE,
                &mut |entries| {
                    sender
                        .send(IndexMsg::Batch {
                            generation,
                            entries,
                        })
                        .is_ok()
                        && !worker_cancel.load(Ordering::SeqCst)
                },
            );
            let _ = sender.send(IndexMsg::Done {
                generation,
                truncated: stats.truncated,
            });
        });
        self.cancel = Some(cancel);
        self.receiver = Some(receiver);
    }

    /// Starts the recursive crawl when the file palette is first
    /// opened. Keep the root-level seed and watcher patches unless
    /// a pathless rescan invalidated them before the first open.
    fn ensure_started(&mut self, app: &mut tide_bootstrap::EditorApp, root: &Path) {
        if self.generation != 0 || !app.is_palette_open() {
            return;
        }
        self.generation = 1;
        app.begin_files_reindex(self.generation, self.seed_invalidated);
        self.spawn(root);
    }

    /// Restarts the index at the next generation (watcher rescan,
    /// doc §4.3): cancels the in-flight crawl, drops its receiver
    /// (its next send fails and the thread exits), clears the
    /// app's file list via `begin_files_reindex(clear=true)`, and
    /// spawns a fresh crawl. Watcher create/remove patches
    /// applied before the restart are superseded by the new crawl;
    /// patches applied afterwards dedupe against its batches.
    fn restart(&mut self, app: &mut tide_bootstrap::EditorApp, root: &Path) {
        if self.generation == 0 {
            self.seed_invalidated = true;
            return;
        }
        self.generation = if self.generation == u64::MAX {
            1
        } else {
            self.generation.saturating_add(1)
        };
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::SeqCst);
        }
        self.receiver = None;
        self.cancel = None;
        app.begin_files_reindex(self.generation, true);
        self.spawn(root);
    }

    /// One palette-index pump (doc §3.2): drains every queued
    /// message, coalescing consecutive same-generation batches
    /// into a single `apply_files_batch` call (so an open palette
    /// recomputes at most once per pump, not per batch), then
    /// applies `Done` finishes. Returns whether the app accepted
    /// anything (the caller arms the redraw gate exactly like a
    /// listing landing). A disconnected channel (worker died
    /// without `Done`) clears the handles; the app's indexing
    /// flag then stays set until a rescan restart — accepted v1
    /// behaviour, matching the listing worker's.
    fn pump(&mut self, app: &mut tide_bootstrap::EditorApp) -> bool {
        let Some(receiver) = self.receiver.take() else {
            return false;
        };
        let mut applied = false;
        let mut disconnected = false;
        let mut pending: Vec<PathBuf> = Vec::new();
        let mut pending_generation: Option<u64> = None;
        loop {
            match receiver.try_recv() {
                Ok(IndexMsg::Batch {
                    generation,
                    entries,
                }) => match pending_generation {
                    Some(current) if current == generation => pending.extend(entries),
                    _ => {
                        apply_pending_batch(
                            app,
                            &mut pending,
                            &mut pending_generation,
                            &mut applied,
                        );
                        pending_generation = Some(generation);
                        pending = entries;
                    }
                },
                Ok(IndexMsg::Done {
                    generation,
                    truncated,
                }) => {
                    apply_pending_batch(app, &mut pending, &mut pending_generation, &mut applied);
                    if app.finish_files_reindex(generation, truncated) {
                        applied = true;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        apply_pending_batch(app, &mut pending, &mut pending_generation, &mut applied);
        if disconnected {
            self.cancel = None;
        } else {
            self.receiver = Some(receiver);
        }
        applied
    }
}

/// Applies the coalesced pending batch, if any, reporting an
/// accepted batch through `applied`.
fn apply_pending_batch(
    app: &mut tide_bootstrap::EditorApp,
    pending: &mut Vec<PathBuf>,
    pending_generation: &mut Option<u64>,
    applied: &mut bool,
) {
    if let Some(generation) = pending_generation.take() {
        let batch = std::mem::take(pending);
        if app.apply_files_batch(generation, batch) {
            *applied = true;
        }
    }
}

/// Runs the editor loop. Returns the app on a clean exit (Ctrl+C)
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
    // Badges policy snapshot (badge fetcher endpoint/allow-list and
    // the render worker's parser endpoint host); captured before
    // `config` moves into the app builder, so both pumps spawn
    // their workers from the same config the app was built with.
    let badge_config = config.badges.clone();
    let image_mode = config.editor.image_mode.trim();
    let native_images = terminal.capabilities().kitty_graphics == Support::Yes
        && !image_mode.eq_ignore_ascii_case("halfblock")
        && !image_mode.eq_ignore_ascii_case("card");
    let mut app = build_app_with_graphics(path.clone(), config, width, height, native_images)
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
    // Watcher setup (including the recursive root watch) runs on a
    // background thread started after the first frame: a recursive
    // `watch` walks the entire tree and must not delay first paint.
    let mut watcher: Option<BoxedWatcher> = None;
    let mut receiver: Option<tide_watch_api::WatchReceiver> = None;
    let mut watched_target: Option<(PathBuf, bool)> = None;
    let mut watcher_ready: Option<Receiver<WatcherReady>> = None;
    let mut watcher_started = false;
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
    // Lazy explorer (doc §2.2/§5-S3): startup lists only the root
    // level synchronously (see `rebuild_explorer_root_only`); the
    // directory-listing worker below is spawned lazily on the
    // first queued request, and listings apply per-directory, so
    // there is no whole-tree application to wait for. The palette
    // file index likewise starts on demand: opening the palette
    // begins the background crawl, and the app dedupes its sorted
    // batches against the seed and any watcher patches.
    let mut phases = tide_bootstrap::StartupPhases::new();
    let mut first_draw_done = false;
    let mut last_pointer = PointerShape::Default;
    let mut palette_index = PaletteIndexState::new();
    // Directory-listing worker channel state (doc §2.2): both ends
    // `None` until the first request is forwarded; requests that
    // could not be sent (worker died) wait in `dir_pending` for
    // the respawn on a later pump. `watch_root` is the fixed
    // startup tree root the (root-anchored) lister captures.
    let mut dir_request_tx: Option<Sender<tide_bootstrap::DirListingRequest>> = None;
    let mut dir_result_rx: Option<Receiver<tide_bootstrap::DirListingResult>> = None;
    let mut dir_pending: VecDeque<tide_bootstrap::DirListingRequest> = VecDeque::new();
    // Render-worker channel state (off-thread doc §2.2): both ends
    // `None` until the first request is forwarded (lazy spawn,
    // like the listings above); the pending slot is depth-1
    // `Option` — a newer request replaces an unsent one. The pump
    // runs at both pump points; the worker spawns on first forward.
    let mut render_request_tx: Option<Sender<tide_bootstrap::RenderRequest>> = None;
    let mut render_result_rx: Option<Receiver<tide_bootstrap::RenderResult>> = None;
    let mut render_pending: Option<tide_bootstrap::RenderRequest> = None;
    // Badge-worker channel state (plan §4): both ends `None` until
    // the first request is forwarded (lazy spawn); unsent requests
    // wait in `badge_pending` for a respawn. The pump runs at both
    // pump points alongside the render pump.
    let mut badge_request_tx: Option<SyncSender<tide_bootstrap::BadgeRequest>> = None;
    let mut badge_result_rx: Option<Receiver<tide_bootstrap::BadgeResult>> = None;
    let mut badge_pending: VecDeque<tide_bootstrap::BadgeRequest> = VecDeque::new();
    // Requests handed to the badge worker but not yet answered, so
    // a worker death can requeue them instead of wedging their keys.
    let mut badge_sent: VecDeque<tide_bootstrap::BadgeRequest> = VecDeque::new();
    // Commit/diff viewer worker (lazy: inert until the first `Ctrl+G`).
    let mut vcs_pump = VcsPump::default();
    let mut highlight_pump = HighlightPump::default();
    // First-seen time of the pending (debounced) watcher batch.
    let mut watcher_pending_since: Option<Instant> = None;

    loop {
        // Collect the background watcher once its initial watch has
        // finished installing (non-blocking).
        if let Some(ready) = watcher_ready.as_ref() {
            match ready.try_recv() {
                Ok((ready_watcher, ready_receiver, attached)) => {
                    watcher = Some(ready_watcher);
                    receiver = Some(ready_receiver);
                    watched_target = attached;
                    watcher_ready = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => watcher_ready = None,
            }
        }
        // Listing pump, point (a) (doc §2.2): apply any completed
        // listings before the draw gate is consumed so a landing
        // result draws this same iteration; an accepted result
        // arms the gate exactly like a handler `Redraw`.
        if pump_dir_listings(
            &mut app,
            &mut dir_request_tx,
            &mut dir_result_rx,
            &mut dir_pending,
            &watch_root,
        ) {
            redraw_gate.note_action(Action::Redraw);
        }
        // Render pump, point (a) (off-thread doc §2.2): apply any
        // completed render before the draw gate is consumed; an
        // accepted result (or its sync fallback) arms the gate.
        if pump_render_requests(
            &mut app,
            &mut render_request_tx,
            &mut render_result_rx,
            &mut render_pending,
            &badge_config,
        ) {
            redraw_gate.note_action(Action::Redraw);
        }
        // Badge pump, point (a) (plan §4): apply any completed badge
        // fetch before the draw gate is consumed; an accepted apply
        // arms the gate exactly like a handler `Redraw`.
        if pump_badge_requests(
            &mut app,
            &mut badge_request_tx,
            &mut badge_result_rx,
            &mut badge_pending,
            &mut badge_sent,
            &badge_config,
        ) {
            redraw_gate.note_action(Action::Redraw);
        }
        if vcs_pump.pump(&mut app, &watch_root) {
            redraw_gate.note_action(Action::Redraw);
        }
        if highlight_pump.pump(&mut app) {
            redraw_gate.note_action(Action::Redraw);
        }
        // Palette-index pump, point (a) (doc §3.2): same loop
        // region as the listings — batches that landed during the
        // poll apply (coalesced) before this iteration's draw.
        if palette_index.pump(&mut app) {
            redraw_gate.note_action(Action::Redraw);
        }
        // Re-aim each iteration from current app state, in case the
        // event handler changed the bound path. The tree root is
        // fixed at startup, so with a tree wired this is a no-op
        // after the first aim.
        if let Some(watcher) = &mut watcher {
            let target = watcher_target(
                app.explorer_tree().map(|tree| tree.root()),
                app.path().map(PathBuf::as_path),
            );
            reaim_watcher(watcher.as_mut(), &mut watched_target, target);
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
            let mut rendered = None;
            terminal
                .draw(|frame| {
                    rendered = Some(tide_bootstrap::draw_frame_with_graphics(
                        frame,
                        &view,
                        &theme,
                        native_images,
                    ));
                })
                .context("failed to draw frame")?;
            // OSC 8 hyperlinks: only when positively detected or
            // explicitly configured (`[terminal] osc8 = true`); the
            // presenter itself also no-ops unless enabled. Runs are
            // presented after the draw so the terminal associates
            // them with the cells just written.
            if let Some((body, images)) = rendered {
                if terminal.capabilities().osc8_hyperlinks == Support::Yes {
                    let runs = tide_bootstrap::osc8_links_for_view(&view, body);
                    if let Err(err) = terminal.present_links(&runs) {
                        tracing::warn!(error = %err, "failed to present hyperlinks");
                    }
                }
                if native_images && let Err(err) = terminal.present_images(&images) {
                    tracing::warn!(error = %err, "failed to present images");
                }
            }
            if let Err(err) =
                terminal.set_cursor_shape(shape.unwrap_or(TerminalCursorShape::Hidden))
            {
                tracing::warn!(error = %err, "failed to set cursor shape");
            }
            if !first_draw_done {
                first_draw_done = true;
                phases.mark("first_draw");
            }
        }

        // Resize pointer over the sidebar divider (every iteration:
        // hover motion does not redraw).
        let pointer = app.pointer_shape();
        if pointer != last_pointer {
            last_pointer = pointer;
            if let Err(err) = terminal.set_pointer_shape(pointer) {
                tracing::warn!(error = %err, "failed to set pointer shape");
            }
        }

        // Background palette index (doc §3.2/S4): spawned after
        // the first frame (generation 1 over the startup seed);
        // batches stream in via the pumps above and below, never
        // replacing the lazy explorer tree.
        if first_draw_done {
            if !watcher_started {
                watcher_started = true;
                let target = watcher_target(
                    app.explorer_tree().map(|tree| tree.root()),
                    app.path().map(PathBuf::as_path),
                );
                watcher_ready = Some(spawn_watcher_setup(watch_root.clone(), target));
            }
            palette_index.ensure_started(&mut app, &watch_root);
        }

        // Poll with a timeout so worker and watcher events are drained promptly
        // even while the user is idle. A timeout arms no redraw by
        // itself (see `RedrawGate`); only the handler's `Redraw` and
        // watcher batches below do. Phase 3: after the first
        // (blocking) poll, drain every already-pending terminal
        // event with a zero timeout — a typed/paste/autorepeat
        // burst is handled back-to-back and coalesced into the one
        // frame the gate arms — capped so a flooded terminal still
        // yields to drawing and watcher handling regularly.
        let mut quit = false;
        let mut handled = 0usize;
        let mut first_poll = true;
        while handled < MAX_EVENTS_PER_FRAME {
            let timeout = if first_poll {
                if app.has_inflight_work() || !badge_sent.is_empty() {
                    // Worker results are only noticed between polls: poll
                    // quickly while any are due, idle at 200 ms otherwise.
                    WORKER_POLL_INTERVAL
                } else if app.is_palette_open() && palette_index.receiver.is_some() {
                    INDEX_POLL_INTERVAL
                } else {
                    Duration::from_millis(200)
                }
            } else {
                Duration::ZERO
            };
            first_poll = false;
            let Some(event) = terminal
                .next_event_timeout(timeout)
                .context("failed to read terminal event")?
            else {
                break;
            };
            handled += 1;
            // B01: an editor error must not quit the editor (losing
            // the session save and any unsaved buffer). Recoverable
            // I/O failures never reach here — `handle_event` turns
            // them into status lines — so anything arriving here is
            // an invariant break: log it, redraw, and keep editing
            // rather than discarding the user's work.
            match app.handle_event(event) {
                Ok(Action::Quit) => {
                    quit = true;
                    break;
                }
                Ok(action) => redraw_gate.note_action(action),
                Err(error) => {
                    tracing::warn!(error = %error, "editor error (continuing)");
                    redraw_gate.note_action(Action::Redraw);
                }
            }
        }
        if quit {
            break;
        }

        // Drain whenever a receiver exists, even with no file bound
        // (e.g. a directory launch): tree/index handling below is
        // not gated on `app.path()`, so bursts cannot accumulate
        // unseen in the channel until a file is opened.
        if let Some(receiver) = &receiver {
            let mut got_new = false;
            while let Ok(watch_event) = receiver.try_recv() {
                coalescer.push(watch_event);
                got_new = true;
            }
            if got_new && watcher_pending_since.is_none() {
                watcher_pending_since = Some(Instant::now());
            }
            // Phase 3 debounce: hold the batch until the burst goes
            // quiet for WATCHER_DEBOUNCE (see `watcher_batch_due`).
            if watcher_batch_due(watcher_pending_since, got_new, Instant::now()) {
                watcher_pending_since = None;
                let events = coalescer.drain();
                // Any non-empty batch may have changed the tree, the
                // file list, or the bound buffer (the reload path reports
                // no `Action`), so it arms the next frame; an empty drain
                // is the idle case and arms nothing.
                redraw_gate.note_watcher_events(events.len());
                if !events.is_empty() {
                    // Lazy watcher mapping (doc §4): the batch maps
                    // to per-directory invalidations plus palette
                    // file patches — never a whole-tree rebuild on
                    // this thread. `App::invalidate_dir` ignores
                    // `Unloaded` directories (fresh on first
                    // expand), so untouched branches cost nothing;
                    // a path-less rescan invalidates every loaded
                    // directory plus the root and invalidates the
                    // palette seed or restarts an existing index:
                    // the old crawl is cancelled and its late
                    // batches are dropped by the app's generation
                    // check, while patches in this same batch were
                    // already applied above and are superseded by
                    // the new crawl's authoritative walk. Own-save echo maps to no
                    // action at all (the `Changed`-on-bound-file
                    // row), and the reload check below still runs.
                    // The root is the startup tree root — only when
                    // no tree is wired does the mapping fall back
                    // to `explorer_root` of the bound file.
                    let root = app
                        .explorer_tree()
                        .map(|tree| tree.root().to_path_buf())
                        .unwrap_or_else(|| {
                            tide_bootstrap::explorer_root(app.path().map(PathBuf::as_path))
                        });
                    let actions = watcher_actions(&events, &root, app.path().map(PathBuf::as_path));
                    for created in &actions.files_created {
                        app.index_file_created(created);
                    }
                    for removed in &actions.files_removed {
                        app.index_file_removed(removed);
                    }
                    if actions.rescan {
                        app.invalidate_loaded_dirs();
                        palette_index.restart(&mut app, &root);
                    } else {
                        for dir in &actions.dirs_to_invalidate {
                            app.invalidate_dir(dir);
                        }
                    }
                    // Current-file reload semantics are unchanged: only
                    // a bound file, and only on a current-file match.
                    // B03: a reload failure (the bound file was deleted
                    // or became unreadable) is logged, never fatal — the
                    // app already keeps the buffer and sets a status.
                    if let Some(current) = app.path().cloned()
                        && events_match_current(&events, &current)
                        && let Err(error) = app.handle_external_change()
                    {
                        tracing::warn!(error = %error, "external reload failed (continuing)");
                    }
                }
            }
        }

        // Listing pump, point (b) (doc §2.2): forward requests
        // queued by this iteration's terminal handling (expands)
        // and watcher handling (invalidations) to the worker now,
        // instead of waiting out the next 200 ms poll.
        if pump_dir_listings(
            &mut app,
            &mut dir_request_tx,
            &mut dir_result_rx,
            &mut dir_pending,
            &watch_root,
        ) {
            redraw_gate.note_action(Action::Redraw);
        }
        // Render pump, point (b) (off-thread doc §2.2): forward a
        // request queued by this iteration's handling now, and
        // apply any result that already landed, instead of waiting
        // out the next 200 ms poll.
        if pump_render_requests(
            &mut app,
            &mut render_request_tx,
            &mut render_result_rx,
            &mut render_pending,
            &badge_config,
        ) {
            redraw_gate.note_action(Action::Redraw);
        }
        // Badge pump, point (b) (plan §4): forward requests queued
        // by this iteration's handling now, and apply any result
        // that already landed, instead of waiting out the next poll.
        if pump_badge_requests(
            &mut app,
            &mut badge_request_tx,
            &mut badge_result_rx,
            &mut badge_pending,
            &mut badge_sent,
            &badge_config,
        ) {
            redraw_gate.note_action(Action::Redraw);
        }
        if vcs_pump.pump(&mut app, &watch_root) {
            redraw_gate.note_action(Action::Redraw);
        }
        if highlight_pump.pump(&mut app) {
            redraw_gate.note_action(Action::Redraw);
        }
        // Palette-index pump, point (b) (doc §3.2): apply batches
        // that landed during this iteration's event/watcher
        // handling (including a rescan restart's first batches)
        // before the next draw gate is consumed.
        palette_index.ensure_started(&mut app, &watch_root);
        if palette_index.pump(&mut app) {
            redraw_gate.note_action(Action::Redraw);
        }
    }
    // Shutdown: dropping the channel ends here closes the worker's
    // request receiver (and its result sends fail once our
    // receiver drops), so the detached worker thread exits by
    // itself — the same no-join pattern as the index thread above.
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

    fn watch_ev(kind: tide_watch_api::WatchKind, paths: &[&Path]) -> tide_watch_api::WatchEvent {
        tide_watch_api::WatchEvent::new(kind, paths.iter().map(|path| path.to_path_buf()).collect())
    }

    #[test]
    fn watcher_actions_own_save_and_empty_batches_are_noops() {
        use tide_watch_api::WatchKind;

        let root = Path::new("/a");
        let current = Path::new("/a/note.md");
        // B10 subsumed: content-only change on the bound file maps
        // to no tree/index action whatsoever.
        let actions = watcher_actions(
            &[watch_ev(
                WatchKind::Changed,
                &[root.join("note.md").as_path()],
            )],
            root,
            Some(current),
        );
        assert_eq!(actions, WatcherActions::default());
        assert_eq!(
            watcher_actions(&[], root, Some(current)),
            WatcherActions::default()
        );
    }

    #[test]
    fn watcher_actions_create_remove_rename_mapping() {
        use tide_watch_api::WatchKind;

        let dir = config_temp_dir("watcher-actions");
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).expect("mkdir sub");
        let new_file = sub.join("new.md");
        std::fs::write(&new_file, "x").expect("seed new");
        let second = sub.join("second.md");
        std::fs::write(&second, "x").expect("seed second");
        std::fs::create_dir(dir.join("newdir")).expect("mkdir newdir");

        // Created file: invalidate its parent, patch the index.
        let actions = watcher_actions(
            &[watch_ev(WatchKind::Created, &[new_file.as_path()])],
            &dir,
            None,
        );
        assert_eq!(actions.dirs_to_invalidate, vec![sub.clone()]);
        assert_eq!(actions.files_created, vec![new_file.clone()]);
        assert!(actions.files_removed.is_empty() && !actions.rescan);

        // Two creates in one dir dedupe to one invalidation.
        let actions = watcher_actions(
            &[
                watch_ev(WatchKind::Created, &[new_file.as_path()]),
                watch_ev(WatchKind::Created, &[second.as_path()]),
            ],
            &dir,
            None,
        );
        assert_eq!(actions.dirs_to_invalidate, vec![sub.clone()]);
        assert_eq!(actions.files_created, vec![new_file.clone(), second]);

        // Created directory: invalidate the parent (root), no
        // palette patch (§4.2 stat filter).
        let actions = watcher_actions(
            &[watch_ev(
                WatchKind::Created,
                &[dir.join("newdir").as_path()],
            )],
            &dir,
            None,
        );
        assert_eq!(actions.dirs_to_invalidate, vec![dir.clone()]);
        assert!(actions.files_created.is_empty());

        // Removed: invalidate the parent, remove from the index
        // (no stat needed — the path is gone).
        let gone = sub.join("gone.md");
        let actions = watcher_actions(
            &[watch_ev(WatchKind::Removed, &[gone.as_path()])],
            &dir,
            None,
        );
        assert_eq!(actions.dirs_to_invalidate, vec![sub.clone()]);
        assert_eq!(actions.files_removed, [gone]);

        // Rename across directories: both parents invalidated,
        // removed(from) + created(to).
        let from = sub.join("old.md");
        let to = dir.join("moved.md");
        std::fs::write(&to, "x").expect("seed moved");
        let actions = watcher_actions(
            &[watch_ev(
                WatchKind::Renamed,
                &[from.as_path(), to.as_path()],
            )],
            &dir,
            None,
        );
        assert_eq!(
            actions.dirs_to_invalidate,
            vec![sub.clone(), dir.clone()],
            "{actions:?}"
        );
        assert_eq!(actions.files_removed, [from]);
        assert_eq!(actions.files_created, vec![to]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watcher_removed_path_maps_under_noncanonical_root() {
        use tide_watch_api::WatchKind;
        let dir = config_temp_dir("watcher-remove-relative");
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).expect("mkdir sub");
        // A lexical root (not equal to its canonical form) makes
        // strip_prefix fail for the absolute watcher path; the
        // removed file cannot canonicalize (it is gone), so mapping
        // must fall back to canonicalizing its parent.
        let lexical_root = sub.join("..");
        let gone = sub.join("gone.md");
        let actions = watcher_actions(
            &[watch_ev(WatchKind::Removed, &[gone.as_path()])],
            &lexical_root,
            None,
        );
        assert!(!actions.dirs_to_invalidate.is_empty(), "{actions:?}");
        assert_eq!(actions.files_removed.len(), 1, "{actions:?}");
        assert!(actions.files_removed[0].ends_with("gone.md"), "{actions:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watcher_actions_changed_other_and_rescan_mapping() {
        use tide_watch_api::WatchKind;

        let dir = config_temp_dir("watcher-changed");
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).expect("mkdir sub");
        let existing = sub.join("existing.md");
        std::fs::write(&existing, "x").expect("seed existing");

        // Changed non-bound file: no tree action; palette create
        // candidate (deduped insert in the app) for missed creates.
        let actions = watcher_actions(
            &[watch_ev(WatchKind::Changed, &[existing.as_path()])],
            &dir,
            Some(&dir.join("bound.md")),
        );
        assert!(actions.dirs_to_invalidate.is_empty(), "{actions:?}");
        assert_eq!(actions.files_created, vec![existing]);

        // Changed directory: invalidate its parent.
        let actions = watcher_actions(
            &[watch_ev(WatchKind::Changed, &[sub.as_path()])],
            &dir,
            None,
        );
        assert_eq!(actions.dirs_to_invalidate, vec![dir.clone()]);
        assert!(actions.files_created.is_empty());

        // Changed vanished path: treated as removed-parent.
        let actions = watcher_actions(
            &[watch_ev(
                WatchKind::Changed,
                &[sub.join("gone.md").as_path()],
            )],
            &dir,
            None,
        );
        assert_eq!(actions.dirs_to_invalidate, vec![sub.clone()]);

        // Other with paths: parent invalidations, no palette patches.
        let actions = watcher_actions(
            &[watch_ev(WatchKind::Other, &[sub.join("x.md").as_path()])],
            &dir,
            None,
        );
        assert_eq!(actions.dirs_to_invalidate, vec![sub.clone()]);
        assert!(actions.files_created.is_empty() && actions.files_removed.is_empty());

        // Path-less Other: rescan only.
        let actions = watcher_actions(&[watch_ev(WatchKind::Other, &[])], &dir, None);
        assert_eq!(
            actions,
            WatcherActions {
                rescan: true,
                ..WatcherActions::default()
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watcher_actions_outside_root_ignored_and_canonical_remapped() {
        use tide_watch_api::WatchKind;

        let dir = config_temp_dir("watcher-remap");
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).expect("mkdir sub");
        let file = sub.join("new.md");
        std::fs::write(&file, "x").expect("seed");

        // Outside the root entirely: ignored.
        let outside_dir = config_temp_dir("watcher-outside");
        let outside_file = outside_dir.join("x.md");
        std::fs::write(&outside_file, "x").expect("seed outside");
        let actions = watcher_actions(
            &[watch_ev(WatchKind::Created, &[outside_file.as_path()])],
            &dir,
            None,
        );
        assert_eq!(actions, WatcherActions::default());

        // Canonical event path against the lexical root: remapped
        // back onto the lexical root form.
        let canonical = file.canonicalize().expect("canonicalize fixture");
        let actions = watcher_actions(
            &[watch_ev(WatchKind::Created, &[canonical.as_path()])],
            &dir,
            None,
        );
        assert_eq!(actions.dirs_to_invalidate, vec![sub.clone()], "{actions:?}");
        assert_eq!(actions.files_created, [file]);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside_dir);
    }

    fn sidebar_mouse_down(column: u16, row: u16) -> tide_terminal_api::TerminalEvent {
        tide_terminal_api::TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
            kind: tide_terminal_api::MouseEventKind::Down(tide_terminal_api::MouseButton::Left),
            column,
            row,
            modifiers: tide_terminal_api::Modifiers::from_bits(0),
        })
    }

    #[test]
    fn watcher_dispatch_invalidates_loaded_parent_and_ignores_unloaded() {
        use tide_watch_api::WatchKind;

        let dir = config_temp_dir("watcher-dispatch");
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).expect("mkdir sub");
        std::fs::write(sub.join("nested.md"), "x").expect("seed nested");
        let mut app = tide_bootstrap::build_app(Some(dir.clone()), 80, 24).expect("build app");

        // Unloaded parent: mapping names it, but the app ignores
        // the invalidation (fresh on first expand) — no request.
        let fresh = sub.join("fresh.md");
        std::fs::write(&fresh, "x").expect("seed fresh");
        let actions = watcher_actions(
            &[watch_ev(WatchKind::Created, &[fresh.as_path()])],
            &dir,
            app.path().map(PathBuf::as_path),
        );
        assert_eq!(actions.dirs_to_invalidate, vec![sub.clone()]);
        for parent in &actions.dirs_to_invalidate {
            assert!(!app.invalidate_dir(parent), "Unloaded must be ignored");
        }
        assert!(app.drain_dir_listing_requests().is_empty());

        // Load `sub` through the real lister + apply flow.
        app.handle_event(sidebar_mouse_down(2, 2))
            .expect("expand sub");
        let requests = app.drain_dir_listing_requests();
        assert_eq!(requests.len(), 1);
        let lister = tide_bootstrap::dir_lister(dir.clone());
        let listing = lister(&requests[0].path).expect("list sub");
        assert!(app.apply_dir_listing(&requests[0].path, Ok(listing), requests[0].request_id,));

        // Loaded parent: the same mapping now queues a re-list.
        let another = sub.join("another.md");
        std::fs::write(&another, "x").expect("seed another");
        let actions = watcher_actions(
            &[watch_ev(WatchKind::Created, &[another.as_path()])],
            &dir,
            app.path().map(PathBuf::as_path),
        );
        for parent in &actions.dirs_to_invalidate {
            assert!(app.invalidate_dir(parent), "Loaded must re-list");
        }
        let queued = app.drain_dir_listing_requests();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].path, sub);

        // Rescan: every loaded dir (root + sub) re-requests.
        assert!(app.invalidate_loaded_dirs() >= 2);
        let queued = app.drain_dir_listing_requests();
        assert!(queued.iter().any(|request| request.path == dir));
        assert!(queued.iter().any(|request| request.path == sub));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn palette_index_patches_preserve_selection() {
        use tide_terminal_api::{KeyCode, KeyEvent, Modifiers, TerminalEvent};

        let dir = config_temp_dir("palette-patch");
        for name in ["a.md", "b.md", "c.md"] {
            std::fs::write(dir.join(name), "x").expect("seed");
        }
        let mut app = tide_bootstrap::build_app(Some(dir.clone()), 80, 24).expect("build app");
        let press = |code: KeyCode, modifiers: Modifiers| {
            TerminalEvent::Key(KeyEvent::press(code, modifiers))
        };
        app.handle_event(press(KeyCode::Char('p'), Modifiers::CONTROL))
            .expect("open palette");
        app.handle_event(press(KeyCode::Down, Modifiers::from_bits(0)))
            .expect("select second");
        let before = app.view().overlay.palette.clone().expect("palette open");
        let selected_label = before.items[before.selected].clone();

        // A created file landing in the index must not yank the
        // selection; a removed one disappears from the matches.
        app.index_file_created(&dir.join("a0.md"));
        app.index_file_created(&dir.join("a0.md")); // dedupe
        app.index_file_removed(&dir.join("a.md"));
        let after = app.view().overlay.palette.clone().expect("palette open");
        assert_eq!(
            after.items[after.selected], selected_label,
            "selection preserved by path: {before:?} -> {after:?}"
        );
        assert!(
            after.items.iter().any(|item| item.ends_with("a0.md")),
            "{after:?}"
        );
        assert!(
            !after.items.iter().any(|item| item.ends_with("/a.md")),
            "{after:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn palette_index_pump_applies_coalesced_batches_and_drops_stale() {
        use tide_terminal_api::{KeyCode, KeyEvent, Modifiers, TerminalEvent};

        let dir = config_temp_dir("index-pump");
        for name in ["a.md", "b.md", "c.md"] {
            std::fs::write(dir.join(name), "x").expect("seed");
        }
        let mut app = tide_bootstrap::build_app(Some(dir.clone()), 80, 24).expect("build app");
        // Generation 1 begins over the startup root seed (a/b/c).
        app.begin_files_reindex(1, false);

        let (sender, receiver) = std::sync::mpsc::channel();
        let mut state = PaletteIndexState {
            generation: 1,
            seed_invalidated: false,
            cancel: None,
            receiver: Some(receiver),
        };
        // Two same-generation batches (coalesced into one apply),
        // a stale batch + stale finish from a superseded crawl,
        // then the real finish.
        sender
            .send(IndexMsg::Batch {
                generation: 1,
                entries: vec![dir.join("a0.md"), dir.join("a.md")],
            })
            .expect("send batch 1");
        sender
            .send(IndexMsg::Batch {
                generation: 1,
                entries: vec![dir.join("d.md")],
            })
            .expect("send batch 2");
        sender
            .send(IndexMsg::Batch {
                generation: 99,
                entries: vec![dir.join("stale.md")],
            })
            .expect("send stale batch");
        sender
            .send(IndexMsg::Done {
                generation: 99,
                truncated: true,
            })
            .expect("send stale done");
        sender
            .send(IndexMsg::Done {
                generation: 1,
                truncated: false,
            })
            .expect("send done");

        assert!(state.pump(&mut app), "accepted batch+done arm a redraw");
        assert_eq!(app.files_generation(), 1);
        assert!(!app.palette_indexing());
        assert!(!app.files_truncated(), "stale finish must not truncate");

        app.handle_event(TerminalEvent::Key(KeyEvent::press(
            KeyCode::Char('p'),
            Modifiers::CONTROL,
        )))
        .expect("open palette");
        let palette = app.view().overlay.palette.clone().expect("palette open");
        assert!(!palette.indexing);
        assert_eq!(palette.indexed_files, 5, "{palette:?}");
        for expected in ["a.md", "a0.md", "b.md", "c.md", "d.md"] {
            assert!(
                palette.items.iter().any(|item| item.ends_with(expected)),
                "{expected} in {palette:?}"
            );
        }
        assert!(
            !palette.items.iter().any(|item| item.ends_with("stale.md")),
            "stale batch dropped: {palette:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn palette_index_defers_watcher_rescan_until_first_open() {
        use tide_terminal_api::{KeyCode, KeyEvent, Modifiers, TerminalEvent};

        let dir = config_temp_dir("index-on-demand");
        let stale = dir.join("stale.md");
        let nested = dir.join("nested");
        std::fs::write(&stale, "x").expect("seed");
        std::fs::create_dir(&nested).expect("nested dir");
        std::fs::write(nested.join("fresh.md"), "x").expect("nested file");
        let mut app = tide_bootstrap::build_app(Some(dir.clone()), 80, 24).expect("build app");
        let mut state = PaletteIndexState::new();

        state.ensure_started(&mut app, &dir);
        assert_eq!(app.files_generation(), 0);
        assert!(state.receiver.is_none());

        std::fs::remove_file(stale).expect("remove seeded file before rescan");
        state.restart(&mut app, &dir);
        state.ensure_started(&mut app, &dir);
        assert_eq!(app.files_generation(), 0);
        assert!(state.receiver.is_none());
        assert!(!app.palette_indexing());

        app.handle_event(TerminalEvent::Key(KeyEvent::press(
            KeyCode::Char('p'),
            Modifiers::CONTROL,
        )))
        .expect("open palette");
        state.ensure_started(&mut app, &dir);
        assert_eq!(app.files_generation(), 1);
        let palette = app.view().overlay.palette.expect("palette open");
        assert!(palette.indexing);
        assert!(palette.items.is_empty(), "invalidated seed: {palette:?}");

        let deadline = Instant::now() + Duration::from_secs(10);
        while app.palette_indexing() {
            state.pump(&mut app);
            assert!(Instant::now() < deadline, "index crawl must finish");
            std::thread::sleep(Duration::from_millis(5));
        }
        let palette = app.view().overlay.palette.expect("palette open");
        assert_eq!(palette.indexed_files, 1, "{palette:?}");
        assert!(palette.items.iter().any(|item| item.ends_with("fresh.md")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn palette_index_restart_bumps_generation_and_reindexes() {
        use tide_terminal_api::{KeyCode, KeyEvent, Modifiers, TerminalEvent};

        let dir = config_temp_dir("index-restart");
        for name in ["x.md", "y.md"] {
            std::fs::write(dir.join(name), "x").expect("seed");
        }
        let mut app = tide_bootstrap::build_app(Some(dir.clone()), 80, 24).expect("build app");
        let mut state = PaletteIndexState::new();

        app.handle_event(TerminalEvent::Key(KeyEvent::press(
            KeyCode::Char('p'),
            Modifiers::CONTROL,
        )))
        .expect("open palette");
        state.ensure_started(&mut app, &dir);
        assert_eq!(state.generation, 1);
        assert_eq!(app.files_generation(), 1);
        assert!(app.palette_indexing());

        // Rescan restart (doc §4.3): generation bumps, the list
        // clears, and a fresh crawl streams in to completion.
        state.restart(&mut app, &dir);
        assert_eq!(state.generation, 2);
        assert_eq!(app.files_generation(), 2);
        assert!(app.palette_indexing(), "restart begins indexing");

        let deadline = Instant::now() + Duration::from_secs(10);
        while app.palette_indexing() {
            state.pump(&mut app);
            assert!(Instant::now() < deadline, "index crawl must finish");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!app.files_truncated());

        // A late message from generation 1 is dropped by the pump.
        state.ensure_started(&mut app, &dir); // no-op: generation stays 2
        assert_eq!(app.files_generation(), 2);

        let palette = app.view().overlay.palette.clone().expect("palette open");
        assert_eq!(palette.indexed_files, 2, "{palette:?}");
        assert!(palette.items.iter().any(|item| item.ends_with("x.md")));
        assert!(palette.items.iter().any(|item| item.ends_with("y.md")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dir_worker_barrier_expand_shows_loading_then_lands() {
        use std::sync::{Arc, Condvar, Mutex};
        use std::time::Duration as StdDuration;

        let dir = config_temp_dir("dir-barrier");
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).expect("mkdir sub");
        std::fs::write(sub.join("nested.md"), "x").expect("seed nested");
        let mut app = tide_bootstrap::build_app(Some(dir.clone()), 80, 24).expect("build app");

        // Gate-controlled lister: signals entry, blocks until
        // released, then delegates to the real bootstrap lister.
        struct Gate {
            entered: bool,
            released: bool,
        }
        let gate = Arc::new((
            Mutex::new(Gate {
                entered: false,
                released: false,
            }),
            Condvar::new(),
        ));
        let real = tide_bootstrap::dir_lister(dir.clone());
        let gate_lister: tide_bootstrap::DirLister = Arc::new({
            let gate = Arc::clone(&gate);
            move |path: &Path| {
                let mut state = gate.0.lock().expect("gate lock");
                state.entered = true;
                gate.1.notify_all();
                while !state.released {
                    state = gate.1.wait(state).expect("gate wait");
                }
                drop(state);
                real(path)
            }
        });
        let (request_tx, request_rx) = std::sync::mpsc::channel();
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            tide_bootstrap::dir_listing_worker_loop(request_rx, result_tx, gate_lister);
        });

        // `sub/` is the only root entry (below the gutter and header):
        // the press expands it and queues one listing request.
        app.handle_event(sidebar_mouse_down(2, 2))
            .expect("sidebar press");
        let requests = app.drain_dir_listing_requests();
        assert_eq!(requests.len(), 1, "expand queues one request");
        assert_eq!(requests[0].path, sub);
        for request in requests {
            request_tx.send(request).expect("forward to worker");
        }

        // While the gate is shut the worker is inside the lister
        // and no result has been applied: the sidebar already
        // renders (first-frame proxy) with a Loading row.
        {
            let mut state = gate.0.lock().expect("gate lock");
            while !state.entered {
                state = gate
                    .1
                    .wait_timeout(state, StdDuration::from_secs(10))
                    .expect("gate wait_timeout")
                    .0;
                assert!(state.entered, "worker must enter the gated lister");
            }
        }
        let texts: Vec<String> = app
            .view()
            .overlay
            .sidebar
            .iter()
            .map(|row| row.text())
            .collect();
        assert!(texts.iter().any(|t| t.contains('…')), "{texts:?}");
        assert!(!texts.iter().any(|t| t.contains("nested.md")), "{texts:?}");

        // Release the gate, apply the received result, and the
        // child lands.
        {
            let mut state = gate.0.lock().expect("gate lock");
            state.released = true;
            gate.1.notify_all();
        }
        let result = result_rx.recv().expect("worker result");
        assert!(app.apply_dir_listing(&result.path, result.result, result.request_id));
        let texts: Vec<String> = app
            .view()
            .overlay
            .sidebar
            .iter()
            .map(|row| row.text())
            .collect();
        assert!(texts.iter().any(|t| t.contains("nested.md")), "{texts:?}");
        assert!(!texts.iter().any(|t| t.contains('…')), "{texts:?}");

        drop(request_tx);
        worker.join().expect("worker exits when requests close");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_pump_spawns_worker_on_first_request_and_applies() {
        // End-to-end slice-2/3 path: the production composition
        // root opts into offload, a keystroke on a ≥4 MiB
        // Markdown doc queues a render, and the pump lazily spawns
        // the single worker thread, applies its result, and arms.
        // §3.5 slice 3 removed the image gate: the DEFAULT config
        // (`image_mode = auto`, production loader always wired)
        // submits and applies — Auto first, then Card as a cheap
        // regression pin that it still does.
        use tide_terminal_api::{KeyCode, KeyEvent, Modifiers, TerminalEvent};

        let dir = config_temp_dir("render-pump");
        let doc = dir.join("big.md");
        let mut source = String::from(
            "# Title\n\n![x](https://badges.example.com/badge/build-passing-green)\n\n",
        );
        while source.len() < 4 * 1024 * 1024 + 100 * 1024 {
            source.push_str("some words here\n");
        }
        std::fs::write(&doc, &source).expect("seed big doc");

        for image_mode in ["auto", "card"] {
            let mut config = tide_config_toml::Config::default();
            config.editor.image_mode = image_mode.to_owned();
            config.badges.endpoint = "https://badges.example.com".to_owned();
            let badges_config = config.badges.clone();
            let mut app = tide_bootstrap::build_app_with_config(Some(doc.clone()), config, 80, 24)
                .expect("build app");
            let press =
                |code: KeyCode| TerminalEvent::Key(KeyEvent::press(code, Modifiers::from_bits(0)));
            // Bound file starts in Normal; `i` enters Insert at 0,
            // then typing `x` edits and (above the threshold)
            // submits in both modes.
            app.handle_event(press(KeyCode::Char('i')))
                .expect("insert mode");
            app.handle_event(press(KeyCode::Char('x'))).expect("type x");
            assert_eq!(app.render_stats().submitted, 1, "mode {image_mode}");
            assert_eq!(app.render_stats().applied, 0);

            let mut request_tx: Option<Sender<tide_bootstrap::RenderRequest>> = None;
            let mut result_rx: Option<Receiver<tide_bootstrap::RenderResult>> = None;
            let mut pending: Option<tide_bootstrap::RenderRequest> = None;
            let deadline = Instant::now() + Duration::from_secs(10);
            while app.render_stats().applied == 0 {
                assert!(Instant::now() < deadline, "render result must land");
                pump_render_requests(
                    &mut app,
                    &mut request_tx,
                    &mut result_rx,
                    &mut pending,
                    &badges_config,
                );
                if app.render_stats().applied == 0 {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            assert!(request_tx.is_some(), "worker spawned on first forward");
            assert_eq!(app.render_stats().dropped_stale, 0);
            assert!(app.buffer_text().starts_with("x# Title"));

            // The pump-spawned worker recognised the custom-endpoint
            // badge: its pill spans are in the applied outcome's
            // model (under the default host the badge would degrade
            // to a plain image with no pill colours). Checked before
            // any mode switch triggers a sync re-parse with the app
            // parser, which would mask the worker's own outcome.
            let pill_texts: Vec<String> = app
                .view()
                .model
                .lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .filter(|span| span.bg.is_some())
                .map(|span| span.text.clone())
                .collect();
            assert!(
                pill_texts.iter().any(|text| text.contains("passing")),
                "custom-endpoint badge pill from worker outcome: {pill_texts:?}"
            );

            drop(request_tx);
            drop(result_rx);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watcher_batch_due_waits_for_quiet_debounce() {
        let t0 = Instant::now();
        // Nothing pending: never due.
        assert!(!watcher_batch_due(None, false, t0));
        assert!(!watcher_batch_due(None, true, t0));
        // New events this drain restart the wait even if aged.
        assert!(!watcher_batch_due(
            Some(t0),
            true,
            t0 + WATCHER_DEBOUNCE * 2
        ));
        // Quiet but too soon.
        assert!(!watcher_batch_due(Some(t0), false, t0));
        assert!(!watcher_batch_due(
            Some(t0),
            false,
            t0 + WATCHER_DEBOUNCE - Duration::from_millis(1)
        ));
        // Quiet and aged exactly the debounce: due.
        assert!(watcher_batch_due(Some(t0), false, t0 + WATCHER_DEBOUNCE));
        assert!(watcher_batch_due(
            Some(t0),
            false,
            t0 + WATCHER_DEBOUNCE * 4
        ));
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

    #[test]
    fn a_dead_git_worker_stops_the_fast_poll_and_loading_state() {
        use std::sync::mpsc::channel;
        let dir = std::env::temp_dir().join(format!("tide-deadvcs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("a.md"), "# a\n").expect("write");
        let mut app = tide_bootstrap::build_app(Some(dir.clone()), 80, 24).expect("build app");
        assert!(!app.has_inflight_work(), "idle at launch");
        // Ctrl+G queues the working-tree status request.
        app.handle_event(tide_terminal_api::TerminalEvent::Key(
            tide_terminal_api::KeyEvent::press(
                tide_terminal_api::KeyCode::Char('g'),
                tide_terminal_api::Modifiers::from_bits(0)
                    .union(tide_terminal_api::Modifiers::CONTROL),
            ),
        ))
        .expect("ctrl+g");
        assert!(app.has_inflight_work(), "a git request is awaited");

        // The request was sent to a worker that then died: its result
        // channel reports disconnection and nothing is queued for a
        // respawn, so the app must stop waiting for it.
        let sent = app.drain_vcs_requests();
        assert_eq!(sent.len(), 1);
        let (tx, rx) = channel::<tide_bootstrap::VcsResponse>();
        drop(tx);
        let mut pump = VcsPump {
            git: VcsLane {
                result_rx: Some(rx),
                ..VcsLane::default()
            },
            ..VcsPump::default()
        };
        pump.pump(&mut app, &dir);
        assert!(
            !app.has_inflight_work(),
            "nothing awaited after the worker died"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
