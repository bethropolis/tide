//! Composition root: selects concrete providers and wires them together.
//!
//! Domain crates depend only on Tide-owned contracts; this crate is where
//! `crop`, `pulldown-cmark`, `crossterm`, and `ratatui` implementations are
//! chosen. Feature providers (search, syntax, vfs/walker, config, watch,
//! clipboard, session, workspace) are likewise selected and wired here.
//!
//! Only the types callers need to name are re-exported: the concrete
//! terminal and theme (named in `build_terminal` / `draw_frame`
//! signatures), the app error/action types, and the session/workspace
//! path helpers the CLI persists through. Other concrete providers
//! (clipboard, search, syntax, vfs, walker, watcher) stay private
//! wiring details selected inside `build_app_with_config`.
//!
//! Logging uses only `tracing-subscriber`'s `fmt` feature (stderr,
//! `with_ansi(false)` in `init_logging`); the default `ansi` and
//! `tracing-log` features stay disabled — see `Cargo.toml` and the
//! crate README.

pub use tide_app::{Action, AppError};
pub use tide_session::{Session, default_session_path};
pub use tide_terminal_crossterm::CrosstermTerminal;
pub use tide_theme::Theme;
pub use tide_workspace::{Workspace, default_workspace_path};

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tide_app::App as TideApp;
use tide_buffer_crop::CropBuffer;
use tide_clipboard_api::MemoryClipboard;
use tide_clipboard_arboard::ArboardClipboard;
use tide_markdown_pulldown::PulldownParser;
use tide_search_nucleo::NucleoFuzzyMatcher;
use tide_syntax_syntect::SyntectHighlighter;
use tide_vfs_api::VirtualFileSystem;
use tide_vfs_std::StdFileSystem;
use tide_walker_api::{WalkOptions, Walker};
use tide_walker_ignore::IgnoreWalker;
use tide_watch_notify::NotifyWatcher;

/// The concrete editor application type produced by bootstrap.
pub type EditorApp = TideApp<CropBuffer, PulldownParser>;

/// Builds the application for `path` (if any) at the given terminal size,
/// with default configuration.
///
/// A missing file yields an empty buffer bound to that path (save creates
/// it); other I/O errors are returned.
pub fn build_app(path: Option<PathBuf>, width: u16, height: u16) -> Result<EditorApp, AppError> {
    build_app_with_config(path, tide_config_model::Config::default(), width, height)
}

/// Builds the application for `path` (if any) at the given terminal size,
/// with the given configuration.
///
/// Wires the concrete providers: syntect syntax highlighting, nucleo
/// fuzzy matching, the system clipboard (when a display backend is
/// available), and an explorer tree + palette file list. The explorer
/// root is chosen by [`initial_explorer_root`] from the original
/// explicit path alone, independently of any restored session: an
/// explicit directory roots the explorer there and opens no file
/// (empty, unbound buffer; session restore is suppressed), an explicit
/// file roots it at that file's parent, and with no argument it is the
/// current directory — even when a restored document elsewhere opens
/// in the buffer. The multi-root workspace is restored alongside the
/// session (see `resolve_workspace`): restored roots that still exist
/// are kept, and that same startup root becomes the primary root. The
/// explorer tree still builds from the startup root alone.
pub fn build_app_with_config(
    path: Option<PathBuf>,
    config: tide_config_model::Config,
    width: u16,
    height: u16,
) -> Result<EditorApp, AppError> {
    // An explicit directory argument is not a file to open: it roots
    // the explorer (see `initial_explorer_root`) and yields an empty,
    // unbound buffer. It also suppresses session restore entirely:
    // `restored` only loads when no explicit path was given, so a
    // directory (like an explicit file) never picks up the restored
    // session's document or view state.
    let explicit_is_dir = path.as_deref().is_some_and(|p| p.is_dir());
    // Explorer root from the original explicit path alone — computed
    // before `path` is shadowed by the chosen initial file so a
    // restored document opened from elsewhere cannot move the root
    // (no-arg launches root at the cwd; see `initial_explorer_root`).
    let root = initial_explorer_root(path.as_deref());
    // Session restore (non-fatal): only when the caller passed no
    // explicit path. A missing/unreadable/malformed session file
    // simply means "start fresh" — never a startup failure. An
    // explicit CLI path always wins over the session's active doc
    // (see `choose_initial_path`).
    let restored: Option<Session> = if path.is_none() {
        tide_session::load_restored_session(&tide_session::default_session_path())
            .ok()
            .flatten()
    } else {
        None
    };
    // Workspace restore (non-fatal, like the session): roots are not
    // a document, so unlike the session this loads even with an
    // explicit path — the startup root is then simply moved to the
    // front (see `resolve_workspace`). A missing/unreadable/malformed
    // workspace file means "start from the startup root alone".
    let restored_workspace =
        tide_workspace::load_restored_workspace(&tide_workspace::default_workspace_path())
            .ok()
            .flatten();
    let workspace = resolve_workspace(restored_workspace, &root, |p| p.exists());
    let path = if explicit_is_dir {
        None
    } else {
        choose_initial_path(path.as_deref(), restored.as_ref(), |p| p.exists())
    };
    let text = match &path {
        Some(p) => match std::fs::read_to_string(p) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                return Err(AppError::Io(format!("{}: {e}", p.display())));
            }
        },
        None => String::new(),
    };
    let buffer = CropBuffer::from_text(text);
    let app = TideApp::new(buffer, PulldownParser::new(), path, width, height)?
        .with_config(config)
        .with_workspace(workspace)
        .with_syntax_highlighter(Arc::new(syntax_highlighter()))
        .with_fuzzy_matcher(Arc::new(fuzzy_matcher()))
        // Block-image decoding (tide-image behind the app's injected
        // loader): local files only, scaled to the app's target;
        // failures surface as Err and the app falls back to a card.
        .with_image_loader(Arc::new(|path, max_w, max_h| {
            tide_image::load_scaled(path, max_w, max_h)
                .map(|image| tide_render_model::DecodedPixels {
                    width: image.width,
                    height: image.height,
                    rgba: image.rgba,
                })
                .map_err(|err| err.to_string())
        }));
    // External-link opener (unix only): spawn `xdg-open` with the URL
    // as a single argv entry — never through a shell. Non-unix targets
    // leave the app's default opener (`None`) untouched.
    #[cfg(unix)]
    let app = app.with_link_opener(Arc::new(|url: &str| {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }));
    let app = match rebuild_explorer_and_files(&root) {
        Some((tree, files)) => app
            .with_explorer(tree)
            .with_explorer_open(true)
            .with_files(files),
        None => app,
    };
    // Apply the restored session last: its view state for the bound
    // document (cursor/anchor snapped to grapheme boundaries and
    // clamped, scroll clamped) takes effect on the fully wired app.
    let app = match restored {
        Some(session) => app.with_restored_session(session),
        None => app,
    };
    // Clipboard: probe the system backend up front; when it exists use
    // arboard, otherwise degrade to the in-memory clipboard so
    // headless runs still have working copy/cut/paste within the
    // session (the app's yank buffer remains as a further fallback).
    Ok(match choose_clipboard(ArboardClipboard::new().is_ok()) {
        ClipboardChoice::Arboard => match ArboardClipboard::new() {
            Ok(provider) => app.with_clipboard(provider),
            Err(_) => app.with_clipboard(MemoryClipboard::new()),
        },
        ClipboardChoice::Memory => app.with_clipboard(MemoryClipboard::new()),
    })
}

/// Chooses which file (if any) a freshly built editor opens.
///
/// * An explicit `path` always wins — even over a restored session,
///   and even when it does not exist yet (a missing explicit file
///   opens as an empty buffer bound to that path, as before).
/// * Otherwise the restored session's active path wins, provided it
///   still exists (`path_exists`); files deleted since the session
///   was saved are skipped rather than resurrected as empty buffers,
///   falling back to the first still-existing path in MRU order.
/// * No explicit path and no usable restored file: `None` (empty
///   buffer).
fn choose_initial_path(
    explicit: Option<&Path>,
    restored: Option<&Session>,
    path_exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return Some(path.to_path_buf());
    }
    let session = restored?;
    if let Some(active) = session.active_path()
        && path_exists(active)
    {
        return Some(active.to_path_buf());
    }
    session
        .mru_paths()
        .iter()
        .find(|path| path_exists(path))
        .cloned()
        .or_else(|| {
            session
                .open_paths()
                .iter()
                .find(|path| path_exists(path))
                .cloned()
        })
}

/// Combines a restored workspace with this launch's startup root:
///
/// * restored roots that no longer exist (`exists` is false) are
///   pruned, mirroring how restored session paths are filtered;
/// * `startup_root` (the [`initial_explorer_root`] for this launch)
///   is moved to the front — inserted there when new — so it becomes
///   the primary root while previously known roots keep their
///   relative order behind it. It is kept even when it does not exist
///   (an explicit missing file's parent may be creatable later); the
///   save path prunes it then if it is still missing.
/// * with no restored workspace the result is just `startup_root`.
fn resolve_workspace(
    restored: Option<Workspace>,
    startup_root: &Path,
    exists: impl Fn(&Path) -> bool,
) -> Workspace {
    let mut workspace = restored.unwrap_or_default();
    workspace.prune_missing(exists);
    workspace.move_to_front(startup_root.to_path_buf());
    workspace
}

/// Which clipboard backend the composition root wires, decided by
/// probing the system backend (see [`choose_clipboard`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClipboardChoice {
    /// The system clipboard via arboard (`ArboardClipboard::new` ok;
    /// construction is the probe since wave 1 removed `probe()`).
    Arboard,
    /// The in-process fallback (`MemoryClipboard`); used headless.
    Memory,
}

/// Pure selection rule for [`ClipboardChoice`]: a successful probe
/// picks arboard, any probe failure picks the memory clipboard.
#[must_use]
pub(crate) fn choose_clipboard(probe_ok: bool) -> ClipboardChoice {
    if probe_ok {
        ClipboardChoice::Arboard
    } else {
        ClipboardChoice::Memory
    }
}

/// Explorer root for a fresh launch, derived from the *explicit*
/// startup path alone (never from a restored session's document):
///
/// * `Some(dir)` for an existing directory: the directory itself.
/// * `Some(file)`: [`explorer_root`] — the file's parent, or the
///   current directory for a bare relative filename.
/// * `None` (no-arg launch): the current directory, falling back to
///   `"."` when it cannot be determined.
///
/// A restored document may still open in the buffer on a no-arg
/// launch, but it does not move this root: the explorer stays at the
/// cwd the user launched from.
#[must_use]
pub fn initial_explorer_root(explicit: Option<&Path>) -> PathBuf {
    if let Some(dir) = explicit
        && dir.is_dir()
    {
        return dir.to_path_buf();
    }
    explorer_root(explicit)
}

/// Fallback explorer root derived from a file path: the file's
/// parent, else the current directory (also the fallback for a bare
/// relative filename, whose parent is empty).
///
/// This is the explicit-file case of [`initial_explorer_root`] and
/// the refresh fallback used when the app has no explorer tree wired
/// yet; startup root selection itself is [`initial_explorer_root`].
pub fn explorer_root(path: Option<&Path>) -> PathBuf {
    if let Some(parent) = path.and_then(Path::parent)
        && !parent.as_os_str().is_empty()
    {
        return parent.to_path_buf();
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Builds (or rebuilds) the explorer tree and the palette file list
/// under `root`, using the real filesystem/walker providers.
///
/// This is the helper both startup ([`build_app_with_config`]) and the
/// CLI's watcher-burst list refresh use, so a refreshed tree/list is
/// built exactly like the initial one. Primary path: `IgnoreWalker`
/// traversal (honouring ignore files) into an `ExplorerTree`.
/// Fallback, when the walker cannot traverse: a single-level
/// `StdFileSystem` listing. Returns `None` when `root` does not exist
/// or neither path works — callers treat that as non-fatal and keep
/// any previously built lists.
pub fn rebuild_explorer_and_files(
    root: &Path,
) -> Option<(tide_explorer::ExplorerTree, Vec<PathBuf>)> {
    build_explorer_and_files(root, &file_system(), &walker())
}

/// Provider-parameterised core of [`rebuild_explorer_and_files`];
/// factored so the rebuild logic is testable with the providers from
/// this crate ([`file_system`]/[`walker`]) without a terminal.
fn build_explorer_and_files<F: VirtualFileSystem, W: Walker>(
    root: &Path,
    file_system: &F,
    walker: &W,
) -> Option<(tide_explorer::ExplorerTree, Vec<PathBuf>)> {
    if !file_system.exists(root) {
        return None;
    }
    match walker.walk(root, &WalkOptions::default()) {
        Ok(entries) => {
            let files = entries
                .iter()
                .filter(|entry| !entry.is_dir())
                .map(|entry| entry.path.clone())
                .collect();
            Some((
                tide_explorer::ExplorerTree::from_walk_entries(root.to_path_buf(), &entries),
                files,
            ))
        }
        Err(_) => {
            let entries = file_system.list_dir(root).ok()?;
            let files = entries
                .iter()
                .filter(|entry| !entry.is_dir())
                .map(|entry| entry.path.clone())
                .collect();
            Some((
                tide_explorer::ExplorerTree::from_dir_entries(root.to_path_buf(), &entries),
                files,
            ))
        }
    }
}

/// Builds (but does not start) the concrete terminal.
pub fn build_terminal() -> Result<CrosstermTerminal, tide_terminal_api::TerminalError> {
    CrosstermTerminal::new()
}

/// Builds the concrete terminal with capabilities detected from the
/// environment and the `[terminal]` configuration overrides applied
/// (`kitty_graphics`/`sixel`/`osc8`/`kitty_keyboard`;
/// see `tide_terminal_crossterm::apply_overrides`). Detection is
/// conservative: anything not positively hinted or overridden stays
/// `Unknown`, which consumers must treat as "fall back", never as
/// support. Call before `Terminal::start`.
pub fn build_terminal_with_config(
    config: &tide_config_model::Config,
) -> Result<CrosstermTerminal, tide_terminal_api::TerminalError> {
    use tide_terminal_api::Terminal as _;
    let mut terminal = CrosstermTerminal::new()?;
    terminal.set_capabilities(tide_terminal_crossterm::apply_overrides(
        terminal.capabilities(),
        config.terminal.kitty_graphics,
        config.terminal.sixel,
        config.terminal.osc8,
        config.terminal.kitty_keyboard,
    ));
    Ok(terminal)
}

/// The built-in dark theme.
///
/// This is the default theme: [`theme_for_config`] returns it for
/// `"dark"`, `"default"`, and every unrecognised name, and callers that
/// want the built-in theme directly (without configuration) use this
/// helper.
#[must_use]
pub fn builtin_theme() -> Theme {
    Theme::dark()
}

/// Theme for a loaded configuration.
///
/// `"light"` selects [`Theme::light`]. The comparison trims surrounding
/// whitespace and folds ASCII case (`"Light"`, `"LIGHT"`, `" light "`
/// all select the light theme): `tide-config-model` validation only
/// rejects an empty/whitespace-only theme name and performs no
/// normalisation of its own, so folding happens here at selection time.
///
/// `"dark"`, `"default"`, and any other (unknown) name fall back to
/// [`Theme::dark`] (see [`builtin_theme`]), because dark is the default
/// built-in theme. The fallback is deliberate and documented here rather
/// than silently pretending other themes exist.
#[must_use]
pub fn theme_for_config(config: &tide_config_model::Config) -> Theme {
    if config.theme.trim().eq_ignore_ascii_case("light") {
        Theme::light()
    } else {
        Theme::dark()
    }
}

/// Parses a configured log-level string into a [`tracing::Level`].
///
/// Accepts `"error"`, `"warn"`, `"info"`, `"debug"`, and `"trace"`,
/// case-insensitively and ignoring surrounding whitespace. `tide-config-model`
/// validation only rejects an empty/whitespace-only log level (any other
/// non-empty string is accepted and forwarded as-is), so anything else —
/// including an empty string, should an unvalidated [`tide_config_model::Config`]
/// reach here — falls back to [`tracing::Level::WARN`].
#[must_use]
pub(crate) fn tracing_level_for(log_level: &str) -> tracing::Level {
    let level = log_level.trim();
    if level.eq_ignore_ascii_case("error") {
        tracing::Level::ERROR
    } else if level.eq_ignore_ascii_case("warn") {
        tracing::Level::WARN
    } else if level.eq_ignore_ascii_case("info") {
        tracing::Level::INFO
    } else if level.eq_ignore_ascii_case("debug") {
        tracing::Level::DEBUG
    } else if level.eq_ignore_ascii_case("trace") {
        tracing::Level::TRACE
    } else {
        tracing::Level::WARN
    }
}

/// Initialises the global `tracing` subscriber from the configuration's
/// `log_level` (see [`tracing_level_for`]), writing to stderr so log
/// output can never corrupt the TUI on stdout (during the TUI, log lines
/// simply interleave on the shared terminal, which is standard for
/// stderr loggers).
///
/// This is the composition root, so subscriber setup lives here; the CLI
/// calls it before creating/starting the terminal. Initialisation is
/// fallible-tolerant: if a global subscriber has already been set (for
/// example by an earlier call), the [`tracing::subscriber::set_global_default`]
/// error is ignored and the existing subscriber is kept — this function
/// never panics.
/// Installs the panic hook that restores the terminal before the
/// default hook reports: a panic while the TUI owns the screen
/// would otherwise print its backtrace into the alternate screen
/// and strand raw mode/mouse capture. Restoration is
/// best-effort via `tide_terminal_crossterm::emergency_restore`;
/// unwinding afterwards still runs `CrosstermTerminal`'s `Drop`
/// (stop), which re-runs the same idempotent teardown. This is why
/// the release profile deliberately avoids `panic = "abort"`
/// (phase0-contracts §10.3). Idempotent: only the first call
/// installs (later calls are no-ops, so tests/startup retries are
/// safe).
pub fn install_panic_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            tide_terminal_crossterm::emergency_restore();
            default_hook(info);
        }));
    });
}

pub fn init_logging(config: &tide_config_model::Config) {
    let subscriber = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(tracing_subscriber::filter::LevelFilter::from(
            tracing_level_for(&config.log_level),
        ))
        .with_ansi(false)
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber);
}

/// Fuzzy search provider (nucleo behind `tide-search-api`).
#[must_use]
fn fuzzy_matcher() -> NucleoFuzzyMatcher {
    NucleoFuzzyMatcher::new()
}

/// Syntax highlighting provider (syntect behind `tide-syntax-api`).
#[must_use]
fn syntax_highlighter() -> SyntectHighlighter {
    SyntectHighlighter::new()
}

/// Filesystem provider (std behind `tide-vfs-api`).
#[must_use]
fn file_system() -> StdFileSystem {
    StdFileSystem::new()
}

/// File walker provider (`ignore` behind `tide-walker-api`).
#[must_use]
fn walker() -> IgnoreWalker {
    IgnoreWalker::new()
}

/// Filesystem watcher provider (notify behind `tide-watch-api`), with its
/// event channel receiver.
pub fn watcher()
-> Result<(NotifyWatcher, tide_watch_api::WatchReceiver), tide_watch_api::WatchError> {
    NotifyWatcher::open(tide_watch_api::WatchFilter::default())
}

/// Watch filter for a recursively watched explorer root: accept every
/// kind and path except those equal to or under the noisy directories
/// `root/.git`, `root/target`, and `root/node_modules` (path-less
/// events always pass; see `WatchFilter::accepts`).
///
/// `WatchFilter::excluding` accumulates — each call pushes onto its
/// excluded-prefix list — so the three chained calls retain all three
/// prefixes; no `under` restriction is set.
#[must_use]
pub fn explorer_watch_filter(root: &Path) -> tide_watch_api::WatchFilter {
    tide_watch_api::WatchFilter::new()
        .excluding(root.join(".git"))
        .excluding(root.join("target"))
        .excluding(root.join("node_modules"))
}

/// Filesystem watcher for `root` (notify behind `tide-watch-api`),
/// filtered by [`explorer_watch_filter`], with its event channel
/// receiver.
pub fn watcher_for_root(
    root: &Path,
) -> Result<(NotifyWatcher, tide_watch_api::WatchReceiver), tide_watch_api::WatchError> {
    NotifyWatcher::open(explorer_watch_filter(root))
}

/// Draws one frame through the Ratatui adapter.
///
/// Bootstrap is the composition root, so naming the concrete `Frame` type
/// here (to adapt `AppView` into the render adapter's arguments) is wiring,
/// not domain logic.
pub fn draw_frame(frame: &mut ratatui::Frame, view: &tide_app::AppView<'_>, theme: &Theme) {
    let _ = draw_frame_with_body(frame, view, theme);
}

/// Like [`draw_frame`], returning the body rectangle the document
/// was drawn into (shared `tide_render_ratatui::body_rect`
/// geometry) for post-draw presenters such as OSC 8.
pub fn draw_frame_with_body(
    frame: &mut ratatui::Frame,
    view: &tide_app::AppView<'_>,
    theme: &Theme,
) -> ratatui::layout::Rect {
    let area = frame.area();
    tide_render_ratatui::draw(
        frame,
        view.model,
        theme,
        &tide_render_ratatui::FrameParams {
            scroll_line: view.scroll_line,
            cursor: view.cursor,
            status: view.status,
            overlay: &view.overlay,
        },
    );
    tide_render_ratatui::body_rect_with_width(
        area,
        !view.overlay.sidebar.is_empty(),
        view.overlay.explicit_sidebar_width,
    )
}

/// Visible hyperlink runs for `view` within `body`, mapped to the
/// crossterm adapter's OSC 8 presenter input. The caller gates on
/// detected/configured `osc8_hyperlinks == Support::Yes` (the
/// presenter also no-ops unless enabled).
#[must_use]
pub fn osc8_links_for_view(
    view: &tide_app::AppView<'_>,
    body: ratatui::layout::Rect,
) -> Vec<tide_terminal_crossterm::Osc8Link> {
    tide_render_ratatui::link_runs(view.model, view.scroll_line, body)
        .into_iter()
        .map(|run| tide_terminal_crossterm::Osc8Link {
            x: run.x,
            y: run.y,
            text: run.text,
            destination: run.destination,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session_with_active(active: &Path, others: &[&Path]) -> Session {
        let mut session = Session::new();
        for other in others {
            session.open(other.to_path_buf());
        }
        session.open(active.to_path_buf());
        session
    }

    #[test]
    fn panic_hook_install_is_idempotent() {
        install_panic_hook();
        install_panic_hook();
    }

    #[test]
    fn explicit_path_always_wins_over_restored_session() {
        let session = session_with_active(Path::new("/session.md"), &[Path::new("/other.md")]);
        // Wins even when the session's active file exists...
        assert_eq!(
            choose_initial_path(Some(Path::new("/explicit.md")), Some(&session), |_| true),
            Some(PathBuf::from("/explicit.md"))
        );
        // ...and even when nothing exists (missing explicit file opens
        // as an empty buffer bound to that path, as before).
        assert_eq!(
            choose_initial_path(Some(Path::new("/explicit.md")), Some(&session), |_| false),
            Some(PathBuf::from("/explicit.md"))
        );
    }

    #[test]
    fn restored_active_wins_then_existing_mru_fallback() {
        let session = session_with_active(Path::new("/active.md"), &[Path::new("/fallback.md")]);
        assert_eq!(
            choose_initial_path(None, Some(&session), |_| true),
            Some(PathBuf::from("/active.md"))
        );
        // Active deleted since the session was saved: skipped (not
        // resurrected as an empty buffer); first existing MRU wins.
        assert_eq!(
            choose_initial_path(None, Some(&session), |p| p == Path::new("/fallback.md")),
            Some(PathBuf::from("/fallback.md"))
        );
        // Everything deleted: no file to open.
        assert_eq!(choose_initial_path(None, Some(&session), |_| false), None);
        // No session at all: no file.
        assert_eq!(choose_initial_path(None, None, |_| true), None);
    }

    #[test]
    fn initial_explorer_root_covers_dir_file_and_no_arg_cases() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "tide-bootstrap-test-initial-root-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let file = dir.join("note.md");
        std::fs::write(&file, "hi").expect("seed note");

        // Explicit directory: the directory itself is the root.
        assert_eq!(initial_explorer_root(Some(&dir)), dir);
        // Explicit file: its parent directory is the root.
        assert_eq!(initial_explorer_root(Some(&file)), dir);
        // Bare relative filename and no-arg launch both root at the
        // cwd (read here, inside the test; no `chdir` — tests run in
        // parallel).
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        assert_eq!(initial_explorer_root(Some(Path::new("note.md"))), cwd);
        assert_eq!(initial_explorer_root(None), cwd);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rebuild_explorer_and_files_reflects_created_and_deleted_files() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "tide-bootstrap-test-rebuild-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let note = dir.join("note.md");
        std::fs::write(&note, "hi").expect("seed note");

        // Initial rebuild includes the seeded file in both outputs.
        let (tree, files) = rebuild_explorer_and_files(&dir).expect("rebuild 1");
        assert!(files.contains(&note), "files: {files:?}");
        assert!(tree.find(&note).is_some(), "tree: {tree:?}");

        // A newly created file appears on rebuild...
        let fresh = dir.join("fresh.md");
        std::fs::write(&fresh, "new").expect("create fresh");
        let (tree, files) = rebuild_explorer_and_files(&dir).expect("rebuild 2");
        assert!(files.contains(&fresh), "files: {files:?}");
        assert!(tree.find(&fresh).is_some(), "tree: {tree:?}");

        // ...and a deleted file disappears again.
        std::fs::remove_file(&fresh).expect("delete fresh");
        let (tree, files) = rebuild_explorer_and_files(&dir).expect("rebuild 3");
        assert!(!files.contains(&fresh), "files: {files:?}");
        assert!(tree.find(&fresh).is_none(), "tree: {tree:?}");
        assert!(files.contains(&note), "files: {files:?}");

        // A missing root rebuilds to None (callers keep old lists).
        assert!(rebuild_explorer_and_files(&dir.join("missing")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explorer_watch_filter_excludes_noisy_dirs_and_accepts_the_rest() {
        use tide_watch_api::{WatchEvent, WatchKind};

        let root = Path::new("/proj");
        let filter = explorer_watch_filter(root);
        let event =
            |kind, paths: &[&str]| WatchEvent::new(kind, paths.iter().map(PathBuf::from).collect());

        // All three chained `.excluding()` calls accumulate, in order.
        assert_eq!(
            filter.excluded_prefixes(),
            [
                PathBuf::from("/proj/.git"),
                PathBuf::from("/proj/target"),
                PathBuf::from("/proj/node_modules"),
            ]
            .as_slice()
        );
        assert_eq!(filter.under_prefix(), None);

        // Events equal to or under a noisy directory are rejected,
        // whatever their kind.
        for noisy in [
            "/proj/.git",
            "/proj/.git/config",
            "/proj/target",
            "/proj/target/debug/tide",
            "/proj/node_modules",
            "/proj/node_modules/pkg/index.js",
        ] {
            assert!(
                !filter.accepts(&event(WatchKind::Changed, &[noisy])),
                "{noisy:?} must be filtered out"
            );
        }

        // Ordinary paths under the root (and, accept-all, elsewhere)
        // are accepted, as is a path merely sharing a textual prefix
        // with an excluded directory (`targetx` is not under `target`).
        assert!(filter.accepts(&event(WatchKind::Created, &["/proj/src/a.md"])));
        assert!(filter.accepts(&event(WatchKind::Removed, &["/proj/README.md"])));
        assert!(filter.accepts(&event(WatchKind::Changed, &["/proj/targetx"])));
        assert!(filter.accepts(&event(WatchKind::Changed, &["/elsewhere/a.md"])));

        // Path-less (rescan) events pass path filters.
        assert!(filter.accepts(&event(WatchKind::Other, &[])));
    }

    #[test]
    fn resolve_workspace_prunes_missing_and_moves_startup_root_to_front() {
        let restored = Workspace::with_roots(["/old/a", "/gone", "/current"]);
        let workspace = resolve_workspace(Some(restored), Path::new("/current"), |p| {
            p != Path::new("/gone")
        });
        assert_eq!(
            workspace.roots(),
            [PathBuf::from("/current"), PathBuf::from("/old/a")].as_slice()
        );

        // New startup root is inserted at the front; missing startup
        // root is still kept (the save path prunes it if still gone).
        let workspace = resolve_workspace(
            Some(Workspace::with_roots(["/old"])),
            Path::new("/new"),
            |_| true,
        );
        assert_eq!(
            workspace.roots(),
            [PathBuf::from("/new"), PathBuf::from("/old")].as_slice()
        );

        // No restored workspace: just the startup root.
        let workspace = resolve_workspace(None, Path::new("/only"), |_| false);
        assert_eq!(workspace.roots(), [PathBuf::from("/only")].as_slice());
    }

    #[test]
    fn clipboard_choice_follows_probe() {
        assert_eq!(choose_clipboard(true), ClipboardChoice::Arboard);
        assert_eq!(choose_clipboard(false), ClipboardChoice::Memory);
    }

    fn config_with_theme(theme: &str) -> tide_config_model::Config {
        tide_config_model::Config {
            theme: theme.to_owned(),
            ..tide_config_model::Config::default()
        }
    }

    #[test]
    fn theme_for_config_selects_light_case_insensitively() {
        for theme in ["light", "Light", "LIGHT", " light "] {
            assert_eq!(
                theme_for_config(&config_with_theme(theme)).name(),
                "light",
                "{theme:?} must select the light theme"
            );
        }
    }

    #[test]
    fn theme_for_config_falls_back_to_dark_for_dark_default_and_unknown() {
        for theme in ["dark", "Dark", "default", "solarized-dark", ""] {
            assert_eq!(
                theme_for_config(&config_with_theme(theme)).name(),
                "dark",
                "{theme:?} must fall back to the dark theme"
            );
        }
        assert_eq!(builtin_theme().name(), "dark");
    }

    #[test]
    fn tracing_level_for_parses_known_levels_case_insensitively() {
        assert_eq!(tracing_level_for("error"), tracing::Level::ERROR);
        assert_eq!(tracing_level_for("warn"), tracing::Level::WARN);
        assert_eq!(tracing_level_for("info"), tracing::Level::INFO);
        assert_eq!(tracing_level_for("debug"), tracing::Level::DEBUG);
        assert_eq!(tracing_level_for("trace"), tracing::Level::TRACE);
        assert_eq!(tracing_level_for(" INFO "), tracing::Level::INFO);
        assert_eq!(tracing_level_for("Debug"), tracing::Level::DEBUG);
        assert_eq!(tracing_level_for("TRACE"), tracing::Level::TRACE);
    }

    #[test]
    fn tracing_level_for_falls_back_to_warn_for_unknown_levels() {
        for level in ["", "  ", "bogus", "warning", "off", "1"] {
            assert_eq!(
                tracing_level_for(level),
                tracing::Level::WARN,
                "{level:?} must fall back to WARN"
            );
        }
        // The configured default ("info") parses as INFO, not the fallback.
        assert_eq!(
            tracing_level_for(&tide_config_model::Config::default().log_level),
            tracing::Level::INFO
        );
    }
}
