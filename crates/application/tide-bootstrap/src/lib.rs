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

use std::path::PathBuf;

use tide_app::App as TideApp;
use tide_buffer_crop::CropBuffer;
use tide_markdown_pulldown::PulldownParser;

/// The concrete editor application type produced by bootstrap.
pub type EditorApp = TideApp<CropBuffer, PulldownParser>;

/// Builds the application for `path` (if any) at the given terminal size.
///
/// A missing file yields an empty buffer bound to that path (save creates
/// it); other I/O errors are returned.
pub fn build_app(path: Option<PathBuf>, width: u16, height: u16) -> Result<EditorApp, AppError> {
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
    let app = TideApp::new(buffer, PulldownParser::new(), path, width, height)?;
    // Wire the system clipboard when a display backend is available;
    // otherwise copy/cut/paste fall back to the app's internal yank buffer.
    Ok(match clipboard() {
        Ok(provider) => app.with_clipboard(provider),
        Err(_) => app,
    })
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
    tide_render_ratatui::draw_with_selection(
        frame,
        view.model,
        theme,
        view.scroll_line,
        view.cursor,
        view.status,
        view.selection,
    );
}
