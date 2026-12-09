//! Composition root: selects concrete providers and wires them together.
//!
//! Domain crates depend only on Tide-owned contracts; this crate is where
//! `crop`, `pulldown-cmark`, `crossterm`, and `ratatui` implementations are
//! chosen. Later phases (search, syntax, vfs, config, plugins) wire their
//! providers here as they land.

pub use tide_app::{Action, App, AppError};
pub use tide_terminal_crossterm::CrosstermTerminal;
pub use tide_theme::Theme;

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
    TideApp::new(buffer, PulldownParser::new(), path, width, height)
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

/// Draws one frame through the Ratatui adapter.
pub fn draw_frame(frame: &mut ratatui::Frame, view: &tide_app::AppView<'_>, theme: &Theme) {
    tide_render_ratatui::draw(
        frame,
        view.model,
        theme,
        view.scroll_line,
        view.cursor,
        view.status,
    );
}
