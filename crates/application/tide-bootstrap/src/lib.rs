//! Composition root: selects concrete providers and wires them together.
//!
//! Domain crates depend only on Tide-owned contracts; this crate is where
//! `crop`, `pulldown-cmark`, `crossterm`, and `ratatui` implementations are
//! chosen. Later phases (search, syntax, vfs, config, plugins) wire their
//! providers here as they land.

pub use tide_app::{Action, App, AppError};
pub use tide_clipboard_arboard::ArboardClipboard;
pub use tide_config_toml::Config as LoadedConfig;
pub use tide_search_nucleo::NucleoFuzzyMatcher;
pub use tide_syntax_syntect::SyntectHighlighter;
pub use tide_terminal_crossterm::CrosstermTerminal;
pub use tide_theme::Theme;
pub use tide_vfs_std::StdFileSystem;
pub use tide_walker_ignore::IgnoreWalker;
pub use tide_watch_notify::NotifyWatcher;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tide_app::App as TideApp;
use tide_buffer_crop::CropBuffer;
use tide_markdown_pulldown::PulldownParser;
use tide_vfs_api::VirtualFileSystem;
use tide_walker_api::{WalkOptions, Walker};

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
/// available), and an explorer tree + palette file list built from the
/// opened file's parent directory (or the current directory when no file
/// was opened).
pub fn build_app_with_config(
    path: Option<PathBuf>,
    config: tide_config_model::Config,
    width: u16,
    height: u16,
) -> Result<EditorApp, AppError> {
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
    let root = explorer_root(path.as_deref());
    let buffer = CropBuffer::from_text(text);
    let app = TideApp::new(buffer, PulldownParser::new(), path, width, height)?
        .with_config(config)
        .with_syntax_highlighter(Arc::new(syntax_highlighter()))
        .with_fuzzy_matcher(Arc::new(fuzzy_matcher()));
    let app = match explorer_and_files(&root) {
        Some((tree, files)) => app.with_explorer(tree).with_files(files),
        None => app,
    };
    // Wire the system clipboard when a display backend is available;
    // otherwise copy/cut/paste fall back to the app's internal yank buffer.
    Ok(match clipboard() {
        Ok(provider) => app.with_clipboard(provider),
        Err(_) => app,
    })
}

/// Directory the explorer/palette file list is built from: the opened
/// file's parent, else the current directory.
fn explorer_root(path: Option<&Path>) -> PathBuf {
    if let Some(parent) = path.and_then(Path::parent)
        && !parent.as_os_str().is_empty()
    {
        return parent.to_path_buf();
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Builds the explorer tree and the palette file list under `root`.
///
/// Primary path: `IgnoreWalker` traversal (honouring ignore files) into
/// an `ExplorerTree`. Fallback, when the walker cannot traverse: a
/// single-level `StdFileSystem` listing. Returns `None` when neither
/// works (the app then runs without explorer/palette files).
fn explorer_and_files(root: &Path) -> Option<(tide_explorer::ExplorerTree, Vec<PathBuf>)> {
    let file_system = file_system();
    if !file_system.exists(root) {
        return None;
    }
    match walker().walk(root, &WalkOptions::default()) {
        Ok(entries) => {
            let files = entries
                .iter()
                .filter(|entry| !entry.is_dir)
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

/// The built-in theme used until configuration loading lands (Phase 4).
#[must_use]
pub fn builtin_theme() -> Theme {
    Theme::dark()
}

/// Theme for a loaded configuration.
///
/// `"dark"` and `"default"` select the built-in dark theme; unknown
/// names fall back to it as well, because it is currently the only
/// built-in theme. (The fallback is deliberate and documented here
/// rather than silently pretending other themes exist.)
#[must_use]
pub fn theme_for_config(_config: &tide_config_model::Config) -> Theme {
    Theme::dark()
}

/// Fuzzy search provider (nucleo behind `tide-search-api`).
#[must_use]
pub fn fuzzy_matcher() -> NucleoFuzzyMatcher {
    NucleoFuzzyMatcher::new()
}

/// Syntax highlighting provider (syntect behind `tide-syntax-api`).
#[must_use]
pub fn syntax_highlighter() -> SyntectHighlighter {
    SyntectHighlighter::new()
}

/// Filesystem provider (std behind `tide-vfs-api`).
#[must_use]
pub fn file_system() -> StdFileSystem {
    StdFileSystem::new()
}

/// File walker provider (`ignore` behind `tide-walker-api`).
#[must_use]
pub fn walker() -> IgnoreWalker {
    IgnoreWalker::new()
}

/// Filesystem watcher provider (notify behind `tide-watch-api`), with its
/// event channel receiver.
pub fn watcher()
-> Result<(NotifyWatcher, tide_watch_api::WatchReceiver), tide_watch_api::WatchError> {
    NotifyWatcher::with_channel()
}

/// Clipboard provider (arboard behind `tide-clipboard-api`).
pub fn clipboard() -> Result<ArboardClipboard, tide_clipboard_api::ClipboardError> {
    ArboardClipboard::new()
}

/// loads typed configuration from a TOML path (missing file = defaults).
pub fn load_config(
    path: &std::path::Path,
) -> Result<LoadedConfig, tide_config_toml::ConfigTomlError> {
    tide_config_toml::load(path)
}

/// A deny-all plugin host (no plugins granted until the app grants them).
#[must_use]
pub fn plugin_host() -> tide_plugin_host::PluginHost {
    tide_plugin_host::PluginHost::new()
}

/// Draws one frame through the Ratatui adapter.
///
/// Bootstrap is the composition root, so naming the concrete `Frame` type
/// here (to adapt `AppView` into the render adapter's arguments) is wiring,
/// not domain logic.
pub fn draw_frame(frame: &mut ratatui::Frame, view: &tide_app::AppView<'_>, theme: &Theme) {
    tide_render_ratatui::draw(
        frame,
        view.model,
        theme,
        view.scroll_line,
        view.cursor,
        view.status,
        &view.overlay,
    );
}
