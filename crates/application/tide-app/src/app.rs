//! The [`App`] type: owns the buffer, derived document/layout, cursor and
//! terminal size, plus builder-style wiring used by the composition root.
//! Behavioural impl blocks live in the sibling modules (`input`, `mouse`,
//! `palette`, `explorer`, `session`, `edit`, `view`); this module holds
//! the struct definition, construction, accessors and wiring builders.

use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use tide_buffer_api::{SourceRange, TextBuffer};
use tide_clipboard_api::Clipboard;
use tide_config_model::Config;
use tide_document::Document;
use tide_explorer::{ExpansionState, ExplorerTree};
use tide_history::{AppliedEdit, History};
use tide_layout::{CacheStats, ColorScheme, HeightIndex, LayoutCache};
use tide_markdown_api::{CachingParser, MarkdownParser, ParseCacheStats, WindowedCacheStats};
use tide_render_model::RenderModel;
use tide_search_api::FuzzyMatcher;
use tide_session::Session;
use tide_syntax_api::SyntaxHighlighter;
use tide_types::{ByteOffset, Revision};
use tide_workspace::Workspace;

use crate::types::{
    AppError, DirListingRequest, EditorMode, FileKind, FindState, HelpState, ImageLoader,
    LinkOpener, NewFileState, OutlineState, PaletteState, PaneFocus, PendingRender, RenderRequest,
    RenderStats,
};

/// Which kind of edit an open typing coalescing group (B15) is
/// collecting. Switching kind — or any non-edit action — commits the
/// open group as a single undo step; see `App::ensure_edit_group`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditGroupKind {
    /// Consecutive single-character inserts at the advancing cursor.
    Insert,
    /// Consecutive Backspaces at the retreating cursor.
    Backspace,
    /// Consecutive forward Deletes at a stationary cursor.
    DeleteForward,
}

/// Layout colour scheme for a configured theme name: the built-in
/// theme the name resolves to (`tide_theme::Theme::by_name` — the
/// same trim/case folding and `"dark"`/`"default"` vocabulary the
/// composition root selects the rendered theme with; only the dark
/// built-in exists), classified light/dark by its editor-background
/// luminance (`Theme::is_light`); the result is mapped onto layout's
/// [`ColorScheme`] here, in the layer that depends on both crates
/// (the theme crate must not depend on layout).
///
/// An unknown name — including `"light"`, which is no longer a
/// built-in name and yields `None` from `by_name` — yields
/// [`ColorScheme::Dark`]. That is also the scheme the renderer
/// itself ends up with for such a name: the composition root
/// resolves every non-built-in name to the dark theme, and no
/// custom theme-file loading exists today — so a future custom
/// theme name would need its resolved `Theme` plumbed to this
/// layer before its scheme could be derived here.
fn color_scheme_for_theme_name(name: &str) -> ColorScheme {
    match tide_theme::Theme::by_name(name) {
        Some(theme) if theme.is_light() => ColorScheme::Light,
        _ => ColorScheme::Dark,
    }
}

/// The Tide application: owns the buffer, derived document/layout, cursor,
/// and terminal size, and coordinates edits.
pub struct App<B: TextBuffer, P: MarkdownParser> {
    pub(crate) buffer: B,
    pub(crate) parser: CachingParser<P>,
    pub(crate) history: History,
    /// Cumulative hull of the edits applied through `history` since
    /// the last [`take_pending_edit`](Self::take_pending_edit), in
    /// current-buffer coordinates (incremental-reparse plumbing,
    /// `docs/architecture/incremental-reparse.md` §3.1, slice 1).
    ///
    /// `refresh` folds `History::take_last_applied` into this field;
    /// the synchronous path immediately takes it via
    /// `take_pending_edit` in the same call, before parsing
    /// (slice 4): the span describes the change from
    /// `self.document`'s revision, which advances on every
    /// successful sync refresh, so it must not be carried across
    /// one. The offload path is the exception: it submits and
    /// returns without adopting a document, leaving the folded
    /// span stashed here (still relative to the applied old
    /// document) until a sync refresh takes it or an applied
    /// render outcome clears it. Between refreshes this is
    /// therefore normally `None`, or `Some` while a render is in
    /// flight.
    /// `None` at parse time is the whole-buffer case (fresh app,
    /// after a wholesale open/reload reset, cursor-only refresh).
    pub(crate) pending_edit: Option<AppliedEdit>,
    pub(crate) path: Option<PathBuf>,
    /// How the bound path is rendered (Markdown or plain code), derived
    /// from its extension by [`FileKind::from_path`] in `new` and
    /// re-derived by `open_file`.
    pub(crate) file_kind: FileKind,
    /// Whether edits are refused because the bound file is a
    /// non-empty code file (`FileKind::is_read_only`). Always false
    /// for Markdown, unnamed buffers, and empty/new code files
    /// (B09); `open_file` re-derives it with the path.
    pub(crate) read_only: bool,
    /// Whether the bound Markdown file exceeded
    /// `editor.max_markdown_bytes` when it was loaded (or the config
    /// was last applied) and therefore opened as plain, read-only
    /// `Code` instead of Markdown. Drives the persistent status hint
    /// in `default_status`; intentionally not re-derived on every
    /// refresh, so typing a Markdown buffer past the limit does not
    /// flip it mid-session.
    pub(crate) over_markdown_limit: bool,
    /// Whether an opened image file (`FileKind::Image`) is showing
    /// its rendered Preview (synthetic one-line image document)
    /// rather than the plain source view of the buffer. Defaults to
    /// `true` when an image file is bound (`App::new`, `open_file`);
    /// toggled by `p` in Normal mode (see `input`). Session-volatile:
    /// never persisted. Meaningless for non-image kinds (stays
    /// `false`); the Preview branch in `refresh` additionally
    /// requires `file_kind == FileKind::Image`.
    pub(crate) image_preview: bool,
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
    /// `(mtime, len)` of the bound file as last seen by this app
    /// (at construction, `open_file`, a successful save, or an
    /// external reload); `None` when the file did not exist or its
    /// metadata was unavailable then. Compared against the live
    /// fingerprint to (a) refuse a first save over an externally
    /// changed file (B13) and (b) recognise our own save's watcher
    /// echo (B19). An external rewrite that preserves both length
    /// and mtime slips past both checks — a documented limitation.
    pub(crate) saved_disk_state: Option<(SystemTime, u64)>,
    /// First Ctrl+C (with nothing selected) with unsaved changes
    /// arms this instead of quitting (B12); a second consecutive
    /// Ctrl+C quits. Cleared by
    /// any other event (see `handle_event`).
    pub(crate) pending_quit: bool,
    /// First Ctrl+S that detected an external change arms this
    /// instead of overwriting (B13); a second consecutive Ctrl+S
    /// overwrites. Cleared by any other event.
    pub(crate) save_overwrite_armed: bool,
    /// Whether closing the document (`Esc` in Normal with no
    /// selection) saves unsaved changes first (default `true`) instead
    /// of refusing. Toggled by `s` in Normal mode; session-volatile
    /// (not persisted), like `image_preview`.
    pub(crate) autosave_on_close: bool,
    /// Open typing-coalescing group kind (B15), if any. While set,
    /// `history` has an open transaction collecting consecutive
    /// inserts/backspaces/deletes into one undo step.
    pub(crate) edit_group: Option<EditGroupKind>,
    /// Cursor byte offset immediately after the last edit collected
    /// into the open group. A groupable edit only joins the group
    /// when the cursor is exactly here (contiguous typing);
    /// anything that moved the cursor elsewhere starts a new group.
    pub(crate) edit_group_end: usize,
    /// The buffer's dominant line ending (B16): `"\r\n"` when CRLF
    /// line endings strictly outnumber lone LFs in the text last
    /// loaded into the buffer, else `"\n"`. Computed in `App::new`
    /// from the initial buffer and recomputed only in
    /// `replace_buffer_contents` (open / external reload — the
    /// wholesale-replacement paths); in-session edits do not
    /// recompute it, so a dominance flip mid-session takes effect
    /// only on reopen (acceptable v1). Typed Enter/`o`/`O` insert
    /// this string, and paste is normalised toward it (see
    /// `insert_text` in `edit`).
    pub(crate) line_ending: &'static str,
    pub(crate) status: String,
    /// Typed configuration (tab width reaches layout; see `refresh`;
    /// `editor.scroll_off` reaches cursor visibility; see
    /// `ensure_cursor_visible`).
    pub(crate) config: Config,
    /// Colour scheme handed to layout for `<picture>` source
    /// selection, derived from `config.theme` whenever a config is
    /// applied: seeded from the default config in `App::new` and
    /// re-derived in `with_config` (the only config-apply path), so
    /// the synchronous re-layout there already uses the new scheme.
    /// See `color_scheme_for_theme_name`.
    pub(crate) color_scheme: ColorScheme,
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
    /// Whether mid-sized code files highlight on a worker (see `highlight`).
    /// The exact source text `self.document` was parsed from (identity
    /// by `Arc`): a refresh whose source is the same allocation at the same
    /// revision reuses the document instead of re-hashing, cloning and
    /// re-scanning it (cursor moves, scrolls). Cleared whenever the
    /// document is replaced by anything else.
    pub(crate) document_source: Option<Arc<str>>,
    pub(crate) highlight_async: bool,
    /// Queued highlight request awaiting the CLI pump (depth 1).
    pub(crate) highlight_outbox: Option<crate::highlight::HighlightRequest>,
    /// `(id, revision)` of the highlight request in flight.
    pub(crate) highlight_pending: Option<(u64, tide_types::Revision)>,
    /// Revision whose highlight failed or was abandoned (stay plain).
    pub(crate) highlight_gave_up: Option<tide_types::Revision>,
    pub(crate) next_highlight_id: u64,
    /// Spans from the worker for one exact source text.
    pub(crate) highlighted: Option<std::sync::Arc<crate::highlight::PrecomputedHighlighter>>,
    /// Binary-search index over `model`'s lines for snapped cursor
    /// lookups, rebuilt from the freshly laid-out model at the end
    /// of every successful `refresh` (the two are always replaced
    /// together, so the index never describes a stale model).
    /// `None` before the first successful layout; cursor mapping
    /// then uses the linear lookup in `tide-hit-test`.
    pub(crate) source_index: Option<tide_hit_test::SourceIndex>,
    /// Per-unit height index for windowed layout
    /// (`docs/architecture/windowed-layout.md` §2.2/§2.4), present
    /// only while windowed mode is active for the current document
    /// (estimated total > 512 lines and > 8× body rows; below the
    /// threshold `refresh` takes the full-layout path and this is
    /// `None`). Rebuilt/reused per `HeightIndex::matches` (same
    /// revision and height key); refined in place for materialized
    /// units whose estimate can differ (inexact image units, the
    /// reveal-affected cursor unit and its predecessor).
    pub(crate) height_index: Option<HeightIndex>,
    /// Unit range materialized into the current `model` slice while
    /// windowed (`model.line_offset` is the slice's first absolute
    /// line); empty (`0..0`) on the full-layout path.
    pub(crate) materialized_units: Range<usize>,
    /// Unit the next windowed `refresh` must mandate even at the
    /// expense of the visible window (slice 3 targeted movement:
    /// `move_visual`/page moves materialize their destination unit
    /// before stepping onto it). Consumed by `refresh`.
    pub(crate) pending_mandate: Option<usize>,
    /// Whether the in-flight refresh should treat the cursor unit
    /// as forced (priority over the visible window when the hull
    /// cap binds) and scroll the cursor into view afterwards. Set
    /// by cursor-move and edit paths (`after_cursor_move`,
    /// `insert_text`, …) before their `refresh`; never set by the
    /// mouse wheel, where the cursor may legitimately scroll away.
    /// Consumed by `refresh`; meaningless below the threshold.
    pub(crate) cursor_priority: bool,
    /// Cursor unit of the previous windowed refresh, so its
    /// revealed-form height refinement can be re-refined to the
    /// rendered form once the cursor moves away (slice 2/3
    /// refining policy in `view::refresh`).
    pub(crate) prev_cursor_unit: Option<usize>,
    /// Snapshot of the buffer text at `cached_source_revision`,
    /// shared behind `Arc` so a `refresh` whose revision is
    /// unchanged reuses it instead of cloning the whole buffer
    /// again (see `refresh` in `view` for the validity contract
    /// and its byte-length guard). Holds at most one stale copy of
    /// the document between an edit and the next `refresh`.
    pub(crate) cached_source: Arc<str>,
    /// Buffer revision `cached_source` was taken at, if any.
    pub(crate) cached_source_revision: Option<Revision>,
    /// Laid-out diff of the active diff tab (see `diffview`).
    pub(crate) diff_cache: Option<crate::diffview::DiffCache>,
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
    /// entries and on `apply_dir_listing` (the index may
    /// point at a different entry after a refresh).
    pub(crate) explorer_hover: Option<usize>,
    /// The pointer rests on the sidebar divider's grab zone (drives the
    /// resize pointer shape).
    pub(crate) divider_hover: bool,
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
    /// Sorted ascending by path whenever the generation-tagged
    /// palette index maintains it (batches and watcher patches
    /// insert/remove by binary search; `begin_files_reindex`
    /// normalizes a kept seed). The legacy `with_files` seed keeps
    /// its given order until a reindex begins.
    pub(crate) files: Vec<PathBuf>,
    /// Accepted palette-index generation (lazy-explorer doc §3.1):
    /// batches/finishes stamped with any other generation are
    /// stale and dropped. `0` = legacy seeding via `with_files`
    /// (no index worker ever begun).
    pub(crate) files_generation: u64,
    /// Whether a palette-index worker generation is in flight
    /// (begun but not yet finished); surfaced to the renderer as
    /// `PaletteData::indexing` while the palette is open.
    pub(crate) palette_indexing: bool,
    /// `files` rendered as display strings for fuzzy matching; cleared
    /// whenever `files` changes (see `recompute_palette`).
    pub(crate) palette_labels: Vec<String>,
    /// Whether the finished index hit the walker's entry cap (the
    /// 50k bound in bootstrap) and may be missing files past it.
    pub(crate) files_truncated: bool,
    /// Fuzzy palette state while it is open.
    pub(crate) palette: Option<PaletteState>,
    /// Current editing mode (Normal/Insert), orthogonal to `focus`.
    pub(crate) mode: EditorMode,
    /// The filesystem editor needs a named document before entering Insert.
    requires_edit_path: bool,
    /// Current pane focus (Document/Explorer), orthogonal to `mode`.
    pub(crate) focus: PaneFocus,
    /// Optional opener invoked with the full destination when a
    /// Normal-mode Enter/Space activates an external (`http(s)://`)
    /// link; wired by the composition root so no shell interpolation
    /// is involved. `None` reports an error status instead.
    pub(crate) link_opener: Option<LinkOpener>,
    /// Optional shared block-image resolver wired by the
    /// composition root (off-thread doc §3.5 slice 3); `None` slots
    /// every block image as a card. The same `Arc` instance is
    /// cloned onto each off-thread render request, so the app
    /// thread's synchronous refreshes and the render worker share
    /// one loader + bounded decode cache (`images` module). Sync
    /// refreshes resolve through it on cache misses only, so an
    /// unchanged file decodes at most once per target size.
    pub(crate) image_resolver: Option<Arc<crate::images::ImageResolver>>,
    /// App-owned badge resolver state (endpoint host, resolved
    /// spec map, badge epoch; see the `badges` module). `refresh`
    /// snapshots it into `LayoutOptions::badge_resolver` with the
    /// live `editor.file_icons` config, exactly like block-image
    /// pixel resolution.
    pub(crate) badges: crate::badges::BadgeState,
    /// Persisted-workspace path wired by the composition root
    /// (`workspace.toml`); the badges-mode toggle writes through it
    /// when set. `None` in tests / unwired embeddings (toggle stays
    /// session-volatile).
    pub(crate) workspace_path: Option<PathBuf>,
    /// Outline picker state while open (Ctrl+O, modal like the
    /// palette).
    pub(crate) outline: Option<OutlineState>,
    /// Find-bar state while open (`Ctrl+F` anywhere; it moves focus
    /// to the document pane first).
    pub(crate) find: Option<FindState>,
    /// New-file / Save-As prompt state while open (`Ctrl+N`, or
    /// `Ctrl+S` on an unnamed buffer); modal and mutually exclusive
    /// with the palette, outline and find bar.
    pub(crate) newfile: Option<NewFileState>,
    /// Help-overlay state while open (`F1` in either mode and either
    /// pane); modal and mutually exclusive with the palette,
    /// outline, find bar and new-file prompt (see `help` module).
    pub(crate) help: Option<HelpState>,
    /// Last accepted find query, repeated by Normal-mode `n`/`N`.
    pub(crate) last_find_query: Option<String>,
    /// Queued directory-listing requests awaiting the owner (CLI)
    /// worker pump; drained via `drain_dir_listing_requests`. The app
    /// never spawns threads: ids are minted here, listing happens in
    /// the worker, results return via `apply_dir_listing`.
    pub(crate) dir_listing_outbox: Vec<DirListingRequest>,
    /// Ids of directory listings queued or sent and not yet answered
    /// (drives the CLI's fast poll; see `has_inflight_work`).
    pub(crate) dir_inflight: std::collections::HashSet<u64>,
    /// Commit/diff viewer state (inert until `Ctrl+G`; see `vcs`).
    pub(crate) vcs: crate::vcs::VcsState,
    /// Title of the live document when it is a virtual (unbound,
    /// read-only) diff tab; `None` for ordinary documents.
    pub(crate) virtual_title: Option<String>,
    /// Next directory-listing request id to mint (starts at 1; 0 is
    /// never valid). Kept monotonic across wholesale tree replacement
    /// (wholesale tree replacement) so a late result for an old tree
    /// cannot collide with a new `Loading` node.
    pub(crate) next_dir_listing_id: u64,
    /// Target path of an in-progress explorer reveal (from
    /// `open_file`): ancestors below the loaded frontier are listed
    /// one landing at a time until the chain reaches the target.
    /// `None` when idle.
    pub(crate) pending_reveal: Option<PathBuf>,
    /// Queued off-thread render request awaiting the owner (CLI)
    /// pump; depth 1 (a newer submit replaces an unsent one —
    /// losing a superseded request is the point, doc §3.4).
    /// Drained via `drain_render_request`. The app never spawns
    /// threads: ids are minted here, parse/layout happen in the
    /// worker, results return via `apply_render_result`. Production
    /// `refresh` queues here only on the eligible offload path
    /// (doc §3.2; threshold 4 MiB); a synchronous adoption drops
    /// any unsent entry.
    pub(crate) render_outbox: Option<RenderRequest>,
    /// The render currently in flight (submitted, awaiting its
    /// result), if any (see [`PendingRender`]).
    pub(crate) pending_render: Option<PendingRender>,
    /// Next render request id to mint (starts at 1; 0 is never
    /// valid, mirroring `next_dir_listing_id`).
    pub(crate) next_render_id: u64,
    /// Whether eligible `refresh`es may offload parse/layout to
    /// the worker instead of running synchronously (default off;
    /// doc §2.2). The ≥4 MiB threshold and the rest of the §3.2
    /// predicate still gate every submission when this is on.
    pub(crate) render_offload_enabled: bool,
    /// Cumulative off-thread render counters (see
    /// [`App::render_stats`]).
    pub(crate) render_stats: RenderStats,
    /// Open documents: `None` marks the live one (`active_tab`), every
    /// other entry is a parked snapshot (see `tabs.rs`).
    pub(crate) tabs: Vec<Option<crate::tabs::TabSnapshot>>,
    pub(crate) active_tab: usize,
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
        Self::new_with_edit_policy(buffer, parser, path, width, height, false)
    }

    /// Creates a filesystem editor that starts in Normal mode. Unnamed
    /// sessions can browse and create files before they start editing.
    pub fn new_file_editor(
        buffer: B,
        parser: P,
        path: Option<PathBuf>,
        width: u16,
        height: u16,
    ) -> Result<Self, AppError> {
        Self::new_with_edit_policy(buffer, parser, path, width, height, true)
    }

    fn new_with_edit_policy(
        buffer: B,
        parser: P,
        path: Option<PathBuf>,
        width: u16,
        height: u16,
        requires_edit_path: bool,
    ) -> Result<Self, AppError> {
        let initial_len = buffer.byte_len();
        let initial_revision = buffer.revision();
        let mut session = Session::new();
        if let Some(path) = &path {
            session.open(path.clone());
        }
        let start_mode = if requires_edit_path || path.is_some() {
            EditorMode::Normal
        } else {
            EditorMode::Insert
        };
        // `App::new` runs before any `with_config` builder, so the
        // initial classification uses the default limit; `with_config`
        // re-derives it under the configured limit (see there).
        let config = Config::default();
        // Scheme for the default config's theme ("default" -> dark);
        // `with_config` re-derives it under the configured theme.
        let color_scheme = color_scheme_for_theme_name(&config.theme);
        let max_markdown_bytes = config.editor.max_markdown_bytes;
        let over_markdown_limit =
            FileKind::exceeds_markdown_limit(path.as_deref(), initial_len, max_markdown_bytes);
        let file_kind =
            FileKind::from_path_and_len(path.as_deref(), initial_len, max_markdown_bytes);
        let read_only = file_kind.is_read_only(initial_len);
        // An opened image file defaults to Preview (session-volatile;
        // the `p` toggle flips it — see `input`).
        let image_preview = file_kind == FileKind::Image;
        let saved_disk_state = path.as_deref().and_then(crate::edit::disk_fingerprint_of);
        // B16: the initial buffer's dominant line ending (empty
        // buffer -> "\n"); `replace_buffer_contents` recomputes it
        // on wholesale replacement from here on.
        let line_ending = crate::edit::dominant_line_ending(&buffer.text());
        let mut app = Self {
            buffer,
            parser: CachingParser::new(parser),
            history: History::new(),
            pending_edit: None,
            path,
            file_kind,
            read_only,
            image_preview,
            over_markdown_limit,
            cursor: 0,
            selection_anchor: None,
            clipboard: None,
            yank: String::new(),
            width: width.max(1),
            height: height.max(1),
            document: Document::new(initial_revision),
            model: RenderModel::new(initial_revision, usize::from(width.max(1))),
            scroll_line: 0,
            saved_disk_state,
            pending_quit: false,
            save_overwrite_armed: false,
            autosave_on_close: true,
            edit_group: None,
            edit_group_end: 0,
            line_ending,
            status: String::new(),
            config,
            color_scheme,
            syntax: None,
            layout_cache: LayoutCache::new(),
            syntax_epoch: 0,
            document_source: None,
            highlight_async: false,
            highlight_outbox: None,
            highlight_pending: None,
            highlight_gave_up: None,
            next_highlight_id: 1,
            highlighted: None,
            source_index: None,
            height_index: None,
            materialized_units: 0..0,
            pending_mandate: None,
            cursor_priority: false,
            prev_cursor_unit: None,
            cached_source: Arc::from(""),
            cached_source_revision: None,
            diff_cache: None,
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
            divider_hover: false,
            divider_dragging: false,
            explorer_expansion: ExpansionState::new(),
            mouse_dragging: false,
            files: Vec::new(),
            files_generation: 0,
            palette_indexing: false,
            palette_labels: Vec::new(),
            files_truncated: false,
            palette: None,
            mode: start_mode,
            requires_edit_path,
            focus: PaneFocus::Document,
            link_opener: None,
            image_resolver: None,
            badges: crate::badges::BadgeState::default(),
            workspace_path: None,
            outline: None,
            find: None,
            newfile: None,
            help: None,
            last_find_query: None,
            dir_listing_outbox: Vec::new(),
            dir_inflight: std::collections::HashSet::new(),
            vcs: crate::vcs::VcsState::default(),
            virtual_title: None,
            next_dir_listing_id: 1,
            pending_reveal: None,
            render_outbox: None,
            pending_render: None,
            next_render_id: 1,
            render_offload_enabled: false,
            render_stats: RenderStats::default(),
            tabs: vec![None],
            active_tab: 0,
        };
        // Construction-time force-sync (doc §3.2): the first frame
        // is never stale, and builders must leave a consistent model.
        app.refresh_force_sync()?;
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
    /// this layer only resolves destinations to an `ImageSource`
    /// (local path or raw `data:` URI — decoding stays in the
    /// composition root), caches results, and hands pixels to
    /// layout. With no loader wired, block images slot as cards.
    #[must_use]
    pub fn with_image_loader(mut self, loader: ImageLoader) -> Self {
        // A fresh resolver instance: pixels cached under a previous
        // loader are dropped with the old instance, exactly as the
        // old cache clear behaved.
        self.image_resolver = Some(Arc::new(crate::images::ImageResolver::new(loader)));
        // Construction-time force-sync (doc §3.2 table).
        let _ = self.refresh_force_sync();
        self
    }

    /// Wires a shared block-image resolver (builder style;
    /// off-thread doc §3.5 slice 3) and re-lays out so sole block
    /// images pick up decoded pixels immediately. The composition
    /// root constructs ONE `Arc<ImageResolver>` and clones it into
    /// the app and onto every off-thread render request, so the
    /// worker resolves through the same loader + cache instance
    /// (no duplicate caches). Replacing the resolver replaces the
    /// cache: pixels decoded by a previous instance are dropped.
    #[must_use]
    pub fn with_image_resolver(mut self, resolver: Arc<crate::images::ImageResolver>) -> Self {
        self.image_resolver = Some(resolver);
        // Construction-time force-sync (doc §3.2 table).
        let _ = self.refresh_force_sync();
        self
    }

    /// Number of entries currently retained in the shared
    /// decoded-image cache (for tests/diagnostics; never exceeds
    /// the resolver's bound after a `refresh`). Zero when no
    /// resolver is wired.
    #[must_use]
    pub fn cached_image_count(&self) -> usize {
        self.image_resolver
            .as_ref()
            .map_or(0, |resolver| resolver.cached_count())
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

    /// Whether the bound file is read-only because it opened as a
    /// non-empty plain code file (see `FileKind::is_read_only`), or
    /// as an over-limit Markdown file in plain mode, or because it
    /// is an image file (always read-only, in Preview and Source
    /// alike — the kind check covers any stale `read_only` flag,
    /// e.g. a brand-new file bound through the new-file prompt).
    /// Editing keys are refused while this is true; navigation,
    /// find, palette and explorer stay available (outline and
    /// Markdown-only commands find no document semantics — B08).
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.read_only || self.file_kind == FileKind::Image
    }

    /// Whether the bound path is an opened image file currently
    /// showing its rendered Preview (see `image_preview`).
    #[must_use]
    pub fn is_image_preview(&self) -> bool {
        self.file_kind == FileKind::Image && self.image_preview
    }

    /// Whether the bound path renders as Markdown (the unnamed buffer
    /// counts as Markdown too). An over-limit Markdown file renders
    /// plain and reports `false` here (see `over_markdown_limit`).
    #[must_use]
    pub fn is_markdown(&self) -> bool {
        self.file_kind == FileKind::Markdown
    }

    /// Whether the bound Markdown file exceeded
    /// `editor.max_markdown_bytes` when it was loaded/configured and
    /// therefore opened as plain, read-only source.
    #[must_use]
    pub fn over_markdown_limit(&self) -> bool {
        self.over_markdown_limit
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
        // Construction-time force-sync (doc §3.2 table).
        let _ = self.refresh_force_sync();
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

    /// Cumulative windowed-reparse evidence (for tests/diagnostics;
    /// design §3.2/Q7: kept separate from [`App::parse_cache_stats`]
    /// so whole-parse literals stay exhaustive). `misses` counts
    /// delegated windowed attempts, `fallbacks` those the inner
    /// parser declined (`Ok(None)`, whole-parsed by `refresh`).
    #[must_use]
    pub fn windowed_parse_stats(&self) -> WindowedCacheStats {
        self.parser.windowed_stats()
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

    /// Takes the pending edit hull stashed by `refresh` (see the
    /// `pending_edit` field), clearing it. This is the consumption
    /// point for slice 4 of the incremental-reparse design: the
    /// windowed-parse attempt in the synchronous path of `refresh`
    /// takes the span in the same refresh that folds it (before
    /// parsing), because `len_delta` is relative to the buffer at
    /// the previous consumption, while `self.document`'s revision
    /// advances on every adopted refresh. The offload path folds
    /// without taking, leaving the span for the next sync refresh
    /// (or clearing it when the submitted render applies).
    pub(crate) fn take_pending_edit(&mut self) -> Option<AppliedEdit> {
        self.pending_edit.take()
    }

    /// Enables or disables off-thread parse/layout (builder style;
    /// off-thread doc §2.2, default off — the production composition
    /// root opts in). When enabled, a later eligible `refresh`
    /// (doc §3.2: ≥4 MiB, Markdown, revision changed, image and
    /// lag gates clear) queues a [`RenderRequest`] for the CLI pump
    /// instead of parsing/laying out synchronously, leaving the
    /// previous frame drawn until the result applies; below the
    /// threshold `refresh` stays synchronous either way. Disabling
    /// drops any in-flight pending render and unsent outbox entry:
    /// a result landing afterwards finds no pending render and is
    /// dropped as stale.
    #[must_use]
    pub fn with_render_offload(mut self, enabled: bool) -> Self {
        self.render_offload_enabled = enabled;
        if !enabled {
            self.pending_render = None;
            self.render_outbox = None;
        }
        self
    }

    /// Cumulative off-thread render counters (for tests/diagnostics).
    #[must_use]
    pub fn render_stats(&self) -> RenderStats {
        self.render_stats
    }

    /// Attaches typed configuration (builder style) and re-lays out so
    /// settings such as `editor.tab_width` take effect immediately.
    /// `config.theme` likewise re-derives the layout colour scheme
    /// (see the `color_scheme` field) here, so the synchronous
    /// re-layout below already selects `<picture>` sources for the
    /// configured theme.
    /// `editor.scroll_off` takes effect on the next cursor-visibility
    /// adjustment (`ensure_cursor_visible`, run after cursor moves,
    /// external reloads, and session restore) — `refresh` alone does not
    /// move `scroll_line`.
    ///
    /// `editor.max_markdown_bytes` is also re-derived here against the
    /// current buffer: `App::new` necessarily classified the initial
    /// file under the default limit (the configured limit only arrives
    /// with this builder), so lowering the limit can flip an open
    /// Markdown file to plain read-only (forcing Normal mode) and
    /// raising it can restore Markdown rendering for one that opened
    /// plain. Beyond this builder, the limit is applied when a file is
    /// opened/reloaded, not retroactively while typing grows a buffer.
    #[must_use]
    pub fn with_config(mut self, config: Config) -> Self {
        self.config = config;
        self.color_scheme = color_scheme_for_theme_name(&self.config.theme);
        // Keep the badges policy snapshot in step with the config
        // (a workspace override, when set, still wins for the mode).
        self.badges.apply_config(&self.config.badges);
        let byte_len = self.buffer.byte_len();
        let max_markdown_bytes = self.config.editor.max_markdown_bytes;
        self.over_markdown_limit =
            FileKind::exceeds_markdown_limit(self.path.as_deref(), byte_len, max_markdown_bytes);
        self.file_kind =
            FileKind::from_path_and_len(self.path.as_deref(), byte_len, max_markdown_bytes);
        self.read_only = self.file_kind.is_read_only(byte_len);
        if self.file_kind == FileKind::Image {
            // Binding an image kind (re)defaults to Preview; the
            // limit never applies to images (see `from_path_and_len`).
            self.image_preview = true;
        }
        if self.read_only {
            self.mode = EditorMode::Normal;
        }
        // Construction-time force-sync (doc §3.2 table): a config
        // change re-derives `file_kind` above and must leave a
        // consistent, current model.
        let _ = self.refresh_force_sync();
        self
    }

    /// Current configuration.
    #[must_use]
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Wires the badges subsystem (builder style, mirroring
    /// [`Self::with_render_offload`]): the `[badges]` config snapshot,
    /// the per-workspace mode override (`workspace_mode`, from the
    /// restored workspace — wins over the config default), the disk
    /// cache path for write-through persistence, any cache entries
    /// seeded at startup (they render stale-while-revalidate), and
    /// the workspace path the help-overlay `b` toggle persists
    /// through. The composition root calls this last, after every
    /// construction-time builder has force-synced its model; the
    /// status line is recomputed so the once-per-open hint shows on
    /// the first frame.
    #[must_use]
    pub fn with_badges(
        mut self,
        badges: &tide_config_model::BadgesConfig,
        workspace_mode: Option<&str>,
        cache_path: Option<PathBuf>,
        seed: Vec<crate::badges::BadgeCacheEntry>,
        workspace_path: Option<PathBuf>,
    ) -> Self {
        self.workspace_path = workspace_path;
        self.badges.apply_config(badges);
        if let Some(mode) = workspace_mode.and_then(crate::badges::BadgesMode::parse) {
            self.badges.workspace_override = Some(mode);
            self.badges.mode = mode;
        }
        self.badges.cache_path = cache_path;
        if !seed.is_empty() {
            let endpoint = self.badges.endpoint_host.clone();
            for mut entry in seed {
                entry.key = crate::badges::canonical_badge_key(&entry.key);
                if let Some(spec) = crate::badges::seeded_spec_for(&entry, &endpoint) {
                    self.badges.specs.insert(entry.key.clone(), spec);
                }
                self.badges.cache_entries.insert(entry.key.clone(), entry);
            }
            self.badges.enforce_bounds();
            self.badges.epoch = self.badges.epoch.saturating_add(1);
        }
        // First-frame semantics restart here (see `queue_visible_badges`).
        self.badges.hint_pending = true;
        self.badges.seen_refresh = false;
        self.status = self.default_status();
        self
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

    /// Accepted palette-index generation (`0` = legacy `with_files`
    /// seeding; see `files_generation`).
    #[must_use]
    pub fn files_generation(&self) -> u64 {
        self.files_generation
    }

    /// Whether a palette-index worker generation is in flight.
    #[must_use]
    pub fn palette_indexing(&self) -> bool {
        self.palette_indexing
    }

    /// Whether the finished palette index was truncated by the
    /// walker's entry cap.
    #[must_use]
    pub fn files_truncated(&self) -> bool {
        self.files_truncated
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

    /// Whether the buffer has unsaved changes: whether the history
    /// tip is exactly the save point marked by `History::mark_saved`
    /// (construction, `open_file`, external reload, and each
    /// successful save mark it), so undo/redo back to the saved text
    /// reports clean again (B14) even though the buffer revision
    /// moved on.
    #[must_use]
    pub fn is_modified(&self) -> bool {
        !self.history.is_at_saved_point()
    }

    /// The path this buffer is bound to, if any.
    #[must_use]
    pub fn path(&self) -> Option<&PathBuf> {
        self.path.as_ref()
    }

    pub(crate) fn needs_edit_path(&self) -> bool {
        self.requires_edit_path && self.path.is_none()
    }

    /// Current status-line text.
    #[must_use]
    pub fn status(&self) -> &str {
        &self.status
    }
}
