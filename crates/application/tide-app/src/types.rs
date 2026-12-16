//! Core public types of the application layer: errors, the terminal-loop
//! action, and the (crate-internal) fuzzy-palette state.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use tide_buffer_api::BufferError;
use tide_history::HistoryError;
use tide_markdown_api::ParseError;
use tide_types::Revision;

/// How the app treats the bound path: Markdown files get the rich
/// Markdown renderer (and stay editable), everything else opens as
/// plain source with a line-number gutter. A code file is read-only
/// once it has contents (see `FileKind::is_read_only`); a brand-new
/// or empty code file is editable so it can be created at all (B09).
/// A Markdown file larger than `editor.max_markdown_bytes` also opens
/// as [`FileKind::Code`] (plain, no Markdown semantics, and read-only
/// because it is necessarily non-empty) — see `from_path_and_len`.
/// Image files (`svg`, `svgz`, `png`, …) are [`FileKind::Image`]:
/// always read-only, Preview by default, with `p` toggling to the
/// plain source view (SVG text only; rasters carry an empty buffer).
/// The Markdown size limit never applies to them (see
/// `from_path_and_len`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileKind {
    /// Rich Markdown rendering and normal editing.
    Markdown,
    /// Plain source rendering (line numbers, syntax hint, hard wrap).
    /// Editing is refused for a non-empty buffer only.
    Code,
    /// Opened image file: rendered preview by default, plain source
    /// view on toggle (`p`). Always read-only, in both views.
    Image,
}

impl FileKind {
    /// Classifies `path` by extension (case-insensitive).
    ///
    /// `None` (an unnamed buffer) is Markdown: the empty buffer starts
    /// as a Markdown scratch document. The Markdown extensions are
    /// `md`, `markdown`, `mdown`, `mkd`, `mdx`, `mdwn`, `mdtxt`,
    /// `mdtext` and `rmd`; the image extensions are `svg`, `svgz`,
    /// `png`, `jpg`, `jpeg`, `gif`, `webp` and `bmp`; a path with any
    /// other extension, or no extension at all, is [`FileKind::Code`].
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
        } else if ["svg", "svgz", "png", "jpg", "jpeg", "gif", "webp", "bmp"]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
        {
            Self::Image
        } else {
            Self::Code
        }
    }

    /// Effective kind for a buffer of `byte_len` bytes under the
    /// `editor.max_markdown_bytes` limit: a Markdown-classified path
    /// whose contents exceed the limit downgrades to
    /// [`FileKind::Code`] (plain layout, empty document, and — being
    /// non-empty — read-only via `is_read_only`). The limit applies
    /// when a file is loaded (`App::new`/`open_file`/external reload)
    /// and when configuration is (re)applied (`with_config`), not
    /// retroactively while a Markdown buffer grows by typing.
    pub(crate) fn from_path_and_len(
        path: Option<&Path>,
        byte_len: usize,
        max_markdown_bytes: usize,
    ) -> Self {
        // Image kind wins before the Markdown-limit downgrade: the
        // limit only ever downgrades Markdown-classified paths
        // (`exceeds_markdown_limit` already requires Markdown), so an
        // oversized `.svg`/raster stays Image regardless of length.
        if Self::from_path(path) == Self::Image {
            return Self::Image;
        }
        if Self::exceeds_markdown_limit(path, byte_len, max_markdown_bytes) {
            Self::Code
        } else {
            Self::from_path(path)
        }
    }

    /// Whether `path` classifies as Markdown and `byte_len` exceeds
    /// `max_markdown_bytes`. A limit of `0` means "no limit" here
    /// defensively: validated configurations never contain `0`
    /// (`tide-config-model` rejects it), so this only guards a
    /// programmatically assembled, unvalidated `Config` from
    /// blanketing every file into plain read-only mode.
    #[must_use]
    pub(crate) fn exceeds_markdown_limit(
        path: Option<&Path>,
        byte_len: usize,
        max_markdown_bytes: usize,
    ) -> bool {
        max_markdown_bytes > 0
            && byte_len > max_markdown_bytes
            && Self::from_path(path) == Self::Markdown
    }

    /// Whether a buffer of this kind holding `byte_len` bytes refuses
    /// edits. Markdown is always editable. Code is read-only only
    /// when non-empty (B09): an empty/new code file (`tide todo.txt`,
    /// `tide Makefile`) can be typed into and saved — creating the
    /// file — while an existing code file with contents stays the
    /// deliberate read-only plain-source view. Image is **always**
    /// read-only, at any length and in both views (Preview and
    /// Source): the `p` toggle must never enable editing, and a
    /// raster's empty buffer must not become editable either.
    #[must_use]
    pub(crate) fn is_read_only(self, byte_len: usize) -> bool {
        match self {
            Self::Markdown => false,
            Self::Code => byte_len > 0,
            Self::Image => true,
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

/// Which flow opened the new-file / Save-As prompt (`newfile`
/// module): `Ctrl+N` asks for a brand-new file, `Ctrl+S` on an
/// unnamed buffer asks where to save it. Both share one prompt
/// state and one confirm path; the kind only records the entry
/// chord (and discriminates the `Ctrl+N` unsaved-changes guard,
/// which applies to rebinding away from a named file but not to
/// saving an unnamed scratch buffer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NewFilePromptKind {
    /// `Ctrl+N`: create and bind a new file.
    New,
    /// `Ctrl+S` on an unnamed buffer: name and save it.
    SaveAs,
}

/// Modal new-file / Save-As prompt state (plan §1.3): the single
/// editable line of path text being confirmed, prefilled with
/// `<explorer-root>/untitled.md` (or `./untitled.md` with no
/// explorer wired). Rendering of this prompt is a follow-up slice
/// (see `view`); the state already claims keys like the palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NewFileState {
    /// Path text typed so far (prefilled; Backspace edits from the
    /// end, printable characters append).
    pub(crate) query: String,
    /// Which flow opened the prompt.
    pub(crate) kind: NewFilePromptKind,
}

/// Modal help-overlay state (F1; `help`
/// module): the static keymap is a compile-time table, so the state
/// is only the selection window (outline-style paging).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct HelpState {
    /// Selected row index into the help table.
    pub(crate) selected: usize,
    /// First visible row index.
    pub(crate) scroll_offset: usize,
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
/// string); implementations launch it as a single argv entry and
/// report launch failure as `Err(message)` so the app can show it on
/// the status line instead of claiming the link is opening (B07).
pub type LinkOpener = std::sync::Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Maximum accepted length (in bytes/chars) of a `data:` image
/// destination this app will queue for decoding (6 MiB). The app
/// forwards the raw URI string to the loader (see [`ImageSource`]),
/// so this bound caps the memory a single destination can pin in
/// the buffer/parse/cache before the loader's own decoded-size cap
/// (`tide-image`'s 4 MiB `MAX_DATA_URI_BYTES`) runs. 6 MiB covers
/// the worst-case base64 expansion of a 4 MiB payload
/// (4 MiB × 4/3 ≈ 5.6 MiB) plus the `data:…;base64,` header, so a
/// URI the decoder would accept is never pre-rejected here solely
/// for wrapping.
pub(crate) const MAX_DATA_URI_CHARS: usize = 6 * 1024 * 1024;

/// Where a block image's pixels come from, as seen by the app layer.
///
/// `Data` carries the **raw** `data:` URI string exactly as written
/// in the document. This is the layering decision of
/// `docs/plans/svg-support.md` §2.5: `tide-app` must not depend on
/// the `tide-image` provider crate, so it performs no base64 or
/// percent decoding of its own — the composition root (bootstrap,
/// which may depend on `tide-image`) decodes the URI with
/// `tide_image::decode_data_uri` (size-capped) behind the
/// [`ImageLoader`] closure and hands the payload bytes/mime to
/// `load_scaled_bytes_with_background`. The alternative sketched in
/// the plan, `Data { bytes, mime }`, would force a base64/percent
/// decoder into the app layer (duplicating `tide-image`'s capped
/// decoder) or a provider dependency the layering rules forbid;
/// carrying the raw URI keeps all parsing in the provider and lets
/// the app cache key hash/compare the URI string directly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageSource {
    /// A resolved local filesystem path.
    Path(PathBuf),
    /// A raw `data:` URI destination (see the type docs above).
    Data {
        /// The destination exactly as written (`data:image/…,…`).
        uri: String,
    },
}

/// Block-image loader: receives an [`ImageSource`] plus the maximum
/// pixel dimensions to fit inside, and returns decoded RGBA pixels.
/// Wired by the composition root so the app layer never depends on
/// a concrete image-decoding crate.
pub type ImageLoader = std::sync::Arc<
    dyn Fn(&ImageSource, u32, u32) -> Result<tide_render_model::DecodedPixels, String>
        + Send
        + Sync,
>;

/// Single-directory lister owned by the composition root (bootstrap):
/// given a directory path, returns its direct-children listing or a
/// displayable error string. The app layer never picks a provider
/// (walker/VFS); it only names this closure type and the request/result
/// carriers below, so no provider types leak into its public API.
/// Workers are owned by the CLI: the app mints request ids, queues
/// [`DirListingRequest`]s in its outbox, and applies
/// [`DirListingResult`]s coming back on the UI thread.
pub type DirLister = std::sync::Arc<
    dyn Fn(&std::path::Path) -> Result<tide_explorer::DirListing, String> + Send + Sync,
>;

/// One queued directory-listing request (app outbox → worker).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirListingRequest {
    /// Monotonic per-app request id (never 0); a completion whose id
    /// does not match the node's pending id is stale and dropped.
    pub request_id: u64,
    /// Directory to list (a tree root or a directory node path).
    pub path: PathBuf,
}

/// One completed directory listing (worker → app). `Err` carries the
/// lister/provider error string (mapped in bootstrap).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirListingResult {
    /// Id echoed from the originating [`DirListingRequest`].
    pub request_id: u64,
    /// Directory that was listed.
    pub path: PathBuf,
    /// Listing on success, provider error message on failure.
    pub result: Result<tide_explorer::DirListing, String>,
}

/// One queued off-thread render request (app outbox → worker;
/// `docs/architecture/off-thread.md` §2.3). The app owns ids, the
/// depth-1 outbox and stale-drop apply; the CLI owns the worker
/// thread and pump; bootstrap owns the worker loop and concrete
/// service. Only Tide-owned/domain types ride here — no provider
/// types enter the app's public API. Production `refresh` mints
/// one only on the eligible path (doc §3.2: offload enabled by the
/// composition root, source ≥512 KiB, Markdown, revision changed,
/// lag gate clear; §3.5 slice 3 removed the image gate — the
/// shared [`ImageResolver`](crate::ImageResolver) rides along so
/// the worker resolves block images off-thread).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderRequest {
    /// Monotonic per-app request id (never 0); a completion whose id
    /// does not match the pending render's id is stale and dropped
    /// (the `next_dir_listing_id` rule).
    pub request_id: u64,
    /// Buffer revision the snapshot was taken at.
    pub revision: Revision,
    /// Source snapshot at `revision` (the `cached_source` `Arc`;
    /// shared with the sync path, never re-copied).
    pub source: Arc<str>,
    /// Cursor byte offset, as layout receives it on the sync path.
    pub cursor: Option<usize>,
    /// Layout inputs (width/tab/padding/plain/reveal/collapsed/
    /// selection/search/image mode). Since §3.5 slice 3 the
    /// `images` map is left exactly as submitted (offload
    /// submission carries no pixels — the worker fills it from
    /// `image_resolver` against its freshly parsed document,
    /// mirroring the sync path).
    pub options: tide_layout::LayoutOptions,
    /// Shared block-image resolver (loader + decode cache), cloned
    /// from the app at submission (§3.5 slice 3): the SAME instance
    /// the app's synchronous refreshes use, so worker-side
    /// resolution hits the same cache. `None` when no loader is
    /// wired — the worker then lays out without pixels exactly
    /// like the no-loader sync path (every block image a card).
    pub image_resolver: Option<Arc<crate::images::ImageResolver>>,
    /// Syntax epoch at submission; a result landing under a
    /// different epoch is stale (§3.3).
    pub syntax_epoch: u64,
    /// Bound document path snapshot at submission: relative block
    /// image destinations resolve against its parent worker-side
    /// (§3.5 slice 3), captured here so the worker never needs a
    /// live `App` reference.
    pub bound_path: Option<PathBuf>,
    /// Scroll line at submission (windowed-hull input, §4.2;
    /// ignored in v1).
    pub scroll_line: usize,
    /// Body rows at submission (windowed-hull input, §4.2;
    /// ignored in v1).
    pub body_rows: usize,
}

/// The derived views one off-thread render produced (worker → app).
/// `document`/`model`/`source_index` are swapped into the app
/// together on apply, extending `refresh`'s existing "(model,
/// index) replaced only here, together" invariant (§3.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderOutcome {
    /// Document parsed from the request snapshot.
    pub document: tide_document::Document,
    /// Layout of `document` under the request options.
    pub model: tide_render_model::RenderModel,
    /// Hit-test index built worker-side from `model` (kills the
    /// per-refresh UI-thread index build, doc §1 cost (e)).
    pub source_index: tide_hit_test::SourceIndex,
    /// Per-unit height index (post-2c-App-wiring, §4.2); always
    /// `None` from the slice-1 worker (full-layout path).
    pub height_index: Option<tide_layout::HeightIndex>,
}

/// One completed off-thread render (worker → app). `Err` carries a
/// displayable message (`"parse failed: …"` / `"render panicked"`);
/// the app then falls back to a synchronous refresh (§3.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderResult {
    /// Id echoed from the originating [`RenderRequest`].
    pub request_id: u64,
    /// Revision echoed from the originating request.
    pub revision: Revision,
    /// Derived views on success, failure message otherwise.
    pub result: Result<RenderOutcome, String>,
}

/// Cumulative off-thread render counters (for tests/diagnostics;
/// doc §2.3). The sync caches keep their own stats
/// (`parse_cache_stats`/`layout_cache_stats` mean "sync cache"
/// once offload is live, §2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RenderStats {
    /// Requests minted by `submit_render`.
    pub submitted: u64,
    /// Results accepted and swapped in.
    pub applied: u64,
    /// Results dropped as stale (no pending render, id/revision
    /// mismatch, or width/epoch moved during flight).
    pub dropped_stale: u64,
    /// Worker-`Err` synchronous fallbacks (the §3.3 recompute after
    /// a failed off-thread render).
    pub forced_sync: u64,
}

/// Bookkeeping for the one render currently in flight (doc §3.1).
/// `submitted_status` is the status line as written by
/// `submit_render`; apply preserves a caller's transient status
/// that replaced it meanwhile (§3.3, fact 7: `refresh` clobbers
/// status unconditionally, so a late apply must not).
#[derive(Debug, Clone)]
pub(crate) struct PendingRender {
    /// Minted request id awaiting its result.
    pub(crate) request_id: u64,
    /// Buffer revision the request snapshot was taken at.
    pub(crate) revision: Revision,
    /// Layout width at submission; a resize during flight drops
    /// the result (§3.3).
    pub(crate) width: usize,
    /// Syntax epoch at submission (§3.3).
    pub(crate) syntax_epoch: u64,
    /// Badge-state epoch at submission: a badge fetch landing
    /// during flight changes pill widths, so the result is stale
    /// and dropped like a syntax-epoch move (§3.3).
    pub(crate) badge_epoch: u64,
    /// Submission time, for the 150 ms lag budget (§3.6).
    pub(crate) submitted_at: Instant,
    /// Status text written by `submit_render` (§3.3).
    pub(crate) submitted_status: String,
}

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
