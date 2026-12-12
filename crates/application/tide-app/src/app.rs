//! The [`App`] type: owns the buffer, derived document/layout, cursor and
//! terminal size, plus builder-style wiring used by the composition root.
//! Behavioural impl blocks live in the sibling modules (`input`, `mouse`,
//! `palette`, `explorer`, `session`, `edit`, `view`); this module holds
//! the struct definition, construction, accessors and wiring builders.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use tide_buffer_api::{SourceRange, TextBuffer};
use tide_clipboard_api::Clipboard;
use tide_config_model::Config;
use tide_document::Document;
use tide_explorer::{ExpansionState, ExplorerTree};
use tide_history::History;
use tide_layout::{CacheStats, LayoutCache};
use tide_markdown_api::{CachingParser, MarkdownParser, ParseCacheStats};
use tide_render_model::{DecodedPixels, RenderModel};
use tide_search_api::FuzzyMatcher;
use tide_session::Session;
use tide_syntax_api::SyntaxHighlighter;
use tide_types::{ByteOffset, Revision};
use tide_workspace::Workspace;

use crate::types::{
    AppError, EditorMode, FileKind, FindState, ImageLoader, LinkOpener, OutlineState, PaletteState,
    PaneFocus,
};

/// Maximum number of decoded block images retained in the app-level
/// image cache (see `App::image_cache`); least-recently-used entries
/// are evicted past this bound.
pub(crate) const MAX_CACHED_IMAGES: usize = 16;

/// One cached decoded block image, keyed in `App::image_cache` by its
/// resolved filesystem path. Validity is the `(modified, len, target)`
/// triple captured before the load that produced `pixels`.
pub(crate) struct ImageCacheEntry {
    /// Modification time from the metadata taken before the load
    /// (`None` when the platform/filesystem reported none).
    pub(crate) modified: Option<SystemTime>,
    /// File length from that same pre-load metadata.
    pub(crate) len: u64,
    /// `(max_w, max_h)` bounds the pixels were decoded for.
    pub(crate) target: (u32, u32),
    /// Decoded pixels handed to layout (cloned into the image map).
    pub(crate) pixels: DecodedPixels,
    /// `image_cache_clock` tick of the last use (hit or insert).
    pub(crate) last_used: u64,
}

/// The Tide application: owns the buffer, derived document/layout, cursor,
/// and terminal size, and coordinates edits.
pub struct App<B: TextBuffer, P: MarkdownParser> {
    pub(crate) buffer: B,
    pub(crate) parser: CachingParser<P>,
    pub(crate) history: History,
    pub(crate) path: Option<PathBuf>,
    /// How the bound path is rendered (Markdown or plain code), derived
    /// from its extension by [`FileKind::from_path`] in `new` and
    /// re-derived by `open_file`.
    pub(crate) file_kind: FileKind,
    /// Whether edits are refused because the bound file is a code file
    /// (`file_kind == FileKind::Code`). Always false for Markdown and
    /// unnamed buffers; `open_file` re-derives it with the path.
    pub(crate) read_only: bool,
    pub(crate) cursor: usize,
    /// Byte offset where the current selection started, if any. The
    /// selection is the range between this anchor and `cursor`.
    pub(crate) selection_anchor: Option<usize>,
    /// Optional system-clipboard provider (wired by the composition root);
    /// `None` means copy/cut/paste use only the internal yank buffer.
    pub(crate) clipboard: Option<Box<dyn Clipboard>>,
    /// Last copied/cut text, kept even if the clipboard provider is
    /// unavailable or fails, so Ctrl+V always has a fallback.
    pub(crate) yank: String,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) document: Document,
    pub(crate) model: RenderModel,
    pub(crate) scroll_line: usize,
    pub(crate) saved_revision: Revision,
    pub(crate) status: String,
    /// Typed configuration (tab width reaches layout; see `refresh`;
    /// `editor.scroll_off` reaches cursor visibility; see
    /// `ensure_cursor_visible`).
    pub(crate) config: Config,
    /// Optional syntax highlighter wired by the composition root; used
    /// by every subsequent layout pass when present.
    pub(crate) syntax: Option<Arc<dyn SyntaxHighlighter>>,
    /// Cache over layout results (see `tide_layout::LayoutCache`); a
    /// repeated `refresh` with unchanged inputs is a hit, any changed
    /// input (source, cursor, options, syntax epoch) is a miss.
    pub(crate) layout_cache: LayoutCache,
    /// Bumped whenever the syntax highlighter is (re)attached, so a
    /// cached layout computed under a different highlighter is never
    /// reused. `LayoutCache` cannot hash an opaque `&dyn` highlighter.
    pub(crate) syntax_epoch: u64,
    /// Binary-search index over `model`'s lines for snapped cursor
    /// lookups, rebuilt from the freshly laid-out model at the end
    /// of every successful `refresh` (the two are always replaced
    /// together, so the index never describes a stale model).
    /// `None` before the first successful layout; cursor mapping
    /// then uses the linear lookup in `tide-hit-test`.
    pub(crate) source_index: Option<tide_hit_test::SourceIndex>,
    /// Snapshot of the buffer text at `cached_source_revision`,
    /// shared behind `Arc` so a `refresh` whose revision is
    /// unchanged reuses it instead of cloning the whole buffer
    /// again (see `refresh` in `view` for the validity contract
    /// and its byte-length guard). Holds at most one stale copy of
    /// the document between an edit and the next `refresh`.
    pub(crate) cached_source: Arc<str>,
    /// Buffer revision `cached_source` was taken at, if any.
    pub(crate) cached_source_revision: Option<Revision>,
    /// `refresh` consultations served from `cached_source`.
    pub(crate) source_cache_hits: u64,
    /// `refresh` consultations that re-snapshotted the buffer.
    pub(crate) source_cache_misses: u64,
    /// Parse-local `<details>` ids currently collapsed (folded).
    /// Session-volatile view state only: toggling never edits the
    /// buffer, and the ids are re-derived from each parse (they are
    /// ordinals within one parse, not persisted identities), so an
    /// edit that renumbers `<details>` elements can make a stored
    /// id point at a different element. Copied into
    /// `LayoutOptions.collapsed_details` by `refresh`.
    pub(crate) collapsed_details: HashSet<u64>,
    /// Open-document session state: paths opened (this app is
    /// single-document, so this is the initial file plus any file
    /// opened via palette/explorer), the active path, and per-document
    /// view states (cursor/selection-anchor/scroll) used to restore
    /// the editor exactly where it was left.
    pub(crate) session: Session,
    /// Multi-root workspace state: ordered project roots restored by
    /// the composition root and persisted on clean exit (see the
    /// `workspace` module). The explorer tree still roots at the
    /// single startup root, so this is the persistence half of
    /// multiple roots, not a multi-tree UI.
    pub(crate) workspace: Workspace,
    /// Optional fuzzy matcher for the palette; `None` falls back to
    /// substring filtering.
    pub(crate) matcher: Option<Arc<dyn FuzzyMatcher>>,
    /// Whether the explorer sidebar is shown.
    pub(crate) show_explorer: bool,
    /// File tree backing the explorer sidebar, if wired.
    pub(crate) explorer: Option<ExplorerTree>,
    /// Selected index into the flattened visible explorer entries.
    pub(crate) explorer_selected: usize,
    /// Independent explorer scroll offset: index of the first entry
    /// drawn below the header row. The mouse wheel moves this without
    /// touching `explorer_selected`; keyboard navigation adjusts it
    /// (via `ensure_explorer_visible`) to keep the selection visible.
    /// The stored value may be stale past the end after a collapse,
    /// resize or refresh — readers use the effective value
    /// (`explorer_scroll_offset`, clamped to the last full window).
    pub(crate) explorer_scroll: usize,
    /// Explicit sidebar width in cells set by dragging the divider,
    /// clamped by `tide_render_model::sidebar_width_sized` when used;
    /// `None` selects the automatic width. Reset to `None` by the
    /// startup builder `with_explorer` (a fresh tree starts at the
    /// automatic width); preserved across hide/show, refresh and
    /// file opens while the app keeps running.
    pub(crate) explorer_width: Option<usize>,
    /// Explorer entry index under the pointer (hover), if any.
    /// Rendering only: hover moves never change focus, selection or
    /// the document cursor. Cleared when the pointer leaves the
    /// entries and on `refresh_explorer_and_files` (the index may
    /// point at a different entry after a refresh).
    pub(crate) explorer_hover: Option<usize>,
    /// Whether the sidebar divider is being dragged with the left
    /// button held. Dragging the divider does not take keyboard
    /// focus for the explorer pane.
    pub(crate) divider_dragging: bool,
    /// Explorer expand/collapse state (default: every directory
    /// collapsed, so only the startup root's direct children show;
    /// `with_explorer` resets it to empty).
    pub(crate) explorer_expansion: ExpansionState,
    /// Whether the left mouse button is currently held down over the
    /// document body (a drag extends the selection from its anchor).
    pub(crate) mouse_dragging: bool,
    /// Files offered by the fuzzy palette (and explorer opening).
    pub(crate) files: Vec<PathBuf>,
    /// Fuzzy palette state while it is open.
    pub(crate) palette: Option<PaletteState>,
    /// Current editing mode (Normal/Insert), orthogonal to `focus`.
    pub(crate) mode: EditorMode,
    /// Current pane focus (Document/Explorer), orthogonal to `mode`.
    pub(crate) focus: PaneFocus,
    /// Optional opener invoked with the full destination when a
    /// Normal-mode Enter/Space activates an external (`http(s)://`)
    /// link; wired by the composition root so no shell interpolation
    /// is involved. `None` reports an error status instead.
    pub(crate) link_opener: Option<LinkOpener>,
    /// Optional block-image loader wired by the composition root;
    /// `None` slots every block image as a card. Invoked synchronously
    /// from `refresh` (see `resolve_images` in `view`) on cache misses
    /// only, so an unchanged file decodes at most once per target size.
    pub(crate) image_loader: Option<ImageLoader>,
    /// Decoded-image cache keyed by resolved filesystem path, bounded
    /// to [`MAX_CACHED_IMAGES`] entries by LRU eviction.
    pub(crate) image_cache: HashMap<PathBuf, ImageCacheEntry>,
    /// Monotonic tick stamped into `ImageCacheEntry::last_used`.
    pub(crate) image_cache_clock: u64,
    /// Outline picker state while open (Ctrl+O, modal like the
    /// palette).
    pub(crate) outline: Option<OutlineState>,
    /// Find-bar state while open (`/` in Normal or Ctrl+F anywhere in
    /// the document).
    pub(crate) find: Option<FindState>,
    /// Last accepted find query, repeated by Normal-mode `n`/`N`.
    pub(crate) last_find_query: Option<String>,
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
        // Owner decision: a bound file starts in Normal mode; an
        // unnamed buffer starts in Insert mode.
        let start_mode = if path.is_some() {
            EditorMode::Normal
        } else {
            EditorMode::Insert
        };
        let file_kind = FileKind::from_path(path.as_deref());
        let read_only = file_kind == FileKind::Code;
        let mut app = Self {
            buffer,
            parser: CachingParser::new(parser),
            history: History::new(),
            path,
            file_kind,
            read_only,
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
            source_index: None,
            cached_source: Arc::from(""),
            cached_source_revision: None,
            source_cache_hits: 0,
            source_cache_misses: 0,
            collapsed_details: HashSet::new(),
            session,
            workspace: Workspace::new(),
            matcher: None,
            show_explorer: false,
            explorer: None,
            explorer_selected: 0,
            explorer_scroll: 0,
            explorer_width: None,
            explorer_hover: None,
            divider_dragging: false,
            explorer_expansion: ExpansionState::new(),
            mouse_dragging: false,
            files: Vec::new(),
            palette: None,
            mode: start_mode,
            focus: PaneFocus::Document,
            link_opener: None,
            image_loader: None,
            image_cache: HashMap::new(),
            image_cache_clock: 0,
            outline: None,
            find: None,
            last_find_query: None,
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
        (start < end).then_some(SourceRange {
            start: ByteOffset(start),
            end: ByteOffset(end),
        })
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

    /// Wires the external-link opener (builder style): invoked with
    /// the full destination when a Normal-mode Enter/Space activates
    /// an `http://`/`https://` link. The composition root owns the
    /// actual process launch (argument-vector, never shell
    /// interpolation, from this layer's point of view).
    #[must_use]
    pub fn with_link_opener(mut self, opener: LinkOpener) -> Self {
        self.link_opener = Some(opener);
        self
    }

    /// Wires the block-image loader (builder style) and re-lays out so
    /// sole block images pick up decoded pixels immediately. Pixels
    /// cached under a previous loader are dropped: they were produced
    /// by different decoding behaviour and must not be reused. The
    /// composition root owns the actual decode (see `ImageLoader`);
    /// this layer only resolves destinations to local paths, caches
    /// results, and hands pixels to layout. With no loader wired,
    /// block images slot as cards.
    #[must_use]
    pub fn with_image_loader(mut self, loader: ImageLoader) -> Self {
        self.image_loader = Some(loader);
        self.image_cache.clear();
        let _ = self.refresh();
        self
    }

    /// Number of entries currently retained in the decoded-image
    /// cache (for tests/diagnostics; never exceeds
    /// [`MAX_CACHED_IMAGES`] after a `refresh`).
    #[must_use]
    pub fn cached_image_count(&self) -> usize {
        self.image_cache.len()
    }

    /// Current editing mode.
    #[must_use]
    pub fn mode(&self) -> EditorMode {
        self.mode
    }

    /// Current pane focus.
    #[must_use]
    pub fn focus(&self) -> PaneFocus {
        self.focus
    }

    /// Whether the bound file is read-only because it opened as plain
    /// code (see `FileKind`). Editing keys are refused while this is
    /// true; navigation, find, outline, palette, explorer, details
    /// folding and link activation stay available.
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Whether the bound path renders as Markdown (the unnamed buffer
    /// counts as Markdown too).
    #[must_use]
    pub fn is_markdown(&self) -> bool {
        self.file_kind == FileKind::Markdown
    }

    /// Gives keyboard focus to the explorer pane. No-op when the
    /// sidebar is not shown (focus cannot rest on a hidden pane);
    /// used by tests and internal dispatch.
    pub(crate) fn focus_explorer(&mut self) {
        if self.show_explorer {
            self.focus = PaneFocus::Explorer;
        }
    }

    /// Gives keyboard focus back to the document pane.
    pub(crate) fn focus_document(&mut self) {
        self.focus = PaneFocus::Document;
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

    /// Parse-local `<details>` ids currently collapsed (folded) in
    /// the rendered view. Toggling membership (Normal-mode
    /// Enter/Space on a summary, or on an Open line) never edits
    /// the buffer.
    #[must_use]
    pub fn collapsed_details(&self) -> &HashSet<u64> {
        &self.collapsed_details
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

    /// Cumulative source-cache hit/miss evidence as
    /// `(hits, misses)` over `refresh` consultations (for
    /// tests/diagnostics; read-through uses outside `refresh`, e.g.
    /// `cursor_line_col`, do not count). Mirrors
    /// [`App::layout_cache_stats`]/[`App::parse_cache_stats`].
    #[must_use]
    pub fn source_cache_stats(&self) -> (u64, u64) {
        (self.source_cache_hits, self.source_cache_misses)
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

    /// Whether the explorer sidebar is currently shown.
    #[must_use]
    pub fn is_explorer_open(&self) -> bool {
        self.show_explorer
    }

    /// Effective explorer scroll offset: index of the first entry
    /// drawn below the (row-0) header, clamped so the window never
    /// starts past the last full page. This is the value carried to
    /// the renderer as `OverlayData::sidebar_scroll`.
    #[must_use]
    pub fn explorer_scroll_offset(&self) -> usize {
        let len = self.visible_explorer_entries().len();
        self.effective_explorer_scroll(len)
    }

    /// Explicit sidebar width in cells from a divider drag, if any;
    /// `None` selects the automatic width. The stored value is
    /// already clamped by `sidebar_width_sized` at drag time (and is
    /// clamped again by that function whenever it is used).
    #[must_use]
    pub fn explorer_width_cells(&self) -> Option<usize> {
        self.explorer_width
    }

    /// Explorer entry index under the pointer (hover), if any.
    #[must_use]
    pub fn explorer_hovered(&self) -> Option<usize> {
        self.explorer_hover
    }

    /// Whether the fuzzy palette is currently open.
    #[must_use]
    pub fn is_palette_open(&self) -> bool {
        self.palette.is_some()
    }

    /// Whether the outline picker is currently open.
    #[must_use]
    pub fn is_outline_open(&self) -> bool {
        self.outline.is_some()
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
}
