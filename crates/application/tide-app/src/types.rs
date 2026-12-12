//! Core public types of the application layer: errors, the terminal-loop
//! action, and the (crate-internal) fuzzy-palette state.

use std::path::{Path, PathBuf};

use tide_buffer_api::BufferError;
use tide_history::HistoryError;
use tide_markdown_api::ParseError;

/// How the app treats the bound path: Markdown files get the rich
/// Markdown renderer (and stay editable), everything else opens as
/// plain, read-only source with a line-number gutter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileKind {
    /// Rich Markdown rendering and normal editing.
    Markdown,
    /// Plain source rendering (line numbers, syntax hint, hard wrap)
    /// with editing refused.
    Code,
}

impl FileKind {
    /// Classifies `path` by extension (case-insensitive).
    ///
    /// `None` (an unnamed buffer) is Markdown: the empty buffer starts
    /// as a Markdown scratch document. The Markdown extensions are
    /// `md`, `markdown`, `mdown`, `mkd`, `mdx`, `mdwn`, `mdtxt`,
    /// `mdtext` and `rmd`; a path with any other extension, or no
    /// extension at all, is [`FileKind::Code`].
    pub(crate) fn from_path(path: Option<&Path>) -> Self {
        let Some(path) = path else {
            return Self::Markdown;
        };
        let Some(extension) = path.extension() else {
            return Self::Code;
        };
        let extension = extension.to_string_lossy();
        if [
            "md", "markdown", "mdown", "mkd", "mdx", "mdwn", "mdtxt", "mdtext", "rmd",
        ]
        .iter()
        .any(|known| extension.eq_ignore_ascii_case(known))
        {
            Self::Markdown
        } else {
            Self::Code
        }
    }
}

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

/// Modal outline-picker state (Ctrl+O): document headings with their
/// source ranges, plus the selected index and scroll window.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct OutlineState {
    /// Heading entries in document order.
    pub(crate) items: Vec<tide_render_model::OutlineItem>,
    /// Source range of each entry (parallel to `items`).
    pub(crate) sources: Vec<tide_types::SourceRange>,
    /// Selected index into `items`.
    pub(crate) selected: usize,
    /// First visible item index.
    pub(crate) scroll_offset: usize,
}

/// Inline find-bar state (`/` or Ctrl+F): the live query, its matches
/// over the buffer source, and the pre-search cursor/selection to
/// restore on Escape.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct FindState {
    /// Query text typed so far.
    pub(crate) query: String,
    /// Match source ranges, in document order.
    pub(crate) matches: Vec<tide_types::SourceRange>,
    /// Index of the current match within `matches`.
    pub(crate) current: Option<usize>,
    /// Cursor before the find bar opened (restored on Escape).
    pub(crate) saved_cursor: usize,
    /// Selection anchor before the find bar opened (restored on Escape).
    pub(crate) saved_anchor: Option<usize>,
}

/// Editing mode, orthogonal to [`PaneFocus`].
///
/// A bound file starts in [`EditorMode::Normal`]; an unnamed buffer
/// starts in [`EditorMode::Insert`]. Printable keys insert only in
/// Insert mode; in Normal mode they navigate or run commands (see the
/// crate README for the full keymap).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EditorMode {
    /// Command mode: navigation and commands, no insertion.
    #[default]
    Normal,
    /// Insertion mode: printable keys edit the buffer.
    Insert,
}

/// Which pane currently receives keyboard input, orthogonal to
/// [`EditorMode`]. The fuzzy palette is a separate modal overlay and
/// does not change pane focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PaneFocus {
    /// The document pane.
    #[default]
    Document,
    /// The explorer sidebar pane (only reachable while it is shown).
    Explorer,
}

/// External-link opener: receives the destination URL (never a shell
/// string); implementations launch it as a single argv entry.
pub type LinkOpener = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

/// Block-image loader: receives a resolved local filesystem path plus
/// the maximum pixel dimensions to fit inside, and returns decoded
/// RGBA pixels. Wired by the composition root so the app layer never
/// depends on a concrete image-decoding crate.
pub type ImageLoader = std::sync::Arc<
    dyn Fn(&std::path::Path, u32, u32) -> Result<tide_render_model::DecodedPixels, String>
        + Send
        + Sync,
>;

/// Errors surfaced by the application layer.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// Buffer operation failed.
    #[error("buffer error: {0}")]
    Buffer(#[from] BufferError),
    /// History operation failed (edit/undo/redo through `tide_history`).
    ///
    /// Mapping choice: `HistoryError` is wrapped whole rather than
    /// flattened into [`AppError::Buffer`], because history errors are
    /// not all buffer errors — `HistoryError::OpenTransaction` (undo or
    /// redo attempted while a transaction is open) has no `BufferError`
    /// equivalent. The `Buffer` arm of `HistoryError` still displays as
    /// "buffer error: …" via its own `Display`, so buffer failures read
    /// the same either way; callers that need the inner buffer error can
    /// match through this variant.
    #[error("history error: {0}")]
    History(#[from] HistoryError),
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
