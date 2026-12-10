//! Core public types of the application layer: errors, the terminal-loop
//! action, and the (crate-internal) fuzzy-palette state.

use std::path::PathBuf;

use tide_buffer_api::BufferError;
use tide_markdown_api::ParseError;

/// Fuzzy-palette state: the query being typed, the paths it currently
/// matches (in display order), and the selected index into `filtered`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaletteState {
    /// Query text typed so far.
    pub(crate) query: String,
    /// Paths matching `query`, best first.
    pub(crate) filtered: Vec<PathBuf>,
    /// Selected index into `filtered`.
    pub(crate) selected: usize,
    /// Index of the first visible item; maintained so `selected` is
    /// always inside the drawn window (see `ensure_palette_selection_visible`).
    pub(crate) scroll_offset: usize,
}

/// Errors surfaced by the application layer.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// Buffer operation failed.
    #[error("buffer error: {0}")]
    Buffer(#[from] BufferError),
    /// Markdown parsing failed.
    #[error("parse error: {0}")]
    Parse(#[from] ParseError),
    /// File I/O failed.
    #[error("i/o error: {0}")]
    Io(String),
}

/// What the terminal loop should do after handling an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Nothing changed visibly.
    None,
    /// Redraw.
    Redraw,
    /// Quit the application.
    Quit,
}
