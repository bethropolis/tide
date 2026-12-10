//! Application state, event handling, and coordination of user-facing
//! workflows.
//!
//! Input interpretation (which key does what) lives here as a pure mapping
//! from [`tide_terminal_api`] events to editor actions, deliberately
//! separate from buffer logic so configurable keybindings can be
//! introduced later without restructuring. Editing is conventional and
//! non-modal — typing inserts, arrows move, Ctrl+S saves, Ctrl+Q quits —
//! except while the fuzzy palette is open (modal) and while the explorer
//! captures navigation keys.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tide_buffer_api::{BufferError, SourceRange, TextBuffer};
use tide_clipboard_api::Clipboard;
use tide_config_model::Config;
use tide_document::{Block, Document, TaskState};
use tide_explorer::{ExpansionState, ExplorerFlatEntry, ExplorerTree};
use tide_history::History;
use tide_hit_test::{CellPosition, position_of_source, source_at, source_at_clamped};
use tide_layout::{CacheStats, LayoutCache, LayoutOptions};
use tide_markdown_api::{CachingParser, MarkdownParser, ParseCacheStats, ParseError};
use tide_render_model::{OverlayData, PaletteData, RenderModel, palette_window};
use tide_search_api::FuzzyMatcher;
use tide_session::{DocumentViewState, Session, SessionStoreError};
use tide_syntax_api::SyntaxHighlighter;
use tide_terminal_api::{
    KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind, TerminalEvent,
};
use tide_text::{
    grapheme_at_byte, grapheme_to_byte, next_grapheme_boundary, prev_grapheme_boundary,
};
use tide_types::Revision;

/// Fuzzy-palette state: the query being typed, the paths it currently
/// matches (in display order), and the selected index into `filtered`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteState {
    /// Query text typed so far.
    pub query: String,
    /// Paths matching `query`, best first.
    pub filtered: Vec<PathBuf>,
    /// Selected index into `filtered`.
    pub selected: usize,
    /// Index of the first visible item; maintained so `selected` is
    /// always inside the drawn window (see `ensure_palette_selection_visible`).
    pub scroll_offset: usize,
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

/// Editor actions derived from terminal events (input interpretation layer).
///
/// Movement variants carry whether Shift was held (`extend`): `true`
/// extends the selection from its anchor, `false` moves the cursor and
/// collapses any selection.
#[derive(Debug, Clone, PartialEq, Eq)]
enum EditorAction {
    InsertText(String),
    Backspace,
    Delete,
    MoveLeft(bool),
    MoveRight(bool),
    MoveUp(bool),
    MoveDown(bool),
    MoveHome(bool),
    MoveEnd(bool),
    PageUp(bool),
    PageDown(bool),
    SelectAll,
    Copy,
    Cut,
    PasteFromClipboard,
    Save,
    Undo,
    Redo,
    ToggleTask,
    CopyLinkDestination,
    Quit,
    None,
}

/// Maps a key event to an editor action. Pure; modal dispatch (palette,
/// explorer) happens in the event handlers before this mapping is used.
///
/// Keybindings of note (normal mode; the modal palette does not
/// honour these, while the explorer sidebar lets them fall through
/// to normal editing like other non-navigation keys):
///
/// - `Ctrl+T` toggles the GFM task marker (`[ ]` <-> `[x]`) of the
///   block containing the cursor (`ToggleTask`).
/// - `Alt+Enter` copies the destination of the link/image span under
///   the cursor (`CopyLinkDestination`). Alt+Enter is chosen over
///   Ctrl+Enter because Tide does not enable the Kitty keyboard
///   enhancement protocol: on classic terminals Ctrl+Enter sends the
///   same CR byte as plain Enter and is indistinguishable from it,
///   whereas Alt+Enter arrives as a distinct ESC-prefixed event that
///   the crossterm adapter maps to `KeyCode::Enter` with the ALT
///   modifier set.
///
/// `Ctrl+S`/`Ctrl+Q`/`Ctrl+Z`/`Ctrl+Y` etc. are unchanged.
fn action_for(key: &KeyEvent) -> EditorAction {
    let ctrl = key.modifiers.control();
    let alt = key.modifiers.alt();
    let extend = key.modifiers.shift();
    match key.code {
        KeyCode::Char('s') if ctrl => EditorAction::Save,
        KeyCode::Char('q') if ctrl => EditorAction::Quit,
        KeyCode::Char('z') if ctrl => EditorAction::Undo,
        KeyCode::Char('Z') if ctrl => EditorAction::Redo,
        KeyCode::Char('y') if ctrl => EditorAction::Redo,
        KeyCode::Char('a') if ctrl => EditorAction::SelectAll,
        KeyCode::Char('c') if ctrl => EditorAction::Copy,
        KeyCode::Char('x') if ctrl => EditorAction::Cut,
        KeyCode::Char('v') if ctrl => EditorAction::PasteFromClipboard,
        KeyCode::Char('t' | 'T') if ctrl => EditorAction::ToggleTask,
        KeyCode::Char(c) if !ctrl && !alt => EditorAction::InsertText(c.to_string()),
        KeyCode::Tab if !ctrl => EditorAction::InsertText("\t".to_owned()),
        KeyCode::Enter if alt => EditorAction::CopyLinkDestination,
        KeyCode::Enter => EditorAction::InsertText("\n".to_owned()),
        KeyCode::Backspace => EditorAction::Backspace,
        KeyCode::Delete => EditorAction::Delete,
        KeyCode::Left => EditorAction::MoveLeft(extend),
        KeyCode::Right => EditorAction::MoveRight(extend),
        KeyCode::Up => EditorAction::MoveUp(extend),
        KeyCode::Down => EditorAction::MoveDown(extend),
        KeyCode::Home => EditorAction::MoveHome(extend),
        KeyCode::End => EditorAction::MoveEnd(extend),
        KeyCode::PageUp => EditorAction::PageUp(extend),
        KeyCode::PageDown => EditorAction::PageDown(extend),
        KeyCode::Esc => EditorAction::Quit,
        _ => EditorAction::None,
    }
}

/// The Tide application: owns the buffer, derived document/layout, cursor,
/// and terminal size, and coordinates edits.
pub struct App<B: TextBuffer, P: MarkdownParser> {
    buffer: B,
    parser: CachingParser<P>,
    history: History,
    path: Option<PathBuf>,
    cursor: usize,
    /// Byte offset where the current selection started, if any. The
    /// selection is the range between this anchor and `cursor`.
    selection_anchor: Option<usize>,
    /// Optional system-clipboard provider (wired by the composition root);
    /// `None` means copy/cut/paste use only the internal yank buffer.
    clipboard: Option<Box<dyn Clipboard>>,
    /// Last copied/cut text, kept even if the clipboard provider is
    /// unavailable or fails, so Ctrl+V always has a fallback.
    yank: String,
    width: u16,
    height: u16,
    document: Document,
    model: RenderModel,
    scroll_line: usize,
    saved_revision: Revision,
    status: String,
    /// Typed configuration (tab width reaches layout; see `refresh`;
    /// `editor.scroll_off` reaches cursor visibility; see
    /// `ensure_cursor_visible`).
    config: Config,
    /// Optional syntax highlighter wired by the composition root; used
    /// by every subsequent layout pass when present.
    syntax: Option<Arc<dyn SyntaxHighlighter>>,
    /// Cache over layout results (see `tide_layout::LayoutCache`); a
    /// repeated `refresh` with unchanged inputs is a hit, any changed
    /// input (source, cursor, options, syntax epoch) is a miss.
    layout_cache: LayoutCache,
    /// Bumped whenever the syntax highlighter is (re)attached, so a
    /// cached layout computed under a different highlighter is never
    /// reused. `LayoutCache` cannot hash an opaque `&dyn` highlighter.
    syntax_epoch: u64,
    /// Open-document session state: paths opened (this app is
    /// single-document, so this is the initial file plus any file
    /// opened via palette/explorer), the active path, and per-document
    /// view states (cursor/selection-anchor/scroll) used to restore
    /// the editor exactly where it was left.
    session: Session,
    /// Optional fuzzy matcher for the palette; `None` falls back to
    /// substring filtering.
    matcher: Option<Arc<dyn FuzzyMatcher>>,
    /// Whether the explorer sidebar is shown.
    show_explorer: bool,
    /// File tree backing the explorer sidebar, if wired.
    explorer: Option<ExplorerTree>,
    /// Selected index into the flattened visible explorer entries.
    explorer_selected: usize,
    /// Explorer expand/collapse state (default: everything expanded,
    /// set by `with_explorer`).
    explorer_expansion: ExpansionState,
    /// Whether the left mouse button is currently held down over the
    /// document body (a drag extends the selection from its anchor).
    mouse_dragging: bool,
    /// Files offered by the fuzzy palette (and explorer opening).
    files: Vec<PathBuf>,
    /// Fuzzy palette state while it is open.
    palette: Option<PaletteState>,
}

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Creates an app over `buffer`, parsing it immediately.
    pub fn new(
        buffer: B,
        parser: P,
        path: Option<PathBuf>,
        width: u16,
        height: u16,
    ) -> Result<Self, AppError> {
        let saved_revision = buffer.revision();
        let initial_revision = buffer.revision();
        let mut session = Session::new();
        if let Some(path) = &path {
            session.open(path.clone());
        }
        let mut app = Self {
            buffer,
            parser: CachingParser::new(parser),
            history: History::new(),
            path,
            cursor: 0,
            selection_anchor: None,
            clipboard: None,
            yank: String::new(),
            width: width.max(1),
            height: height.max(1),
            document: Document::new(initial_revision),
            model: RenderModel::new(initial_revision, usize::from(width.max(1))),
            scroll_line: 0,
            saved_revision,
            status: String::new(),
            config: Config::default(),
            syntax: None,
            layout_cache: LayoutCache::new(),
            syntax_epoch: 0,
            session,
            matcher: None,
            show_explorer: false,
            explorer: None,
            explorer_selected: 0,
            explorer_expansion: ExpansionState::new(),
            mouse_dragging: false,
            files: Vec::new(),
            palette: None,
        };
        app.refresh()?;
        app.capture_current_view_state();
        app.status = app.default_status();
        Ok(app)
    }

    /// Current buffer contents.
    #[must_use]
    pub fn buffer_text(&self) -> String {
        self.buffer.text()
    }

    /// Cursor position as a source byte offset.
    #[must_use]
    pub fn cursor_byte(&self) -> usize {
        self.cursor
    }

    /// Current selection as a half-open source byte range, if the cursor
    /// has been moved away from its anchor (Shift+arrows, Ctrl+A, ...).
    ///
    /// An anchor that coincides with the cursor is an empty selection and
    /// reports `None`.
    #[must_use]
    pub fn selection(&self) -> Option<SourceRange> {
        let anchor = self.selection_anchor?;
        let (start, end) = (anchor.min(self.cursor), anchor.max(self.cursor));
        let end = end.min(self.buffer.byte_len());
        let start = start.min(end);
        (start < end).then_some(SourceRange { start, end })
    }

    /// Text covered by the current selection, or empty if there is none.
    #[must_use]
    pub fn selected_text(&self) -> String {
        match self.selection() {
            Some(range) => self.buffer.slice(range).unwrap_or_default(),
            None => String::new(),
        }
    }

    /// Attaches a clipboard provider (builder style). Copy/cut mirror the
    /// selection to it; paste prefers its current contents and falls back
    /// to the internal yank buffer when it is missing, empty, or errors.
    #[must_use]
    pub fn with_clipboard<C: Clipboard + 'static>(mut self, clipboard: C) -> Self {
        self.clipboard = Some(Box::new(clipboard));
        self
    }

    /// Attaches a syntax highlighter (builder style) and re-lays out so
    /// code blocks pick up highlighting immediately.
    #[must_use]
    pub fn with_syntax_highlighter(mut self, syntax: Arc<dyn SyntaxHighlighter>) -> Self {
        self.syntax = Some(syntax);
        // The cache cannot identify an opaque `&dyn` highlighter, so a
        // new one must invalidate layouts computed under the old one.
        self.syntax_epoch = self.syntax_epoch.saturating_add(1);
        let _ = self.refresh();
        self
    }

    /// Cumulative layout-cache hit/miss evidence (for tests/diagnostics).
    #[must_use]
    pub fn layout_cache_stats(&self) -> CacheStats {
        self.layout_cache.stats()
    }

    /// Cumulative parse-cache hit/miss evidence (for tests/diagnostics).
    #[must_use]
    pub fn parse_cache_stats(&self) -> ParseCacheStats {
        self.parser.stats()
    }

    /// Current open-document session state (open/active paths and
    /// stored per-document view states).
    #[must_use]
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Restores a previously saved [`Session`] (builder style).
    ///
    /// The restored session replaces the app's session, the currently
    /// bound path becomes its active path (opened if the restored
    /// session did not know it), and any view state stored for the
    /// bound path is applied: cursor and selection anchor are snapped
    /// *down* to grapheme boundaries and clamped to the buffer length,
    /// and `scroll_line` is clamped to the laid-out model (see
    /// `apply_document_view_state`).
    #[must_use]
    pub fn with_restored_session(mut self, session: Session) -> Self {
        self.session = session;
        if let Some(path) = self.path.clone() {
            if self.session.is_open(&path) {
                self.session.set_active(&path);
            } else {
                self.session.open(path.clone());
            }
            if let Some(state) = self.session.view_state(&path).cloned() {
                let _ = self.apply_document_view_state(&state);
            }
            // Persist the snapped/clamped values back into the session
            // so the next snapshot is already sanitised.
            self.capture_current_view_state();
        }
        self
    }

    /// Captures fresh view state for the currently bound document
    /// (cursor byte, selection anchor, scroll line) into the session
    /// and saves the session snapshot to `path` via
    /// `tide_session::save_session`. The persisted snapshot is pruned
    /// of paths that no longer exist on disk (`SessionSnapshot::pruned`
    /// with `Path::exists`), so deleted or moved files — and their
    /// view states — are not carried forward; the live session is
    /// left untouched.
    ///
    /// The error type is [`SessionStoreError`] directly (not wrapped
    /// in [`AppError`]): session persistence is a composition-root
    /// concern that callers treat as non-fatal (the CLI warns and
    /// still exits cleanly), so surfacing the store error unwrapped
    /// keeps that handling simple and loss-free.
    ///
    /// # Errors
    ///
    /// Returns [`SessionStoreError`] if serialisation or I/O fails.
    pub fn save_session_to(&mut self, path: &Path) -> Result<(), SessionStoreError> {
        self.capture_current_view_state();
        // Persist a snapshot pruned of paths that no longer exist
        // (deleted/moved since they were opened); the live session is
        // left untouched. A bound document whose file was deleted
        // therefore loses its persisted view state.
        let (snapshot, _pruned) = self.session.snapshot().pruned(|p| p.exists());
        tide_session::save_session(path, &snapshot)
    }

    /// Records the live view state of the currently bound document in
    /// the session. No-op when no file is bound. The path must already
    /// be open in the session (`set_view_state` drops unknown paths).
    fn capture_current_view_state(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        self.session.set_view_state(DocumentViewState {
            path,
            cursor_byte: self.cursor,
            anchor_byte: self.selection_anchor,
            scroll_line: self.scroll_line,
        });
    }

    /// Applies a stored [`DocumentViewState`] to the bound document:
    /// cursor/anchor snapped down to grapheme boundaries and clamped
    /// to the text length, then a refresh, `scroll_line` clamped to
    /// the freshly laid-out model, and finally the cursor scrolled
    /// into view.
    ///
    /// Note on scroll clamping: `refresh` itself does not clamp
    /// `scroll_line`, so the clamp here is explicit (bounded by the
    /// model's line count and body rows) before
    /// `ensure_cursor_visible` makes any final adjustment.
    fn apply_document_view_state(&mut self, state: &DocumentViewState) -> Result<(), AppError> {
        let source = self.buffer.text();
        self.cursor = snap_to_grapheme_boundary(&source, state.cursor_byte);
        self.selection_anchor = state
            .anchor_byte
            .map(|anchor| snap_to_grapheme_boundary(&source, anchor));
        self.scroll_line = state.scroll_line;
        self.refresh()?;
        let max_scroll = self.model.line_count().saturating_sub(self.body_rows());
        self.scroll_line = self.scroll_line.min(max_scroll);
        self.ensure_cursor_visible();
        Ok(())
    }

    /// Attaches a fuzzy matcher for the palette (builder style). When
    /// absent, palette filtering falls back to substring matching.
    #[must_use]
    pub fn with_fuzzy_matcher(mut self, matcher: Arc<dyn FuzzyMatcher>) -> Self {
        self.matcher = Some(matcher);
        self
    }

    /// Attaches typed configuration (builder style) and re-lays out so
    /// settings such as `editor.tab_width` take effect immediately.
    /// `editor.scroll_off` takes effect on the next cursor-visibility
    /// adjustment (`ensure_cursor_visible`, run after cursor moves,
    /// external reloads, and session restore) — `refresh` alone does not
    /// move `scroll_line`.
    #[must_use]
    pub fn with_config(mut self, config: Config) -> Self {
        self.config = config;
        let _ = self.refresh();
        self
    }

    /// Current configuration.
    #[must_use]
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Attaches the file tree backing the explorer sidebar (builder
    /// style, like `with_clipboard`).
    #[must_use]
    pub fn with_explorer(mut self, explorer: ExplorerTree) -> Self {
        // Default expansion state is expand-all, preserving the
        // pre-collapse behaviour (every node visible) until the user
        // collapses a directory with Left/Enter in the sidebar.
        let mut expansion = ExpansionState::new();
        expansion.expand_all(&explorer);
        self.explorer_expansion = expansion;
        self.explorer = Some(explorer);
        self.explorer_selected = 0;
        self
    }

    /// Sets whether the explorer sidebar starts visible (builder
    /// style). The composition root opens it by default when a tree
    /// was built, so the editor launches with the sidebar showing;
    /// `Ctrl+E` toggles it from there.
    #[must_use]
    pub fn with_explorer_open(mut self, open: bool) -> Self {
        self.show_explorer = open;
        self
    }

    /// Current explorer expand/collapse state.
    #[must_use]
    pub fn explorer_expansion(&self) -> &ExpansionState {
        &self.explorer_expansion
    }

    /// Explorer entries currently visible (children of collapsed
    /// directories omitted); empty when no tree is wired.
    fn visible_explorer_entries(&self) -> Vec<ExplorerFlatEntry> {
        match &self.explorer {
            Some(tree) => tree.flatten_visible(&self.explorer_expansion),
            None => Vec::new(),
        }
    }

    /// Width in cells of the explorer sidebar column as drawn by the
    /// renderer (a third of the terminal width, clamped to 1..=28 and
    /// never the whole width); 0 when no sidebar is shown. Mouse
    /// columns left of this belong to the sidebar; body columns are
    /// offset by it.
    fn sidebar_width(&self) -> usize {
        if !self.show_explorer {
            return 0;
        }
        if self.visible_explorer_entries().is_empty() {
            return 0;
        }
        let third = usize::from(self.width) / 3;
        let wanted = third.clamp(1, 28);
        wanted.min(usize::from(self.width).saturating_sub(1).max(1))
    }

    /// Attaches the file list offered by the fuzzy palette (builder
    /// style). Recomputes an open palette's matches.
    #[must_use]
    pub fn with_files(mut self, files: Vec<PathBuf>) -> Self {
        self.files = files;
        if self.palette.is_some() {
            self.recompute_palette(true);
        }
        self
    }

    /// Replaces the explorer tree and palette file list in place, for
    /// refreshing them from disk (e.g. after a filesystem-watcher
    /// burst) while the app keeps running.
    ///
    /// Unlike [`Self::with_explorer`] (the startup builder, which
    /// expand-alls and resets the selection to the first row), this
    /// preserves the user's explorer state as far as the new tree
    /// allows:
    ///
    /// - A directory that existed in the previous tree and was
    ///   collapsed stays collapsed; one that was expanded stays
    ///   expanded. Directories that did not exist before (newly
    ///   created on disk) start expanded, so new branches are visible.
    /// - The selected row is preserved by path when that path is
    ///   still visible in the new tree; otherwise the previous index
    ///   is clamped into the new visible range.
    /// - With no previous explorer, this behaves like `with_explorer`
    ///   (expand-all, selection reset).
    ///
    /// An open palette's matches are recomputed over the new file
    /// list, exactly as in [`Self::with_files`].
    pub fn refresh_explorer_and_files(&mut self, explorer: ExplorerTree, files: Vec<PathBuf>) {
        let previous_selected_path = self.selected_explorer_entry().map(|entry| entry.path);
        let previous_selected = self.explorer_selected;
        let previous_expanded: HashSet<PathBuf> = self
            .explorer_expansion
            .expanded_paths()
            .iter()
            .cloned()
            .collect();
        let previous_paths: HashSet<PathBuf> = self
            .explorer
            .as_ref()
            .map(|tree| tree.flatten().into_iter().map(|entry| entry.path).collect())
            .unwrap_or_default();
        let had_explorer = self.explorer.is_some();

        let mut expansion = ExpansionState::new();
        expansion.expand_all(&explorer);
        if had_explorer {
            // Re-collapse directories the user had collapsed before
            // the refresh (only those that existed previously; new
            // directories stay expanded).
            for path in &previous_paths {
                if !previous_expanded.contains(path) {
                    expansion.collapse(path);
                }
            }
        }
        self.explorer_expansion = expansion;
        self.explorer = Some(explorer);

        let visible = self.visible_explorer_entries();
        self.explorer_selected = match previous_selected_path
            .and_then(|path| visible.iter().position(|entry| entry.path == path))
        {
            Some(index) => index,
            None if visible.is_empty() => 0,
            None => previous_selected.min(visible.len() - 1),
        };
        self.files = files;
        if self.palette.is_some() {
            self.recompute_palette(true);
        }
    }

    /// Whether the explorer sidebar is currently shown.
    #[must_use]
    pub fn is_explorer_open(&self) -> bool {
        self.show_explorer
    }

    /// Whether the fuzzy palette is currently open.
    #[must_use]
    pub fn is_palette_open(&self) -> bool {
        self.palette.is_some()
    }

    /// Text most recently copied or cut in this session (internal yank
    /// buffer), whether or not a clipboard provider received it.
    #[must_use]
    pub fn yanked_text(&self) -> &str {
        &self.yank
    }

    /// Whether the buffer has unsaved changes.
    #[must_use]
    pub fn is_modified(&self) -> bool {
        self.buffer.revision() != self.saved_revision
    }

    /// The path this buffer is bound to, if any.
    #[must_use]
    pub fn path(&self) -> Option<&PathBuf> {
        self.path.as_ref()
    }

    /// Current status-line text.
    #[must_use]
    pub fn status(&self) -> &str {
        &self.status
    }

    /// The current render model and view state for the drawing adapter.
    ///
    /// The selection is not carried here: layout already split it into
    /// `"selection"`-styled spans of the model. The explorer sidebar
    /// and palette are materialised into `overlay`.
    #[must_use]
    pub fn view(&self) -> AppView<'_> {
        AppView {
            model: &self.model,
            scroll_line: self.scroll_line,
            cursor: position_of_source(&self.model, self.cursor).map(|p| (p.line, p.column)),
            status: &self.status,
            overlay: self.overlay_data(),
        }
    }

    /// Builds the overlay (sidebar + palette) from current state.
    fn overlay_data(&self) -> OverlayData {
        let (sidebar, sidebar_selected) = if self.show_explorer {
            match &self.explorer {
                Some(_tree) => {
                    let flat = self.visible_explorer_entries();
                    let lines: Vec<String> = flat
                        .iter()
                        .map(|entry| {
                            let indent = "  ".repeat(entry.depth.saturating_sub(1));
                            if entry.is_dir {
                                format!("{indent}{}/", entry.name)
                            } else {
                                format!("{indent}{}", entry.name)
                            }
                        })
                        .collect();
                    let selected = if lines.is_empty() {
                        0
                    } else {
                        self.explorer_selected.min(lines.len() - 1)
                    };
                    (lines, selected)
                }
                None => (Vec::new(), 0),
            }
        } else {
            (Vec::new(), 0)
        };
        let palette = self.palette.as_ref().map(|state| PaletteData {
            query: state.query.clone(),
            items: state
                .filtered
                .iter()
                .map(|path| path.display().to_string())
                .collect(),
            selected: state.selected,
            scroll_offset: state.scroll_offset,
        });
        OverlayData {
            sidebar,
            sidebar_selected,
            palette,
        }
    }

    /// Handles one terminal event.
    pub fn handle_event(&mut self, event: TerminalEvent) -> Result<Action, AppError> {
        match event {
            TerminalEvent::Resize { width, height } => {
                self.width = width.max(1);
                self.height = height.max(1);
                self.refresh()?;
                // A new height changes how many palette items fit.
                self.ensure_palette_selection_visible();
                Ok(Action::Redraw)
            }
            TerminalEvent::Paste(text) => {
                self.insert_text(&text)?;
                Ok(Action::Redraw)
            }
            TerminalEvent::Key(key) => self.handle_key(&key),
            TerminalEvent::Mouse(mouse) => self.handle_mouse(&mouse),
        }
    }

    /// Mouse handling. Semantics:
    ///
    /// - Left press over the body places the cursor via
    ///   `source_at_clamped` over the current render model (the same
    ///   source-offset cursor used by the keyboard, so collapsed /
    ///   revealed hybrid layout round-trips unchanged) and starts a
    ///   potential drag: the selection anchor is the press point, so a
    ///   drag extends the selection while a plain click just collapses
    ///   any previous selection. Shift+press keeps an existing anchor
    ///   (extending the selection to the click point) instead.
    /// - Left drag while pressed moves the cursor (anchor fixed);
    ///   release ends the drag, keeping the extended selection.
    /// - Clicks in the explorer sidebar (while shown) select that row;
    ///   clicking the already-selected row again activates it, exactly
    ///   like Enter (toggles a directory, or opens a file and closes
    ///   the sidebar).
    /// - The wheel scrolls the document by 3 lines (cursor unmoved);
    ///   over the sidebar it moves the explorer selection, and while
    ///   the palette is open it moves the palette selection.
    /// - While the palette is open it is modal: a left click on a
    ///   palette item opens that file (like Enter on it); clicks
    ///   anywhere else and drags are ignored. Middle/right buttons,
    ///   hover moves, and clicks on the status row are ignored.
    fn handle_mouse(&mut self, mouse: &MouseEvent) -> Result<Action, AppError> {
        match mouse.kind {
            MouseEventKind::ScrollUp => Ok(self.handle_mouse_wheel(false, mouse)),
            MouseEventKind::ScrollDown => Ok(self.handle_mouse_wheel(true, mouse)),
            MouseEventKind::Down(MouseButton::Left) => self.handle_mouse_press(mouse),
            MouseEventKind::Drag(MouseButton::Left) => self.handle_mouse_drag(mouse),
            MouseEventKind::Up(MouseButton::Left) => {
                let was_dragging = self.mouse_dragging;
                self.mouse_dragging = false;
                if was_dragging && self.selection_anchor == Some(self.cursor) {
                    // Press and release without moving: a plain click,
                    // collapse the (empty) selection anchor away.
                    self.selection_anchor = None;
                }
                Ok(if was_dragging {
                    Action::Redraw
                } else {
                    Action::None
                })
            }
            _ => Ok(Action::None),
        }
    }

    fn handle_mouse_press(&mut self, mouse: &MouseEvent) -> Result<Action, AppError> {
        let column = usize::from(mouse.column);
        if self.palette.is_some() {
            // Modal palette: a click on a drawn item opens it; every
            // other click (box chrome, outside the box, empty list)
            // is ignored and leaves the palette open.
            return match self.palette_item_at(column, usize::from(mouse.row)) {
                Some(index) => self.open_palette_item(index),
                None => Ok(Action::None),
            };
        }
        let sidebar = self.sidebar_width();
        if column < sidebar {
            // Sidebar click: select the clicked row (clamped). A
            // click on the already-selected row activates it, like
            // Enter (toggle a directory / open a file).
            let len = self.visible_explorer_entries().len();
            if len == 0 {
                return Ok(Action::None);
            }
            let clicked = (usize::from(mouse.row)).min(len - 1);
            let was_selected = clicked == self.explorer_selected.min(len - 1);
            self.explorer_selected = clicked;
            if was_selected {
                return self.activate_explorer_selected();
            }
            return Ok(Action::Redraw);
        }
        let row = usize::from(mouse.row);
        if row == self.body_rows() {
            // Click on the status row: ignore. Rows past it clamp to
            // the last body row (hit-testing clamps overshoot).
            return Ok(Action::None);
        }
        let row = row.min(self.body_rows().saturating_sub(1));
        let Some(byte) = self.source_byte_at_cell(column - sidebar, row) else {
            return Ok(Action::None);
        };
        if mouse.modifiers.shift() {
            // Shift+click extends from the existing anchor (starting
            // one at the cursor if there is none).
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
        } else {
            self.selection_anchor = Some(byte);
        }
        self.cursor = byte;
        self.mouse_dragging = true;
        self.after_cursor_move()
    }

    fn handle_mouse_drag(&mut self, mouse: &MouseEvent) -> Result<Action, AppError> {
        if !self.mouse_dragging || self.palette.is_some() {
            return Ok(Action::None);
        }
        // Dragging onto the status row clamps to the last body row;
        // dragging into the sidebar clamps to the first body column.
        let row = (usize::from(mouse.row)).min(self.body_rows().saturating_sub(1));
        let column = usize::from(mouse.column).saturating_sub(self.sidebar_width());
        let Some(byte) = self.source_byte_at_cell(column, row) else {
            return Ok(Action::None);
        };
        self.cursor = byte;
        self.after_cursor_move()
    }

    /// Wheel handling: the palette and sidebar capture the wheel over
    /// their own area; everywhere else the document scrolls by 3 lines
    /// per notch without moving the cursor.
    fn handle_mouse_wheel(&mut self, down: bool, mouse: &MouseEvent) -> Action {
        const WHEEL_LINES: usize = 3;
        if self.palette.is_some() {
            if let Some(state) = &mut self.palette
                && !state.filtered.is_empty()
            {
                state.selected = if down {
                    (state.selected + 1).min(state.filtered.len() - 1)
                } else {
                    state.selected.saturating_sub(1)
                };
            }
            self.ensure_palette_selection_visible();
            return Action::Redraw;
        }
        if self.show_explorer && usize::from(mouse.column) < self.sidebar_width() {
            let len = self.visible_explorer_entries().len();
            if len > 0 {
                self.explorer_selected = if down {
                    self.explorer_selected.saturating_add(1).min(len - 1)
                } else {
                    self.explorer_selected.saturating_sub(1)
                };
            }
            return Action::Redraw;
        }
        let max_scroll = self.model.line_count().saturating_sub(self.body_rows());
        self.scroll_line = if down {
            (self.scroll_line + WHEEL_LINES).min(max_scroll)
        } else {
            self.scroll_line.saturating_sub(WHEEL_LINES)
        };
        Action::Redraw
    }

    /// Source byte at a body-relative cell, via hit-testing's clamped
    /// mapping (overshoot resolves to the nearest grapheme).
    fn source_byte_at_cell(&self, column: usize, row: usize) -> Option<usize> {
        source_at_clamped(
            &self.model,
            CellPosition {
                line: self.scroll_line + row,
                column,
            },
        )
    }

    fn handle_key(&mut self, key: &KeyEvent) -> Result<Action, AppError> {
        // Modal overlays get first claim on keys: the palette captures
        // typing/arrows entirely; the explorer captures its navigation
        // keys (other keys fall through to normal editing).
        if self.palette.is_some() {
            return self.handle_palette_key(key);
        }
        let ctrl = key.modifiers.control();
        if let KeyCode::Char(c) = key.code {
            if ctrl && c.eq_ignore_ascii_case(&'e') {
                self.show_explorer = !self.show_explorer;
                if self.show_explorer {
                    self.explorer_selected = 0;
                }
                return Ok(Action::Redraw);
            }
            if ctrl && c.eq_ignore_ascii_case(&'p') {
                self.open_palette();
                return Ok(Action::Redraw);
            }
        }
        if self.show_explorer
            && let Some(action) = self.handle_explorer_key(key)?
        {
            return Ok(action);
        }
        match action_for(key) {
            EditorAction::Quit => Ok(Action::Quit),
            EditorAction::None => Ok(Action::None),
            EditorAction::Save => {
                self.save()?;
                Ok(Action::Redraw)
            }
            EditorAction::Undo => {
                if let Some(cursor) = self.history.undo(&mut self.buffer)? {
                    self.cursor = cursor.min(self.buffer.byte_len());
                    self.selection_anchor = None;
                    self.refresh()?;
                }
                Ok(Action::Redraw)
            }
            EditorAction::Redo => {
                if let Some(cursor) = self.history.redo(&mut self.buffer)? {
                    self.cursor = cursor.min(self.buffer.byte_len());
                    self.selection_anchor = None;
                    self.refresh()?;
                }
                Ok(Action::Redraw)
            }
            EditorAction::SelectAll => {
                self.selection_anchor = Some(0);
                self.cursor = self.buffer.byte_len();
                self.after_cursor_move()
            }
            EditorAction::ToggleTask => self.toggle_task_at_cursor(),
            EditorAction::CopyLinkDestination => Ok(self.copy_link_destination()),
            EditorAction::Copy => self.copy_or_cut(false),
            EditorAction::Cut => self.copy_or_cut(true),
            EditorAction::PasteFromClipboard => match self.paste_source() {
                Some(text) => {
                    self.insert_text(&text)?;
                    Ok(Action::Redraw)
                }
                None => Ok(Action::None),
            },
            EditorAction::InsertText(text) => {
                self.insert_text(&text)?;
                Ok(Action::Redraw)
            }
            EditorAction::Backspace => {
                if let Some(range) = self.selection() {
                    self.delete_selection(range)?;
                } else {
                    let start = prev_grapheme_boundary(&self.buffer.text(), self.cursor);
                    if start < self.cursor {
                        self.history.delete(
                            &mut self.buffer,
                            SourceRange {
                                start,
                                end: self.cursor,
                            },
                            self.cursor,
                        )?;
                        self.cursor = start;
                        self.refresh()?;
                    }
                }
                Ok(Action::Redraw)
            }
            EditorAction::Delete => {
                if let Some(range) = self.selection() {
                    self.delete_selection(range)?;
                } else {
                    let end = next_grapheme_boundary(&self.buffer.text(), self.cursor);
                    if end > self.cursor {
                        self.history.delete(
                            &mut self.buffer,
                            SourceRange {
                                start: self.cursor,
                                end,
                            },
                            self.cursor,
                        )?;
                        self.refresh()?;
                    }
                }
                Ok(Action::Redraw)
            }
            EditorAction::MoveLeft(extend) => {
                if !extend && let Some(range) = self.selection() {
                    // Plain Left collapses to the selection start.
                    self.cursor = range.start;
                    self.selection_anchor = None;
                } else {
                    self.prepare_move(extend);
                    self.cursor = prev_grapheme_boundary(&self.buffer.text(), self.cursor);
                }
                self.after_cursor_move()
            }
            EditorAction::MoveRight(extend) => {
                if !extend && let Some(range) = self.selection() {
                    // Plain Right collapses to the selection end.
                    self.cursor = range.end;
                    self.selection_anchor = None;
                } else {
                    self.prepare_move(extend);
                    self.cursor = next_grapheme_boundary(&self.buffer.text(), self.cursor);
                }
                self.after_cursor_move()
            }
            EditorAction::MoveUp(extend) => {
                self.prepare_move(extend);
                self.move_visual(-1);
                self.after_cursor_move()
            }
            EditorAction::MoveDown(extend) => {
                self.prepare_move(extend);
                self.move_visual(1);
                self.after_cursor_move()
            }
            EditorAction::MoveHome(extend) => {
                self.prepare_move(extend);
                if let Some(pos) = position_of_source(&self.model, self.cursor)
                    && let Some(byte) = source_at(
                        &self.model,
                        CellPosition {
                            line: pos.line,
                            column: 0,
                        },
                    )
                {
                    self.cursor = byte;
                }
                self.after_cursor_move()
            }
            EditorAction::MoveEnd(extend) => {
                self.prepare_move(extend);
                let end = self.buffer.byte_len();
                if let Some(pos) = position_of_source(&self.model, self.cursor) {
                    let col = self.model.width;
                    self.cursor = source_at(
                        &self.model,
                        CellPosition {
                            line: pos.line,
                            column: col,
                        },
                    )
                    .unwrap_or(end);
                }
                self.after_cursor_move()
            }
            EditorAction::PageUp(extend) => {
                self.prepare_move(extend);
                let page = self.body_rows() as isize;
                for _ in 0..page {
                    self.move_visual(-1);
                }
                self.after_cursor_move()
            }
            EditorAction::PageDown(extend) => {
                self.prepare_move(extend);
                let page = self.body_rows() as isize;
                for _ in 0..page {
                    self.move_visual(1);
                }
                self.after_cursor_move()
            }
        }
    }

    /// Opens the fuzzy palette over `files` with an empty query (all
    /// files, unfiltered).
    fn open_palette(&mut self) {
        self.palette = Some(PaletteState {
            query: String::new(),
            filtered: self.files.clone(),
            selected: 0,
            scroll_offset: 0,
        });
        self.recompute_palette(true);
    }

    /// Recomputes the palette's matches from its query. With a matcher
    /// attached, matches map back through their index into `files`;
    /// without one, a case-insensitive substring filter is used (an
    /// empty query matches everything).
    fn recompute_palette(&mut self, reset_selection: bool) {
        let Some(query) = self.palette.as_ref().map(|state| state.query.clone()) else {
            return;
        };
        let labels: Vec<String> = self
            .files
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        let filtered: Vec<PathBuf> = match &self.matcher {
            Some(matcher) => {
                let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
                matcher
                    .search(&query, &refs)
                    .iter()
                    .filter_map(|matched| self.files.get(matched.index).cloned())
                    .collect()
            }
            None => {
                let needle = query.to_lowercase();
                self.files
                    .iter()
                    .zip(&labels)
                    .filter(|(_, label)| label.to_lowercase().contains(&needle))
                    .map(|(path, _)| path.clone())
                    .collect()
            }
        };
        if let Some(state) = &mut self.palette {
            state.filtered = filtered;
            if reset_selection || state.filtered.is_empty() {
                state.selected = 0;
                state.scroll_offset = 0;
            } else {
                state.selected = state.selected.min(state.filtered.len() - 1);
            }
        }
        self.ensure_palette_selection_visible();
    }

    /// Item rows the palette box can show: the renderer's box fills
    /// the body height for long lists, minus borders (2) and the
    /// prompt line (1). At least 1 so very short terminals still work.
    fn palette_visible_rows(&self) -> usize {
        self.body_rows().saturating_sub(3).max(1)
    }

    /// Palette box geometry as `(x, y, width, height)` in terminal
    /// cells, mirroring the centred box drawn by the Ratatui renderer
    /// (`draw_palette` in `tide-render-ratatui`, over the full frame):
    /// ~60% of the width, height grown from ~40% of the body to fit
    /// prompt + items + borders, capped at the body height. Keep the
    /// two in sync; the click tests pin this geometry for a 40x10
    /// terminal against the same numbers the renderer produces.
    fn palette_box_geometry(&self, item_count: usize) -> (usize, usize, usize, usize) {
        let body = self.body_rows();
        let width = (usize::from(self.width) * 60 / 100)
            .max(1)
            .min(usize::from(self.width).max(1));
        let height = ((body * 40) / 100)
            .max(item_count + 3)
            .max(1)
            .min(body.max(1));
        let x = usize::from(self.width).saturating_sub(width) / 2;
        let y = body.saturating_sub(height) / 2;
        (x, y, width, height)
    }

    /// Index into the palette's `filtered` list drawn at the terminal
    /// cell `(column, row)`, if any. Rows are counted from the box
    /// top: border (0), prompt (1), then the visible item window
    /// (the same `palette_window` slice the renderer draws).
    fn palette_item_at(&self, column: usize, row: usize) -> Option<usize> {
        let state = self.palette.as_ref()?;
        if state.filtered.is_empty() {
            return None;
        }
        let (x, y, width, height) = self.palette_box_geometry(state.filtered.len());
        if !(x..x + width).contains(&column) {
            return None;
        }
        // Only rows strictly inside the box, above the bottom border.
        if row < y + 2 || row >= y + height.saturating_sub(1) {
            return None;
        }
        let capacity = height.saturating_sub(3);
        let (start, end) = palette_window(
            state.filtered.len(),
            state.selected,
            state.scroll_offset,
            capacity,
        );
        let index = start + (row - (y + 2));
        (index < end).then_some(index)
    }

    /// Opens the palette item at `index` into `filtered` and closes
    /// the palette (the shared Enter / click behaviour). A missing
    /// item (empty list, stale index) is a no-op.
    fn open_palette_item(&mut self, index: usize) -> Result<Action, AppError> {
        let Some(path) = self
            .palette
            .as_ref()
            .and_then(|state| state.filtered.get(index).cloned())
        else {
            return Ok(Action::None);
        };
        self.palette = None;
        self.open_file(path)?;
        Ok(Action::Redraw)
    }

    /// Maintains `scroll_offset` so the selected palette item is
    /// always inside the visible window (and the offset never starts
    /// past the last full window).
    fn ensure_palette_selection_visible(&mut self) {
        let capacity = self.palette_visible_rows();
        let Some(state) = &mut self.palette else {
            return;
        };
        if state.filtered.is_empty() {
            state.selected = 0;
            state.scroll_offset = 0;
            return;
        }
        state.selected = state.selected.min(state.filtered.len() - 1);
        let last_start = state.filtered.len().saturating_sub(capacity);
        state.scroll_offset = state.scroll_offset.min(last_start);
        if state.selected < state.scroll_offset {
            state.scroll_offset = state.selected;
        } else if state.selected >= state.scroll_offset + capacity {
            state.scroll_offset = state.selected + 1 - capacity;
        }
    }

    /// Palette-modal key handling: typing edits the query (never the
    /// buffer), arrows move the selection by one item, PageUp/PageDown
    /// move it by one visible page, Enter opens, Esc closes.
    fn handle_palette_key(&mut self, key: &KeyEvent) -> Result<Action, AppError> {
        let ctrl = key.modifiers.control();
        let alt = key.modifiers.alt();
        match key.code {
            KeyCode::Esc => self.palette = None,
            KeyCode::Char(c) if ctrl && c.eq_ignore_ascii_case(&'p') => self.palette = None,
            // Alt+Enter (copy-link) is a normal-mode command: ignored
            // while the modal palette is open (Ctrl+T likewise has no
            // arm here and is ignored).
            KeyCode::Enter if !alt => {
                let selected = self.palette.as_ref().map_or(0, |state| state.selected);
                self.open_palette_item(selected)?;
            }
            KeyCode::Up => {
                if let Some(state) = &mut self.palette {
                    state.selected = state.selected.saturating_sub(1);
                }
                self.ensure_palette_selection_visible();
            }
            KeyCode::Down => {
                if let Some(state) = &mut self.palette
                    && !state.filtered.is_empty()
                {
                    state.selected = state
                        .selected
                        .min(state.filtered.len() - 1)
                        .saturating_add(1)
                        .min(state.filtered.len() - 1);
                }
                self.ensure_palette_selection_visible();
            }
            KeyCode::PageUp => {
                let page = self.palette_visible_rows();
                if let Some(state) = &mut self.palette {
                    state.selected = state.selected.saturating_sub(page);
                }
                self.ensure_palette_selection_visible();
            }
            KeyCode::PageDown => {
                let page = self.palette_visible_rows();
                if let Some(state) = &mut self.palette
                    && !state.filtered.is_empty()
                {
                    state.selected = state
                        .selected
                        .min(state.filtered.len() - 1)
                        .saturating_add(page)
                        .min(state.filtered.len() - 1);
                }
                self.ensure_palette_selection_visible();
            }
            KeyCode::Backspace => {
                if let Some(state) = &mut self.palette {
                    let query = state.query.clone();
                    let end = prev_grapheme_boundary(&query, query.len());
                    state.query.truncate(end);
                }
                self.recompute_palette(true);
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                if let Some(state) = &mut self.palette {
                    state.query.push(c);
                }
                self.recompute_palette(true);
            }
            _ => {}
        }
        Ok(Action::Redraw)
    }

    /// The currently selected visible explorer entry, if any.
    fn selected_explorer_entry(&self) -> Option<ExplorerFlatEntry> {
        self.visible_explorer_entries()
            .into_iter()
            .nth(self.explorer_selected)
    }

    /// Keeps `explorer_selected` in range after expansion changes.
    fn clamp_explorer_selected(&mut self) {
        let len = self.visible_explorer_entries().len();
        if len == 0 {
            self.explorer_selected = 0;
        } else {
            self.explorer_selected = self.explorer_selected.min(len - 1);
        }
    }

    /// Activates the currently selected explorer entry (the shared
    /// Enter / second-click behaviour): toggles a directory in place,
    /// or opens a file and closes the sidebar.
    fn activate_explorer_selected(&mut self) -> Result<Action, AppError> {
        match self.selected_explorer_entry() {
            Some(entry) if entry.is_dir => {
                self.explorer_expansion.toggle(entry.path);
                self.clamp_explorer_selected();
                Ok(Action::Redraw)
            }
            Some(entry) => {
                self.show_explorer = false;
                self.open_file(entry.path)?;
                Ok(Action::Redraw)
            }
            None => Ok(Action::Redraw),
        }
    }

    /// Explorer-modal key handling. Keys (documented behaviour):
    ///
    /// - `Up` / `Down`: move the selection over visible entries.
    /// - `PageUp` / `PageDown`: move the selection by one visible
    ///   page (`body_rows()` entries, clamped at both ends; a no-op
    ///   on an empty tree). Consumed while the sidebar is open, so
    ///   document paging is unavailable until it is closed.
    /// - `Left`: collapse the selected directory (consumed even if
    ///   already collapsed); on a file, falls through to editing.
    /// - `Right`: expand the selected directory (consumed even if
    ///   already expanded); on a file, falls through to editing.
    /// - `Enter`: toggle the selected directory, or open the selected
    ///   file (closing the sidebar, as before).
    /// - `Esc`: close the sidebar.
    ///
    /// Returns `Some` when the key was consumed, `None` to fall through
    /// to normal editing.
    fn handle_explorer_key(&mut self, key: &KeyEvent) -> Result<Option<Action>, AppError> {
        let ctrl = key.modifiers.control();
        // Alt+Enter is the normal-mode copy-link command; let it fall
        // through instead of toggling/opening the selected row.
        if key.modifiers.alt() && key.code == KeyCode::Enter {
            return Ok(None);
        }
        match key.code {
            KeyCode::Esc => {
                self.show_explorer = false;
                Ok(Some(Action::Redraw))
            }
            KeyCode::Char(c) if ctrl && c.eq_ignore_ascii_case(&'e') => {
                // Unreachable today (Ctrl+E is intercepted earlier) but
                // keeps the toggle correct if interception order changes.
                self.show_explorer = false;
                Ok(Some(Action::Redraw))
            }
            KeyCode::Up => {
                self.explorer_selected = self.explorer_selected.saturating_sub(1);
                Ok(Some(Action::Redraw))
            }
            KeyCode::Down => {
                let len = self.visible_explorer_entries().len();
                if len > 0 {
                    self.explorer_selected = self.explorer_selected.saturating_add(1).min(len - 1);
                }
                Ok(Some(Action::Redraw))
            }
            KeyCode::PageUp => {
                let page = self.body_rows();
                self.explorer_selected = self.explorer_selected.saturating_sub(page);
                Ok(Some(Action::Redraw))
            }
            KeyCode::PageDown => {
                let len = self.visible_explorer_entries().len();
                if len > 0 {
                    let page = self.body_rows();
                    self.explorer_selected = self
                        .explorer_selected
                        .min(len - 1)
                        .saturating_add(page)
                        .min(len - 1);
                }
                Ok(Some(Action::Redraw))
            }
            KeyCode::Left => match self.selected_explorer_entry() {
                Some(entry) if entry.is_dir => {
                    self.explorer_expansion.collapse(&entry.path);
                    self.clamp_explorer_selected();
                    Ok(Some(Action::Redraw))
                }
                _ => Ok(None),
            },
            KeyCode::Right => match self.selected_explorer_entry() {
                Some(entry) if entry.is_dir => {
                    self.explorer_expansion.expand(entry.path);
                    self.clamp_explorer_selected();
                    Ok(Some(Action::Redraw))
                }
                _ => Ok(None),
            },
            KeyCode::Enter => Ok(Some(self.activate_explorer_selected()?)),
            _ => Ok(None),
        }
    }

    /// Opens `path` in the buffer: replaces the whole contents via
    /// `buffer.replace` (not through history), clears history, and
    /// resets cursor/selection/path/saved revision, then refreshes.
    fn open_file(&mut self, path: PathBuf) -> Result<(), AppError> {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| AppError::Io(format!("{}: {e}", path.display())))?;
        // Remember where the previously active document was left
        // before switching away from it.
        self.capture_current_view_state();
        self.replace_buffer_contents(&text)?;
        self.history = History::new();
        self.cursor = 0;
        self.selection_anchor = None;
        self.scroll_line = 0;
        // Reveal the opened file in the explorer tree if it is in it.
        self.explorer_expansion.expand_to_path(&path);
        self.session.open(path.clone());
        self.path = Some(path);
        self.saved_revision = self.buffer.revision();
        self.refresh()?;
        // Re-opening a document this session has seen before restores
        // its stored view state (snapped/clamped in
        // `apply_document_view_state`); a first open keeps the fresh
        // cursor-at-0 position above. Either way the live state is the
        // session's record for the new document from here on.
        if let Some(state) = self
            .path
            .clone()
            .and_then(|path| self.session.view_state(&path).cloned())
        {
            self.apply_document_view_state(&state)?;
        }
        self.capture_current_view_state();
        Ok(())
    }

    /// Replaces the entire buffer contents directly (bypassing history;
    /// callers reset history themselves).
    fn replace_buffer_contents(&mut self, text: &str) -> Result<(), AppError> {
        let range = SourceRange {
            start: 0,
            end: self.buffer.byte_len(),
        };
        self.buffer.replace(range, text)?;
        Ok(())
    }

    /// Reloads the bound file after an external change.
    ///
    /// If the buffer is unmodified since the last save, the new on-disk
    /// contents replace the buffer (history cleared, cursor clamped,
    /// saved revision reset) and the status reports the reload. If the
    /// buffer has unsaved edits, only a warning status is set — the
    /// buffer is never clobbered.
    pub fn handle_external_change(&mut self) -> Result<(), AppError> {
        let Some(path) = self.path.clone() else {
            return Ok(());
        };
        if self.is_modified() {
            self.status = "File changed on disk (buffer modified - not reloaded)".to_owned();
            return Ok(());
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|e| AppError::Io(format!("{}: {e}", path.display())))?;
        if text == self.buffer.text() {
            // Nothing actually changed (e.g. the watcher fired for our
            // own save): keep history and status untouched.
            return Ok(());
        }
        self.replace_buffer_contents(&text)?;
        self.history = History::new();
        self.cursor = snap_to_boundary(&text, self.cursor);
        self.selection_anchor = self
            .selection_anchor
            .filter(|anchor| *anchor <= text.len())
            .map(|anchor| snap_to_boundary(&text, anchor));
        self.saved_revision = self.buffer.revision();
        self.refresh()?;
        self.ensure_cursor_visible();
        self.status = "Reloaded (changed on disk)".to_owned();
        Ok(())
    }

    fn body_rows(&self) -> usize {
        (self.height.saturating_sub(1).max(1)) as usize
    }

    fn after_cursor_move(&mut self) -> Result<Action, AppError> {
        // Layout depends on the cursor (contextual reveal), so refresh.
        self.refresh()?;
        self.ensure_cursor_visible();
        Ok(Action::Redraw)
    }

    /// Sets up the anchor for a cursor move: an extending move starts a
    /// selection at the cursor if none is active; a plain move collapses
    /// any selection (the caller then moves from the cursor).
    fn prepare_move(&mut self, extend: bool) {
        if extend {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
        } else {
            self.selection_anchor = None;
        }
    }

    /// Copies the selection to the yank buffer (and the clipboard provider
    /// when attached); for a cut, also deletes it as one undoable edit.
    /// With no selection this only annotates the status line.
    fn copy_or_cut(&mut self, cut: bool) -> Result<Action, AppError> {
        let Some(range) = self.selection() else {
            self.status = "Nothing selected".to_owned();
            return Ok(Action::Redraw);
        };
        let text = self.selected_text();
        self.yank = text.clone();
        if let Some(clipboard) = self.clipboard.as_mut() {
            // Internal yank above is the fallback if the provider fails.
            let _ = clipboard.set_text(&text);
        }
        if cut {
            self.delete_selection(range)?;
            self.status = format!("Cut {} bytes", text.len());
        } else {
            self.status = format!("Copied {} bytes", text.len());
        }
        Ok(Action::Redraw)
    }

    /// Text to paste for Ctrl+V: provider contents when available and
    /// non-empty, otherwise the internal yank buffer.
    fn paste_source(&mut self) -> Option<String> {
        if let Some(clipboard) = self.clipboard.as_mut()
            && let Ok(text) = clipboard.get_text()
            && !text.is_empty()
        {
            return Some(text);
        }
        if self.yank.is_empty() {
            None
        } else {
            Some(self.yank.clone())
        }
    }

    /// Toggles the GFM task marker of the block containing the cursor
    /// (`Ctrl+T`): `[ ]` <-> `[x]`.
    ///
    /// The block is found via the document (`block.task` set and the
    /// cursor inside `block.source`). The marker grapheme is grapheme
    /// 1 of the block text (`"[ ] "` / `"[x] "`; grapheme 0 is `[`), and
    /// its per-grapheme source range (wave-2 pulldown mapping) identifies
    /// the single source byte to flip — the space becomes `x`, an `x`
    /// (or `X`) becomes a space. The text prefix, the `task` state and
    /// the source byte must all agree, otherwise this is a no-op.
    ///
    /// The flip goes through `history.replace` (the same edit+history
    /// path as typing over a selection), so undo/redo and dirty
    /// tracking behave exactly like a typed edit. It is a one-byte
    /// replacement with a one-byte replacement, so the cursor (and any
    /// selection anchor) is preserved unchanged. Because the edit is
    /// made in the source, it works identically in rendered and
    /// revealed blocks.
    ///
    /// When the cursor is not in a task block this is a no-op that
    /// only sets the status line. Status mechanism: the existing
    /// `status: String` (shown verbatim as the status line). Transient
    /// messages written there — here, "No task at cursor", and after a
    /// successful flip "Task checked"/"Task unchecked" — last until
    /// the next `refresh` (edit, cursor move, reload, ...) replaces
    /// them with the default `path  Ln/Col` status. This matches the
    /// existing copy/save/reload messages.
    /// Block owning the cursor for cursor commands (toggle/copy-link).
    ///
    /// `Document::block_at_byte` is end-inclusive (cursor semantics), so
    /// at a block boundary the *previous* block wins — but a cursor at a
    /// block's first byte belongs to that block. Half-open
    /// `[start, end)` containment is therefore tried first; the
    /// inclusive lookup remains as the EOF fallback.
    fn command_block_at_cursor(&self) -> Option<&Block> {
        self.document
            .blocks
            .iter()
            .find(|block| block.source.start <= self.cursor && self.cursor < block.source.end)
            .or_else(|| self.document.block_at_byte(self.cursor))
    }

    fn toggle_task_at_cursor(&mut self) -> Result<Action, AppError> {
        // Resolve everything needed from the (immutable) document and
        // buffer text before taking the mutable history borrow.
        let resolved = self.command_block_at_cursor().and_then(|block| {
            let task = block.task?;
            let marker = block.grapheme_sources.get(1).copied()?;
            let (prefix, replacement, valid_source): (&str, &str, &[&str]) = match task {
                TaskState::Checked => ("[x] ", " ", &["x", "X"]),
                TaskState::Unchecked => ("[ ] ", "x", &[" "]),
            };
            if !block.text.starts_with(prefix) {
                return None;
            }
            let source = self.buffer.text();
            let current = source.get(marker.start..marker.end)?;
            if !valid_source.contains(&current) {
                return None;
            }
            Some((marker, replacement, task))
        });
        let Some((marker, replacement, task)) = resolved else {
            self.status = "No task at cursor".to_owned();
            return Ok(Action::Redraw);
        };
        self.history
            .replace(&mut self.buffer, marker, replacement, self.cursor)?;
        self.refresh()?;
        self.status = match task {
            TaskState::Checked => "Task unchecked".to_owned(),
            TaskState::Unchecked => "Task checked".to_owned(),
        };
        Ok(Action::Redraw)
    }

    /// Destination of the link/image span under the cursor, if any:
    /// the block at the cursor, then the innermost inline span
    /// containing the cursor byte with `destination.is_some()`.
    fn link_destination_at_cursor(&self) -> Option<String> {
        let block = self.command_block_at_cursor()?;
        block
            .inlines
            .iter()
            .filter(|span| span.destination.is_some() && span.source.contains(self.cursor))
            .min_by_key(|span| span.source.end.saturating_sub(span.source.start))
            .and_then(|span| span.destination.clone())
    }

    /// Copies the destination of the link/image span under the cursor
    /// (`Alt+Enter`) via the same path as copy/cut: the internal yank
    /// buffer always receives it, and the clipboard provider when
    /// attached (provider failures are ignored, yank is the fallback).
    /// The status line then shows the destination verbatim, or
    /// "No link at cursor" when there is no link/image span under the
    /// cursor. No external opener is involved.
    fn copy_link_destination(&mut self) -> Action {
        match self.link_destination_at_cursor() {
            Some(destination) => {
                self.yank = destination.clone();
                if let Some(clipboard) = self.clipboard.as_mut() {
                    let _ = clipboard.set_text(&destination);
                }
                self.status = destination;
            }
            None => {
                self.status = "No link at cursor".to_owned();
            }
        }
        Action::Redraw
    }

    /// Deletes the current selection as one undoable edit.
    fn delete_selection(&mut self, range: SourceRange) -> Result<(), AppError> {
        self.history.delete(&mut self.buffer, range, self.cursor)?;
        self.cursor = range.start;
        self.selection_anchor = None;
        self.refresh()
    }

    fn insert_text(&mut self, text: &str) -> Result<(), AppError> {
        if text.is_empty() {
            return Ok(());
        }
        if let Some(range) = self.selection() {
            // Typing/pasting over a selection replaces it atomically.
            self.history
                .replace(&mut self.buffer, range, text, self.cursor)?;
            self.cursor = range.start + text.len();
            self.selection_anchor = None;
        } else {
            let at = self.cursor;
            self.history.insert(&mut self.buffer, at, text, at)?;
            self.cursor = at + text.len();
            self.selection_anchor = None;
        }
        self.refresh()?;
        Ok(())
    }

    fn move_visual(&mut self, delta_lines: isize) {
        let Some(pos) = position_of_source(&self.model, self.cursor) else {
            return;
        };
        // Skip lines with no source coverage (e.g. blank separator lines
        // between blocks): without this, Down/Up dead-ends on them.
        let last = self.model.line_count().saturating_sub(1) as isize;
        let mut target = pos.line as isize + delta_lines;
        while (0..=last).contains(&target) {
            if let Some(byte) = source_at(
                &self.model,
                CellPosition {
                    line: target as usize,
                    column: pos.column,
                },
            ) {
                self.cursor = byte;
                break;
            }
            target += delta_lines.signum();
        }
    }

    /// Scrolls so the cursor is visible with a context margin.
    ///
    /// The effective margin is `config.editor.scroll_off`, clamped to at
    /// most half the body height (`(rows - 1) / 2`, so the top and bottom
    /// margins can never overlap): the cursor is kept at least that many
    /// lines away from the top and bottom edges of the window whenever
    /// the body height — and, near the start/end of the document, the
    /// document itself — allows it. `scroll_off == 0` reproduces the
    /// previous minimal behaviour exactly (cursor pinned to the edge it
    /// crossed). The result is finally clamped to the last full window
    /// (`line_count - rows`), preserving the `scroll_line <= max_scroll`
    /// invariant the wheel handler and session restore already maintain,
    /// so a margin near the end of the document never overscrolls into
    /// blank rows past the last line.
    fn ensure_cursor_visible(&mut self) {
        let Some(pos) = position_of_source(&self.model, self.cursor) else {
            return;
        };
        let rows = self.body_rows();
        let margin = self
            .config
            .editor
            .scroll_off
            .min(rows.saturating_sub(1) / 2);
        if pos.line < self.scroll_line.saturating_add(margin) {
            self.scroll_line = pos.line.saturating_sub(margin);
        } else if pos.line >= self.scroll_line.saturating_add(rows).saturating_sub(margin) {
            self.scroll_line = pos
                .line
                .saturating_add(margin)
                .saturating_add(1)
                .saturating_sub(rows);
        }
        let max_scroll = self.model.line_count().saturating_sub(rows);
        self.scroll_line = self.scroll_line.min(max_scroll);
    }

    /// Re-parses and re-lays out from the current buffer (revision-tagged).
    ///
    /// The app's selection reaches layout through
    /// `LayoutOptions.selection` (layout splits the spans), the
    /// configured tab width through `LayoutOptions.tab_width`, and the
    /// optional syntax highlighter through the layout cache
    /// (`LayoutCache::layout_cached`, keyed also on `syntax_epoch`).
    fn refresh(&mut self) -> Result<(), AppError> {
        let source = self.buffer.text();
        self.cursor = snap_to_boundary(&source, self.cursor);
        self.selection_anchor = self
            .selection_anchor
            .filter(|anchor| *anchor <= source.len())
            .map(|anchor| snap_to_boundary(&source, anchor));
        self.document = self.parser.parse_cached(&source, self.buffer.revision())?;
        let mut options = LayoutOptions::new(usize::from(self.width.max(1)));
        options.tab_width = self.config.editor.tab_width;
        options.selection = self.selection();
        self.model = self.layout_cache.layout_cached(
            &self.document,
            &source,
            Some(self.cursor),
            options,
            self.syntax.as_deref(),
            self.syntax_epoch,
        );
        self.status = self.default_status();
        Ok(())
    }

    fn default_status(&self) -> String {
        let (line, col) = self.cursor_line_col();
        let name = self
            .path
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "[No Name]".to_owned());
        let modified = if self.is_modified() { " [+]" } else { "" };
        format!("{name}{modified}  Ln {line}, Col {col}")
    }

    fn cursor_line_col(&self) -> (usize, usize) {
        let text = self.buffer.text();
        let upto = &text[..self.cursor.min(text.len())];
        let line = upto.matches('\n').count() + 1;
        let line_start = upto.rfind('\n').map_or(0, |i| i + 1);
        let col = tide_text::grapheme_count(&upto[line_start..]) + 1;
        (line, col)
    }

    /// Writes the buffer to its bound path.
    fn save(&mut self) -> Result<(), AppError> {
        let Some(path) = self.path.clone() else {
            self.status = "No file name — cannot save".to_owned();
            return Ok(());
        };
        std::fs::write(&path, self.buffer.text())
            .map_err(|e| AppError::Io(format!("{}: {e}", path.display())))?;
        self.saved_revision = self.buffer.revision();
        self.status = self.default_status();
        Ok(())
    }
}

/// Clamps `offset` to `text.len()` and snaps it *down* to the nearest
/// grapheme boundary (the start of the grapheme containing it; an
/// offset at or past the end stays at `text.len()`). Used when
/// restoring persisted cursor/anchor bytes, which may point into the
/// middle of a multi-scalar grapheme cluster.
fn snap_to_grapheme_boundary(text: &str, offset: usize) -> usize {
    let offset = offset.min(text.len());
    if offset == text.len() || text.is_empty() {
        return offset;
    }
    grapheme_to_byte(text, grapheme_at_byte(text, offset))
}

/// Clamps `offset` to `text.len()` and snaps it down to a UTF-8 char
/// boundary, so a cursor/anchor carried across a buffer replacement
/// can never land inside a multi-byte character.
fn snap_to_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// Borrowed view state for the drawing adapter.
#[derive(Debug)]
pub struct AppView<'a> {
    /// Laid-out render model.
    pub model: &'a RenderModel,
    /// First visible model line.
    pub scroll_line: usize,
    /// Cursor as model `(line, column)`, if mapped.
    pub cursor: Option<(usize, usize)>,
    /// Status-line text.
    pub status: &'a str,
    /// Explorer sidebar / fuzzy palette overlay state.
    pub overlay: OverlayData,
}

#[cfg(test)]
mod tests {
    use super::*;
    use tide_buffer_crop::CropBuffer;
    use tide_markdown_pulldown::PulldownParser;
    use tide_terminal_api::{KeyCode as KC, KeyEvent as KE};

    fn make_app(source: &str) -> App<CropBuffer, PulldownParser> {
        App::new(
            CropBuffer::from_text(source),
            PulldownParser::new(),
            None,
            40,
            10,
        )
        .expect("app")
    }

    fn key(code: KC) -> TerminalEvent {
        TerminalEvent::Key(KE {
            code,
            modifiers: tide_terminal_api::Modifiers::from_bits(0),
        })
    }

    fn ctrl_key(c: char) -> TerminalEvent {
        TerminalEvent::Key(KE {
            code: KC::Char(c),
            modifiers: tide_terminal_api::Modifiers::from_bits(0)
                .union(tide_terminal_api::Modifiers::CONTROL),
        })
    }

    fn alt_enter() -> TerminalEvent {
        TerminalEvent::Key(KE {
            code: KC::Enter,
            modifiers: tide_terminal_api::Modifiers::ALT,
        })
    }

    fn shift_key(code: KC) -> TerminalEvent {
        TerminalEvent::Key(KE {
            code,
            modifiers: tide_terminal_api::Modifiers::from_bits(0)
                .union(tide_terminal_api::Modifiers::SHIFT),
        })
    }

    fn mouse(kind: tide_terminal_api::MouseEventKind, column: u16, row: u16) -> TerminalEvent {
        TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
            kind,
            column,
            row,
            modifiers: tide_terminal_api::Modifiers::from_bits(0),
        })
    }

    fn mouse_down(column: u16, row: u16) -> TerminalEvent {
        mouse(
            tide_terminal_api::MouseEventKind::Down(tide_terminal_api::MouseButton::Left),
            column,
            row,
        )
    }

    fn mouse_drag(column: u16, row: u16) -> TerminalEvent {
        mouse(
            tide_terminal_api::MouseEventKind::Drag(tide_terminal_api::MouseButton::Left),
            column,
            row,
        )
    }

    fn mouse_up(column: u16, row: u16) -> TerminalEvent {
        mouse(
            tide_terminal_api::MouseEventKind::Up(tide_terminal_api::MouseButton::Left),
            column,
            row,
        )
    }

    #[test]
    fn typing_inserts_and_backspace_deletes_grapheme() {
        let mut app = make_app("héllo");
        // cursor at 0; move right twice (h, é), insert X between é and l.
        app.handle_event(key(KC::Right)).expect("right");
        app.handle_event(key(KC::Right)).expect("right");
        app.handle_event(key(KC::Char('X'))).expect("type");
        assert_eq!(app.buffer_text(), "héXllo");
        app.handle_event(key(KC::Backspace)).expect("backspace");
        assert_eq!(app.buffer_text(), "héllo");
        assert_eq!(app.cursor_byte(), "hé".len());
    }

    #[test]
    fn undo_redo_via_keys() {
        let mut app = make_app("ab");
        app.handle_event(ctrl_key('z')).expect("undo noop");
        app.handle_event(key(KC::End)).expect("end");
        app.handle_event(key(KC::Char('c'))).expect("type");
        assert_eq!(app.buffer_text(), "abc");
        app.handle_event(ctrl_key('z')).expect("undo");
        assert_eq!(app.buffer_text(), "ab");
        app.handle_event(ctrl_key('y')).expect("redo");
        assert_eq!(app.buffer_text(), "abc");
    }

    #[test]
    fn ctrl_q_quits_and_ctrl_s_saves() {
        let dir = std::env::temp_dir().join(format!("tide-app-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("note.md");
        let mut app = App::new(
            CropBuffer::from_text("# Hi\n"),
            PulldownParser::new(),
            Some(path.clone()),
            40,
            10,
        )
        .expect("app");
        app.handle_event(key(KC::End)).expect("end");
        app.handle_event(key(KC::Right)).expect("past newline");
        app.handle_event(key(KC::Char('!'))).expect("type");
        assert!(app.is_modified());
        app.handle_event(ctrl_key('s')).expect("save");
        assert!(!app.is_modified());
        assert_eq!(std::fs::read_to_string(&path).expect("saved"), "# Hi\n!");
        assert_eq!(app.handle_event(ctrl_key('q')).expect("quit"), Action::Quit);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shift_arrows_extend_and_shrink_selection() {
        let mut app = make_app("héllo");
        assert_eq!(app.selection(), None);
        // Extend over "h" then "é" (one grapheme, two bytes).
        app.handle_event(shift_key(KC::Right)).expect("extend");
        assert_eq!(app.selected_text(), "h");
        app.handle_event(shift_key(KC::Right)).expect("extend");
        assert_eq!(
            app.selection(),
            Some(SourceRange {
                start: 0,
                end: "hé".len()
            })
        );
        assert_eq!(app.selected_text(), "hé");
        // Shrinking back onto the anchor empties the selection.
        app.handle_event(shift_key(KC::Left)).expect("shrink");
        app.handle_event(shift_key(KC::Left)).expect("shrink");
        assert_eq!(app.selection(), None);
        assert_eq!(app.cursor_byte(), 0);
    }

    #[test]
    fn typing_replaces_selection_and_undoes_atomically() {
        let mut app = make_app("hello");
        app.handle_event(key(KC::Right)).expect("right");
        app.handle_event(shift_key(KC::Right)).expect("extend");
        app.handle_event(shift_key(KC::Right)).expect("extend");
        assert_eq!(app.selected_text(), "el");
        app.handle_event(key(KC::Char('X'))).expect("type over");
        assert_eq!(app.buffer_text(), "hXlo");
        assert_eq!(app.selection(), None);
        assert_eq!(app.cursor_byte(), "hX".len());
        app.handle_event(ctrl_key('z')).expect("undo");
        assert_eq!(app.buffer_text(), "hello");
        app.handle_event(ctrl_key('y')).expect("redo");
        assert_eq!(app.buffer_text(), "hXlo");
    }

    #[test]
    fn backspace_and_delete_remove_selection() {
        let mut app = make_app("abcdef");
        app.handle_event(ctrl_key('a')).expect("select all");
        assert_eq!(app.selected_text(), "abcdef");
        app.handle_event(key(KC::Backspace)).expect("backspace");
        assert_eq!(app.buffer_text(), "");
        assert_eq!(app.selection(), None);

        let mut app = make_app("abcdef");
        app.handle_event(key(KC::Right)).expect("right");
        app.handle_event(shift_key(KC::Right)).expect("extend");
        app.handle_event(key(KC::Delete)).expect("delete");
        assert_eq!(app.buffer_text(), "acdef");
        assert_eq!(app.cursor_byte(), 1);
    }

    #[test]
    fn plain_left_right_collapse_selection_to_edge() {
        let mut app = make_app("hello");
        app.handle_event(key(KC::Right)).expect("right");
        app.handle_event(shift_key(KC::Right)).expect("extend");
        app.handle_event(shift_key(KC::Right)).expect("extend");
        // Selection is "el" (bytes 1..3); Left collapses, does not delete.
        app.handle_event(key(KC::Left)).expect("left");
        assert_eq!(app.buffer_text(), "hello");
        assert_eq!(app.selection(), None);
        assert_eq!(app.cursor_byte(), 1);
        // Re-select, then Right collapses to the end.
        app.handle_event(shift_key(KC::Right)).expect("extend");
        app.handle_event(shift_key(KC::Right)).expect("extend");
        app.handle_event(key(KC::Right)).expect("right");
        assert_eq!(app.cursor_byte(), 3);
        assert_eq!(app.selection(), None);
    }

    #[test]
    fn shift_end_and_ctrl_a_extend_selection() {
        let mut app = make_app("ab\ncdef");
        app.handle_event(shift_key(KC::End)).expect("shift+end");
        assert_eq!(app.selected_text(), "ab");
        app.handle_event(ctrl_key('a')).expect("select all");
        assert_eq!(app.selected_text(), "ab\ncdef");
        // Selection reaches the render model via layout spans, not the view.
        let selected_texts: String = app
            .view()
            .model
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .filter(|span| span.style == "selection")
            .map(|span| span.text.as_str())
            .collect();
        assert_eq!(selected_texts, "abcdef");
        app.handle_event(key(KC::Char('x'))).expect("replace all");
        assert_eq!(app.buffer_text(), "x");
    }

    #[test]
    fn paste_replaces_selection() {
        let mut app = make_app("hello");
        app.handle_event(ctrl_key('a')).expect("select all");
        app.handle_event(TerminalEvent::Paste("bye".to_owned()))
            .expect("paste");
        assert_eq!(app.buffer_text(), "bye");
        assert_eq!(app.selection(), None);
    }

    /// Clipboard double backed by shared state, plus a failing variant.
    #[derive(Clone)]
    struct SharedClipboard(std::sync::Arc<std::sync::Mutex<String>>);

    impl tide_clipboard_api::Clipboard for SharedClipboard {
        fn get_text(&mut self) -> Result<String, tide_clipboard_api::ClipboardError> {
            let text = self.0.lock().expect("lock").clone();
            if text.is_empty() {
                Err(tide_clipboard_api::ClipboardError::ContentNotAvailable)
            } else {
                Ok(text)
            }
        }

        fn set_text(&mut self, text: &str) -> Result<(), tide_clipboard_api::ClipboardError> {
            *self.0.lock().expect("lock") = text.to_owned();
            Ok(())
        }
    }

    struct FailingClipboard;

    impl tide_clipboard_api::Clipboard for FailingClipboard {
        fn get_text(&mut self) -> Result<String, tide_clipboard_api::ClipboardError> {
            Err(tide_clipboard_api::ClipboardError::Unavailable(
                "no display".to_owned(),
            ))
        }

        fn set_text(&mut self, _text: &str) -> Result<(), tide_clipboard_api::ClipboardError> {
            Err(tide_clipboard_api::ClipboardError::Unavailable(
                "no display".to_owned(),
            ))
        }
    }

    /// Selects the first `n` graphemes (Shift+Right from the start).
    fn select_range(app: &mut App<CropBuffer, PulldownParser>, n: usize) {
        for _ in 0..n {
            app.handle_event(shift_key(KC::Right)).expect("extend");
        }
    }

    #[test]
    fn copy_is_non_destructive_and_ctrl_v_pastes_yank() {
        let mut app = make_app("hello");
        select_range(&mut app, 2); // no provider: yank buffer only
        app.handle_event(ctrl_key('c')).expect("copy");
        assert_eq!(app.buffer_text(), "hello");
        assert!(!app.is_modified(), "copy must not mark the buffer edited");
        assert_eq!(app.yanked_text(), "he");
        assert_eq!(app.selected_text(), "he", "copy keeps the selection");
        app.handle_event(key(KC::End)).expect("end");
        app.handle_event(ctrl_key('v')).expect("paste");
        assert_eq!(app.buffer_text(), "hellohe");
    }

    #[test]
    fn cut_deletes_selection_undoably_and_paste_reinserts() {
        let mut app = make_app("hello");
        select_range(&mut app, 2);
        app.handle_event(ctrl_key('x')).expect("cut");
        assert_eq!(app.buffer_text(), "llo");
        assert_eq!(app.yanked_text(), "he");
        assert_eq!(app.selection(), None);
        app.handle_event(ctrl_key('z')).expect("undo cut");
        assert_eq!(app.buffer_text(), "hello");
        app.handle_event(ctrl_key('v')).expect("paste cut text");
        assert_eq!(app.buffer_text(), "hehello");
    }

    #[test]
    fn copy_writes_provider_and_paste_prefers_provider_text() {
        let shared = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let mut app = make_app("hello").with_clipboard(SharedClipboard(shared.clone()));
        select_range(&mut app, 2);
        app.handle_event(ctrl_key('c')).expect("copy");
        assert_eq!(*shared.lock().expect("lock"), "he");
        // Simulate another app copying "OUT" meanwhile: Ctrl+V pastes it,
        // replacing the still-active selection atomically.
        *shared.lock().expect("lock") = "OUT".to_owned();
        app.handle_event(ctrl_key('v')).expect("paste");
        assert_eq!(app.buffer_text(), "OUTllo");
        assert_eq!(app.yanked_text(), "he", "yank is not clobbered by paste");
        app.handle_event(ctrl_key('z')).expect("undo paste");
        assert_eq!(app.buffer_text(), "hello");
    }

    #[test]
    fn failing_provider_falls_back_to_yank() {
        let mut app = make_app("ab").with_clipboard(FailingClipboard);
        app.handle_event(ctrl_key('a')).expect("select all");
        app.handle_event(ctrl_key('c')).expect("copy");
        assert_eq!(app.yanked_text(), "ab");
        app.handle_event(key(KC::End)).expect("end");
        app.handle_event(ctrl_key('v')).expect("paste via yank");
        assert_eq!(app.buffer_text(), "abab");
    }

    #[test]
    fn copy_cut_and_paste_without_selection_or_text_are_noops() {
        let mut app = make_app("x");
        app.handle_event(ctrl_key('c')).expect("copy noop");
        assert!(
            app.status().contains("Nothing selected"),
            "{}",
            app.status()
        );
        app.handle_event(ctrl_key('x')).expect("cut noop");
        assert_eq!(app.buffer_text(), "x");
        assert!(!app.is_modified());
        app.handle_event(ctrl_key('v')).expect("paste noop");
        assert_eq!(app.buffer_text(), "x");
        assert!(!app.is_modified());
    }

    #[test]
    fn save_without_path_is_graceful() {
        let mut app = make_app("x");
        app.handle_event(ctrl_key('s')).expect("save noop");
        assert!(
            app.status().contains("cannot save"),
            "status: {}",
            app.status()
        );
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "tide-app-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn selection_is_styled_in_view_model_spans() {
        let mut app = make_app("hello");
        app.handle_event(key(KC::Right)).expect("right");
        app.handle_event(shift_key(KC::Right)).expect("extend");
        app.handle_event(shift_key(KC::Right)).expect("extend");
        assert_eq!(app.selected_text(), "el");
        let view = app.view();
        let line_texts: Vec<&str> = view.model.lines[0]
            .spans
            .iter()
            .map(|span| span.text.as_str())
            .collect();
        let styles: Vec<&str> = view.model.lines[0]
            .spans
            .iter()
            .map(|span| span.style.as_str())
            .collect();
        assert_eq!(line_texts, ["h", "el", "lo"], "model: {:?}", view.model);
        assert_eq!(styles[1], "selection");
    }

    #[test]
    fn config_tab_width_reaches_layout() {
        let mut config = tide_config_model::Config::default();
        config.editor.tab_width = 8;
        let mut app = make_app("a\tb").with_config(config);
        // Cursor starts inside the paragraph, so its source (with the
        // tab expanded to the configured width) is revealed.
        let text = app.view().model.lines[0].text();
        assert_eq!(text, "a        b", "8-cell tab expansion: {text:?}");
        assert_eq!(app.config().editor.tab_width, 8);
        // Sanity: the default (4) expands narrower.
        let default_app = make_app("a\tb");
        assert_eq!(default_app.view().model.lines[0].text(), "a    b");
        let _ = &mut app;
    }

    /// Thirty short lines (7 source bytes each), so model line `n`
    /// starts at byte `7 * n` and the cursor (column 0) sits there.
    /// `make_app` is 10 rows high, i.e. a 9-row body.
    fn numbered_lines(count: usize) -> String {
        (0..count).map(|i| format!("line{i:02}\n")).collect()
    }

    fn app_with_scroll_off(source: &str, scroll_off: usize) -> App<CropBuffer, PulldownParser> {
        let mut config = tide_config_model::Config::default();
        config.editor.scroll_off = scroll_off;
        make_app(source).with_config(config)
    }

    fn move_cursor(app: &mut App<CropBuffer, PulldownParser>, code: KC, count: usize) {
        for _ in 0..count {
            app.handle_event(key(code.clone())).expect("cursor move");
        }
    }

    #[test]
    fn scroll_off_keeps_context_lines_around_cursor() {
        let mut app = app_with_scroll_off(&numbered_lines(30), 3);
        // Down to line 10: the window only starts scrolling once the
        // cursor would come within 3 lines of the bottom edge, leaving
        // lines 11-13 visible below it (window 5..=13, cursor row 5).
        move_cursor(&mut app, KC::Down, 10);
        assert_eq!(app.cursor_byte(), 70, "cursor on line 10");
        assert_eq!(app.view().scroll_line, 5);
        // Back up to line 4: symmetrically, 3 lines stay visible above
        // the cursor (window 1..=9, cursor row 3).
        move_cursor(&mut app, KC::Up, 6);
        assert_eq!(app.cursor_byte(), 28, "cursor on line 4");
        assert_eq!(app.view().scroll_line, 1);
    }

    #[test]
    fn scroll_off_zero_preserves_minimal_scrolling() {
        let mut app = app_with_scroll_off(&numbered_lines(30), 0);
        // With no margin the cursor pins to the bottom edge it crosses:
        // line 9 is the first line past the 9-row window.
        move_cursor(&mut app, KC::Down, 9);
        assert_eq!(app.cursor_byte(), 63, "cursor on line 9");
        assert_eq!(app.view().scroll_line, 1);
        move_cursor(&mut app, KC::Down, 3);
        assert_eq!(app.view().scroll_line, 4, "cursor on line 12");
        // And to the top edge on the way back up.
        move_cursor(&mut app, KC::Up, 9);
        assert_eq!(app.cursor_byte(), 21, "cursor on line 3");
        assert_eq!(app.view().scroll_line, 3);
    }

    #[test]
    fn scroll_off_huge_value_clamps_to_half_body_height() {
        // Body height 9 -> margin clamps to (9 - 1) / 2 = 4, however
        // large the configured value is.
        let mut app = app_with_scroll_off(&numbered_lines(30), usize::MAX);
        move_cursor(&mut app, KC::Down, 10);
        assert_eq!(app.cursor_byte(), 70, "cursor on line 10");
        assert_eq!(app.view().scroll_line, 6, "window 6..=14, cursor row 4");
        // At the end of the document the window clamps to the last full
        // page instead of overscrolling past the final line.
        move_cursor(&mut app, KC::Down, 25);
        let view = app.view();
        let max_scroll = view.model.line_count().saturating_sub(9);
        assert_eq!(view.scroll_line, max_scroll);
        let (line, _) = view.cursor.expect("cursor mapped");
        assert!(
            (view.scroll_line..view.scroll_line + 9).contains(&line),
            "cursor line {line} inside window starting {}",
            view.scroll_line
        );
    }

    #[test]
    fn scroll_off_change_via_with_config_applies_on_next_cursor_move() {
        let mut app = app_with_scroll_off(&numbered_lines(30), 0);
        move_cursor(&mut app, KC::Down, 12);
        assert_eq!(app.view().scroll_line, 4, "minimal scrolling at line 12");

        let mut config = tide_config_model::Config::default();
        config.editor.scroll_off = 3;
        let mut app = app.with_config(config);
        assert_eq!(app.config().editor.scroll_off, 3);
        // `with_config` refreshes but does not itself scroll; the next
        // cursor move runs `ensure_cursor_visible` with the new margin,
        // scrolling so 3 lines remain below the cursor (window 8..=16).
        move_cursor(&mut app, KC::Down, 1);
        assert_eq!(app.cursor_byte(), 91, "cursor on line 13");
        assert_eq!(app.view().scroll_line, 8);
    }

    #[test]
    fn palette_open_filter_and_enter_opens_file() {
        let dir = unique_temp_dir("palette");
        let alpha = dir.join("alpha.md");
        let alpine = dir.join("alpine.md");
        let beta = dir.join("beta.md");
        std::fs::write(&alpha, "alpha body").expect("write alpha");
        std::fs::write(&alpine, "alpine body").expect("write alpine");
        std::fs::write(&beta, "beta body").expect("write beta");
        let files = vec![alpha.clone(), alpine.clone(), beta];

        let mut app = make_app("").with_files(files);
        app.handle_event(ctrl_key('p')).expect("open palette");
        assert!(app.is_palette_open());
        {
            let view = app.view();
            let palette = view.overlay.palette.as_ref().expect("palette");
            assert_eq!(palette.query, "");
            assert_eq!(palette.items.len(), 3, "empty query = all files");
            assert_eq!(palette.selected, 0);
        }
        // Typing filters (substring fallback) and must not touch buffer.
        for c in "alp".chars() {
            app.handle_event(key(KC::Char(c))).expect("type query");
        }
        assert_eq!(app.buffer_text(), "");
        {
            let view = app.view();
            let palette = view.overlay.palette.as_ref().expect("palette");
            assert_eq!(palette.query, "alp");
            assert_eq!(
                palette.items,
                vec![alpha.display().to_string(), alpine.display().to_string()]
            );
        }
        // Backspace widens the filter again.
        app.handle_event(key(KC::Backspace)).expect("backspace");
        {
            let view = app.view();
            assert_eq!(view.overlay.palette.as_ref().expect("palette").query, "al");
        }
        // Down selects alpine; Enter opens it and closes the palette.
        app.handle_event(key(KC::Down)).expect("down");
        app.handle_event(key(KC::Enter)).expect("enter opens");
        assert!(!app.is_palette_open());
        assert_eq!(app.buffer_text(), "alpine body");
        assert_eq!(app.path(), Some(&alpine));
        assert!(!app.is_modified());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn palette_esc_closes_without_opening_and_up_down_clamp() {
        let dir = unique_temp_dir("palette-esc");
        let a = dir.join("a.md");
        let b = dir.join("b.md");
        std::fs::write(&a, "a").expect("write a");
        std::fs::write(&b, "b").expect("write b");
        let mut app = make_app("orig").with_files(vec![a, b]);
        app.handle_event(ctrl_key('p')).expect("open");
        app.handle_event(key(KC::Up)).expect("up clamps at 0");
        assert_eq!(app.view().overlay.palette.as_ref().expect("p").selected, 0);
        app.handle_event(key(KC::Down)).expect("down");
        app.handle_event(key(KC::Down)).expect("down clamps at end");
        assert_eq!(app.view().overlay.palette.as_ref().expect("p").selected, 1);
        app.handle_event(key(KC::Esc)).expect("esc closes");
        assert!(!app.is_palette_open());
        assert_eq!(app.buffer_text(), "orig");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn palette_page_up_down_move_by_visible_page_and_clamp() {
        // `make_app` is 40x10: body height 9, so the palette shows
        // 9 - 3 = 6 rows and one page step is 6 items.
        let files: Vec<PathBuf> = (0..20)
            .map(|i| PathBuf::from(format!("/x/f{i:02}.md")))
            .collect();
        let mut app = make_app("orig").with_files(files);
        app.handle_event(ctrl_key('p')).expect("open");
        let selected = |app: &App<CropBuffer, PulldownParser>| {
            app.view().overlay.palette.as_ref().expect("p").selected
        };
        assert_eq!(selected(&app), 0);
        app.handle_event(key(KC::PageDown)).expect("page down");
        assert_eq!(selected(&app), 6);
        app.handle_event(key(KC::PageDown)).expect("page down");
        assert_eq!(selected(&app), 12);
        // PageDown clamps at the last item instead of wrapping.
        app.handle_event(key(KC::PageDown)).expect("page down");
        app.handle_event(key(KC::PageDown))
            .expect("page down clamps");
        assert_eq!(selected(&app), 19);
        // The selection stays inside the drawn window at the end.
        let palette = app.view().overlay.palette.clone().expect("p");
        assert!(
            palette.selected >= palette.scroll_offset
                && palette.selected < palette.scroll_offset + 6,
            "selected {} outside window at {}",
            palette.selected,
            palette.scroll_offset
        );
        app.handle_event(key(KC::PageUp)).expect("page up");
        assert_eq!(selected(&app), 13);
        // PageUp clamps at the first item instead of wrapping.
        for _ in 0..3 {
            app.handle_event(key(KC::PageUp)).expect("page up clamps");
        }
        assert_eq!(selected(&app), 0);
        assert_eq!(app.buffer_text(), "orig", "paging must not edit");
        app.handle_event(key(KC::Esc)).expect("esc closes");
        assert!(!app.is_palette_open());
    }

    #[test]
    fn palette_paging_with_no_matches_is_a_noop() {
        let mut app = make_app("orig");
        app.handle_event(ctrl_key('p')).expect("open");
        assert!(
            app.view()
                .overlay
                .palette
                .as_ref()
                .expect("p")
                .items
                .is_empty()
        );
        app.handle_event(key(KC::PageDown))
            .expect("page down on empty");
        app.handle_event(key(KC::PageUp)).expect("page up on empty");
        let palette = app.view().overlay.palette.clone().expect("p");
        assert_eq!(palette.selected, 0);
        assert_eq!(palette.scroll_offset, 0);
        assert_eq!(app.buffer_text(), "orig", "paging must not edit");
        app.handle_event(key(KC::Esc)).expect("esc closes");
        assert!(!app.is_palette_open());
    }

    #[test]
    fn palette_click_on_item_opens_it() {
        // `make_app` is 40x10 (body height 9). With 3 matches the
        // centred palette box is 24x6 at (8, 1): border row 1, prompt
        // row 2, items on rows 3..=5 (see `palette_box_geometry`).
        let dir = unique_temp_dir("palette-click");
        let alpha = dir.join("alpha.md");
        let alpine = dir.join("alpine.md");
        let beta = dir.join("beta.md");
        std::fs::write(&alpha, "alpha body").expect("write alpha");
        std::fs::write(&alpine, "alpine body").expect("write alpine");
        std::fs::write(&beta, "beta body").expect("write beta");
        let mut app = make_app("orig").with_files(vec![alpha, alpine.clone(), beta]);
        app.handle_event(ctrl_key('p')).expect("open palette");
        // Second drawn item (row 4) is not the keyboard selection (0).
        app.handle_event(mouse_down(10, 4)).expect("click alpine");
        assert!(!app.is_palette_open());
        assert_eq!(app.buffer_text(), "alpine body");
        assert_eq!(app.path(), Some(&alpine));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn palette_clicks_off_items_are_noops() {
        let dir = unique_temp_dir("palette-click-noop");
        let alpha = dir.join("alpha.md");
        std::fs::write(&alpha, "alpha body").expect("write alpha");
        let mut app = make_app("orig").with_files(vec![alpha.clone()]);
        app.handle_event(ctrl_key('p')).expect("open palette");
        // 1 match: box is 24x4 at (8, 2) — border row 2, prompt
        // row 3, the single item on row 4, bottom border row 5.
        for (column, row) in [(0, 0), (10, 3), (2, 4), (10, 5), (39, 9)] {
            assert_eq!(
                app.handle_event(mouse_down(column, row)).expect("click"),
                Action::None,
                "click at ({column}, {row}) must not act"
            );
            assert!(app.is_palette_open(), "palette stays open");
            assert_eq!(app.buffer_text(), "orig", "no-op click must not edit");
            assert_eq!(app.view().overlay.palette.as_ref().expect("p").selected, 0);
        }
        // The one drawn item still opens.
        app.handle_event(mouse_down(10, 4)).expect("click alpha");
        assert!(!app.is_palette_open());
        assert_eq!(app.buffer_text(), "alpha body");
        assert_eq!(app.path(), Some(&alpha));
        let _ = std::fs::remove_dir_all(&dir);

        // An empty palette ignores clicks at the would-be item row.
        let mut app = make_app("orig");
        app.handle_event(ctrl_key('p')).expect("open empty palette");
        assert_eq!(
            app.handle_event(mouse_down(20, 4)).expect("click empty"),
            Action::None
        );
        assert!(app.is_palette_open());
        assert_eq!(app.buffer_text(), "orig");
    }

    #[test]
    fn palette_click_uses_scrolled_window() {
        // 20 matches in a 40x10 terminal: the box fills the body
        // (height 9 at y = 0), showing 6 items from row 2. One
        // PageDown moves the selection to 6 and scrolls the window
        // to start at 1, so the first drawn row is item 1, not 0.
        let dir = unique_temp_dir("palette-click-window");
        let mut files = Vec::new();
        for i in 0..20 {
            let path = dir.join(format!("f{i:02}.md"));
            std::fs::write(&path, format!("body {i:02}")).expect("write");
            files.push(path);
        }
        let mut app = make_app("orig").with_files(files);
        app.handle_event(ctrl_key('p')).expect("open palette");
        app.handle_event(key(KC::PageDown)).expect("page down");
        {
            let palette = app.view().overlay.palette.clone().expect("p");
            assert_eq!(palette.selected, 6);
            assert_eq!(palette.scroll_offset, 1);
        }
        app.handle_event(mouse_down(10, 2))
            .expect("click first visible");
        assert!(!app.is_palette_open());
        assert_eq!(
            app.buffer_text(),
            "body 01",
            "first visible row is filtered[1] in the scrolled window"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn palette_uses_attached_matcher() {
        struct ReverseMatcher;
        impl tide_search_api::FuzzyMatcher for ReverseMatcher {
            fn search(&self, query: &str, items: &[&str]) -> Vec<tide_search_api::FuzzyMatch> {
                // Match everything containing the query, reversed order.
                items
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(|(_, item)| item.contains(query))
                    .map(|(index, _)| tide_search_api::FuzzyMatch {
                        index,
                        score: 0,
                        matched_indices: Vec::new(),
                    })
                    .collect()
            }
        }
        let files = vec![
            PathBuf::from("/x/one.md"),
            PathBuf::from("/x/two.md"),
            PathBuf::from("/x/three.md"),
        ];
        let mut app = make_app("")
            .with_files(files)
            .with_fuzzy_matcher(std::sync::Arc::new(ReverseMatcher));
        app.handle_event(ctrl_key('p')).expect("open");
        for c in ".md".chars() {
            app.handle_event(key(KC::Char(c))).expect("type");
        }
        let palette = app.view().overlay.palette.clone().expect("palette");
        assert_eq!(
            palette.items,
            vec!["/x/three.md", "/x/two.md", "/x/one.md"],
            "matcher order must be honoured"
        );
    }

    #[test]
    fn explorer_toggle_navigate_and_enter_opens_file() {
        let dir = unique_temp_dir("explorer");
        let a = dir.join("a.md");
        let b = dir.join("b.md");
        std::fs::write(&a, "aaa").expect("write a");
        std::fs::write(&b, "bbb").expect("write b");
        let tree = tide_explorer::ExplorerTree::build(
            dir.clone(),
            [(a.clone(), false), (b.clone(), false)],
        );
        let mut app = make_app("start").with_explorer(tree).with_files(vec![a, b]);

        app.handle_event(ctrl_key('e')).expect("open explorer");
        assert!(app.is_explorer_open());
        {
            let view = app.view();
            assert_eq!(view.overlay.sidebar, vec!["a.md", "b.md"]);
            assert_eq!(view.overlay.sidebar_selected, 0);
        }
        app.handle_event(key(KC::Down)).expect("down");
        assert_eq!(app.view().overlay.sidebar_selected, 1);
        app.handle_event(key(KC::Enter)).expect("enter opens b");
        assert!(!app.is_explorer_open());
        assert_eq!(app.buffer_text(), "bbb");
        assert_eq!(app.path(), Some(&dir.join("b.md")));
        assert!(app.view().overlay.sidebar.is_empty());
        // Ctrl+E reopens, Esc closes (without quitting).
        app.handle_event(ctrl_key('e')).expect("reopen");
        assert!(app.is_explorer_open());
        assert_eq!(
            app.handle_event(key(KC::Esc)).expect("esc closes"),
            Action::Redraw
        );
        assert!(!app.is_explorer_open());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explorer_can_start_open_with_explorer_open() {
        let root = PathBuf::from("/root");
        let tree = tide_explorer::ExplorerTree::build(
            root.clone(),
            [(root.join("a.txt"), false), (root.join("b.txt"), false)],
        );
        let mut app = make_app("start")
            .with_explorer(tree)
            .with_explorer_open(true);
        assert!(app.is_explorer_open());
        assert_eq!(app.view().overlay.sidebar, vec!["a.txt", "b.txt"]);
        // Ctrl+E toggles it closed from the startup-open state.
        app.handle_event(ctrl_key('e')).expect("close explorer");
        assert!(!app.is_explorer_open());
        assert!(app.view().overlay.sidebar.is_empty());
    }

    #[test]
    fn explorer_sidebar_indents_and_marks_directories() {
        let root = PathBuf::from("/root");
        let tree = tide_explorer::ExplorerTree::build(
            root.clone(),
            [
                (root.join("src/main.rs"), false),
                (root.join("a.txt"), false),
            ],
        );
        let mut app = make_app("").with_explorer(tree);
        app.handle_event(ctrl_key('e')).expect("open");
        assert_eq!(
            app.view().overlay.sidebar,
            vec!["src/", "  main.rs", "a.txt"]
        );
    }

    #[test]
    fn external_change_reloads_unmodified_buffer() {
        let dir = unique_temp_dir("external");
        let path = dir.join("note.md");
        std::fs::write(&path, "one\n").expect("seed");
        let mut app = App::new(
            CropBuffer::from_text("one\n"),
            PulldownParser::new(),
            Some(path.clone()),
            40,
            10,
        )
        .expect("app");
        for _ in 0..3 {
            app.handle_event(key(KC::Right)).expect("right");
        }
        assert_eq!(app.cursor_byte(), 3);
        std::fs::write(&path, "x\n").expect("external edit");
        app.handle_external_change().expect("reload");
        assert_eq!(app.buffer_text(), "x\n");
        assert_eq!(app.cursor_byte(), 2, "cursor clamped to new length");
        assert!(!app.is_modified());
        assert_eq!(app.status(), "Reloaded (changed on disk)");
        // History was cleared: undo is a no-op and keeps new content.
        app.handle_event(ctrl_key('z')).expect("undo noop");
        assert_eq!(app.buffer_text(), "x\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn external_change_never_clobbers_modified_buffer() {
        let dir = unique_temp_dir("external-modified");
        let path = dir.join("note.md");
        std::fs::write(&path, "one\n").expect("seed");
        let mut app = App::new(
            CropBuffer::from_text("one\n"),
            PulldownParser::new(),
            Some(path.clone()),
            40,
            10,
        )
        .expect("app");
        app.handle_event(key(KC::Char('!'))).expect("type");
        assert!(app.is_modified());
        std::fs::write(&path, "external\n").expect("external edit");
        app.handle_external_change().expect("warn only");
        assert_eq!(app.buffer_text(), "!one\n", "buffer must not be clobbered");
        assert!(app.is_modified());
        assert!(
            app.status().contains("changed on disk") && !app.status().contains("Reloaded"),
            "status: {}",
            app.status()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn external_change_with_same_content_preserves_history() {
        // E.g. the watcher firing for our own save: identical on-disk
        // contents must not clear the undo history.
        let dir = unique_temp_dir("external-same");
        let path = dir.join("note.md");
        std::fs::write(&path, "one\n").expect("seed");
        let mut app = App::new(
            CropBuffer::from_text("one\n"),
            PulldownParser::new(),
            Some(path.clone()),
            40,
            10,
        )
        .expect("app");
        app.handle_event(key(KC::Char('!'))).expect("type");
        app.handle_event(ctrl_key('s')).expect("save");
        app.handle_external_change().expect("same content noop");
        assert_eq!(app.buffer_text(), "!one\n");
        app.handle_event(ctrl_key('z')).expect("undo still works");
        assert_eq!(app.buffer_text(), "one\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn external_change_without_path_is_noop() {
        let mut app = make_app("x");
        app.handle_external_change().expect("noop");
        assert_eq!(app.buffer_text(), "x");
    }

    #[test]
    fn mouse_click_places_cursor_and_clamps_overshoot() {
        let mut app = make_app("hello\nworld");
        app.handle_event(mouse_down(2, 0)).expect("click");
        assert_eq!(app.cursor_byte(), 2);
        app.handle_event(mouse_up(2, 0)).expect("release");
        assert_eq!(app.selection(), None, "plain click selects nothing");
        // Past the last line/column: clamps to the last grapheme end.
        app.handle_event(mouse_down(99, 99))
            .expect("click past end");
        assert_eq!(app.cursor_byte(), "hello\nworld".len());
        app.handle_event(mouse_up(99, 99)).expect("release");
        // Click on the status row (row == body rows) is ignored.
        let before = app.cursor_byte();
        app.handle_event(mouse_down(0, 9)).expect("status click");
        assert_eq!(app.cursor_byte(), before);
    }

    #[test]
    fn mouse_drag_extends_selection_from_press_anchor() {
        let mut app = make_app("hello");
        app.handle_event(mouse_down(1, 0)).expect("press");
        app.handle_event(mouse_drag(4, 0)).expect("drag");
        assert_eq!(app.cursor_byte(), 4);
        assert_eq!(app.selected_text(), "ell");
        app.handle_event(mouse_up(4, 0)).expect("release");
        assert_eq!(app.selected_text(), "ell", "release keeps selection");
        // Drag events after release are ignored.
        app.handle_event(mouse_drag(0, 0)).expect("stray drag");
        assert_eq!(app.cursor_byte(), 4);
        assert_eq!(app.selected_text(), "ell");
    }

    #[test]
    fn shift_click_extends_existing_selection() {
        let mut app = make_app("hello");
        app.handle_event(shift_key(KC::Right)).expect("extend h");
        assert_eq!(app.selected_text(), "h");
        let shift_click = TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
            kind: tide_terminal_api::MouseEventKind::Down(tide_terminal_api::MouseButton::Left),
            column: 4,
            row: 0,
            modifiers: tide_terminal_api::Modifiers::SHIFT,
        });
        app.handle_event(shift_click).expect("shift-click");
        assert_eq!(app.selected_text(), "hell");
    }

    #[test]
    fn mouse_wheel_scrolls_document_without_moving_cursor() {
        let source: String = (0..20).map(|i| format!("line{i:02}\n")).collect();
        let mut app = make_app(&source);
        app.handle_event(key(KC::Char('x'))).expect("type");
        let cursor = app.cursor_byte();
        app.handle_event(mouse(tide_terminal_api::MouseEventKind::ScrollDown, 0, 0))
            .expect("wheel down");
        assert_eq!(app.view().scroll_line, 3);
        assert_eq!(app.cursor_byte(), cursor);
        app.handle_event(mouse(tide_terminal_api::MouseEventKind::ScrollDown, 0, 0))
            .expect("wheel down");
        app.handle_event(mouse(tide_terminal_api::MouseEventKind::ScrollUp, 0, 0))
            .expect("wheel up");
        assert_eq!(app.view().scroll_line, 3);
        // Wheel over the sidebar moves the explorer selection instead.
        let root = PathBuf::from("/root");
        let tree = tide_explorer::ExplorerTree::build(
            root.clone(),
            [(root.join("a.txt"), false), (root.join("b.txt"), false)],
        );
        let mut app = make_app("text").with_explorer(tree);
        app.handle_event(ctrl_key('e')).expect("open explorer");
        // Clicking a body cell past the sidebar places the cursor at
        // the body-relative column; the sidebar starts at column 0.
        let sidebar_w = u16::try_from(app.sidebar_width()).expect("width");
        app.handle_event(mouse_down(sidebar_w, 0))
            .expect("body click");
        assert_eq!(app.cursor_byte(), 0);
        app.handle_event(mouse(tide_terminal_api::MouseEventKind::ScrollDown, 0, 0))
            .expect("wheel over sidebar");
        assert_eq!(app.view().overlay.sidebar_selected, 1);
        app.handle_event(mouse_down(0, 0)).expect("sidebar click");
        assert_eq!(app.view().overlay.sidebar_selected, 0);
    }

    #[test]
    fn palette_scroll_offset_follows_selection() {
        let files: Vec<PathBuf> = (0..20)
            .map(|i| PathBuf::from(format!("/x/file{i:02}.md")))
            .collect();
        let mut app = make_app("").with_files(files);
        app.handle_event(ctrl_key('p')).expect("open palette");
        // Height 10 -> body 9 rows -> palette shows 9 - 3 = 6 items.
        let visible = app.palette_visible_rows();
        assert_eq!(visible, 6);
        for _ in 0..10 {
            app.handle_event(key(KC::Down)).expect("down");
        }
        {
            let palette = app.view().overlay.palette.clone().expect("palette");
            assert_eq!(palette.selected, 10);
            assert_eq!(palette.scroll_offset, 10 + 1 - visible);
            assert!(
                palette.selected >= palette.scroll_offset
                    && palette.selected < palette.scroll_offset + visible,
                "selected must be inside the window: {palette:?}"
            );
        }
        // Typing reset the selection back to the top window.
        for _ in 0..10 {
            app.handle_event(key(KC::Up)).expect("up");
        }
        let palette = app.view().overlay.palette.clone().expect("palette");
        assert_eq!(palette.scroll_offset, 0);
        // Query changes reset both selection and offset.
        app.handle_event(key(KC::Char('f'))).expect("type query");
        let palette = app.view().overlay.palette.clone().expect("palette");
        assert_eq!(palette.selected, 0);
        assert_eq!(palette.scroll_offset, 0);
    }

    #[test]
    fn explorer_left_collapses_right_expands_and_enter_toggles() {
        let root = PathBuf::from("/root");
        let tree = tide_explorer::ExplorerTree::build(
            root.clone(),
            [
                (root.join("src/main.rs"), false),
                (root.join("src/lib.rs"), false),
                (root.join("a.txt"), false),
            ],
        );
        let mut app = make_app("hello").with_explorer(tree);
        app.handle_event(ctrl_key('e')).expect("open");
        // Default expand-all: everything visible, `src` first.
        assert_eq!(
            app.view().overlay.sidebar,
            vec!["src/", "  lib.rs", "  main.rs", "a.txt"]
        );
        assert!(app.explorer_expansion().is_expanded(&root.join("src")));
        // Left collapses the selected directory.
        app.handle_event(key(KC::Left)).expect("collapse");
        assert_eq!(app.view().overlay.sidebar, vec!["src/", "a.txt"]);
        assert!(!app.explorer_expansion().is_expanded(&root.join("src")));
        // Right expands it again.
        app.handle_event(key(KC::Right)).expect("expand");
        assert_eq!(app.view().overlay.sidebar.len(), 4);
        // Enter toggles a directory without closing the sidebar.
        app.handle_event(key(KC::Enter)).expect("toggle");
        assert!(app.is_explorer_open());
        assert_eq!(app.view().overlay.sidebar, vec!["src/", "a.txt"]);
        app.handle_event(key(KC::Enter)).expect("toggle back");
        assert_eq!(app.view().overlay.sidebar.len(), 4);
        // Down onto a file: Left/Right fall through to editing.
        app.handle_event(key(KC::Down)).expect("down to lib.rs");
        app.handle_event(key(KC::Down)).expect("down to main.rs");
        app.handle_event(key(KC::Down)).expect("down to a.txt");
        assert_eq!(app.view().overlay.sidebar_selected, 3);
        let cursor = app.cursor_byte();
        app.handle_event(key(KC::Right))
            .expect("right falls through");
        assert_eq!(app.cursor_byte(), cursor + 1);
    }

    #[test]
    fn explorer_page_up_down_move_by_visible_page_and_clamp() {
        // `make_app` is 40x10: body height 9, so one page step in the
        // sidebar is 9 entries (the same `body_rows()` page the
        // palette and document paging use).
        let root = PathBuf::from("/root");
        let entries: Vec<(PathBuf, bool)> = (0..20)
            .map(|i| (root.join(format!("f{i:02}.md")), false))
            .collect();
        let tree = tide_explorer::ExplorerTree::build(root.clone(), entries);
        let mut app = make_app("hello").with_explorer(tree);
        app.handle_event(ctrl_key('e')).expect("open explorer");
        assert_eq!(app.view().overlay.sidebar.len(), 20);
        assert_eq!(app.view().overlay.sidebar_selected, 0);
        app.handle_event(key(KC::PageDown)).expect("page down");
        assert_eq!(app.view().overlay.sidebar_selected, 9);
        app.handle_event(key(KC::PageDown)).expect("page down");
        assert_eq!(app.view().overlay.sidebar_selected, 18);
        // PageDown clamps at the last entry instead of wrapping.
        app.handle_event(key(KC::PageDown))
            .expect("page down clamps");
        app.handle_event(key(KC::PageDown))
            .expect("page down stays clamped");
        assert_eq!(app.view().overlay.sidebar_selected, 19);
        app.handle_event(key(KC::PageUp)).expect("page up");
        assert_eq!(app.view().overlay.sidebar_selected, 10);
        // PageUp clamps at the first entry instead of wrapping.
        for _ in 0..3 {
            app.handle_event(key(KC::PageUp)).expect("page up clamps");
        }
        assert_eq!(app.view().overlay.sidebar_selected, 0);
        // Paging the sidebar must not move the document cursor,
        // open anything, or close the sidebar.
        assert_eq!(app.buffer_text(), "hello", "paging must not edit");
        assert_eq!(app.cursor_byte(), 0, "paging must not move cursor");
        assert!(app.is_explorer_open());
    }

    #[test]
    fn explorer_paging_with_no_entries_is_a_noop() {
        let root = PathBuf::from("/root");
        let tree = tide_explorer::ExplorerTree::build(root, []);
        let mut app = make_app("hello").with_explorer(tree);
        app.handle_event(ctrl_key('e')).expect("open explorer");
        assert!(app.view().overlay.sidebar.is_empty());
        app.handle_event(key(KC::PageDown))
            .expect("page down on empty");
        app.handle_event(key(KC::PageUp)).expect("page up on empty");
        assert_eq!(app.view().overlay.sidebar_selected, 0);
        assert_eq!(app.buffer_text(), "hello", "paging must not edit");
        assert_eq!(app.cursor_byte(), 0, "paging must not move cursor");
        assert!(app.is_explorer_open());
    }

    #[test]
    fn explorer_click_selects_then_second_click_on_file_opens_it() {
        let dir = unique_temp_dir("explorer-click");
        let other = dir.join("other.md");
        std::fs::write(&other, "other body").expect("write other");
        let tree = tide_explorer::ExplorerTree::build(
            dir.clone(),
            [(other.clone(), false), (dir.join("a.txt"), false)],
        );
        let mut app = make_app("orig").with_explorer(tree);
        app.handle_event(ctrl_key('e')).expect("open explorer");
        // a.txt sorts before other.md; selection starts on a.txt.
        // First click on other.md (row 1) only selects it.
        app.handle_event(mouse_down(0, 1)).expect("first click");
        assert_eq!(app.view().overlay.sidebar_selected, 1);
        assert_eq!(app.buffer_text(), "orig", "selecting must not open");
        assert!(app.is_explorer_open());
        // Second click on the already-selected row opens it, closing
        // the sidebar (like Enter on a file).
        app.handle_event(mouse_down(0, 1)).expect("second click");
        assert_eq!(app.buffer_text(), "other body");
        assert_eq!(app.path(), Some(&other));
        assert!(!app.is_explorer_open());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explorer_second_click_on_directory_toggles_it() {
        let root = PathBuf::from("/root");
        let tree = tide_explorer::ExplorerTree::build(
            root.clone(),
            [
                (root.join("src/main.rs"), false),
                (root.join("a.txt"), false),
            ],
        );
        let mut app = make_app("hello").with_explorer(tree);
        app.handle_event(ctrl_key('e')).expect("open explorer");
        assert_eq!(
            app.view().overlay.sidebar,
            vec!["src/", "  main.rs", "a.txt"]
        );
        // Row 0 (`src/`) is initially selected, so clicking it
        // activates it: collapses without closing the sidebar.
        app.handle_event(mouse_down(0, 0))
            .expect("click selected dir");
        assert!(app.is_explorer_open());
        assert_eq!(app.view().overlay.sidebar, vec!["src/", "a.txt"]);
        assert!(!app.explorer_expansion().is_expanded(&root.join("src")));
        // Clicking it again (still selected) expands it back.
        app.handle_event(mouse_down(0, 0)).expect("click again");
        assert_eq!(app.view().overlay.sidebar.len(), 3);
        assert!(app.explorer_expansion().is_expanded(&root.join("src")));
        assert_eq!(app.buffer_text(), "hello", "toggling must not edit");
    }

    #[test]
    fn layout_cache_hits_on_unchanged_refresh_and_misses_after_edit() {
        let mut app = make_app("hello world");
        let after_new = app.layout_cache_stats();
        assert_eq!(
            after_new.misses, 1,
            "initial layout in new(): {after_new:?}"
        );
        assert_eq!(after_new.hits, 0);

        // Second refresh with unchanged inputs: same source, document,
        // cursor, options and syntax epoch -> cache hit, no new miss.
        app.refresh().expect("unchanged refresh");
        let after_hit = app.layout_cache_stats();
        assert_eq!(after_hit.hits, after_new.hits + 1, "{after_hit:?}");
        assert_eq!(after_hit.misses, after_new.misses, "{after_hit:?}");

        // An edit changes source/revision, so the next layout misses.
        app.handle_event(key(KC::Char('!'))).expect("type");
        let after_edit = app.layout_cache_stats();
        assert_eq!(after_edit.misses, after_hit.misses + 1, "{after_edit:?}");
        assert_eq!(after_edit.hits, after_hit.hits, "{after_edit:?}");
    }

    #[test]
    fn parse_cache_hits_on_unchanged_refresh_and_misses_after_edit() {
        let mut app = make_app("hello world");
        let after_new = app.parse_cache_stats();
        assert_eq!(after_new.misses, 1, "initial parse in new(): {after_new:?}");
        assert_eq!(after_new.hits, 0);

        app.refresh().expect("unchanged refresh");
        let after_hit = app.parse_cache_stats();
        assert_eq!(after_hit.hits, after_new.hits + 1, "{after_hit:?}");
        assert_eq!(after_hit.misses, after_new.misses, "{after_hit:?}");

        app.handle_event(key(KC::Char('!'))).expect("type");
        let after_edit = app.parse_cache_stats();
        assert_eq!(after_edit.misses, after_hit.misses + 1, "{after_edit:?}");
        assert_eq!(after_edit.hits, after_hit.hits, "{after_edit:?}");
    }

    #[test]
    fn session_save_prunes_paths_that_no_longer_exist() {
        let dir = unique_temp_dir("session-prune");
        let real = dir.join("real.md");
        let ghost = dir.join("ghost.md");
        std::fs::write(&real, "abcd").expect("write real");
        let session_path = dir.join("session.toml");

        let mut session = Session::new();
        session.open(ghost.clone());
        session.open(real.clone());
        let _ = session.set_active(&real);
        session.set_view_state(DocumentViewState::new(ghost.clone()));

        let mut app = App::new(
            CropBuffer::from_text("abcd"),
            PulldownParser::new(),
            Some(real.clone()),
            40,
            10,
        )
        .expect("app")
        .with_restored_session(session);

        app.save_session_to(&session_path).expect("save session");
        let loaded = tide_session::load_session(&session_path)
            .expect("load session")
            .expect("session present");
        assert_eq!(loaded.open, vec![real.clone()], "{loaded:?}");
        assert!(!loaded.mru.contains(&ghost), "{loaded:?}");
        assert_eq!(loaded.active, Some(real.clone()), "{loaded:?}");
        assert!(
            loaded.views.iter().all(|view| view.path == real),
            "ghost view state must be pruned: {loaded:?}"
        );
        // The live session is untouched by persisting a pruned snapshot.
        assert!(app.session().is_open(&ghost), "{:?}", app.session());
    }

    #[test]
    fn session_save_restore_round_trip_reopens_active_with_cursor() {
        let dir = unique_temp_dir("session");
        let a = dir.join("a.md");
        let b = dir.join("b.md");
        std::fs::write(&a, "abcd").expect("write a");
        std::fs::write(&b, "wxyz").expect("write b");
        let session_path = dir.join("session.toml");

        let mut app = App::new(
            CropBuffer::from_text("abcd"),
            PulldownParser::new(),
            Some(a.clone()),
            40,
            10,
        )
        .expect("app a");
        app.handle_event(key(KC::Right)).expect("right");
        app.handle_event(key(KC::Right)).expect("right");
        assert_eq!(app.cursor_byte(), 2);

        // Opening b captures a's view state before switching.
        app.open_file(b.clone()).expect("open b");
        assert_eq!(app.session().active_path(), Some(b.as_path()));
        assert_eq!(
            app.session()
                .view_state(&a)
                .expect("a view captured")
                .cursor_byte,
            2
        );
        for _ in 0..3 {
            app.handle_event(key(KC::Right)).expect("right");
        }
        assert_eq!(app.cursor_byte(), 3);

        app.save_session_to(&session_path).expect("save session");
        let restored = tide_session::load_restored_session(&session_path)
            .expect("load session")
            .expect("session present");
        assert_eq!(restored.active_path(), Some(b.as_path()));

        let mut app = App::new(
            CropBuffer::from_text("wxyz"),
            PulldownParser::new(),
            Some(b.clone()),
            40,
            10,
        )
        .expect("app restored")
        .with_restored_session(restored);
        assert_eq!(app.path(), Some(&b));
        assert_eq!(app.cursor_byte(), 3, "cursor restored for active doc");
        assert_eq!(app.session().active_path(), Some(b.as_path()));
        assert_eq!(
            app.session()
                .view_state(&a)
                .expect("a view survives")
                .cursor_byte,
            2
        );
        let _ = &mut app;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restored_view_state_snaps_mid_grapheme_and_clamps() {
        // Graphemes: "e\u{301}" is one cluster (bytes 0..3), then x, y.
        let text = "e\u{301}xy";
        let dir = unique_temp_dir("session-snap");
        let path = dir.join("doc.md");
        std::fs::write(&path, text).expect("seed doc");

        // Hand-built persisted session: mid-grapheme cursor (byte 2 is
        // inside the combining cluster), mid-grapheme anchor (byte 1),
        // and a scroll line far past the single-line model.
        let mut session = Session::new();
        session.open(path.clone());
        let mut view = DocumentViewState::new(path.clone());
        view.cursor_byte = 2;
        view.anchor_byte = Some(1);
        view.scroll_line = 999;
        assert!(session.set_view_state(view));
        let session_path = dir.join("session.toml");
        tide_session::save_session(&session_path, &session.snapshot()).expect("save");

        let restored = tide_session::load_restored_session(&session_path)
            .expect("load")
            .expect("present");
        let app = App::new(
            CropBuffer::from_text(text),
            PulldownParser::new(),
            Some(path.clone()),
            40,
            10,
        )
        .expect("app")
        .with_restored_session(restored);
        // Both bytes snap DOWN to the cluster start (0)...
        assert_eq!(app.cursor_byte(), 0);
        assert_eq!(app.selection(), None, "anchor snapped onto cursor");
        // ...and the wild scroll line clamps to the 1-line model.
        assert_eq!(app.view().scroll_line, 0);

        // Past-the-end cursor clamps to text length (EOF is a valid
        // grapheme boundary).
        let mut session = Session::new();
        session.open(path.clone());
        let mut view = DocumentViewState::new(path.clone());
        view.cursor_byte = 9999;
        view.anchor_byte = Some(4); // boundary before 'y'
        assert!(session.set_view_state(view));
        let app = App::new(
            CropBuffer::from_text(text),
            PulldownParser::new(),
            Some(path.clone()),
            40,
            10,
        )
        .expect("app 2")
        .with_restored_session(session);
        assert_eq!(app.cursor_byte(), text.len());
        assert_eq!(app.selected_text(), "y");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explorer_down_uses_visible_entries_after_collapse() {
        let root = PathBuf::from("/root");
        let tree = tide_explorer::ExplorerTree::build(
            root.clone(),
            [
                (root.join("src/main.rs"), false),
                (root.join("a.txt"), false),
                (root.join("b.txt"), false),
            ],
        );
        let mut app = make_app("").with_explorer(tree);
        app.handle_event(ctrl_key('e')).expect("open");
        app.handle_event(key(KC::Enter)).expect("collapse src");
        assert_eq!(app.view().overlay.sidebar, vec!["src/", "a.txt", "b.txt"]);
        // Down walks only visible rows and clamps at the last one.
        for _ in 0..5 {
            app.handle_event(key(KC::Down)).expect("down");
        }
        assert_eq!(app.view().overlay.sidebar_selected, 2);
    }

    #[test]
    fn ctrl_t_toggles_task_marker_back_and_forth_with_undo() {
        let mut app = make_app("- [ ] todo\n- [x] done\n");
        // Cursor starts at byte 0, inside the first (unchecked) task.
        let cursor = app.cursor_byte();
        app.handle_event(ctrl_key('t')).expect("toggle on");
        assert_eq!(app.buffer_text(), "- [x] todo\n- [x] done\n");
        assert_eq!(app.cursor_byte(), cursor, "cursor preserved");
        assert!(app.is_modified(), "toggle is a normal edit (dirty)");
        assert_eq!(app.status(), "Task checked");
        // Toggling again (cursor now inside the task text) flips back.
        app.handle_event(ctrl_key('t')).expect("toggle off");
        assert_eq!(app.buffer_text(), "- [ ] todo\n- [x] done\n");
        assert_eq!(app.cursor_byte(), cursor, "cursor preserved");
        assert_eq!(app.status(), "Task unchecked");
        // Undo restores the checked state, redo flips it back: the
        // toggle went through the ordinary history path.
        app.handle_event(ctrl_key('z')).expect("undo");
        assert_eq!(app.buffer_text(), "- [x] todo\n- [x] done\n");
        app.handle_event(ctrl_key('y')).expect("redo");
        assert_eq!(app.buffer_text(), "- [ ] todo\n- [x] done\n");
        // The second task toggles independently, checked -> unchecked.
        app.handle_event(key(KC::Down)).expect("down to done");
        app.handle_event(ctrl_key('t')).expect("toggle done off");
        assert_eq!(app.buffer_text(), "- [ ] todo\n- [ ] done\n");
    }

    #[test]
    fn ctrl_t_outside_task_is_noop_with_status() {
        let mut app = make_app("plain text\n- [ ] todo\n");
        // Cursor at 0 is in the plain paragraph, not a task block.
        app.handle_event(ctrl_key('t')).expect("toggle noop");
        assert_eq!(app.buffer_text(), "plain text\n- [ ] todo\n");
        assert!(!app.is_modified(), "no-op must not dirty the buffer");
        assert_eq!(app.status(), "No task at cursor");
        // And undo has nothing from the no-op to revert.
        app.handle_event(ctrl_key('z')).expect("undo noop");
        assert_eq!(app.buffer_text(), "plain text\n- [ ] todo\n");
    }

    #[test]
    fn alt_enter_copies_link_destination_to_clipboard_and_status() {
        let shared = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let mut app = make_app("see [link](https://example.com) end\n")
            .with_clipboard(SharedClipboard(shared.clone()));
        // Move onto the link text ("see [" is 5 bytes).
        for _ in 0..5 {
            app.handle_event(key(KC::Right)).expect("right");
        }
        assert_eq!(app.cursor_byte(), 5);
        app.handle_event(alt_enter()).expect("copy link");
        assert_eq!(*shared.lock().expect("lock"), "https://example.com");
        assert_eq!(app.yanked_text(), "https://example.com");
        assert_eq!(app.status(), "https://example.com");
        assert_eq!(
            app.buffer_text(),
            "see [link](https://example.com) end\n",
            "copy-link must not edit the buffer (no newline inserted)"
        );
        assert!(!app.is_modified());
    }

    #[test]
    fn alt_enter_copies_image_destination_with_yank_fallback() {
        // No provider: the internal yank buffer is the fallback, as
        // for Ctrl+C.
        let mut app = make_app("![alt](img.png)\n");
        for _ in 0..2 {
            app.handle_event(key(KC::Right)).expect("right onto alt");
        }
        app.handle_event(alt_enter()).expect("copy image src");
        assert_eq!(app.yanked_text(), "img.png");
        assert_eq!(app.status(), "img.png");

        // A failing provider still leaves yank + status correct.
        let mut app = make_app("[x](https://plain.example)\n").with_clipboard(FailingClipboard);
        app.handle_event(key(KC::Right)).expect("right onto [");
        app.handle_event(key(KC::Right)).expect("right onto x");
        app.handle_event(alt_enter()).expect("copy link");
        assert_eq!(app.yanked_text(), "https://plain.example");
        assert_eq!(app.status(), "https://plain.example");
    }

    #[test]
    fn alt_enter_without_link_sets_no_link_status() {
        let mut app = make_app("plain text\n");
        app.handle_event(alt_enter()).expect("copy link noop");
        assert_eq!(app.status(), "No link at cursor");
        assert_eq!(app.yanked_text(), "");
        assert_eq!(app.buffer_text(), "plain text\n");
        assert!(!app.is_modified());
    }

    #[test]
    fn refresh_explorer_and_files_preserves_collapsed_state_and_stays_functional() {
        let root = PathBuf::from("/root");
        let tree = tide_explorer::ExplorerTree::build(
            root.clone(),
            [
                (root.join("src/main.rs"), false),
                (root.join("a.txt"), false),
            ],
        );
        let mut app = make_app("start")
            .with_explorer(tree)
            .with_files(vec![root.join("a.txt")]);
        app.handle_event(ctrl_key('e')).expect("open explorer");
        // Collapse `src` (selected row 0) via the explorer keys.
        app.handle_event(key(KC::Left)).expect("collapse src");
        assert_eq!(app.view().overlay.sidebar, vec!["src/", "a.txt"]);
        assert!(!app.explorer_expansion().is_expanded(&root.join("src")));

        // A watcher-style refresh: new file under src, new top file.
        let new_tree = tide_explorer::ExplorerTree::build(
            root.clone(),
            [
                (root.join("src/main.rs"), false),
                (root.join("src/new.rs"), false),
                (root.join("a.txt"), false),
                (root.join("b.txt"), false),
            ],
        );
        let new_files = vec![
            root.join("src/main.rs"),
            root.join("src/new.rs"),
            root.join("a.txt"),
            root.join("b.txt"),
        ];
        app.refresh_explorer_and_files(new_tree, new_files.clone());

        // Previously-collapsed `src` stays collapsed (new.rs hidden),
        // selection stays on `src/` (row 0), sidebar still shown.
        assert!(app.is_explorer_open());
        assert_eq!(app.view().overlay.sidebar, vec!["src/", "a.txt", "b.txt"]);
        assert_eq!(app.view().overlay.sidebar_selected, 0);
        // The app remains functional: editing still works...
        app.handle_event(key(KC::Char('!')))
            .expect("type after refresh");
        assert!(app.buffer_text().starts_with('!'));
        // ...and the palette now offers the refreshed file list.
        app.handle_event(key(KC::Esc)).expect("close explorer");
        app.handle_event(ctrl_key('p')).expect("open palette");
        let palette = app.view().overlay.palette.clone().expect("palette");
        assert_eq!(palette.items.len(), new_files.len());
        assert!(
            palette.items.iter().any(|item| item.ends_with("new.rs")),
            "refreshed file must be in the palette: {:?}",
            palette.items
        );
    }

    #[test]
    fn refresh_explorer_and_files_without_previous_explorer_expands_all() {
        let root = PathBuf::from("/root");
        let tree =
            tide_explorer::ExplorerTree::build(root.clone(), [(root.join("src/main.rs"), false)]);
        let mut app = make_app("");
        app.refresh_explorer_and_files(tree, vec![root.join("src/main.rs")]);
        app.handle_event(ctrl_key('e')).expect("open explorer");
        assert_eq!(app.view().overlay.sidebar, vec!["src/", "  main.rs"]);
    }
}
