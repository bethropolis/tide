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

pub use tide_app::{
    Action, AppError, BadgeFetchData, BadgeFetchKind, BadgeRequest, BadgeResult, BadgesMode,
    DirLister, DirListingRequest, DirListingResult, HighlightRequest, HighlightResult, ImageLoader,
    ImageResolver, ImageSource, RenderOutcome, RenderRequest, RenderResult, RenderStats,
    default_badge_cache_path, load_badge_cache,
};
pub use tide_session::{Session, default_session_path};
pub use tide_terminal_crossterm::CrosstermTerminal;
pub use tide_theme::Theme;
pub use tide_vcs_api::{VcsRequest, VcsResponse};
pub use tide_workspace::{Workspace, default_workspace_path};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use tide_app::App as TideApp;
use tide_buffer_crop::CropBuffer;
use tide_clipboard_api::MemoryClipboard;
use tide_clipboard_arboard::ArboardClipboard;
use tide_explorer::{DirListing, DirTruncation, ListingEntry};
use tide_markdown_api::{CachingParser, MarkdownParser};
use tide_markdown_pulldown::PulldownParser;
use tide_search_nucleo::NucleoFuzzyMatcher;
use tide_syntax_syntect::SyntectHighlighter;
use tide_vfs_api::{DirEntry, VirtualFileSystem};
use tide_vfs_std::StdFileSystem;
use tide_walker_api::{WalkEntry, WalkOptions, Walker};
use tide_walker_ignore::IgnoreWalker;
use tide_watch_notify::NotifyWatcher;

/// The concrete editor application type produced by bootstrap.
pub type EditorApp = TideApp<CropBuffer, PulldownParser>;

/// Whether startup phase tracing is enabled (`TIDE_TRACE_STARTUP`
/// set and not `"0"`). Phase 0 of the performance plan
/// (`docs/plans/performance.md`): when enabled, bootstrap and the CLI
/// log per-phase timings to stderr via `tracing`
/// (target `tide_startup`) so startup regressions are attributable
/// (workspace restore, file read, parse/layout, explorer walk,
/// clipboard, terminal, first draw) without a profiler.
#[must_use]
pub fn startup_tracing_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED
        .get_or_init(|| std::env::var_os("TIDE_TRACE_STARTUP").is_some_and(|value| value != "0"))
}

/// Accumulates startup phase timings for [`startup_tracing_enabled`];
/// `mark` logs the named phase's duration and the time since the
/// previous mark. A no-op when tracing is disabled. Used by the CLI
/// for the phases outside the composition root (config, terminal,
/// first draw).
pub struct StartupPhases {
    enabled: bool,
    last: Instant,
}

impl Default for StartupPhases {
    fn default() -> Self {
        Self::new()
    }
}

impl StartupPhases {
    pub fn new() -> Self {
        Self {
            enabled: startup_tracing_enabled(),
            last: Instant::now(),
        }
    }

    pub fn mark(&mut self, phase: &'static str) {
        if self.enabled {
            let now = Instant::now();
            tracing::info!(
                target: "tide_startup",
                phase,
                elapsed_ms = now.duration_since(self.last).as_millis() as u64,
                "startup phase"
            );
            self.last = now;
        }
    }
}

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
/// root is chosen by [`initial_explorer_root`]: a directory argument
/// roots the explorer there and opens an empty buffer, a file argument
/// opens that file and roots the explorer at its parent, and no argument
/// starts with an empty buffer rooted at the current directory. The
/// workspace keeps saved roots that still exist and makes the startup
/// root primary (see `resolve_workspace`).
pub fn build_app_with_config(
    path: Option<PathBuf>,
    config: tide_config_model::Config,
    width: u16,
    height: u16,
) -> Result<EditorApp, AppError> {
    build_app_with_graphics(path, config, width, height, false)
}

/// Builds the editor with high-resolution images for native graphics.
pub fn build_app_with_graphics(
    path: Option<PathBuf>,
    config: tide_config_model::Config,
    width: u16,
    height: u16,
    native_images: bool,
) -> Result<EditorApp, AppError> {
    let mut phases = StartupPhases::new();
    let root = initial_explorer_root(path.as_deref());
    let path = path.filter(|path| !path.is_dir());
    // An unavailable workspace file means the startup root stands alone.
    let restored_workspace =
        tide_workspace::load_restored_workspace(&tide_workspace::default_workspace_path())
            .ok()
            .flatten();
    let workspace = resolve_workspace(restored_workspace, &root, |p| p.exists());
    phases.mark("workspace_restore");
    let text = match &path {
        Some(p) => initial_file_text(p)?,
        None => String::new(),
    };
    phases.mark("initial_file_read");
    let buffer = CropBuffer::from_text(text);
    // `editor.svg_background`, parsed here (before `config` is moved
    // into the app builder chain below) and captured by the image
    // loader closure: `"theme"` preserves SVG alpha, other values
    // bake an opaque background in the rasterizer. Parsing reuses
    // `tide_image::SvgBackground::parse`; validation in
    // `tide-config-model` is the gatekeeper for loaded configs, so a
    // parse failure here means an unvalidated programmatic `Config`
    // — document and fall back to theme rather than guessing a colour.
    let svg_background = tide_image::SvgBackground::parse(&config.editor.svg_background)
        .unwrap_or(tide_image::SvgBackground::Theme);
    // Badges (plan §4, Phase B): capture the `[badges]` policy before
    // `config` moves into the builder chain, load the disk cache to
    // seed stale-while-revalidate specs (corrupt/missing → empty,
    // never a startup failure), and resolve the per-workspace mode
    // override from the restored workspace.
    let badges_config = config.badges.clone();
    let badge_cache_path = default_badge_cache_path();
    let badge_seed = load_badge_cache(&badge_cache_path);
    let workspace_badges_mode = workspace.badges_mode().map(str::to_string);
    let workspace_path = tide_workspace::default_workspace_path();
    // ONE shared image resolver for the app thread and the render
    // worker (off-thread doc §3.5 slice 3): the app holds this
    // `Arc` and clones it onto every render request, so worker-side
    // resolution hits the same loader + decode cache instead of a
    // divergent per-thread cache.
    let image_resolver = Arc::new(
        ImageResolver::new(image_loader(svg_background, native_images))
            .with_native_graphics(native_images),
    );
    let app = TideApp::new_file_editor(
        buffer,
        pulldown_parser_for_badges(&badges_config),
        path,
        width,
        height,
    )?
    .with_config(config)
    .with_workspace(workspace)
    // Before the highlighter is wired: its construction-time refresh must
    // already take the background path, not highlight synchronously.
    .with_async_highlight(true)
    .with_syntax_highlighter(Arc::new(syntax_highlighter()))
    .with_fuzzy_matcher(Arc::new(fuzzy_matcher()))
    // Block-image decoding (tide-image behind the app's injected
    // loader): local files and `data:` URIs, scaled to the app's
    // target; failures surface as Err and the app falls back to
    // a card. `Data` sources arrive as the raw URI (the app
    // never parses payloads — layering, see `ImageSource` in
    // tide-app): decode them here with tide-image's capped
    // `decode_data_uri`, then rasterize the payload bytes with
    // the decoded mime as the format hint. SVGs are composited
    // over the configured `svg_background` above (theme = alpha
    // preserved; raster paths unaffected).
    .with_image_resolver(image_resolver);
    // External-link opener (unix only): spawn the platform opener
    // (`open` on macOS, `xdg-open` elsewhere — B07) with the URL as a
    // single argv entry, never through a shell; spawn failure is
    // reported back so the status line does not claim success.
    // Non-unix targets leave the app's default opener (`None`)
    // untouched.
    #[cfg(unix)]
    let app = app.with_link_opener(Arc::new(|url: &str| open_external_link(url)));
    phases.mark("app_build_parse_layout");
    // Startup listing is root-only (lazy explorer, doc §2.8): one
    // level, capped with a cap+1 probe, so the first frame never
    // waits on a whole-tree walk of a huge cwd. Directory children
    // are `Unloaded`; expanding one queues an async listing the CLI
    // worker runs via [`dir_lister`]. Until the background palette
    // index lands, the palette only offers root-level files.
    let app = match rebuild_explorer_root_only(&root) {
        Some((tree, files)) => app
            .with_explorer(tree)
            .with_explorer_open(true)
            .with_files(files),
        None => app,
    };
    phases.mark("explorer_root_listing");
    // Clipboard: probe the system backend up front (once — it used
    // to be constructed twice); when it exists use arboard,
    // otherwise degrade to the in-memory clipboard so headless runs
    // still have working copy/cut/paste within the session (the
    // app's yank buffer remains as a further fallback).
    let probe = ArboardClipboard::new();
    let app = match (choose_clipboard(probe.is_ok()), probe) {
        (ClipboardChoice::Arboard, Ok(provider)) => app.with_clipboard(provider),
        _ => app.with_clipboard(MemoryClipboard::new()),
    };
    // Off-thread parse/layout (off-thread doc §6 slice 2): the
    // composition root is the only place provider/thread choices
    // are made, so production opts in here — last, after every
    // construction-time builder above has force-synced its model.
    // The capability default in the app stays off; eligibility
    // (≥512 KiB, Markdown, revision changed, lag gate; §3.5
    // slice 3 removed the image gate — the shared resolver
    // rides each request) is
    // the app's predicate, and the CLI pump spawns the worker
    // lazily on the first queued request.
    let app = app.with_render_offload(true);
    // Badges last (like render offload): policy + workspace override
    // + cache seed + toggle persistence path. The CLI pump spawns
    // the badge worker lazily on the first queued request.
    let app = app.with_badges(
        &badges_config,
        workspace_badges_mode.as_deref(),
        Some(badge_cache_path),
        badge_seed,
        Some(workspace_path),
    );
    phases.mark("clipboard");
    phases.mark("build_app_total");
    Ok(app)
}

/// The production block-image loader (tide-image behind the app's
/// injected closure): local files and `data:` URIs, scaled to the
/// caller's target; failures surface as `Err` and the resolver falls
/// back to a card. `Data` sources arrive as the raw URI (the app
/// never parses payloads — layering, see `ImageSource` in tide-app):
/// decode them here with tide-image's capped `decode_data_uri`, then
/// rasterize the payload bytes with the decoded mime as the format
/// hint. SVGs are composited over `svg_background` (theme = alpha
/// preserved; raster paths unaffected).
fn image_loader(svg_background: tide_image::SvgBackground, native_images: bool) -> ImageLoader {
    Arc::new(move |source, max_w, max_h| {
        let decoded = match source {
            ImageSource::Path(path) => tide_image::load_with_svg_viewport(
                path,
                max_w,
                max_h,
                svg_background,
                native_images,
            ),
            ImageSource::Data { uri } => tide_image::decode_data_uri(uri).and_then(|decoded| {
                tide_image::load_bytes_with_svg_viewport(
                    &decoded.data,
                    Some(&decoded.mime),
                    max_w,
                    max_h,
                    svg_background,
                    native_images,
                )
            }),
        };
        decoded
            .map(|image| tide_render_model::DecodedPixels {
                width: image.width,
                height: image.height,
                rgba: image.rgba,
            })
            .map_err(|err| err.to_string())
    })
}

/// Initial buffer text for the file bootstrap opens, by kind
/// (docs/plans/svg-support.md §2.6):
///
/// - raster images (`png`/`jpg`/`jpeg`/`gif`/`webp`/`bmp`): the
///   empty string — the payload is binary and is never read as
///   text; the app's Preview renders the file itself;
/// - `.svg`/`.svgz`: the XML text via `tide_image::read_svg_text`
///   (`.svgz` decompressed under tide-image's caps), so Source
///   view has the document while Preview rasterizes the file;
/// - everything else: `read_to_string`, as before.
///
/// A missing file yields an empty buffer (save creates it), as
/// before; any other failure is an `AppError::Io` naming the path.
/// The extension classification here mirrors the app's
/// `FileKind` image set — the initial read happens before an `App`
/// exists, and this composition root is where provider reads are
/// selected.
fn initial_file_text(path: &Path) -> Result<String, AppError> {
    match std::fs::metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(AppError::Io(format!("{}: {e}", path.display()))),
    }
    let extension = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let read = match extension.as_str() {
        "svg" | "svgz" => tide_image::read_svg_text(path).map_err(|err| err.to_string()),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => Ok(String::new()),
        _ => std::fs::read_to_string(path).map_err(|err| err.to_string()),
    };
    read.map_err(|err| AppError::Io(format!("{}: {err}", path.display())))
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

/// Explorer root for a fresh launch, derived from the startup path:
///
/// * `Some(dir)` for an existing directory: the directory itself.
/// * `Some(file)`: [`explorer_root`] — the file's parent, or the
///   current directory for a bare relative filename.
/// * `None` (no-arg launch): the current directory, falling back to
///   `"."` when it cannot be determined.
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

/// Outcome of one [`for_each_file_batch`] crawl.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileBatchStats {
    /// File paths handed to the batch callback.
    pub emitted: usize,
    /// Whether the entry cap cut the walk (detected with the
    /// cap+1 probe: the walker was asked for one entry past
    /// [`MAX_EXPLORER_WALK_ENTRIES`] and yielded it).
    pub truncated: bool,
}

/// Streams the palette file index under `root` to `on_batch` in
/// `batch_size`-sized, sorted batches (lazy-explorer doc §3.2,
/// slice S4). This is the one-shot + chunk implementation: one
/// capped full walk (the transient entry vector lives only on the
/// calling worker thread), directories filtered out, exactly as
/// the former `rebuild_explorer_and_files` derived its file list —
/// but the tree is never built or applied, and the files arrive
/// incrementally so the app can fill the palette in batches while
/// `App`'s generation check drops a superseded crawl's late
/// batches. The walk carries no depth cap (the 50k entry cap
/// bounds total work); ignore rules match the explorer walk.
///
/// `cancel` is polled before the walk and between batches (a
/// one-shot walk cannot be interrupted mid-crawl — that is the
/// optional streaming walker, slice S5); `on_batch` returning
/// `false` stops the crawl immediately (the CLI's sender returns
/// `false` when its receiver is gone or the crawl was cancelled).
/// A missing/unreadable root emits nothing. On walker error the
/// fallback is the historical single-level `list_dir` (its
/// non-directory entries, sorted — no ignore filtering).
pub fn for_each_file_batch(
    root: &Path,
    cancel: &Arc<AtomicBool>,
    batch_size: usize,
    on_batch: &mut dyn FnMut(Vec<PathBuf>) -> bool,
) -> FileBatchStats {
    for_each_file_batch_with(
        root,
        &file_system(),
        &walker(),
        cancel,
        batch_size,
        MAX_EXPLORER_WALK_ENTRIES,
        on_batch,
    )
}

/// Provider- and cap-parameterised core of [`for_each_file_batch`]
/// (cap is a parameter so the truncation probe is testable
/// without 50,000 files).
fn for_each_file_batch_with<F: VirtualFileSystem, W: Walker>(
    root: &Path,
    file_system: &F,
    walker: &W,
    cancel: &Arc<AtomicBool>,
    batch_size: usize,
    cap: usize,
    on_batch: &mut dyn FnMut(Vec<PathBuf>) -> bool,
) -> FileBatchStats {
    if cancel.load(Ordering::SeqCst) {
        return FileBatchStats {
            emitted: 0,
            truncated: false,
        };
    }
    if !file_system.exists(root) {
        return FileBatchStats {
            emitted: 0,
            truncated: false,
        };
    }
    // Cap+1 probe (doc §3.2): asking for one entry past the cap
    // distinguishes "exactly filled" from "truncated"; the extra
    // entry is dropped before the directory filter, preserving
    // today's semantics (the cap counts entries, dirs included).
    let options = WalkOptions::default().with_max_entries(cap + 1);
    let mut truncated = false;
    let mut files: Vec<PathBuf> = match walker.walk(root, &options) {
        Ok(mut entries) => {
            if entries.len() > cap {
                truncated = true;
                entries.truncate(cap);
            }
            entries
                .iter()
                .filter(|entry| !entry.is_dir())
                .map(|entry| entry.path.clone())
                .collect()
        }
        Err(_) => match file_system.list_dir(root) {
            Ok(entries) => entries
                .iter()
                .filter(|entry| !entry.is_dir())
                .map(|entry| entry.path.clone())
                .collect(),
            Err(_) => Vec::new(),
        },
    };
    // Ascending batches keep `App`'s sorted insert cheap and the
    // stream deterministic regardless of provider order (the
    // walker already yields `PathAscending`; the fallback does not).
    files.sort();
    files.dedup();
    let batch_size = batch_size.max(1);
    let mut emitted = 0;
    for chunk in files.chunks(batch_size) {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        emitted += chunk.len();
        if !on_batch(chunk.to_vec()) {
            break;
        }
    }
    FileBatchStats { emitted, truncated }
}

/// Upper bound on entries in any single directory listing: the
/// synchronous startup root listing and every async [`dir_lister`]
/// result share this one cap (lazy-explorer doc §2.8; the rename of
/// the former root-only constant, same value).
pub(crate) const MAX_DIR_LISTING_ENTRIES: usize = 5_000;

/// Walk options for the synchronous startup root listing: depth 1
/// (direct children only) requesting one entry past the cap
/// (`MAX_DIR_LISTING_ENTRIES + 1`) so a full result can be told
/// apart from an exact fit — the cap+1 truncation probe (§2.8).
/// Ignore rules match the full walk.
#[must_use]
pub(crate) fn root_only_walk_options(cap: usize) -> WalkOptions {
    WalkOptions::default()
        .with_max_depth(1)
        .with_max_entries(cap + 1)
}

/// Sorts `entries` directories-first (the explorer's sibling key)
/// and truncates to `cap`. With `exact` the omitted count is known
/// exactly (`Truncated { omitted: Some(n) }`, async listings, whose
/// walks carry no entry cap); without it the count is unknown
/// (`Truncated { omitted: None }`, the synchronous root probe).
fn truncate_listing(mut entries: Vec<ListingEntry>, cap: usize, exact: bool) -> DirListing {
    tide_explorer::sort_listing_entries(&mut entries);
    if entries.len() > cap {
        let omitted = exact.then_some(entries.len() - cap);
        entries.truncate(cap);
        DirListing {
            entries,
            truncation: DirTruncation::Truncated { omitted },
        }
    } else {
        DirListing {
            entries,
            truncation: DirTruncation::Complete,
        }
    }
}

/// Direct-children listing of `target` mapped from walk entries:
/// only entries whose parent is exactly `target` are kept.
fn listing_from_walk_entries(
    entries: &[WalkEntry],
    target: &Path,
    cap: usize,
    exact: bool,
) -> DirListing {
    let entries = entries
        .iter()
        .filter(|entry| entry.path.parent() == Some(target))
        .map(|entry| ListingEntry {
            path: entry.path.clone(),
            is_dir: entry.is_dir(),
        })
        .collect();
    truncate_listing(entries, cap, exact)
}

/// Direct-children listing mapped from a single-level VFS listing
/// (the walker-error fallback; the full vector is in hand, so the
/// omitted count is exact).
fn listing_from_dir_entries(entries: &[DirEntry], cap: usize) -> DirListing {
    let entries = entries
        .iter()
        .map(|entry| ListingEntry {
            path: entry.path.clone(),
            is_dir: entry.is_dir(),
        })
        .collect();
    truncate_listing(entries, cap, true)
}

/// Builds only the root level of the explorer tree + palette file
/// list under `root`: the fast synchronous startup listing
/// (lazy-explorer doc §2.8). The tree is built via
/// `ExplorerTree::from_listing`, so directory children are
/// `Unloaded` (expanded on demand through [`dir_lister`]) and a
/// filled cap probe surfaces as `Truncated { omitted: None }`.
/// The palette seed is the non-directory entries among the kept
/// root entries.
pub fn rebuild_explorer_root_only(
    root: &Path,
) -> Option<(tide_explorer::ExplorerTree, Vec<PathBuf>)> {
    build_explorer_root_listing(root, &file_system(), &walker(), MAX_DIR_LISTING_ENTRIES)
}

/// Provider-parameterised core of [`rebuild_explorer_root_only`]
/// (cap is a parameter so truncation is testable without 5,000
/// files). Returns `None` when `root` does not exist or neither
/// the walk nor the single-level fallback can list it.
fn build_explorer_root_listing<F: VirtualFileSystem, W: Walker>(
    root: &Path,
    file_system: &F,
    walker: &W,
    cap: usize,
) -> Option<(tide_explorer::ExplorerTree, Vec<PathBuf>)> {
    if !file_system.exists(root) {
        return None;
    }
    let options = root_only_walk_options(cap);
    let listing = match walker.walk(root, &options) {
        Ok(entries) => listing_from_walk_entries(&entries, root, cap, false),
        Err(_) => {
            let entries = file_system.list_dir(root).ok()?;
            listing_from_dir_entries(&entries, cap)
        }
    };
    let files = listing
        .entries
        .iter()
        .filter(|entry| !entry.is_dir)
        .map(|entry| entry.path.clone())
        .collect();
    Some((
        tide_explorer::ExplorerTree::from_listing(
            root.to_path_buf(),
            &listing.entries,
            listing.truncation,
        ),
        files,
    ))
}

/// The concrete single-directory lister for a tree rooted at
/// `root` (lazy-explorer doc §2.8): an `IgnoreWalker` +
/// `StdFileSystem` closure the CLI's listing worker runs off the
/// UI thread. Provider selection stays here in the composition
/// root; the app only names the [`DirLister`] contract.
#[must_use]
pub fn dir_lister(root: PathBuf) -> DirLister {
    let walker = walker();
    let file_system = file_system();
    Arc::new(move |target: &Path| {
        list_single_dir_with_cap(
            &root,
            target,
            &file_system,
            &walker,
            MAX_DIR_LISTING_ENTRIES,
        )
    })
}

/// Root-anchored single-directory listing (doc §2.8): walk from
/// the tree `root` (not from `target`, whose own ignore stack
/// would lose root rules such as a root `.gitignore` entry
/// `src/gen/`) with `max_depth` reaching exactly `target`'s
/// direct children, then keep only entries whose parent is
/// `target`. The walker runs with `parents(false)` (its hardcoded
/// default), so ignore files above the tree root are never
/// consulted — results depend only on the tree under `root`.
/// Unreadable subdirectories below the root are skipped by the
/// walker itself (B11); only a root/target that cannot be listed
/// at all fails. On walker error the fallback is a single-level
/// `StdFileSystem::list_dir(target)` with no ignore filtering
/// (parity with the historical fallback); its error becomes the
/// `Err` string. The walk carries no entry cap, so truncation
/// after the directories-first sort reports an exact omitted
/// count.
fn list_single_dir_with_cap<F: VirtualFileSystem, W: Walker>(
    root: &Path,
    target: &Path,
    file_system: &F,
    walker: &W,
    cap: usize,
) -> Result<DirListing, String> {
    // A missing target (deleted since the request queued, or a
    // missing root) is an error, not an empty listing: the
    // root-anchored walk itself would succeed and filter to
    // nothing, which would silently read as "empty dir".
    if !file_system.exists(target) {
        return Err(format!("not found: {}", target.display()));
    }
    // A target outside `root` should not happen via the app
    // (watcher requests are root-scoped too); fall back to walking
    // the target directly at depth 1 — a documented divergence
    // (that target's own ignore stack, not the root's, applies).
    let (walk_root, max_depth) = match target.strip_prefix(root) {
        Ok(rel) => (root.to_path_buf(), rel.components().count() + 1),
        Err(_) => (target.to_path_buf(), 1),
    };
    let options = WalkOptions::default().with_max_depth(max_depth);
    match walker.walk(&walk_root, &options) {
        Ok(entries) => Ok(listing_from_walk_entries(&entries, target, cap, true)),
        Err(_) => {
            let entries = file_system
                .list_dir(target)
                .map_err(|error| error.to_string())?;
            Ok(listing_from_dir_entries(&entries, cap))
        }
    }
}

/// Worker loop for directory listings (doc §2.2/§2.3): receives
/// requests one at a time (a single worker thread, so at most one
/// listing executes at a time), runs the lister, and sends each
/// result back. Exits when the request sender is dropped (CLI
/// shutdown) or a result send fails (the CLI dropped its
/// receiver). Each lister call is wrapped in `catch_unwind`, so a
/// panicking provider becomes an `Err("lister panicked")` result
/// for that directory instead of a dead worker and a permanently
/// `Loading` node.
pub fn dir_listing_worker_loop(
    requests: std::sync::mpsc::Receiver<DirListingRequest>,
    results: std::sync::mpsc::Sender<DirListingResult>,
    lister: DirLister,
) {
    while let Ok(request) = requests.recv() {
        let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            lister(&request.path)
        })) {
            Ok(result) => result,
            Err(_) => Err("lister panicked".to_owned()),
        };
        let send_failed = results
            .send(DirListingResult {
                request_id: request.request_id,
                path: request.path,
                result,
            })
            .is_err();
        if send_failed {
            break;
        }
    }
}

/// Off-thread render service (off-thread doc §2.2): the worker-side
/// owner of the parse/layout caches. `P` is concrete at the CLI call
/// site (`PulldownParser` via [`render_service`]) — concreteness is
/// allowed here in the composition root, while `tide-app` stays
/// provider-free behind its `MarkdownParser` generic.
///
/// A single worker thread owns this service mutably, so
/// `LayoutCache` (an `&mut self` API, not thread-safe) needs no
/// `Mutex`; `CachingParser` is `&self`/lock-shaped and its inner
/// parse runs outside its lock. Results are deterministic in
/// (source, revision, options, epoch, `P`), so the worker path and
/// the app's synchronous fallback yield identical output — only
/// hit/miss stats split (the app's counters keep meaning "sync
/// cache"). Since §3.5 slice 3 the worker also resolves block
/// images: the shared resolver rides each [`RenderRequest`] (cloned
/// from the app at submission — the same loader+cache instance the
/// sync path uses), and `render` fills `options.images` from it
/// against the freshly parsed document and the request's
/// `bound_path` snapshot, mirroring the sync path exactly. This
/// service's own `images` field is only a fallback for direct
/// `render` callers that hand-build requests without a resolver;
/// production requests always carry one (or `None` when the app has
/// no loader wired, which lays out card-only exactly like sync).
/// A panicking decode is caught by [`render_worker_loop`]'s
/// per-request `catch_unwind` → `Err` → the app's sync fallback.
pub struct RenderService<P: MarkdownParser> {
    parser: CachingParser<P>,
    layout_cache: tide_layout::LayoutCache,
    syntax: Option<Arc<dyn tide_syntax_api::SyntaxHighlighter>>,
    images: Option<Arc<ImageResolver>>,
}

impl<P: MarkdownParser> RenderService<P> {
    /// Builds a service over `parser` (wrapped in a caching layer)
    /// and an optional syntax highlighter. No fallback image
    /// resolver: requests resolve through their own carried
    /// resolver (see [`RenderService::with_image_resolver`] for
    /// direct callers).
    #[must_use]
    pub fn new(parser: P, syntax: Option<Arc<dyn tide_syntax_api::SyntaxHighlighter>>) -> Self {
        Self {
            parser: CachingParser::new(parser),
            layout_cache: tide_layout::LayoutCache::new(),
            syntax,
            images: None,
        }
    }

    /// Sets the fallback shared image resolver for hand-built
    /// requests that carry none (builder style). A resolver on the
    /// request itself always wins.
    #[must_use]
    pub fn with_image_resolver(mut self, resolver: Arc<ImageResolver>) -> Self {
        self.images = Some(resolver);
        self
    }

    /// Runs one render request: parse (or the empty document for
    /// plain-text options, mirroring the app's sync path), lay out
    /// through the worker-owned cache, and build the hit-test index
    /// — the same derived views `refresh` builds synchronously.
    /// Parse failures map to `"parse failed: …"`.
    pub fn render(&mut self, request: &RenderRequest) -> Result<RenderOutcome, String> {
        let document = if request.options.plain_text {
            tide_document::Document::new(request.revision)
        } else {
            self.parser
                .parse_cached(&request.source, request.revision)
                .map_err(|err| format!("parse failed: {err}"))?
        };
        // Worker-side image resolution (§3.5 slice 3), mirroring
        // the app sync path's `options.images` assignment: plain
        // documents and Card mode get no pixels; otherwise the
        // request's shared resolver (else this service's fallback)
        // resolves the whole freshly parsed document against the
        // request's bound-path snapshot at the layout width. No
        // resolver at all = the no-loader sync path (empty map,
        // every block image a card).
        let mut options = request.options.clone();
        options.images = if options.plain_text
            || options.image_mode == tide_layout::LayoutImageMode::Card
        {
            std::collections::HashMap::new()
        } else if let Some(resolver) = request.image_resolver.as_ref().or(self.images.as_ref()) {
            resolver.resolve(
                &document,
                0..document.blocks.len(),
                request.bound_path.as_deref(),
                u32::try_from(options.width).unwrap_or(u32::MAX),
            )
        } else {
            std::collections::HashMap::new()
        };
        let model = self.layout_cache.layout_cached(
            &document,
            &request.source,
            request.cursor,
            options,
            self.syntax.as_deref(),
            request.syntax_epoch,
        );
        let source_index = tide_hit_test::SourceIndex::build(&model);
        Ok(RenderOutcome {
            document,
            model,
            source_index,
            height_index: None,
        })
    }
}

/// The app-side pulldown parser for a badges config snapshot: badge
/// URLs are recognised under the configured `[badges] endpoint`
/// host (falling back to the default shields host for an invalid
/// endpoint, matching the fetch policy's treatment). The same
/// construction is used for the app parser and the render worker
/// so both parse identically.
fn pulldown_parser_for_badges(config: &tide_config_model::BadgesConfig) -> PulldownParser {
    let host = config
        .endpoint_host()
        .unwrap_or_else(|| tide_badge::DEFAULT_ENDPOINT_HOST.to_owned());
    PulldownParser::new().with_endpoint_host(host)
}

/// The concrete render service for the CLI's render worker:
/// pulldown parsing + syntect highlighting, selected here. Block
/// images need no wiring here (§3.5 slice 3): the shared resolver
/// rides each request from the app (the same instance
/// `build_app_with_config` wired in), so this zero-arg
/// constructor — the CLI pump's spawn site — stays correct.
#[must_use]
pub fn render_service() -> RenderService<PulldownParser> {
    render_service_with_badges_config(&tide_config_model::BadgesConfig::default())
}

/// [`render_service`] over a badges config snapshot: the worker's
/// parser recognises badges under the configured endpoint host,
/// exactly like the app parser built by
/// [`pulldown_parser_for_badges`] in `build_app_with_config`.
/// Callers that hold the config snapshot should prefer this so
/// the worker and app parsers cannot diverge on badge recognition.
#[must_use]
pub fn render_service_with_badges_config(
    config: &tide_config_model::BadgesConfig,
) -> RenderService<PulldownParser> {
    RenderService::new(
        pulldown_parser_for_badges(config),
        Some(Arc::new(syntax_highlighter())),
    )
}

/// [`render_service`] with an explicit fallback image resolver,
/// for direct callers hand-building requests without one.
#[must_use]
pub fn render_service_with_image_resolver(
    resolver: Arc<ImageResolver>,
) -> RenderService<PulldownParser> {
    render_service().with_image_resolver(resolver)
}

/// Worker loop for off-thread renders (doc §2.2/§5): receives
/// requests one at a time (a single worker thread, so at most one
/// job executes at a time), coalesces to the newest queued request
/// (a superseded snapshot strictly supersedes, §3.4 — waste is
/// bounded to the one running job), runs each job under
/// `catch_unwind` so a panicking parser/layout becomes an
/// `Err("render panicked")` result instead of a dead worker, and
/// sends each result back. Exits when the request sender is
/// dropped (CLI shutdown) or a result send fails (the CLI dropped
/// its receiver). A panic *outside* a job kills the thread; the
/// CLI pump then sees `Disconnected`, drops its handles, and
/// respawns on the next submit.
pub fn render_worker_loop<P: MarkdownParser>(
    requests: std::sync::mpsc::Receiver<RenderRequest>,
    results: std::sync::mpsc::Sender<RenderResult>,
    mut service: RenderService<P>,
) {
    while let Ok(mut request) = requests.recv() {
        while let Ok(newer) = requests.try_recv() {
            request = newer;
        }
        let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            service.render(&request)
        })) {
            Ok(Ok(outcome)) => Ok(outcome),
            Ok(Err(message)) => Err(message),
            Err(_) => Err("render panicked".to_owned()),
        };
        let send_failed = results
            .send(RenderResult {
                request_id: request.request_id,
                revision: request.revision,
                result,
            })
            .is_err();
        if send_failed {
            break;
        }
    }
}

/// Highlight worker loop: answers each [`HighlightRequest`] (newest wins
/// when several queue up) until the sender is dropped. A panic inside the
/// highlighter becomes an `Err` result for that request.
pub fn highlight_worker_loop(
    requests: std::sync::mpsc::Receiver<HighlightRequest>,
    results: std::sync::mpsc::Sender<(HighlightRequest, HighlightResult)>,
) {
    let highlighter = syntax_highlighter();
    while let Ok(mut request) = requests.recv() {
        while let Ok(newer) = requests.try_recv() {
            request = newer;
        }
        let spans = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            tide_syntax_api::SyntaxHighlighter::highlight(
                &highlighter,
                &request.source,
                request.hint.as_deref(),
            )
        }))
        .map_err(|_| "highlight panicked".to_owned());
        let result = HighlightResult {
            id: request.id,
            revision: request.revision,
            spans,
        };
        if results.send((request, result)).is_err() {
            break;
        }
    }
}

/// Dynamic-badge fetch service (plan §4, Phase B): the worker-side
/// owner of a [`BadgeFetcher`](tide_badge_api::BadgeFetcher),
/// generic like [`RenderService`] so tests can substitute a stub
/// fetcher. Production selects `CurlBadgeFetcher` via
/// [`badge_service`]. A single worker thread owns the service, so
/// fetches execute sequentially (the ≤4-concurrent bound of plan §4
/// is satisfied trivially; curl itself bounds each fetch by its
/// `--max-time`).
pub struct BadgeService<F: tide_badge_api::BadgeFetcher> {
    fetcher: F,
}

impl<F: tide_badge_api::BadgeFetcher> BadgeService<F> {
    /// Builds a service over `fetcher`.
    #[must_use]
    pub fn new(fetcher: F) -> Self {
        Self { fetcher }
    }

    /// Runs one badge request: JSON kinds go through
    /// [`BadgeFetcher::fetch`](tide_badge_api::BadgeFetcher::fetch);
    /// SVG kinds fetch the GitHub workflow `badge.svg` text and
    /// extract the spec (`tide_badge::parse_github_workflow_svg` —
    /// text + colours only, never rasterized). Failures map to a
    /// displayable `Err` string.
    pub fn fetch(&self, request: &BadgeRequest) -> Result<BadgeFetchData, String> {
        match request.kind {
            BadgeFetchKind::Json => {
                let fetched = self
                    .fetcher
                    .fetch(&request.host, &request.path)
                    .map_err(|err| err.to_string())?;
                Ok(BadgeFetchData {
                    label: fetched.label,
                    message: fetched.message,
                    color: fetched.color,
                    label_color: None,
                })
            }
            BadgeFetchKind::Svg => {
                let body = self
                    .fetcher
                    .fetch_text(&request.host, &request.path)
                    .map_err(|err| err.to_string())?;
                let spec = tide_badge::parse_github_workflow_svg(&body)
                    .ok_or_else(|| "invalid GitHub workflow badge SVG".to_string())?;
                Ok(BadgeFetchData {
                    label: spec.label.unwrap_or_default(),
                    message: spec.message,
                    color: Some(spec.color),
                    label_color: Some(spec.label_color),
                })
            }
        }
    }
}

/// The concrete badge service for the CLI's badge worker: the curl
/// fetcher over the policy allow-list (endpoint host + `badgen.net`
/// + `github.com` + `[badges] allow_hosts`), selected here.
#[must_use]
pub fn badge_service(
    config: &tide_config_model::BadgesConfig,
) -> BadgeService<tide_badge_curl::CurlBadgeFetcher> {
    let mut allowed: Vec<String> = vec![
        tide_badge::DEFAULT_ENDPOINT_HOST.to_string(),
        tide_badge::BADGEN_HOST.to_string(),
        tide_badge::GITHUB_HOST.to_string(),
    ];
    if let Some(host) = config.endpoint_host() {
        allowed.push(host);
    }
    allowed.extend(
        config
            .allow_hosts
            .iter()
            .map(|h| h.trim().to_ascii_lowercase()),
    );
    allowed.sort();
    allowed.dedup();
    BadgeService::new(tide_badge_curl::CurlBadgeFetcher::new(
        allowed,
        tide_badge_curl::DEFAULT_TIMEOUT_SECS,
    ))
}

/// Worker loop for dynamic-badge fetches (plan §4): receives
/// requests one at a time (single thread ⇒ sequential execution),
/// runs each under `catch_unwind` so a panicking fetcher becomes an
/// `Err("badge fetch panicked")` result for that request instead of
/// a dead worker, and sends each result back. Exits when the request
/// sender is dropped or a result send fails (mirrors
/// [`render_worker_loop`], minus coalescing — badge results are
/// per-key and never superseded).
pub fn badge_worker_loop<F: tide_badge_api::BadgeFetcher>(
    requests: std::sync::mpsc::Receiver<BadgeRequest>,
    results: std::sync::mpsc::SyncSender<BadgeResult>,
    service: BadgeService<F>,
) {
    while let Ok(request) = requests.recv() {
        let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            service.fetch(&request)
        })) {
            Ok(result) => result,
            Err(_) => Err("badge fetch panicked".to_string()),
        };
        let send_failed = results
            .send(BadgeResult {
                request_id: request.request_id,
                key: request.key.clone(),
                result,
            })
            .is_err();
        if send_failed {
            break;
        }
    }
}

/// Git provider for the commit/diff viewer, rooted at `start` (the
/// workspace/explorer root). Construction spawns nothing; `git` first
/// runs on the worker's first request (provider selection stays in
/// this composition root).
#[must_use]
pub fn vcs_provider(start: PathBuf) -> Arc<dyn tide_vcs_api::VcsProvider> {
    Arc::new(GitWithGithub {
        git: tide_vcs_git::GitProvider::new(start.clone()),
        github: tide_vcs_github::GithubSource::new(start),
    })
}

/// Git for history/diffs plus GitHub for the cosmetic author/avatar
/// lookups (each lazily, on the first request that needs it).
struct GitWithGithub {
    git: tide_vcs_git::GitProvider,
    github: tide_vcs_github::GithubSource,
}

impl tide_vcs_api::VcsProvider for GitWithGithub {
    fn files(
        &self,
        target: &tide_vcs_api::DiffTarget,
    ) -> Result<Vec<tide_vcs_api::ChangedFile>, tide_vcs_api::VcsError> {
        self.git.files(target)
    }
    fn log(
        &self,
        skip: usize,
        limit: usize,
    ) -> Result<Vec<tide_vcs_api::Commit>, tide_vcs_api::VcsError> {
        self.git.log(skip, limit)
    }
    fn diff(
        &self,
        target: &tide_vcs_api::DiffTarget,
        path: &str,
    ) -> Result<String, tide_vcs_api::VcsError> {
        self.git.diff(target, path)
    }
    fn commit_diff(&self, rev: &str) -> Result<String, tide_vcs_api::VcsError> {
        self.git.commit_diff(rev)
    }
    fn authors(
        &self,
        skip: usize,
        limit: usize,
    ) -> Result<Vec<tide_vcs_api::CommitAuthor>, tide_vcs_api::VcsError> {
        self.github.authors(skip, limit)
    }
    fn avatar(&self, url: &str) -> Result<tide_vcs_api::AvatarImage, tide_vcs_api::VcsError> {
        self.github.avatar(url)
    }
}

/// Worker loop for the commit/diff viewer: answers each
/// [`VcsRequest`] through `provider` until the request sender is
/// dropped or a result send fails. A panicking provider becomes an
/// `Err` reply for that request instead of a dead worker.
/// Whether `request` is a cosmetic lookup (author names, avatar
/// downloads). Those run on their own worker so a slow network call
/// can never delay a diff or status request on the git worker.
#[must_use]
pub fn vcs_request_is_cosmetic(request: &VcsRequest) -> bool {
    matches!(
        request.query,
        tide_vcs_api::VcsQuery::Authors { .. } | tide_vcs_api::VcsQuery::Avatar(_)
    )
}

pub fn vcs_worker_loop(
    requests: std::sync::mpsc::Receiver<VcsRequest>,
    results: std::sync::mpsc::Sender<VcsResponse>,
    provider: Arc<dyn tide_vcs_api::VcsProvider>,
) {
    while let Ok(request) = requests.recv() {
        let reply = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            tide_vcs_api::run_query(provider.as_ref(), &request.query)
        })) {
            Ok(reply) => reply,
            Err(_) => Err("git worker panicked".to_owned()),
        };
        if results
            .send(VcsResponse {
                id: request.id,
                reply,
            })
            .is_err()
        {
            break;
        }
    }
}

/// Upper bound on entries the background palette-index walk may
/// yield (B10; doc §3.2). Launching in `$HOME` or a large repo must
/// never walk unboundedly: the cap bounds both the worker's
/// transient entry vector and `App`'s file list, and a hit is
/// reported as `FileBatchStats::truncated` (files past the cap in
/// traversal order are simply absent from the palette). Depth
/// stays unbounded — the entry cap already bounds total work,
/// and deep-but-small trees remain fully indexable. The walk
/// itself runs on the CLI's index worker thread, never the UI
/// thread.
pub(crate) const MAX_EXPLORER_WALK_ENTRIES: usize = 50_000;

/// Program used to open external links on this unix target (B07):
/// `open` on macOS (where `xdg-open` does not exist), `xdg-open`
/// on other unix systems.
#[cfg(unix)]
#[must_use]
pub(crate) fn link_opener_program() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "open"
    }
    #[cfg(not(target_os = "macos"))]
    {
        "xdg-open"
    }
}

/// Launches the platform opener for `url` as a single argv entry
/// (never through a shell) and reaps the child on a detached
/// thread so no zombie is left behind (B07). Spawn failure is
/// returned for the status line.
#[cfg(unix)]
pub(crate) fn open_external_link(url: &str) -> Result<(), String> {
    let program = link_opener_program();
    let mut child = std::process::Command::new(program)
        .arg(url)
        .spawn()
        .map_err(|error| format!("failed to launch {program}: {error}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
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
/// There is a single built-in theme: [`Theme::dark`] (see
/// [`builtin_theme`]). Every configured name — `"dark"`, `"default"`,
/// `"light"` (any casing/whitespace), and any other unknown name —
/// falls back to it. The `"light"` fallback is deliberate: it is just
/// another unknown name, handled by the same unknown-name fallback
/// rather than selecting a light palette that does not exist.
#[must_use]
pub fn theme_for_config(_config: &tide_config_model::Config) -> Theme {
    Theme::dark()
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
/// `root/.git`, `root/target`, and `root/node_modules`, plus — at any
/// depth (B20) — paths with a `node_modules` or `target` component,
/// so nested monorepo trees do not flood the loop (path-less events
/// always pass; see `WatchFilter::accepts`).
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
        .excluding_name("node_modules")
        .excluding_name("target")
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
    draw_frame_with_graphics(frame, view, theme, false).0
}

/// Draws a frame and returns its body and the native images to present.
pub fn draw_frame_with_graphics<'a>(
    frame: &mut ratatui::Frame,
    view: &'a tide_app::AppView<'a>,
    theme: &Theme,
    native_images: bool,
) -> (
    ratatui::layout::Rect,
    Vec<tide_terminal_crossterm::Graphic<'a>>,
) {
    let area = frame.area();
    let images = tide_render_ratatui::draw_with_images(
        frame,
        view.model,
        theme,
        &tide_render_ratatui::FrameParams {
            scroll_line: view.scroll_line,
            cursor: view.cursor,
            status: view.status,
            overlay: &view.overlay,
        },
        native_images,
    );
    let body = tide_render_ratatui::body_rect_with_width(
        area,
        !view.overlay.sidebar.is_empty(),
        view.overlay.explicit_sidebar_width,
    );
    let sidebar_w = body.x.saturating_sub(area.x);
    let avatars = tide_render_ratatui::sidebar_avatar_images(&view.overlay, area, sidebar_w);
    let graphics = images
        .into_iter()
        .chain(avatars)
        .map(|image| tide_terminal_crossterm::Graphic {
            x: image.x,
            y: image.y,
            cols: image.cols,
            rows: image.rows,
            width: image.pixels.width,
            height: image.pixels.height,
            rgba: &image.pixels.rgba,
        })
        .collect();
    (body, graphics)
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

    #[test]
    fn panic_hook_install_is_idempotent() {
        install_panic_hook();
        install_panic_hook();
    }

    #[test]
    fn bare_launch_starts_empty_with_a_saved_session() {
        const CHILD: &str = "TIDE_TEST_FRESH_SESSION";
        if std::env::var_os(CHILD).is_some() {
            let app = build_app(None, 80, 24).expect("launch in empty directory");
            assert!(app.path().is_none(), "opened {:?}", app.path());
            assert!(app.buffer_text().is_empty());
            assert!(app.view().overlay.empty_state.is_some());
            return;
        }

        let dir = std::env::temp_dir().join(format!("tide-fresh-session-{}", std::process::id()));
        let empty_dir = dir.join("empty");
        let config_dir = dir.join("config");
        std::fs::create_dir_all(&empty_dir).expect("create empty directory");
        let previous = dir.join("previous.md");
        std::fs::write(&previous, "# Last document\n").expect("write previous document");
        let mut session = Session::new();
        session.open(previous);
        tide_session::save_session(&config_dir.join("tide/session.toml"), &session.snapshot())
            .expect("save previous session");

        // Isolate the cwd and config from the other tests in the harness.
        let result = std::process::Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "tests::bare_launch_starts_empty_with_a_saved_session",
            ])
            .env(CHILD, "1")
            .env("XDG_CONFIG_HOME", &config_dir)
            .current_dir(empty_dir)
            .output()
            .expect("run isolated launch test");
        std::fs::remove_dir_all(dir).expect("remove fixtures");
        let stdout = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success() && stdout.contains("1 passed"),
            "{stdout}"
        );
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

    /// Collects every batch `for_each_file_batch` emits for `dir`
    /// (real providers, batch size 2), returning the batches and
    /// the crawl stats.
    fn collect_file_batches(dir: &Path) -> (Vec<Vec<PathBuf>>, FileBatchStats) {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut batches: Vec<Vec<PathBuf>> = Vec::new();
        let stats = for_each_file_batch(dir, &cancel, 2, &mut |batch| {
            batches.push(batch);
            true
        });
        (batches, stats)
    }

    #[test]
    fn for_each_file_batch_reflects_created_and_deleted_files() {
        // Batch-equivalence successor of the former
        // `rebuild_explorer_and_files` test (S4 folds the whole-tree
        // rebuild into the palette indexer): the streamed files
        // are the same set the rebuild used to collect, in sorted
        // batches of at most the requested size.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "tide-bootstrap-test-rebuild-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(dir.join("sub")).expect("mkdir");
        let note = dir.join("note.md");
        std::fs::write(&note, "hi").expect("seed note");
        let nested = dir.join("sub").join("nested.md");
        std::fs::write(&nested, "hi").expect("seed nested");

        let (batches, stats) = collect_file_batches(&dir);
        let files: Vec<PathBuf> = batches.iter().flatten().cloned().collect();
        assert!(
            batches
                .iter()
                .all(|batch| !batch.is_empty() && batch.len() <= 2)
        );
        assert!(files.windows(2).all(|pair| pair[0] < pair[1]), "{files:?}");
        assert!(files.contains(&note), "files: {files:?}");
        assert!(files.contains(&nested), "files: {files:?}");
        assert_eq!(stats.emitted, files.len());
        assert!(!stats.truncated);

        // A newly created file appears in the stream...
        let fresh = dir.join("fresh.md");
        std::fs::write(&fresh, "new").expect("create fresh");
        let (batches, _) = collect_file_batches(&dir);
        let files: Vec<PathBuf> = batches.iter().flatten().cloned().collect();
        assert!(files.contains(&fresh), "files: {files:?}");

        // ...and a deleted file disappears again.
        std::fs::remove_file(&fresh).expect("delete fresh");
        let (batches, _) = collect_file_batches(&dir);
        let files: Vec<PathBuf> = batches.iter().flatten().cloned().collect();
        assert!(!files.contains(&fresh), "files: {files:?}");
        assert!(files.contains(&note), "files: {files:?}");

        // A missing root emits nothing (callers finish the index
        // generation empty rather than keeping a stale list).
        let (batches, stats) = collect_file_batches(&dir.join("missing"));
        assert!(batches.is_empty());
        assert_eq!(
            stats,
            FileBatchStats {
                emitted: 0,
                truncated: false
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn for_each_file_batch_cap_probe_reports_truncation() {
        // The cap counts walk entries (probe = cap+1): with four
        // files and cap 2 the crawl reports truncation and emits
        // only the first two files in path order.
        let dir = lister_temp_dir("file-batch-cap");
        for name in ["a.md", "b.md", "c.md", "d.md"] {
            std::fs::write(dir.join(name), "x").expect("seed");
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let mut files: Vec<PathBuf> = Vec::new();
        let stats = for_each_file_batch_with(
            &dir,
            &file_system(),
            &walker(),
            &cancel,
            1024,
            2,
            &mut |batch| {
                files.extend(batch);
                true
            },
        );
        assert_eq!(
            files,
            [dir.join("a.md"), dir.join("b.md")],
            "cap truncates in traversal order: {files:?}"
        );
        assert_eq!(
            stats,
            FileBatchStats {
                emitted: 2,
                truncated: true
            }
        );

        // Exactly at the cap is not truncated (the probe tells
        // an exact fit from a cut-off walk).
        let stats = for_each_file_batch_with(
            &dir,
            &file_system(),
            &walker(),
            &cancel,
            1024,
            4,
            &mut |_| true,
        );
        assert_eq!(
            stats,
            FileBatchStats {
                emitted: 4,
                truncated: false
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn for_each_file_batch_honours_cancel_and_callback_stop() {
        let dir = lister_temp_dir("file-batch-cancel");
        for name in ["a.md", "b.md", "c.md"] {
            std::fs::write(dir.join(name), "x").expect("seed");
        }

        // Pre-cancelled: no walk, no batches.
        let cancel = Arc::new(AtomicBool::new(true));
        let mut calls = 0;
        let stats = for_each_file_batch(&dir, &cancel, 1, &mut |_| {
            calls += 1;
            true
        });
        assert_eq!(calls, 0);
        assert_eq!(stats.emitted, 0);

        // Callback returning false stops after the first batch.
        let cancel = Arc::new(AtomicBool::new(false));
        let mut batches: Vec<Vec<PathBuf>> = Vec::new();
        let stats = for_each_file_batch(&dir, &cancel, 1, &mut |batch| {
            batches.push(batch);
            false
        });
        assert_eq!(batches.len(), 1);
        assert_eq!(stats.emitted, 1);

        // Cancel set between batches (by the callback) also stops.
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let mut calls = 0;
        let stats = for_each_file_batch(&dir, &cancel, 1, &mut |_| {
            calls += 1;
            flag.store(true, Ordering::SeqCst);
            true
        });
        assert_eq!(calls, 1);
        assert_eq!(stats.emitted, 1);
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

        // B20: nested noisy directories at any depth are excluded by
        // component name, not only at the root.
        assert_eq!(
            filter.excluded_names(),
            ["node_modules", "target"].as_slice()
        );
        for noisy in [
            "/proj/crates/app/node_modules/pkg/index.js",
            "/proj/crates/app/target/debug/tide",
        ] {
            assert!(
                !filter.accepts(&event(WatchKind::Changed, &[noisy])),
                "{noisy:?} must be filtered out"
            );
        }

        // Path-less (rescan) events pass path filters.
        assert!(filter.accepts(&event(WatchKind::Other, &[])));
    }

    #[cfg(unix)]
    #[test]
    fn link_opener_program_is_open_on_macos_xdg_open_elsewhere() {
        // B07: `xdg-open` does not exist on macOS.
        #[cfg(target_os = "macos")]
        assert_eq!(link_opener_program(), "open");
        #[cfg(not(target_os = "macos"))]
        assert_eq!(link_opener_program(), "xdg-open");
    }

    #[test]
    fn root_only_listing_excludes_nested_entries() {
        // Startup listing is one level deep so the first frame
        // never waits on a whole-tree walk; the cap+1 probe
        // distinguishes truncation from an exact fit.
        let options = root_only_walk_options(MAX_DIR_LISTING_ENTRIES);
        assert_eq!(options.max_depth, Some(1));
        assert_eq!(
            options.max_entries,
            Some(MAX_DIR_LISTING_ENTRIES + 1),
            "cap+1 probe"
        );

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "tide-bootstrap-test-root-only-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(dir.join("sub")).expect("mkdir");
        std::fs::write(dir.join("top.md"), "hi").expect("seed top");
        std::fs::write(dir.join("sub").join("nested.md"), "hi").expect("seed nested");

        let (tree, files) = rebuild_explorer_root_only(&dir).expect("root-only rebuild");
        assert!(files.contains(&dir.join("top.md")), "files: {files:?}");
        assert!(
            !files.contains(&dir.join("sub").join("nested.md")),
            "nested file must not be in the root-only listing: {files:?}"
        );
        assert!(tree.find(&dir.join("sub")).is_some(), "dir itself listed");
        // Lazy shape (S3): the child dir is `Unloaded` (listed on
        // demand) and the root listing is complete.
        assert_eq!(
            tree.load_state(&dir.join("sub")),
            Some(&tide_explorer::NodeLoadState::Unloaded)
        );
        assert_eq!(tree.root_truncation(), DirTruncation::Complete);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn lister_temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "tide-bootstrap-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    fn entry_names(listing: &DirListing) -> Vec<String> {
        listing
            .entries
            .iter()
            .map(|entry| {
                entry
                    .path
                    .file_name()
                    .expect("named entry")
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    #[test]
    fn dir_lister_returns_direct_children_dirs_first() {
        let dir = lister_temp_dir("lister-children");
        std::fs::create_dir_all(dir.join("zdir")).expect("mkdir zdir");
        std::fs::create_dir_all(dir.join("adir")).expect("mkdir adir");
        std::fs::write(dir.join("zdir").join("inner.txt"), "x").expect("seed");
        std::fs::write(dir.join("b.txt"), "x").expect("seed");
        std::fs::write(dir.join("a.txt"), "x").expect("seed");

        let lister = dir_lister(dir.clone());
        let root_listing = lister(&dir).expect("root listing");
        assert_eq!(root_listing.truncation, DirTruncation::Complete);
        assert_eq!(
            entry_names(&root_listing),
            ["adir", "zdir", "a.txt", "b.txt"],
            "directories first, then case-insensitive name"
        );
        // A nested listing holds only that directory's direct
        // children — no root entries, no grandchildren.
        let nested = lister(&dir.join("zdir")).expect("nested listing");
        assert_eq!(entry_names(&nested), ["inner.txt"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dir_lister_root_gitignore_hides_nested_dir() {
        // The §1.3.2 fixture: root `.gitignore` rule `src/gen/`
        // must hide `gen/` from a listing of `src/` (root-anchored
        // walk; walking `src/` directly would lose the rule).
        let dir = lister_temp_dir("lister-gitignore");
        std::fs::write(dir.join(".gitignore"), "src/gen/\n").expect("seed gitignore");
        std::fs::create_dir_all(dir.join("src/gen")).expect("mkdir gen");
        std::fs::write(dir.join("src/gen/secret.md"), "x").expect("seed");
        std::fs::write(dir.join("src/keep.md"), "x").expect("seed");

        let lister = dir_lister(dir.clone());
        assert_eq!(entry_names(&lister(&dir).expect("root")), ["src"]);
        let src_listing = lister(&dir.join("src")).expect("src listing");
        assert_eq!(
            entry_names(&src_listing),
            ["keep.md"],
            "root .gitignore must hide src/gen/: {src_listing:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dir_lister_truncation_reports_exact_omitted_count() {
        let dir = lister_temp_dir("lister-truncate");
        std::fs::create_dir_all(dir.join("sub")).expect("mkdir sub");
        std::fs::create_dir_all(dir.join("sub/inner")).expect("mkdir inner");
        for name in ["c.txt", "a.txt", "b.txt"] {
            std::fs::write(dir.join("sub").join(name), "x").expect("seed");
        }
        // Cap 2 via the parameterised core: sorted dirs-first the
        // kept pair is [inner, a.txt]; exactly 2 are omitted.
        let listing =
            list_single_dir_with_cap(&dir, &dir.join("sub"), &file_system(), &walker(), 2)
                .expect("listing");
        assert_eq!(entry_names(&listing), ["inner", "a.txt"]);
        assert_eq!(
            listing.truncation,
            DirTruncation::Truncated { omitted: Some(2) }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn root_listing_truncation_reports_unknown_count() {
        let dir = lister_temp_dir("root-truncate");
        std::fs::create_dir_all(dir.join("sub")).expect("mkdir sub");
        std::fs::write(dir.join("a.txt"), "x").expect("seed");
        std::fs::write(dir.join("b.txt"), "x").expect("seed");
        // Cap+1 probe: 3 root entries, cap 2 — truncated, count
        // unknown (the probe never enumerates past cap+1).
        let (tree, files) =
            build_explorer_root_listing(&dir, &file_system(), &walker(), 2).expect("listing");
        assert_eq!(
            tree.root_truncation(),
            DirTruncation::Truncated { omitted: None }
        );
        assert_eq!(tree.roots().len(), 2);
        assert_eq!(tree.roots()[0].path, dir.join("sub"), "dirs first");
        // Palette seed = non-dir entries among the kept entries.
        assert_eq!(files, [dir.join("a.txt")]);
        assert!(!files.contains(&dir.join("b.txt")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dir_lister_missing_dir_is_err() {
        let dir = lister_temp_dir("lister-missing");
        let lister = dir_lister(dir.clone());
        let err = lister(&dir.join("missing")).expect_err("missing target must fail");
        assert!(err.contains("missing"), "{err}");
        let missing_root_lister = dir_lister(dir.join("no-root"));
        assert!(missing_root_lister(&dir.join("no-root")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn dir_lister_unreadable_subdir_is_skipped() {
        use std::os::unix::fs::PermissionsExt;

        let dir = lister_temp_dir("lister-unreadable");
        let secret = dir.join("secret");
        std::fs::create_dir_all(&secret).expect("mkdir secret");
        std::fs::write(secret.join("hidden.txt"), "x").expect("seed");
        std::fs::write(dir.join("keep.txt"), "x").expect("seed");
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        if std::fs::read_dir(&secret).is_ok() {
            // Permission bits unenforced here (e.g. root): nothing
            // to prove — restore and pass vacuously.
            std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o700))
                .expect("chmod back");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let lister = dir_lister(dir.clone());
        let listing = lister(&dir).expect("one unreadable subdir must not fail the listing");
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o700))
            .expect("chmod back");
        assert!(
            entry_names(&listing).contains(&"keep.txt".to_string()),
            "{listing:?}"
        );
        assert!(
            !entry_names(&listing).contains(&"hidden.txt".to_string()),
            "unreadable contents stay out: {listing:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct FailingWalker;

    impl Walker for FailingWalker {
        fn walk(
            &self,
            root: &Path,
            _options: &WalkOptions,
        ) -> Result<Vec<WalkEntry>, tide_walker_api::WalkError> {
            Err(tide_walker_api::WalkError::Other {
                path: root.to_path_buf(),
                message: "boom".to_owned(),
            })
        }
    }

    #[test]
    fn dir_lister_fallback_lists_via_vfs_when_walker_fails() {
        // Walker error → single-level VFS fallback with no ignore
        // filtering (parity with the historical fallback): even a
        // `.gitignore`d file is listed.
        let dir = lister_temp_dir("lister-fallback");
        std::fs::write(dir.join(".gitignore"), "ignored.txt\n").expect("seed gitignore");
        std::fs::write(dir.join("ignored.txt"), "x").expect("seed");
        std::fs::create_dir_all(dir.join("sub")).expect("mkdir sub");
        let listing = list_single_dir_with_cap(
            &dir,
            &dir.join("sub"),
            &file_system(),
            &FailingWalker,
            MAX_DIR_LISTING_ENTRIES,
        )
        .expect("fallback listing of sub (empty)");
        assert!(listing.entries.is_empty());
        let root_listing = list_single_dir_with_cap(
            &dir,
            &dir,
            &file_system(),
            &FailingWalker,
            MAX_DIR_LISTING_ENTRIES,
        )
        .expect("fallback listing of root");
        assert!(
            entry_names(&root_listing).contains(&"ignored.txt".to_string()),
            "fallback applies no ignore filtering: {root_listing:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dir_listing_worker_loop_turns_panics_into_err_results() {
        let lister: DirLister = Arc::new(|path: &Path| {
            if path.to_string_lossy().contains("boom") {
                panic!("lister boom");
            }
            Ok(DirListing {
                entries: Vec::new(),
                truncation: DirTruncation::Complete,
            })
        });
        let (request_tx, request_rx) = std::sync::mpsc::channel();
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            dir_listing_worker_loop(request_rx, result_tx, lister);
        });
        request_tx
            .send(DirListingRequest {
                request_id: 7,
                path: PathBuf::from("/boom"),
            })
            .expect("send boom");
        request_tx
            .send(DirListingRequest {
                request_id: 8,
                path: PathBuf::from("/fine"),
            })
            .expect("send fine");
        let boom = result_rx.recv().expect("boom result");
        assert_eq!(boom.request_id, 7);
        assert_eq!(boom.result, Err("lister panicked".to_owned()));
        let fine = result_rx.recv().expect("worker survives a panic");
        assert_eq!(fine.request_id, 8);
        assert!(fine.result.is_ok());
        drop(request_tx);
        worker.join().expect("worker exits when requests close");
    }

    /// A render request for `source` at `request_id` (40-cell layout).
    fn render_request(request_id: u64, source: &str) -> RenderRequest {
        RenderRequest {
            request_id,
            revision: tide_types::Revision::INITIAL,
            source: Arc::from(source),
            cursor: Some(0),
            options: tide_layout::LayoutOptions::new(40),
            image_resolver: None,
            syntax_epoch: 0,
            bound_path: None,
            scroll_line: 0,
            body_rows: 10,
        }
    }

    #[test]
    fn render_worker_loop_roundtrips_a_small_document() {
        let (request_tx, request_rx) = std::sync::mpsc::channel();
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            render_worker_loop(request_rx, result_tx, render_service());
        });
        request_tx
            .send(render_request(1, "# Title\n\nhello world"))
            .expect("send request");
        let result = result_rx.recv().expect("render result");
        assert_eq!(result.request_id, 1);
        assert_eq!(result.revision, tide_types::Revision::INITIAL);
        let outcome = result.result.expect("render succeeds");
        assert!(
            outcome
                .document
                .blocks
                .iter()
                .any(|block| block.text.contains("hello world")),
            "worker parsed the document: {:?}",
            outcome
                .document
                .blocks
                .iter()
                .map(|b| &b.text)
                .collect::<Vec<_>>()
        );
        assert!(
            !outcome.model.lines.is_empty(),
            "worker laid out the document"
        );
        assert!(
            outcome.height_index.is_none(),
            "slice-1 worker is full-layout"
        );
        drop(request_tx);
        worker.join().expect("worker exits when requests close");
    }

    #[test]
    fn render_service_resolves_images_worker_side_through_shared_cache() {
        // §3.5 slice 3: an image-bearing document laid out through
        // the worker service carries an image slot with pixels
        // (not a card), resolved via the shared resolver against
        // the request's bound path — and a second render reuses
        // the shared cache instead of re-decoding.
        let dir = std::env::temp_dir().join(format!(
            "tide-render-images-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("pic.png"), b"placeholder").expect("seed image file");
        let bound_path = dir.join("doc.md");

        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counting: ImageLoader = {
            let calls = calls.clone();
            Arc::new(move |_source, max_w, max_h| {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let width = max_w.clamp(1, 4);
                let height = max_h.clamp(1, 2);
                let mut rgba = Vec::new();
                for _ in 0..width * height {
                    rgba.extend_from_slice(&[7, 8, 9, 255]);
                }
                Ok(tide_render_model::DecodedPixels {
                    width,
                    height,
                    rgba,
                })
            })
        };
        let resolver = Arc::new(ImageResolver::new(counting));

        let mut service =
            RenderService::new(PulldownParser::new(), None).with_image_resolver(resolver.clone());
        let mut request = render_request(1, "![a](pic.png)\n");
        request.bound_path = Some(bound_path.clone());
        let outcome = service.render(&request).expect("worker render");
        assert_eq!(outcome.model.images.len(), 1, "one image slot");
        assert_eq!(outcome.model.images[0].destination, "pic.png");
        assert!(
            outcome.model.images[0].pixels.is_some(),
            "slot carries pixels, not a card: {:?}",
            outcome.model.images[0]
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        // Request-carried resolver (the production wiring) hits the
        // same cache instance: no second decode.
        let mut carried = render_request(2, "![a](pic.png)\n");
        carried.bound_path = Some(bound_path);
        carried.image_resolver = Some(resolver.clone());
        let outcome = service.render(&carried).expect("worker render");
        assert!(outcome.model.images[0].pixels.is_some());
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "shared cache serves the worker's second resolve"
        );

        // No resolver anywhere: the no-loader sync parity path —
        // card slot, no pixels, no decode.
        let mut bare = RenderService::new(PulldownParser::new(), None);
        let mut request = render_request(3, "![a](pic.png)\n");
        request.bound_path = Some(dir.join("doc.md"));
        let outcome = bare.render(&request).expect("worker render");
        assert_eq!(outcome.model.images.len(), 1);
        assert!(
            outcome.model.images[0].pixels.is_none(),
            "no loader wired = card slot"
        );

        // Broken image (missing file): cards worker-side exactly
        // as sync; the loader is never reached (metadata gate).
        let mut broken = render_request(4, "![a](missing.png)\n");
        broken.bound_path = Some(dir.join("doc.md"));
        broken.image_resolver = Some(resolver.clone());
        let outcome = service.render(&broken).expect("worker render");
        assert_eq!(outcome.model.images.len(), 1);
        assert!(
            outcome.model.images[0].pixels.is_none(),
            "broken image cards off-thread as sync"
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        // Data-URI destination resolves worker-side through the
        // same resolver (stub loader returns pixels for `Data`).
        let mut data_uri = render_request(5, "![a](data:image/png;base64,AAAA)\n");
        data_uri.bound_path = Some(dir.join("doc.md"));
        data_uri.image_resolver = Some(resolver);
        let outcome = service.render(&data_uri).expect("worker render");
        assert_eq!(outcome.model.images.len(), 1);
        assert!(
            outcome.model.images[0].pixels.is_some(),
            "data-URI resolves worker-side"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Parser stub: panics on sources containing "boom", otherwise
    /// defers to the real pulldown parser.
    struct PanickingParser;

    impl MarkdownParser for PanickingParser {
        fn parse(
            &self,
            source: &str,
            revision: tide_types::Revision,
        ) -> Result<tide_document::Document, tide_markdown_api::ParseError> {
            if source.contains("boom") {
                panic!("parser boom");
            }
            PulldownParser::new().parse(source, revision)
        }
    }

    #[test]
    fn render_worker_loop_turns_panics_into_err_results_and_survives() {
        let service = RenderService::new(PanickingParser, None);
        let (request_tx, request_rx) = std::sync::mpsc::channel();
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            render_worker_loop(request_rx, result_tx, service);
        });
        request_tx
            .send(render_request(7, "boom"))
            .expect("send boom");
        let boom = result_rx.recv().expect("boom result");
        assert_eq!(boom.request_id, 7);
        assert_eq!(boom.result, Err("render panicked".to_owned()));
        request_tx
            .send(render_request(8, "# fine"))
            .expect("send fine");
        let fine = result_rx.recv().expect("worker survives a panic");
        assert_eq!(fine.request_id, 8);
        assert!(fine.result.is_ok());
        drop(request_tx);
        worker.join().expect("worker exits when requests close");
    }

    #[test]
    fn explorer_index_walk_is_capped_and_unbounded_in_depth() {
        // B10/doc §3.2: the palette-index walk is bounded by the
        // 50k entry cap (plus the one-entry truncation probe the
        // batch core adds) with depth unbounded. The probe itself
        // is pinned by `for_each_file_batch_cap_probe_reports_truncation`.
        assert_eq!(MAX_EXPLORER_WALK_ENTRIES, 50_000);
        let probe = WalkOptions::default().with_max_entries(MAX_EXPLORER_WALK_ENTRIES + 1);
        assert_eq!(probe.max_depth, None, "depth stays unbounded");
        assert!(probe.respect_ignore_files);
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
    fn theme_for_config_falls_back_to_dark_for_dark_default_and_unknown() {
        for theme in [
            "dark",
            "Dark",
            "default",
            "solarized-dark",
            "",
            "light",
            "Light",
            "LIGHT",
            " light ",
        ] {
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

    // --- Badge worker (plan §4, Phase B) -------------------------------

    struct StubBadgeFetcher;

    impl tide_badge_api::BadgeFetcher for StubBadgeFetcher {
        fn fetch(
            &self,
            _host: &str,
            _json_path: &str,
        ) -> Result<tide_badge_api::FetchedBadge, tide_badge_api::FetchError> {
            Ok(tide_badge_api::FetchedBadge::new(
                "tag".to_string(),
                "v1.0.0".to_string(),
                Some((0xfe, 0x7d, 0x37)),
            ))
        }

        fn fetch_text(
            &self,
            _host: &str,
            _path: &str,
        ) -> Result<String, tide_badge_api::FetchError> {
            Ok(
                r##"<svg aria-label="build: passing"><rect fill="#555"/><rect fill="#2cbe4e"/></svg>"##
                    .to_string(),
            )
        }
    }

    struct PanickingBadgeFetcher;

    impl tide_badge_api::BadgeFetcher for PanickingBadgeFetcher {
        fn fetch(
            &self,
            _host: &str,
            _json_path: &str,
        ) -> Result<tide_badge_api::FetchedBadge, tide_badge_api::FetchError> {
            panic!("stub fetch panic");
        }
    }

    fn badge_request(id: u64, kind: BadgeFetchKind) -> BadgeRequest {
        BadgeRequest {
            request_id: id,
            key: "https://widget.example/badge".to_string(),
            host: if kind == BadgeFetchKind::Svg {
                "github.com".to_string()
            } else {
                "img.shields.io".to_string()
            },
            path: if kind == BadgeFetchKind::Svg {
                "/o/r/actions/workflows/ci.yml/badge.svg".to_string()
            } else {
                "/github/v/tag/o/r.json".to_string()
            },
            kind,
        }
    }

    #[test]
    fn badge_worker_loop_roundtrips_json_and_svg() {
        let (req_tx, req_rx) = std::sync::mpsc::channel();
        let (res_tx, res_rx) = std::sync::mpsc::sync_channel(8);
        let worker = std::thread::spawn(move || {
            badge_worker_loop(req_rx, res_tx, BadgeService::new(StubBadgeFetcher));
        });
        req_tx
            .send(badge_request(1, BadgeFetchKind::Json))
            .expect("send");
        req_tx
            .send(badge_request(2, BadgeFetchKind::Svg))
            .expect("send");
        drop(req_tx);
        let first = res_rx.recv().expect("json result");
        assert_eq!(first.request_id, 1);
        let data = first.result.expect("json ok");
        assert_eq!(data.label, "tag");
        assert_eq!(data.message, "v1.0.0");
        assert_eq!(data.color, Some((0xfe, 0x7d, 0x37)));
        assert_eq!(data.label_color, None);
        let second = res_rx.recv().expect("svg result");
        assert_eq!(second.request_id, 2);
        let data = second.result.expect("svg ok");
        assert_eq!(data.label, "build");
        assert_eq!(data.message, "passing");
        assert_eq!(data.color, Some((0x2c, 0xbe, 0x4e)));
        assert_eq!(data.label_color, Some((0x55, 0x55, 0x55)));
        worker.join().expect("worker exits on disconnect");
    }

    #[test]
    fn badge_worker_loop_survives_panicking_fetcher() {
        let (req_tx, req_rx) = std::sync::mpsc::channel();
        let (res_tx, res_rx) = std::sync::mpsc::sync_channel(8);
        let worker = std::thread::spawn(move || {
            badge_worker_loop(req_rx, res_tx, BadgeService::new(PanickingBadgeFetcher));
        });
        req_tx
            .send(badge_request(7, BadgeFetchKind::Json))
            .expect("send");
        drop(req_tx);
        let got = res_rx.recv().expect("result despite panic");
        assert_eq!(got.request_id, 7);
        assert_eq!(got.result, Err("badge fetch panicked".to_string()));
        worker.join().expect("worker survives and exits");
    }

    #[test]
    fn badge_service_allow_list_includes_builtin_and_configured_hosts() {
        // The concrete service must accept the endpoint, badgen.net,
        // github.com, and configured allow_hosts at the curl gate
        // (argv building performs the same validation pre-spawn).
        let config = tide_config_model::BadgesConfig {
            endpoint: "https://badges.example.com".to_string(),
            allow_hosts: vec!["extra.example.com".to_string()],
            ..tide_config_model::BadgesConfig::default()
        };
        let service = badge_service(&config);
        for (host, path) in [
            ("badges.example.com", "/x.json"),
            ("img.shields.io", "/x.json"),
            ("badgen.net", "/x.json"),
            ("extra.example.com", "/x.json"),
        ] {
            assert!(
                service.fetcher.build_argv(host, path).is_ok(),
                "{host} must be allow-listed"
            );
        }
        assert!(
            service
                .fetcher
                .build_argv("evil.example", "/x.json")
                .is_err(),
            "non-allow-listed host rejected pre-spawn"
        );
    }
}
