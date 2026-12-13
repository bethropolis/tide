# Lazy explorer + background palette index — design

Status: DESIGN ONLY (no source changed by this document). Companion to
`docs/plans/performance.md` Phase 1. Written against the Phase 1-lite working
tree; every code claim below names the function/type it was read from.

**Decision this doc supports:** whether Claude accepts Phase 1-lite as-is or
requires Phase 1 proper (lazy per-directory nodes). §6 gives the comparison
against the plan targets and the recommendation up front:

> **Recommendation: 1-lite is not sufficient; do Phase 1 proper, in the
> hybrid order of §5** — lazy tree first (slices S1–S3), palette index
> decoupled from the tree next (S4, one-shot walk chunked into batches),
> true streaming walker only as an optional follow-up (S5). 1-lite meets the
> first-frame target but misses the RSS target in a large cwd, leaves
> "expand during the background walk shows nothing" in place for seconds,
> and leaves a synchronous full-tree rebuild on the UI thread after every
> non-trivial watcher burst (§1.2). The lazy design is not optional polish;
> it is the only variant that meets all three.

How to use this doc: §2–§4 are the implementable specification (an engineer
can start slice S1 from §2.1 alone). §7 lists the questions that need a
reviewer ruling, each with a recommended default so work can proceed without
blocking on all of them.

Conventions: proposed new names are written as-is (they do not exist yet).
"Today" = Phase 1-lite working tree. Line numbers are deliberately avoided;
functions/types are named.

---

## 1. Current state (Phase 1-lite) and its exact limitations

### 1.1 Mechanics today

Startup (synchronous, before first frame):

- `tide-bootstrap::build_app_with_config` picks the explorer root via
  `initial_explorer_root` (explicit dir → itself; explicit file → parent via
  `explorer_root`; no arg → cwd), then calls `rebuild_explorer_root_only`:
  `WalkOptions{max_depth:1, max_entries:MAX_ROOT_LISTING_ENTRIES=5_000}`
  through `build_explorer_and_files_with_options` (primary `IgnoreWalker`
  (`tide-walker-ignore`), fallback single-level `StdFileSystem::list_dir`
  (`tide-vfs-api`) when the walk errors). Result: `ExplorerTree` holding only
  root's direct children (every directory node childless) +
  `files: Vec<PathBuf>` of non-dir root-level entries. Wired with
  `App::with_explorer` + `with_explorer_open(true)` + `App::with_files`.
  This is one shallow walk, not a raw `read_dir` (see §1.3.3).

After first frame (background, applied once):

- `tide-cli::run` spawns one `std::thread` after the first draw
  (`first_draw_done && !index_spawned`) running the full
  `rebuild_explorer_and_files` (`MAX_EXPLORER_WALK_ENTRIES=50_000`,
  unbounded depth, traversal-order truncation). The result arrives on an
  `mpsc::Receiver<Option<(ExplorerTree, Vec<PathBuf>)>>` polled with
  `try_recv` each loop iteration and applied exactly once via
  `App::refresh_explorer_and_files` (preserves expansion/selection **by
  path**, clears hover, recomputes palette with selection reset).

Watcher (synchronous, UI thread, after the background walk lands):

- `tide-watch-notify` → `EventCoalescer` (`tide-watch-api`) drained once per
  loop iteration (the 200 ms terminal poll is the de-facto debounce).
- `batch_needs_tree_rebuild(events, current)` (B10, `tide-cli`) skips the
  rebuild only when every event is `Changed` on the bound file itself
  (own-save echo / external edit of the open file).
- Otherwise `rebuild_explorer_and_files(&root)` runs **on the UI thread**
  and `refresh_explorer_and_files` applies it. While the 1-lite background
  index is in flight (`index_receiver.is_some()`) watcher rebuilds are
  skipped entirely.
- Bound-file reload is separate: `events_match_current` →
  `App::handle_external_change`, whose fingerprint check
  (`saved_disk_state` vs `disk_fingerprint_of`, B19) ignores own-save echo.

Explorer model today (`tide-explorer`): `ExplorerTree{root, roots:
Vec<ExplorerNode>}`, `ExplorerNode{name, path, depth, is_dir, children}`,
built wholesale by `ExplorerTree::build` / `from_walk_entries` /
`from_dir_entries` (implicit ancestor synthesis, directories-first sort).
`ExpansionState` is a `HashSet<PathBuf>` of expanded dirs;
`flatten_visible` emits only real nodes. `App` selection/scroll/hover are
indices into that flattened list (`explorer_selected`, `explorer_scroll`,
`explorer_hover` in `tide-app` `app.rs`). Expanding (`explorer_expand_selected`,
`activate_explorer_selected` toggle branch, mouse second-click) only mutates
`ExpansionState`; children are assumed already present.

Palette today (`tide-app::palette`): `App.files: Vec<PathBuf>`;
`open_palette` clones it into `PaletteState.filtered`;
`recompute_palette(reset)` rebuilds a `Vec<String>` label for **every** file
on every keystroke/batch and filters via the attached `FuzzyMatcher`
(nucleo, `Arc<dyn FuzzyMatcher>`) or a substring fallback.
`with_files` and `refresh_explorer_and_files` both call
`recompute_palette(true)` (selection reset).

### 1.2 Limitations vs the Phase 1 targets

Targets from `docs/plans/performance.md` §2: first frame ≤30 ms p95 in any
cwd; RSS ≤20 MiB empty / ≤20 MiB + 5× doc; keystroke ≤16 ms; idle CPU 0.

| # | Limitation | Evidence | Target hit |
|---|---|---|---|
| L1 | **Memory is still full-tree after the background walk lands.** The tree holds up to 50k `ExplorerNode`s (each `String` name + `PathBuf` + `Vec` children) and `App.files` holds a second copy of every file path for the palette. In `$HOME` the cap is hit, so this is the steady state, not a worst case. Estimated +10–15 MiB over the ~11 MiB empty baseline (unmeasured — verify with `scripts/bench/mem-cpu.py`, §5/S6). | `rebuild_explorer_and_files` result applied wholesale; `build_explorer_and_files_with_options` derives `files` from the same entries (duplicate path storage: tree nodes + `files` vec). | RSS ≤20 MiB empty |
| L2 | **Expanding during the background walk shows nothing.** Root-only tree dir nodes are childless; `ExpansionState::expand` reveals an empty subtree until the walk lands and `refresh_explorer_and_files` intersects old expansion into the new tree. On a huge cwd that window is seconds. The user cannot tell "empty dir" from "not loaded yet" — there is no loading state or marker. | `rebuild_explorer_root_only` + `with_explorer`; `flatten_visible` has no synthetic rows. | Functionality (plan Phase 1 "… under a loading dir") |
| L3 | **Palette is root-level-only until the walk lands** (then all-at-once). No partial results, no "indexing…" indication; matches the L2 window. | `with_files(root_files)` at startup; single `refresh_explorer_and_files` application. | Functionality |
| L4 | **Watcher rebuilds are skipped while the index worker is in flight — and dropped, not queued.** Bursts during the walk are discarded (`index_receiver.is_none()` gate); correctness relies on the background snapshot being newer than the dropped bursts. It is not guaranteed: the worker thread runs `rebuild_explorer_and_files` when scheduled, so an event for a directory the walk has already passed, arriving before the result is applied, is lost until the *next* burst after landing. | `tide-cli::run` watcher block. | Correctness/staleness window |
| L5 | **After landing, every non-trivial watcher burst still synchronously re-walks the whole tree on the UI thread** (up to 50k entries). B10 is only half-finished: `batch_needs_tree_rebuild` covers own-save echo, nothing else. A `cargo build` touching a loaded tree freezes the UI per burst. | `tide-cli::run` calls `rebuild_explorer_and_files` inline. | Keystroke/frame budget; plan Phase 1 watcher item + Phase 3 |
| L6 | **Caps truncate silently, in traversal order, before sorting.** Both 5k (root) and 50k (full) caps cut the walk in `PathAscending` traversal order; `ExplorerTree::build` sorts directories-first only afterwards. A directory whose first 5,000 path-ordered entries are files can lose its subdirectories entirely, with no "N more" row anywhere. `WalkOptions.max_entries` cannot distinguish "exactly filled" from "truncated". | `tide-walker-ignore::walk` break at `max_entries`; `sort_nodes` in `tide-explorer`. | Functionality (plan requires the "N more" row) |
| L7 | **Duplicate path storage** (see L1) also means palette `recompute_palette` allocates a fresh `Vec<String>` of all labels per keystroke over up to 50k files. Pre-existing; lazy index does not fix it, but batch application must not multiply it (§3). | `recompute_palette` in `tide-app::palette`. | Keystroke ≤16 ms (palette typing) |

First frame itself is fixed by 1-lite (~10 ms in `$HOME`/`/` per the plan;
not re-measured for this doc). Idle CPU is already 0 (`RedrawGate` + 200 ms
poll). Everything else above remains open.

### 1.3 Code facts that contradict or qualify plan assumptions

These matter because the plan text (and the tasking for this doc) assumes
some of them:

1. **No streaming walker exists.** `Walker::walk` (`tide-walker-api`)
   returns `Result<Vec<WalkEntry>, WalkError>` — all-or-nothing. The
   palette's "streaming batches" (§3) therefore need either a new trait
   method or chunking a completed walk. Chunking a completed walk still
   helps the UI (app-side apply + recompute are spread over time) but the
   worker transiently holds the whole `Vec<WalkEntry>` and the first batch
   arrives no earlier than today. See §3.2 and slice S5.
2. **A literal single-level walk of a subdirectory does NOT have "the same
   ignore rules".** `IgnoreWalker` hardcodes `builder.parents(false)` with
   the documented intent that parent/global gitignore files are never
   consulted (crate docs, `tide-walker-ignore`). Walking `src/` directly
   loses, e.g., a root `.gitignore` rule `src/gen/`: `gen/` would appear
   in the lazy listing although the full walk hides it. (A `.gitignore`
   *inside* `src/` still applies.) The fix used in this design is
   root-anchored listing (§2.8): walk from the tree root with
   `max_depth = depth(dir)+1` and filter to `parent == dir`. Same walk
   root, same ignore stack, identical semantics — at the cost of
   re-enumerating shallow levels on the worker per expand.
3. **The root listing is not "one `read_dir`" today.** It is the `ignore`
   walk above, with a `StdFileSystem::list_dir` fallback on walker error.
   The fallback is single-level and applies **no ignore/hidden filtering**
   (pre-existing divergence, preserved in §2.8). Note the fallback "full"
   rebuild is therefore already root-only in disguise.
4. **`ExpansionState::expand_to_path` cannot drive a lazy reveal.** It
   only expands ancestors for which `tree.find(ancestor)` succeeds, i.e.
   ancestors already materialized. Its sibling `prune_to_tree` (same
   `find` check) would delete pending-reveal expansions for not-yet-loaded
   branches. Neither has a production caller that would break (`grep`:
   only `tide-explorer` tests/README use `expand_all`/`prune_to_tree`;
   `expand_to_path` is called from `App::open_file` in `tide-app::edit`).
   §2.4 replaces the reveal with a lexical, resumable version.
5. **Selection is index-based, not path-based.** `explorer_selected` is a
   `usize` into `flatten_visible`. The only path-based preservation in the
   app is inside `refresh_explorer_and_files`. Any async splice that
   inserts/removes rows above the selection silently retargets it unless
   the apply path re-derives the index by path (§2.6).
6. **`open_file` reveal expands ancestors but does not move the explorer
   selection.** (`tide-app::edit` calls `expand_to_path` only.) Parity
   constraint for §2.4: the async reveal must not invent a selection jump.
7. **The tree root never changes after startup.** `watcher_target`
   documents it ("the tree root is fixed at startup"), `App.workspace` is
   persistence-only ("not a multi-tree UI", `tide-app::app`). Palette
   cancel-on-root-change (§3) is future-proofing for a multi-root UI,
   not a live requirement.
8. **`tide-app` contains no threads or channels today** (`grep` for
   `mpsc`/`std::thread` in `tide-app/src`: zero hits). Its only injected
   closures (`LinkOpener`, `ImageLoader` in `tide-app::types`) are called
   synchronously on the UI thread. A worker-owning `App` would be a new
   pattern; `tide-cli::run` already owns the watcher receiver and the
   1-lite index thread, and `docs/architecture/event-model.md` says
   "Workers never mutate application state directly." §2.2 therefore puts
   the worker in the CLI, not in `App`.
9. **Sidebar synthetic rows need no render-model change; palette status
   does.** `SidebarRow` (`tide-render-model::overlay`) is just
   `segments + flags`; a "…" row is more segments. `PaletteData` has no
   indexing/total fields, and `draw_palette`
   (`tide-render-ratatui::palette`) sizes the box from `items.len()` via
   the shared `palette_box` — a footer line would steal a row from
   `capacity()` and must stay in sync with `App::palette_item_at`. §3.4
   picks a geometry-free v1.
10. **Symlinked directories are not expandable today and stay that way.**
    `WalkEntry::is_dir()` uses `FileKind::Directory`; a symlink reports
    `FileKind::Symlink`, so its node is a leaf "file" in both walk and
    palette lists. Lazy listing must map `is_dir` from the same predicate
    to avoid silently gaining/losing entries.
11. **`ExplorerNode` has no external constructors.** Only `insert` and
    `filter` inside `tide-explorer` build nodes (`grep`), so adding a
    field to the pub struct is crate-local breakage. `ExplorerFlatEntry`
    is constructed only via `From<&ExplorerNode>` — adding a `kind` field
    is likewise contained.
12. **Watcher path forms are not guaranteed to share the tree root's
    lexical form.** The existing `same_path` helper in `tide-cli`
    canonicalizes for exactly this reason (relative vs canonical paths).
    The lazy invalidation mapping (§4) needs the same care; the current
    whole-tree rebuild is immune because it ignores event paths for tree
    purposes.

---

## 2. Lazy explorer design

### 2.1 Node model (`tide-explorer`)

Add a load-state to every directory node, and truncation knowledge, keeping
`ExplorerNode`'s existing pub fields:

```rust
/// How the children of a directory node are known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeLoadState {
    /// Never listed (or invalidated before first load). No request in flight.
    Unloaded,
    /// A listing for this node is in flight with this request id.
    /// `children` may hold stale entries (keep-stale-while-revalidate, §2.3).
    Loading { request_id: u64 },
    /// `children` are the node's current listing.
    Loaded { truncation: DirTruncation },
    /// The last listing failed; `children` may hold stale entries.
    Error { message: String },
}

/// Whether a listing is known to be incomplete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirTruncation {
    /// Complete listing.
    Complete,
    /// Some entries were omitted. `omitted: None` = at least one, count
    /// unknown (cap+1 probe, used for the synchronous root listing);
    /// `Some(n)` = exactly `n` omitted (exact count, async listings).
    Truncated { omitted: Option<usize> },
}
```

`ExplorerNode` gains `pub load_state: NodeLoadState`. Files carry
`Loaded { truncation: Complete }` as an inert value (never read for files).

Constructor semantics (the load-bearing decision):

- `ExplorerTree::build` / `from_walk_entries` (full snapshots): every
  directory is `Loaded { Complete }` — children are known. **All existing
  tests and callers keep working unchanged.**
- New `ExplorerTree::from_listing(root, entries: &[ListingEntry],
  truncation: DirTruncation)`: single-level tree; directory children are
  `Unloaded`, files inert-`Loaded`. Used for the root listing.
- `from_dir_entries` (VFS single-level listing by definition): directory
  children become `Unloaded` (they were childless before too, so behavior
  is identical except state visibility). Its only production caller is the
  walker-error fallback in bootstrap, which is already root-only (§1.3.3).
- `filter` (`filter_by_name`): clone `load_state` with the node. A filtered
  tree is a view; `Loading`/`Error` survive structurally. (Filtering is not
  used by the lazy sidebar path; this is just to keep the type honest.)

New pub types in `tide-explorer` (the crate `tide-app` already depends on;
no new dependency edges):

```rust
/// One entry of a single directory listing (the lister's output unit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingEntry { pub path: PathBuf, pub is_dir: bool }

/// A completed single-directory listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirListing {
    pub entries: Vec<ListingEntry>,
    pub truncation: DirTruncation,
}
```

`is_dir` comes from `WalkEntry::is_dir()` / `DirEntry::is_dir()` in
bootstrap (§2.8) — symlinks stay leaves (§1.3.10).

Tree-level truncation: the root is not a node, so `ExplorerTree` gains
`root_truncation: DirTruncation` (default `Complete`), set by
`from_listing` and by root `apply_listing`. Root load state is not modeled:
the root listing is synchronous at startup, and an async root re-list
(watcher, §4) is represented as `Loading` on the tree itself — see
`apply_listing` below. (If the reviewer prefers symmetry, `root_state:
NodeLoadState` with the root starting `Loaded` is equivalent; the
truncation-only field is the smaller change. Flagged as Q13.)

New `ExplorerTree` methods (all path-keyed, root-aware internally):

- `load_state(&self, path: &Path) -> Option<&NodeLoadState>` — `None` if
  the node is absent or `path` is the root (root has no node state).
- `find_mut(&mut self, path) -> Option<&mut ExplorerNode>` — component
  descent mirroring `find`.
- `begin_loading(&mut self, path, request_id) -> bool` — for a **new**
  user-driven load: succeeds from `Unloaded`/`Error`/`Loaded` (the last is
  the stale-keep re-list case), fails (returns `false`, no change) if
  absent, not a dir, or already `Loading` (any id — dedupe lives here so
  `App` cannot double-queue). Children are kept.
- `invalidate(&mut self, path, request_id) -> bool` — like `begin_loading`
  but **supersedes** an in-flight `Loading` (replaces the id; the older
  result will be stale-dropped). Used by watcher invalidation (§4).
  `Unloaded` nodes: returns `false` (nothing to invalidate; a future first
  load reads fresh state). Absent: `false`.
- `apply_listing(&mut self, path, request_id, listing: &DirListing) -> bool`
  — the stale check and splice in one place:
  - node must be `Loading { request_id }` with matching id, else `false`
    (stale result, dropped — §2.3);
  - replace `children` with nodes built from `listing.entries` (dirs
    `Unloaded`, files inert-`Loaded`), depth = parent depth + 1 (compute
    from path components relative to root, as `insert` does);
  - sort the new sibling list with the existing `sort_nodes` key
    (directories-first, case-insensitive name, path tie-break);
  - set `Loaded { truncation: listing.truncation }`.
  - `path == root`: validate against a tree-held root request id
    (`root_loading: Option<u64>` field set by `begin_loading(root,…)`,
    cleared here), replace `roots`, set `root_truncation`. This keeps
    root re-list uniform with dir re-list.
- `fail_listing(&mut self, path, request_id, message: String) -> bool` —
  matching `Loading{id}` → `Error { message }`, children kept (stale
  entries remain visible under the error row, §2.5). Stale id → `false`.
- `loaded_dirs(&self) -> Vec<PathBuf>` — every dir node in
  `Loaded`/`Loading`/`Error` (i.e. listed at least once or in flight),
  plus the root itself if `root_loading.is_some()` or always (root is
  listed by construction — include it unconditionally; document). Used by
  rescan invalidation (§4) and tests.
- `sort_listing_entries(entries: &mut Vec<ListingEntry>)` (free fn or
  associated fn) — same dirs-first key as `sort_nodes`, for the bootstrap
  lister to truncate **after** sorting (§2.8). `sort_nodes` should be
  refactored to share the key closure.

`ExpansionState` changes: none to the stored set. `expand_to_path` stays
for full trees (tests). Add one lexical helper used by the reveal chain:

- `expand_ancestors(&mut self, root: &Path, path: &Path)` — insert every
  proper ancestor of `path` that lies strictly under `root` (excluding
  `root` itself and `path`), whether or not the tree currently contains
  the node. (The tree-checked variant remains `expand_to_path`.) The
  "strictly under root" guard preserves the documented invariant that the
  state never names the root or anything above it.

### 2.2 Who owns listing: threading and the lister closure

**Decision: the CLI owns the worker thread and channels; `App` owns
request ids, node-state transitions (via `ExplorerTree`), and the request
outbox. Bootstrap owns the actual listing logic behind a closure.**

Rationale, grounded in the current code:

- `docs/architecture/event-model.md`: std threads + mpsc, request ids,
  "Workers never mutate application state directly." `tide-cli::run`
  already embodies this (watcher receiver, 1-lite index thread, results
  applied on the loop thread).
- `tide-app` has no threads/channels today (§1.3.8) and its injected
  closures are synchronous. Giving `App` a `Receiver` + spawn site would
  make every `tide-app` unit test construct-or-avoid a thread, and would
  put provider selection (which walker?) one step from the app layer.
  The closure-injection alternative (`App::with_dir_lister`) was
  considered and rejected for v1: it still leaves thread/channel ownership
  inside `App`. It remains available later if the CLI pump proves awkward.
- Dependency rules (`docs/architecture/dependency-rules.md`): provider
  types must not appear in `tide-app`'s public API; provider selection
  belongs in `tide-bootstrap`. The design satisfies both: `tide-app`
  names only Tide-owned types (`DirListingRequest`, results of
  `Result<DirListing, String>` where `DirListing` is `tide-explorer`'s);
  bootstrap builds the concrete lister from `IgnoreWalker` +
  `StdFileSystem` (both already private wiring in bootstrap).

Concrete shape:

In `tide-app::types` (next to `LinkOpener`/`ImageLoader`, same pattern),
re-exported from `tide_app`:

```rust
pub type DirLister = std::sync::Arc<
    dyn Fn(&std::path::Path) -> Result<tide_explorer::DirListing, String>
        + Send + Sync,
>;

/// One queued directory-listing request (App → worker).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirListingRequest { pub request_id: u64, pub path: PathBuf }

/// One completed listing (worker → App). `result` Err carries the
/// lister/provider error string (WalkError/VfsError Display, mapped in bootstrap).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirListingResult {
    pub request_id: u64,
    pub path: PathBuf,
    pub result: Result<tide_explorer::DirListing, String>,
}
```

In `tide-bootstrap`:

```rust
/// The concrete single-directory lister (IgnoreWalker root-anchored,
/// StdFileSystem fallback), capturing the tree `root` (§2.8).
pub fn dir_lister(root: PathBuf) -> tide_app::DirLister { ... }

/// Worker loop: recv requests, list, send results; exit when the request
/// sender is dropped or a result send fails. Wraps the lister call in
/// catch_unwind so a panicking provider becomes Err instead of a
/// permanently-stuck Loading node (§2.3, Q11).
pub fn dir_listing_worker_loop(
    requests: std::sync::mpsc::Receiver<tide_app::DirListingRequest>,
    results: std::sync::mpsc::Sender<tide_app::DirListingResult>,
    lister: tide_app::DirLister,
) { ... }
```

~`tide-bootstrap` re-exports `DirLister`/`DirListingRequest`/`DirListingResult`
(mirroring its existing `pub use tide_app::{Action, AppError}`) so
`tide-cli` (which depends on bootstrap + app) can name the channel types
without new direct edges — it already depends on `tide_app::Action`.

In `tide-cli::run`, alongside the existing 1-lite index variables:

- `dir_request_tx: Option<Sender<DirListingRequest>>`,
  `dir_result_rx: Option<Receiver<DirListingResult>>` — both `None` until
  the first request (lazy spawn; no thread for sessions that never expand).
- A private helper `pump_dir_listings(app, &mut state…, lister) -> bool`
  (returns "applied anything"), called (a) at the top of each loop
  iteration before the draw gate is consumed, and (b) once more immediately
  after terminal-event handling and watcher handling, so a keypress that
  expands a dir sends its request in the same iteration instead of waiting
  out the 200 ms poll. Pump steps: drain `app.drain_dir_listing_requests()`
  → ensure worker spawned (spawn thread running
  `tide_bootstrap::dir_listing_worker_loop` with
  `tide_bootstrap::dir_lister(tree_root)`; root is fixed, §1.3.7) → send
  each request (send failure: drop handles, next pump respawns; nodes stay
  `Loading` — see failure note in §2.3); then `try_recv` results until
  `Empty`, calling `app.apply_dir_listing(...)` for each, arming
  `RedrawGate` iff any returned `true`. `Disconnected` result channel:
  clear handles (worker died; in-flight nodes remain `Loading` until a
  watcher/user relist supersedes them — accepted v1 limitation, Q11).

Latency note: results arriving during the 200 ms terminal poll are applied
at the next pump, ≤200 ms later while idle — the same bound as watcher and
1-lite index application today. Merging the result channel into the poll
wait is Phase 3 work (`docs/plans/performance.md`), not this design.

### 2.3 Request ids and stale-drop semantics

- `App` mints ids from `next_dir_listing_id: u64` (init in `App::new`),
  starting at 1 (0 never valid), `saturating_add` with wrap-to-1 guard.
  Monotonic per app instance; uniqueness is all that is required (no
  cross-process meaning).
- `App::request_listing(path) -> Option<u64>` (private): asks the tree
  (`load_state`) — if already `Loading`, returns the existing id and does
  **not** queue a duplicate (expand-dedupe). Otherwise mints an id, calls
  `tree.begin_loading(path, id)`, and pushes `DirListingRequest{id,path}`
  onto the outbox. If `begin_loading` returns `false` (absent/not-a-dir),
  no id is consumed visibly (mint-then-check order is an implementation
  detail; document whichever is chosen).
- `App::apply_dir_listing(&mut self, path: &Path,
  result: Result<DirListing, String>, request_id: u64) -> bool` — the
  plan's `apply_dir_listing(path, entries, request_id)`, with `entries`
  widened to `DirListing` (entries + truncation) and `result` carrying
  failure:
  - `Ok(listing)` → `tree.apply_listing(...)`; `Err(msg)` →
    `tree.fail_listing(path, id, msg)` (msg truncated to a display budget
    in `view.rs` §2.5, not here).
  - Returns `true` iff the tree accepted it (id matched a `Loading` node).
    `false` = stale completion: node was invalidated (newer id), removed
    by a parent splice, or never requested. **No state change, no status,
    no selection churn.** The CLI only arms redraw on `true`.
- Stale sources, all covered by the single id check: invalidate-supersede
  (§4), parent re-list replacing the subtree (node gone or recreated
  `Unloaded`), worker respawn after a channel failure (old results die
  with the old channel), collapse/expand flapping (collapse does **not**
  cancel — a `Loading` node keeps its id and the result caches under the
  collapsed dir; re-expand finds `Loaded` children instantly. This is
  deliberate: cancellation would waste the in-flight `read_dir`).
- Worker-thread panic containment: `dir_listing_worker_loop` wraps each
  lister call in `catch_unwind(AssertUnwindSafe(..))` → `Err("lister
  panicked")` on panic, so one bad provider call becomes a per-dir `Error`
  row instead of a dead worker + stuck `Loading` nodes. `panic = "abort"`
  remains forbidden workspace-wide (terminal restore), so unwinding is
  available. (Bootstrap's lister itself must be panic-free by construction;
  catch_unwind is belt-and-braces — Q11.)

### 2.4 Expansion interplay and `open_file` reveal

All App expansion mutations funnel through two private helpers in
`tide-app::explorer`:

- `set_explorer_dir_expanded(path, expanded: bool)` — expand branch calls
  `explorer_expansion.expand(path)` then `ensure_dir_listing(path)`
  (`Unloaded`/`Error` → `request_listing`; `Loaded`/`Loading` → nothing).
  Collapse branch only collapses. Callers replaced: the toggle branch of
  `activate_explorer_selected`, `explorer_expand_selected` (Right/`l`),
  and (via `activate_explorer_selected`) mouse second-click. No other
  production callers of `ExpansionState::expand` exist in `tide-app`
  (`expand_all` has none at all — §1.3.4; if a future "expand all" command
  appears it must call `ensure_dir_listing` for every expanded `Unloaded`
  dir, i.e. a sweep `request_expanded_unloaded_listings()`; noted, not built).
- Error retry is the same path: activating/expanding an `Error` dir
  re-requests (new id). Keyboard and mouse share it (§2.7).

`open_file` reveal (`tide-app::edit`, currently
`explorer_expansion.expand_to_path(tree, &path)` on success) becomes a
resumable chain, because ancestors below the loaded frontier do not exist
as nodes yet:

App field: `pending_reveal: Option<PathBuf>` (target path; `None` = idle).

- `begin_reveal(path)` (called from `open_file` where `expand_to_path`
  was, only if a tree exists and `path` strip-prefixes under `tree.root()`):
  set `pending_reveal = Some(path)`, then `step_reveal()`.
- `step_reveal()`:
  1. Compute lexical ancestors of the target strictly under root,
     shallow→deep (exclude root, exclude target): `[a, a/b, a/b/c]`.
  2. Walk them in order; for the first ancestor that is
     absent-from-tree (parent not yet `Loaded`) → stop, stay pending
     (its parent's pending listing will re-drive us);
     `Unloaded`/`Error` → expand it + `request_listing`, stop;
     `Loading` → expand it, stop;
     `Loaded` → expand it, continue.
  3. All ancestors `Loaded` (and expanded): if the target node now exists
     (`tree.find(target).is_some()`) or not (truncated away / deleted /
     outside listing) → clear `pending_reveal`. **No selection move**
     (parity, §1.3.6) and no status on the missing case (parity: today's
     code is silent).
- `step_reveal()` is re-invoked at the end of every successful
  `apply_dir_listing` (and on `fail_listing` acceptance, where it will
  typically clear the pending target if the failed dir is an ancestor —
  specify: on `Error`, if the failed path is an ancestor of (or equal to)
  the pending target, clear `pending_reveal`).
- Watcher invalidation of a `Loading` ancestor supersedes its id (§4);
  the superseding listing's apply re-drives `step_reveal` the same way.
- A second `open_file` replaces `pending_reveal` wholesale (only the
  latest reveal matters; the buffer already changed).
- Synchronous fallback was considered and rejected for v1: a one-level
  sync list per ancestor inside `open_file` would need a synchronous
  lister in `App` (the §2.2 App-owned-worker design) and would put
  unbounded single-dir latency back on the UI thread (a huge dir is
  exactly the case lazy exists for). The buffer open itself never waits
  on the explorer: `open_file` reads the file directly today, and the
  sidebar reveal catching up asynchronously is invisible except for the
  rows arriving over ~tens of ms. If review wants atomic reveal, the
  fallback is: CLI pump drains the outbox *before* the next draw with the
  worker already warm — already specified in §2.2(b).

`refresh_explorer_and_files` (until it is retired in S4) must, on wholesale
tree replacement, clear the outbox, reset `next_dir_listing_id`? No —
ids must stay unique across the replacement (a late result for the old
tree must not match a new `Loading` node by collision): keep the counter,
clear outbox + `pending_reveal`, and let stale results land on the
id-check in `apply_listing` (old tree's nodes are gone ⇒ `false`).

### 2.5 `flatten_visible` and synthetic rows

`ExplorerFlatEntry` gains:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExplorerEntryKind {
    Node,
    /// Child row under a Loading dir (stale children, if any, precede it).
    Loading,
    /// Child row under an Error dir; carries the failure message.
    Error { message: String },
    /// Trailer row after a truncated dir's kept children (or the root's).
    Truncated { omitted: Option<usize> },
}
```

`ExplorerFlatEntry { kind: ExplorerEntryKind, .. }`; `From<&ExplorerNode>`
sets `Node`. Synthetic rows use `path = parent dir path` (root truncation:
`path = tree root`), `depth = parent depth + 1` (root truncation depth 1),
`is_dir = false`, name `"…"` / error text / `"… N more"` (display text is
finalized in `view.rs`, §2.7; the flat entry carries the structured kind so
the view never string-parses).

`flatten_visible` walk for an expanded dir node, by state:

- `Loaded`: children (recursively), then a `Truncated` row iff
  `truncation` is `Truncated{..}`.
- `Loading{id}`: stale children if any are present (keep-stale, §2.3),
  then a `Loading` row. (No truncation row while re-listing.)
- `Error{message}`: stale children if any, then an `Error` row.
- `Unloaded` while expanded: a `Loading` row and no children. This state
  is unreachable through App's funnel (§2.4) — every App expand requests —
  but `flatten_visible` is pure and defensive: expanded-without-request
  displays as loading rather than as an empty dir. (E.g. a test calling
  `ExpansionState::expand` directly on a lazy tree.)
- Collapsed dirs: node row only, regardless of state (a `Loading`
  collapsed dir shows `▸`; its result caches invisibly).
- Root: after all roots, a root `Truncated` row iff `root_truncation` is
  `Truncated{..}`.

`flatten()` (all nodes, no expansion) is unchanged in shape: it returns
only `Node` rows (`From` sets `Node`), including children of `Loading`
dirs that are stale-present. Document that `flatten` is the "materialized
nodes" view; `node_count` likewise counts materialized nodes only.

Rendering (`tide-app::view::overlay_data` sidebar row construction):
match on `entry.kind`:

- `Node`: existing segment construction verbatim (chevron by expansion,
  folder/file icon by `config.editor.file_icons`, active/modified marks).
- `Loading`: indent(depth−1) guide segments + `("…", "explorer_guide")`.
- `Error{message}`: indent + `("⚠ {message}", "text")` with the message
  truncated to fit the sidebar width (compute from
  `sidebar_width()` minus indent; ellipsis-truncate). Style token: reuse
  `"text"` for v1; a dedicated `explorer_error` theme token is Q12.
- `Truncated{omitted}`: indent + `("… {n} more", "explorer_guide")` or,
  for `omitted: None`, `("… more entries not shown", "explorer_guide")`.

`SidebarRow.is_dir=false, is_active=false, is_modified=false` for all
synthetic rows. No `tide-render-model` change (§1.3.9).

### 2.6 Selection and scroll preservation across async loads

Reuse the pattern `refresh_explorer_and_files` already implements, factored
into one helper used by both (until S4 deletes the old caller):

```rust
/// Re-derive explorer_selected after the visible list changed:
/// by selected path if still visible, else clamp previous index.
fn restore_explorer_selection(&mut self, previous_path: Option<PathBuf>, previous_index: usize)
```

`apply_dir_listing` (App) sequence:

1. Capture `previous_path = selected_explorer_entry().map(|e| e.path)`
   **and its kind** (a synthetic selection is preserved by parent path +
   kind — matching by `(path, kind)`; a `Loading` row whose listing just
   landed no longer exists, so it falls back to the clamped-index rule,
   which lands on the dir row or a neighbor — acceptable, document),
   `previous_index = explorer_selected`.
2. `tree.apply_listing` / `fail_listing`.
3. `restore_explorer_selection(...)` over the new visible list (only
   `Node` and synthetic rows participate; identity is `(path, kind)`
   with `Error` compared ignoring message? — message is part of kind
   equality; simpler: match `Loading`/`Truncated` exactly, `Error` by
   path only. Specify in code, test it.)
4. `explorer_hover = None` (index may name a different entry — same rule
   as `refresh_explorer_and_files`).
5. `clamp_explorer_scroll()` then `ensure_explorer_visible()` — parity
   with refresh. **Caveat:** `ensure_explorer_visible` yanks the scroll
   window to the selection even when the user wheel-scrolled away
   (wheel deliberately leaves selection unchanged, `mouse.rs`). Applying
   a listing the user is watching scroll would fight them. Recommended
   v1: call `ensure_explorer_visible` only if the selected entry's index
   changed **or** the selection is now outside the effective window;
   document as Q6 for review.
6. `step_reveal()` (§2.4).

Insertion-above case (the common one: expanding a dir above the selected
row): selected path keeps identity, index is recomputed — this is the
whole point of step 3 and must have a dedicated test (§5).

### 2.7 Keyboard and mouse over synthetic rows

**Decision for v1: synthetic rows occupy indices in the visible list**
(they are entries in `flatten_visible`, so renderer, `overlay_data`
selection index, `explorer_sidebar_window`, wheel clamping, and hover all
keep working with zero geometry changes). Navigation does not skip them
in v1 (Q1). Semantics per surface:

- Keyboard (`handle_explorer_key` via `activate_explorer_selected`):
  - `Node` dir → existing toggle (+ ensure listing, §2.4); `Node` file →
    existing `open_file` path.
  - `Loading` row → status `"Loading…"` (or the dir name), no state change.
  - `Error` row → retry: `request_listing(parent_path)` (new id; the
    `Error` node transitions via `begin_loading`), status cleared.
  - `Truncated` row → status `"{n} more entries in {dir} not shown"`.
  - `Left`/`Right`/`h`/`l` on synthetic rows: no-ops (existing
    `if entry.is_dir` guards already make files no-op; extend the same
    guard to `kind != Node` in `explorer_expand_selected` /
    `explorer_collapse_selected`).
  - Up/Down/Page/Home/End: index arithmetic unchanged; they may rest on
    a synthetic row. `clamp_explorer_selected` unchanged.
  - `Alt+Enter` copy-link is unaffected: `copy_link_destination` operates
    on the document cursor link, not the explorer selection.
- Mouse (`tide-app::mouse`):
  - Row→index mapping (`explorer_sidebar_window` + `start + row − 1`) is
    unchanged code: synthetic rows are drawn rows, so clicks map to the
    row actually drawn. Hover (`handle_mouse_move`) likewise unchanged.
  - Press on a synthetic row: focus explorer; **do not change
    `explorer_selected`** (a click on "…" must not make it the selection
    just because it was clicked — keyboard retains ownership of selection
    identity); then: `Error` → retry-list parent dir; `Loading` /
    `Truncated` → redraw only. Implement as an early branch in the
    sidebar-entry click arm before the `was_selected` logic.
  - Second-click activation logic is bypassed for synthetic rows (they
    never become `explorer_selected` via mouse, so `was_selected` is
    meaningless there).
- Wheel: unchanged (length now includes synthetic rows; clamping via
  `effective_explorer_scroll` already generic).

Known v1 wart (accepted, Q1): keyboard can rest the selection on a "…"
row, and `Home`/`End` can land on the root truncation trailer. The
alternative (skip synthetic rows in all nav math) touches six nav sites
and the clamp invariant; deferred unless review insists.

### 2.8 Bootstrap lister: root-anchored single-directory listing

`dir_lister(root)` returns a closure capturing `root` and the providers
(`IgnoreWalker`, `StdFileSystem` — the same private `walker()`/
`file_system()` constructors bootstrap already uses). For a requested
dir `D`:

1. `depth_below_root = D.strip_prefix(root).components().count()`
   (root itself → 0). If `D` is not under `root` (should not happen via
   App; watcher requests are root-scoped too), fall back to walking `D`
   directly with `max_depth 1` (documented divergence, debug_assert in
   tests only).
2. `options = WalkOptions::default().with_max_depth(depth_below_root + 1)`
   — no `max_entries` (async: exact count, step 4). `include_hidden=false`,
   `respect_ignore_files=true` (defaults) preserve today's filtering.
3. `walker.walk(root, &options)`:
   - `Ok(entries)` → keep `entry.parent() == D`, map to
     `ListingEntry{path, is_dir: entry.is_dir()}`.
   - `Err(_)` → fallback `file_system.list_dir(D)` → map `DirEntry`s
     (no ignore filtering — parity with today's fallback, §1.3.3);
     `Err(e)` → `Err(e.to_string())` (the node becomes `Error`).
4. Sort with `tide_explorer::sort_listing_entries`, truncate to
   `MAX_DIR_LISTING_ENTRIES` (5,000; rename of today's
   `MAX_ROOT_LISTING_ENTRIES`, same value — one cap constant for any
   single dir), `omitted = Exactly(len − cap)` when over.
5. Return `DirListing{entries: kept, truncation}`.

Cost: each expand re-walks from the root to `depth(D)+1`, enumerating
sibling subtrees shallowly. Worker-thread only, user-paced; the root-level
enumeration is the same work the sidebar already did once at startup.
Optimization (cache level listings) is explicitly out of scope; Q2 records
the alternative (`parents(true)`, rejected: it would consult ignore files
**above** the tree root, breaking the documented "results depend only on
the tree under the root" invariant).

Root listing at startup (`rebuild_explorer_root_only`) reuses the same
options shape but stays in bootstrap's existing build path, with two lazy
changes: (a) construct via `ExplorerTree::from_listing` with
`Truncated{omitted: None}` when the walk filled the cap — detected by
requesting `max_entries = cap + 1` and dropping the extra entry
(§1.3.6/L6: today's code cannot tell truncation from exact fit; the probe
can); (b) `files` for the initial palette seed (§3) = non-dir entries
among the kept root entries. The synchronous root walk keeps its cap+1
probe (unknown count) rather than an exact count, because counting exactly
requires enumerating the whole root directory on the UI thread — the very
cost 1-lite removed. Async root re-lists go through the lister (exact).

`rebuild_explorer_and_files` (full walk) survives until S4 (it feeds the
1-lite background application during S2–S3, then feeds only the palette
indexer in S4, then is deleted or demoted to a test helper in S6 — decide
in S4; its tests in `tide-bootstrap` need migration either way).

---

## 3. Palette index design

### 3.1 Shape of the index in `App`

`App.files: Vec<PathBuf>` remains the storage, with a new invariant:
**sorted ascending by path** (matches walker order; maintained by batches
+ patches below). New App fields in `tide-app::app`:

- `palette_indexing: bool` — an index worker generation is in flight.
- `files_generation: u64` — the accepted generation (0 = legacy/test
  seeding via `with_files`, which sets `palette_indexing=false`).
- `files_truncated: bool` — the 50k cap was hit (for the capped-empty
  hint, §3.4; Q8).

`PaletteState` (`tide-app::types`) is **unchanged**: indexing status is
App-level and read by `overlay_data` at render time, so there is one
source of truth and `open_palette` needs no indexing snapshot logic.

New `App` methods (`tide-app::palette` / `tide-app::explorer` as fits):

- `begin_files_reindex(&mut self, generation: u64, clear: bool)` —
  sets `files_generation`, `palette_indexing=true`,
  `files_truncated=false`; `clear` empties `files` (rescan restart) vs
  keeps the seed (startup: root files from `with_files` are a subset of
  the true index, and dedupe-on-append absorbs them — §1.3.7 root note).
  If the palette is open, recompute preserving selection (below).
- `apply_files_batch(&mut self, generation: u64, batch: Vec<PathBuf>) -> bool`
  — `false` (dropped) iff `generation != files_generation`. Otherwise:
  for each path, `binary_search` insert-if-absent (sorted invariant;
  O(batch log n)); then, if the palette is open, one
  recompute-preserving-selection. Sets `palette_indexing=true`
  defensively (a batch only arrives mid-index).
- `finish_files_reindex(&mut self, generation: u64, truncated: bool)` —
  stale-generation drop as above; else `palette_indexing=false`,
  `files_truncated=truncated`; if palette open, recompute-preserving.
  Status surfacing: Q8 (default: no status write; the palette empty-state
  line in §3.4 carries "capped" text when relevant).
- `index_file_created(&mut self, path: &Path)` /
  `index_file_removed(&mut self, path: &Path)` — sorted insert/remove
  (binary search both ways, no-op if already present/absent); palette
  recompute-preserving if open. Called by the CLI watcher mapping (§4)
  which filters out directories for created.
- `recompute_palette_preserving_selection()` — new private variant of
  `recompute_palette`: capture the currently selected filtered path (if
  any), run the existing recompute with `reset_selection=false`, then
  restore `selected` to that path's new index if still present, else
  clamp (existing `ensure_palette_selection_visible` finishes the job).
  User typing/backspace/paste keeps today's reset behavior
  (`recompute_palette(true)` call sites unchanged); only index-driven
  recomputes preserve. This is mandatory: today's `with_files`/
  `refresh_explorer_and_files` reset-on-apply would yank the user's
  selection on every batch (§1.2/L7 companion fact).

`with_files(files)` (builder) keeps its exact current semantics (replace +
reset-recompute) as the test/seed API; bootstrap startup switches the
seed to it, then the CLI immediately begins generation 1 (§3.3). Tests in
`tide-app::tests` that use `with_files` are untouched.

### 3.2 Worker, batches, backpressure, walker streaming

CLI owns one palette-index thread (successor of the 1-lite index thread in
`tide-cli::run`), spawned after the first frame:

```rust
// tide-cli private
enum IndexMsg {
    Batch { generation: u64, entries: Vec<PathBuf> },
    Done  { generation: u64, truncated: bool },
}
```

- Spawn: `generation` from a `u64` counter in `run()` (starts 1);
  `Arc<AtomicBool>` cancel flag; `mpsc::channel::<IndexMsg>()`
  (unbounded — see backpressure). Thread body calls a new bootstrap fn:

  ```rust
  // tide-bootstrap
  pub struct FileBatchStats { pub emitted: usize, pub truncated: bool }
  pub fn for_each_file_batch(
      root: &Path,
      cancel: &std::sync::Arc<std::sync::atomic::AtomicBool>,
      batch_size: usize,
      on_batch: &mut dyn FnMut(Vec<PathBuf>) -> bool, // false = stop sending
  ) -> FileBatchStats
  ```

  CLI's closure sends `Batch{generation, entries}` and returns
  `send.is_ok() && !cancel.load(..)`. After it returns, the thread sends
  `Done{generation, truncated}` (send failure = receiver gone = exit).
  Root change (future, §1.3.7): CLI increments generation, sets cancel,
  drops the receiver (worker's next send fails → thread exits), calls
  `app.begin_files_reindex(new_gen, clear=true)`, spawns anew. Stale
  batches that somehow arrive are dropped by the generation check in
  `apply_files_batch` — belt and braces, and unit-testable without threads.

- Walking, two implementations behind `for_each_file_batch`:
  - **S4 (initial): one-shot + chunk.** `walker().walk(root,
    &explorer_walk_options())` (50k cap as today), filter `!is_dir`,
    chunk into 1,024-entry `Vec<PathBuf>`s, `on_batch` per chunk. No
    `tide-walker-api` change. Transient `Vec<WalkEntry>` lives on the
    worker only. First batch arrives no earlier than today's single
    application — the win in S4 is UI decoupling (indexing state, partial
    palette after the walk chunks drain, no tree replacement), and the
    tree going lazy is S1–S3.
  - **S5 (optional streaming): new `Walker` method.** Add to
    `tide-walker-api`:
    `fn walk_in_batches(&self, root, options, batch_size,
    on_batch: &mut dyn FnMut(&[WalkEntry]) -> bool)
    -> Result<WalkBatchStats, WalkError>` with a **default impl** (call
    `walk`, chunk, invoke) so other providers are unaffected. Override in
    `tide-walker-ignore` reusing its existing `builder.build()` iterator
    loop: accumulate into a batch vec, flush at `batch_size`, honor
    `max_entries`, stop when the callback returns `false` or the cancel
    flag reads true (cancel check inside bootstrap's wrapper, since the
    trait knows no atomic). `WalkBatchStats{emitted, truncated}` —
    `truncated` needs the iterator peeked one past the cap (pull one more
    entry than `max_entries` before deciding). This is a small, contained
    contract addition; only worth doing if S4's first-batch latency shows
    up in benchmarks (decision gate in §5/S5).

- Backpressure/batching interval: the channel is unbounded `std::mpsc`;
  total queued entries are bounded by the index itself (≤50k paths — the
  batches partition the index), so memory cannot run away even if the UI
  stalls. The UI pump (§2.2 pattern, same loop region as dir results)
  drains with `try_recv` until `Empty`, **coalesces** consecutive
  same-generation `Batch` messages into one `Vec`, and calls
  `apply_files_batch` once per loop iteration — so recompute cost is
  O(index) per ~200 ms pump at worst, not per batch, and zero recomputes
  while the palette is closed (apply still appends; recompute guard is
  `if self.palette.is_some()` as today). A `sync_channel` bound was
  considered and rejected: it would block the walker thread on UI stalls
  for no memory benefit given the 50k partition bound.

- Memory bound: `explorer_walk_options` cap 50,000 **entries** (dirs
  included in the count, files filtered after — today's semantics, kept)
  bounds both the worker's transient vec and `App.files`. `Done.truncated`
  reports whether the cap cut the walk (`emitted == cap` + probe, or the
  streaming peek). Per-entry dedupe on the App side is `binary_search`
  (no side `HashSet` — keeps the 50k-path memory to one `Vec<PathBuf>`).

### 3.3 Startup and refresh sequencing (replacing call sites)

Every production call site of the four relevant APIs, and its fate:

| Call site (today) | After S3 | After S4 (final) |
|---|---|---|
| bootstrap `build_app_with_config`: `rebuild_explorer_root_only` → `.with_explorer(tree).with_files(files)` | Unchanged (tree now `from_listing`, dirs `Unloaded`) | Unchanged |
| cli `run` after first frame: spawn thread `rebuild_explorer_and_files` → channel | Unchanged until S3 watcher change (see below) | Replaced by the §3.2 index thread: `app.begin_files_reindex(1, clear=false)` then spawn; pump applies `Batch`/`Done`. The full-walk **tree** result is discarded even in S3-interim (only files used) — implement in S3 as: thread still runs `rebuild_explorer_and_files`, CLI calls new `app.set_files_index_complete(files)` (sets vec, `palette_indexing=false`, recompute-preserving) and drops the tree. |
| cli `run` watcher: `rebuild_explorer_and_files` + `refresh_explorer_and_files` | **Deleted.** Replaced by §4 mapping (`invalidate_dir` + index patches). `batch_needs_tree_rebuild` deleted with it. | — |
| cli `run` watcher skip gate `index_receiver.is_none()` | Deleted with the block above. No more skip-while-in-flight: tree re-lists and index batches are independent; the L4 staleness window disappears because invalidations queue as requests instead of being dropped. | — |
| `App::refresh_explorer_and_files` (definition, `explorer.rs`) | Kept (bootstrap tests + S2 interim), plus clears outbox/reveal (§2.4). | **Deleted**, with its tests migrated to `apply_dir_listing` equivalents. |
| `App::with_files` (definition) | Kept (seed + tests). | Kept (seed + tests). |
| `App::with_explorer` (definition) | Kept; resets view state as today; tree may now contain `Unloaded` dirs. | Kept. |
| Tests (`tide-app::tests`, bootstrap tests) | Migrated per slice (§5). `with_files`/`with_explorer` test usages remain valid. | `refresh_explorer_and_files_*` tests rewritten against apply/invalidate. |

Palette UI states (`overlay_data` → `PaletteData`):

- `tide-render-model::PaletteData` gains `pub indexing: bool` and
  `pub indexed_files: usize` (serde of the draw: App sets them from
  `palette_indexing` / `files.len()`). All literal constructions of
  `PaletteData` in `tide-render-ratatui` tests and `tide-app` must be
  updated (grep-able single struct).
- `draw_palette` (`tide-render-ratatui::palette`): **geometry-free v1** —
  when `indexing` is true, the prompt line becomes
  `"> {query}  (indexing… {indexed_files} files)"`; when additionally
  `items` is empty, the first body line is the same text dimmed (no
  selection possible: `palette_item_at` already returns `None` for an
  empty `filtered`). No `palette_box`/`capacity()` change, so app
  hit-testing cannot drift. A dedicated footer row (stealing one capacity
  row uniformly) is Q9 if review wants it.
- Empty-before-index: `open_palette` over an empty/partial index works
  as today (empty query matches current `files`); typing during indexing
  recomputes over the partial index and each batch re-filters preserving
  selection (§3.1). `Enter` on an empty filtered list stays a no-op
  (`open_palette_item` already guards).
- Completion with zero files (empty root): `Done` clears `indexing`;
  palette shows the existing empty-filtered presentation. No special case.

### 3.4 What this does not change

Matcher behavior (`recompute_palette` labels/search), palette key/mouse
handling, modal exclusivity, and `open_palette_item` error semantics are
untouched. The O(files) label rebuild per recompute (L7) is pre-existing
and out of scope; batch coalescing (§3.2) bounds how often it runs.

---

## 4. Watcher invalidation

Replaces the `tide-cli::run` watcher block's tree handling (lines calling
`batch_needs_tree_rebuild` + `rebuild_explorer_and_files` +
`refresh_explorer_and_files` + the `index_receiver.is_none()` gate).
`handle_external_change` dispatch (`events_match_current`) is unchanged
and still runs after tree/index handling.

### 4.1 Mapping (`WatchEvent` → actions)

New pure helper in `tide-cli` (unit-testable like the existing
`batch_needs_tree_rebuild` tests):

```rust
struct WatcherActions {
    dirs_to_invalidate: Vec<PathBuf>,   // deduped, root = tree root for root itself
    files_created: Vec<PathBuf>,        // palette patches (non-dir only, §4.2)
    files_removed: Vec<PathBuf>,
    rescan: bool,                       // path-less Other, or unmappable paths
}
fn watcher_actions(events: &[WatchEvent], root: &Path, current: Option<&Path>) -> WatcherActions
```

Per coalesced event (the `EventCoalescer` already folded same-path bursts
and cancelled create-then-remove pairs):

| Event | Tree action | Palette action |
|---|---|---|
| `Created` path `p` under root | `invalidate_dir(parent(p))` — parent may be the root (tree-level root re-list, §2.1) | if `p` is not a dir (§4.2): `index_file_created(p)` |
| `Removed` `p` | `invalidate_dir(parent(p))` | `index_file_removed(p)` |
| `Renamed [from, to]` | invalidate both parents (dedupe if same) | removed(from); created(to) if non-dir |
| `Changed` `p` == bound file (`same_path`), any other path in batch likewise | **none** (content-only; membership unchanged; bound-file reload path handles content, fingerprint handles echo) | none |
| `Changed` other `p` | if `p` is a directory: `invalidate_dir(parent(p))` (dir metadata churn can hide membership changes); if file/non-dir: none. Statuses: one `metadata` call per Changed path (bursts are coalesced; acceptable). If stat fails (vanished): treat as Removed-parent invalidate. | if file missing from index and stat says non-dir: `index_file_created(p)` (catches a missed create) |
| `Other` with paths | invalidate each path's parent | — (conservative; rare) |
| `Other` path-less (rescan notice) | `rescan = true` → §4.3 | `rescan = true` → §4.3 |
| Path not under root (lexical), incl. canonical-vs-relative mismatch (§1.3.12) | if canonicalized path is under canonicalized root: remap by rejoining onto the lexical root, then apply the row above; else ignore entirely | same |

`invalidate_dir` on `App` (§2.1 tree `invalidate`): `Loaded`/`Error`/
`Loading` dirs get a fresh id (superseding any in-flight — the stale result
is dropped by id check, §2.3); `Unloaded` dirs are **ignored** (their first
expand lists fresh state — no dirty flag needed, and no request is queued
for dirs the user has never opened); absent dirs ignored. This is the
"unloaded dirs: ignore until load" horn of the plan's question, chosen
deliberately: a dirty-flag would queue listings for never-opened dirs on
every build touch, reintroducing full-tree work through the back door.
The one exception is `pending_reveal` ancestors (§2.4): those are always
`Loading`/`Loaded` by construction, never `Unloaded`-and-pending, so no
case is lost.

Root itself: `parent(p) == root` for direct children → root re-list via
the tree-root path in `begin_loading`/`apply_listing` (§2.1), stale root
children kept visible meanwhile.

### 4.2 Palette patch filtering

`WatchEvent` carries no kind-of-path bit (`tide-watch-api` `WatchKind` is
coarse by design). For `Created`/`Renamed(to)`, the CLI checks
`std::fs::metadata(p).map(|m| !m.is_dir())` before `index_file_created`;
a vanished path between event and check is skipped (a later burst or
rescan reconciles). `Removed` needs no stat (removal from the sorted vec
is a no-op if absent). Patches apply during indexing too: dedupe-on-insert
makes a later worker batch carrying the same path a no-op (§3.1).

### 4.3 Rescan (`Other` path-less) and own-save echo

- Rescan: `app.invalidate_loaded_dirs()` (every `Loaded`/`Loading`/`Error`
  dir + root, §2.1 `loaded_dirs`) **and** palette restart
  (`generation += 1`, cancel old worker, `begin_files_reindex(new,
  clear=true)`, respawn). `Unloaded` dirs untouched (fresh on expand).
  Bounded by user-opened dirs + one index walk; rescan is a rare backend
  notice, so the nuclear option is proportionate. Q10.
- Own-save echo: unchanged, two layers already exist and both stay —
  `Changed`-on-bound-file events map to no tree/index action (§4.1), and
  `handle_external_change`'s fingerprint check (B19) suppresses the
  reload. Tide's own saves therefore cause zero listings and zero index
  churn. (A save that *creates* the bound file — first save of a new
  buffer — arrives as `Created` on the bound path: tree parent re-list
  is correct there, and the palette insert is a dedupe no-op if the
  walker already had it. Fine.)

### 4.4 Debounce

Unchanged mechanism: `EventCoalescer` folds bursts; the loop drains once
per iteration (200 ms poll cadence). Added dedupe: `watcher_actions`
returns each dir once per batch regardless of how many events touch it,
and `invalidate_dir` supersedes rather than queues duplicates. Residual
thrash risk: a build continuously touching a `Loaded` dir re-lists it per
burst (each request supersedes the last; results keep landing and being
dropped). Mitigation options (Q5): none in v1 beyond coalescing; if
profiling shows thrash, add a CLI-side per-dir last-request timestamp and
skip re-invalidate within ~150 ms of the previous request for that dir
(the in-flight result is at most 150 ms stale). Listing is read-only, so
thrash wastes worker time but cannot loop writes.

Explicitly deleted: `batch_needs_tree_rebuild` and its tests (replaced by
`watcher_actions` tests, §5). B10's own-save skip is subsumed by the
`Changed`-on-bound row above.

---

## 5. Migration slices (each leaves the tree test-green)

Order: explorer model → app plumbing (simulated worker) → bootstrap
lister + CLI worker + watcher-tree → palette decoupling → optional
streaming walker → cleanup/bench. After S3 the user-visible behavior is
fully lazy for the tree; S4 removes the last whole-tree application.
Verification for every slice (per `CLAUDE.md`):
`cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo fmt --all -- --check`, `bash scripts/check-dependency-boundaries.sh`
(use `mise exec -- cargo …` if cargo is off PATH; `blaze` is broken on
this machine per `CLAUDE.md` — do not use it).

### S1 — `tide-explorer` node states (no behavior change)

Files: `crates/features/tide-explorer/src/lib.rs` (+ README).

- Add `NodeLoadState`, `DirTruncation`, `ListingEntry`, `DirListing`;
  `ExplorerNode.load_state`; `build`/`from_walk_entries` → dirs `Loaded`;
  `from_dir_entries` → dirs `Unloaded`; new `from_listing`; `filter`
  clones state.
- `ExplorerTree::find_mut`, `load_state(path)`, `begin_loading`,
  `invalidate`, `apply_listing`, `fail_listing`, `loaded_dirs`,
  `root_truncation` field + root loading id; `sort_listing_entries`
  (share key with `sort_nodes`).
- `ExplorerFlatEntry.kind` + `ExplorerEntryKind`; `flatten_visible`
  synthetic rows per §2.5; `ExpansionState::expand_ancestors`.
- `tide-app` compile-compat only if the compiler demands it (the new
  field is pub; `overlay_data` ignores `kind` in this slice — App
  behavior must be byte-identical: full trees are all `Loaded`, so no
  synthetic rows appear).

Tests (in `tide-explorer`): constructor states (`build` → Loaded,
`from_listing` → Unloaded dirs, `from_dir_entries` → Unloaded);
`apply_listing` happy path (children replaced, dirs-first resort,
depths); stale id dropped (`apply`/`fail` return false, no change);
`begin_loading` dedupes while `Loading`; `invalidate` supersedes id;
`fail_listing` keeps stale children; truncation rows (root + dir,
`Exactly` and unknown); `Loading`/`Error` rows under expanded dirs with
and without stale children; expanded-`Unloaded` defensive `Loading` row;
`loaded_dirs`; `expand_ancestors` never inserts root/above and needs no
tree presence; existing tests untouched and green.

Effort: S–M (~½–1 day). Risk: low (pure model, no threads).

### S2 — `tide-app` plumbing with a simulated worker

Files: `crates/application/tide-app/src/{types,app,explorer,edit,view,lib}.rs`,
`tests.rs`.

- `DirLister`/`DirListingRequest`/`DirListingResult` types + re-exports.
- `App` fields: outbox, `next_dir_listing_id`, `pending_reveal`.
- `request_listing`/`ensure_dir_listing`, `drain_dir_listing_requests`,
  `apply_dir_listing`, `invalidate_dir`, `invalidate_loaded_dirs`,
  `restore_explorer_selection` (extracted from
  `refresh_explorer_and_files`), `set_explorer_dir_expanded` funnel +
  call-site swaps (`activate_explorer_selected`,
  `explorer_expand_selected`), synthetic-row handling in
  `activate_explorer_selected` (status/retry), `open_file` →
  `begin_reveal`/`step_reveal`, `view::overlay_data` synthetic segments
  (§2.5), mouse synthetic-press branch (§2.7), keyboard guards for
  synthetic rows in expand/collapse-selected.
- `refresh_explorer_and_files`: clear outbox + `pending_reveal` on
  wholesale replace (§2.4). Production behavior in this slice is
  unchanged (nobody drains the outbox yet; expands during the 1-lite
  window still queue-and-wait, then get cleared when the walk lands —
  visually identical to today).

Tests (`tide-app::tests`): expand queues exactly one request (second
expand while `Loading` queues none); simulated landing via
`drain_dir_listing_requests` + manual `apply_dir_listing` (the worker
stand-in pattern for all later app tests); collapse-during-loading caches
the result; stale id apply returns false and changes nothing; selection
preserved by path when a listing inserts rows above it; selection falls
back to clamp when the selected path vanishes; hover cleared on apply;
reveal chain across three landings (open deep file in a root-only tree →
one ancestor requested per landing → all expanded, selection unmoved);
reveal of outside-root path does nothing; `Error` activate retries with a
new id; mouse click on Error row retries without moving selection;
truncation-row activate sets status; `refresh_explorer_and_files` clears
the outbox.

Effort: M (~1–2 days). Risk: medium — selection/scroll invariants are the
blast radius; existing explorer tests are the safety net.

### S3 — Bootstrap lister, CLI dir worker, watcher tree invalidation

Files: `crates/application/tide-bootstrap/src/lib.rs`,
`crates/application/tide-cli/src/main.rs`, `tide-bootstrap` tests,
`tide-cli` tests.

- Bootstrap: `dir_lister(root)` (§2.8 root-anchored, fallback, sorted
  truncation, `MAX_DIR_LISTING_ENTRIES` rename), `dir_listing_worker_loop`
  (catch_unwind per request), re-exports. `rebuild_explorer_root_only`
  switches to `from_listing` + cap+1 probe truncation
  (`Truncated{None}`), seed files = kept non-dir entries. Its existing
  test (`root_only_listing_excludes_nested_entries`) updated/extended:
  root truncation unknown-count, subdir listing via lister excludes
  root-`.gitignore`d nested dir (the §1.3.2 fixture: root `.gitignore`
  `src/gen/` → listing `src/` has no `gen`), fallback path listing.
- CLI: worker spawn/pump (§2.2, both pump points), `watcher_actions`
  (§4.1) replacing the rebuild block; `batch_needs_tree_rebuild` deleted;
  1-lite bg thread temporarily applies **files only** via new
  `App::set_files_index_complete` (tree discarded) so S3 lands without S4.
- App (small, pulled forward from S4 so the palette never regresses):
  `index_file_created`/`index_file_removed` (§3.1, sorted insert/remove +
  preserving recompute) and `set_files_index_complete`. The CLI §4.2
  stat filter for created patches lands here too. Generation/batch
  machinery (`begin_files_reindex` etc.) is still S4.
- Integration test (the plan's barrier test), in `tide-cli` tests:
  tempdir root with `sub/nested.md`; `EditorApp` via
  `tide_bootstrap::build_app` (precedent: `finish_after_stop` test);
  gate-controlled lister (`Arc<(Mutex<bool>, Condvar)>`: blocks until
  released) passed to a thread running
  `tide_bootstrap::dir_listing_worker_loop` over test-owned channels;
  drive the app with a public sidebar mouse press on the `sub/` row
  (row 1, `sub` is the only entry → preselected → click activates →
  expand + request queued); drain the outbox into the worker channel;
  assert (a) `app.view()` already renders (first-frame proxy) with a
  `"…"` sidebar row and no result applied while the gate is shut,
  (b) after opening the gate and applying the received result,
  `nested.md` is visible in `overlay_data`. Real first-frame timing is
  re-verified with `scripts/bench/first-frame.py` in S6, not in the test.

Tests additionally: `watcher_actions` matrix (own-save `Changed` → empty;
sibling create → parent invalidate + file created; rename across dirs →
two invalidates; path-less → rescan; outside-root ignored;
canonical/relative remap); worker-loop barrier test above;
`pump` coalescing is covered indirectly (drain-all-then-apply).

Effort: M (~1–2 days). Risk: medium-high — ignore-semantics fixture and
watcher mapping are the correctness core; the root-anchored cost (Q2) is
the perf risk.

### S4 — Palette index decoupling; retire whole-tree application

Files: `tide-app` (`palette.rs`, `explorer.rs`, `app.rs`, `types.rs`),
`tide-bootstrap/src/lib.rs`, `tide-cli/src/main.rs`,
`tide-render-model/src/overlay.rs`,
`tide-render-ratatui/src/{palette.rs,lib.rs}` tests, app tests.

- App: `begin_files_reindex`/`apply_files_batch`/`finish_files_reindex`/
  `index_file_created|removed`, `recompute_palette_preserving_selection`,
  `files_generation`/`palette_indexing`/`files_truncated` fields,
  `set_files_index_complete` (from S3) deleted once batches land.
  `refresh_explorer_and_files` **deleted**; its call sites per §3.3 table
  (bg index apply → batch/finish pump; watcher rebuild → §4 patches).
- Bootstrap: `for_each_file_batch` (one-shot+chunk implementation),
  `FileBatchStats`; `rebuild_explorer_and_files` now serves only the
  indexer (or is folded into `for_each_file_batch` — decide here; its
  tests migrate to batch-equivalence assertions).
- CLI: index thread per §3.2 (spawn after first frame,
  `begin_files_reindex(1, clear=false)`), pump coalescing batches,
  `Done` handling; delete the 1-lite `index_receiver` block and the S3
  files-only interim. (Watcher palette-patch dispatch already landed in
  S3; here it just starts running against the batch-maintained index.)
- Render: `PaletteData{indexing, indexed_files}` + `draw_palette`
  prompt-suffix/empty-line (§3.4); fix all `PaletteData` literals
  (tide-render-ratatui tests, tide-app constructions).
- Docs: `crates/features/tide-explorer/README.md`,
  `crates/application/tide-app/README.md` (explorer/palette sections,
  keymap unchanged), root `README.md` limitations note if it mentions
  explorer immediacy, `docs/plans/performance.md` Phase 1 checkboxes,
  `docs/architecture/perf-budget.md` (§5/S6 measurement).

Tests: generation stale batch/finish dropped; batch dedupe + sorted
invariant (seed overlap case); palette selection preserved by path across
batch while open (and reset still occurs on user typing); indexing flag
transitions (begin → batch → finish; open-palette-during-indexing shows
partial results); `index_file_created/removed` insert/remove + palette
recompute; truncated finish sets `files_truncated`; vertical-slice test
(`tide-bootstrap/tests/vertical_slice.rs`) still green (palette not
exercised there — add a palette-open assertion via `handle_event` Ctrl+P
+ overlay check if cheap).

Effort: M–L (~2 days). Risk: medium — mostly plumbing; the
selection-preservation recompute is the subtle part.

### S5 — (Optional, gated) streaming walker

Files: `tide-walker-api`, `tide-walker-ignore`, bootstrap
`for_each_file_batch` rewire.

Implement `walk_in_batches` default + `ignore` override (§3.2). Gate: only
if S6 benchmarks (or user report) show palette-results-arrive-too-late on
large trees; the S4 chunked index already meets the plan's functional
requirements. Tests: batch equivalence with `walk` on the existing
walker-ignore fixture (same set, batch boundaries honored, cap+
truncated flag via the one-past peek), cancel-stops-mid-walk.

Effort: S (~½ day). Risk: low-medium (new trait method; default impl
keeps other providers compiling).

### S6 — Cleanup, docs, measurement

- Delete dead code (`rebuild_explorer_root_only` if superseded by the
  lister-based root build — keep the name if the shape survives; audit
  `from_walk_entries` remaining callers), update READMEs/keymap docs,
  `docs/bug-log.md` B10/B11/B20 status lines.
- Re-run `scripts/bench/first-frame.py` in `$HOME` and `/` and
  `scripts/bench/mem-cpu.py` (isolated `XDG_CONFIG_HOME` per the plan's
  warning); record numbers in `docs/architecture/perf-budget.md` against
  §6's table; RSS in `$HOME` steady state is the ruling evidence for
  L1.
- `bash scripts/check-workspace.sh` green.

> **Status 2026-12-13 (S6 cleanup, shim removal only):**
> `App::refresh_explorer_and_files` is deleted from `explorer.rs`
> (with its now-unused `HashSet` import); the remaining
> `tests.rs`/`tests_lazy.rs` callers are migrated to
> `with_explorer`/`with_files`, `invalidate_dir` +
> `apply_dir_listing`, and `index_file_created`. The rest of S6
> (dead-code audit beyond this shim, README updates, benchmarks)
> remains open.

Effort: S (~½ day + bench time).

---

## 6. Alternatives and recommendation

Targets: (T1) first frame ≤30 ms any cwd · (T2) RSS ≤20 MiB empty · (T3)
expand/palette usable immediately in any cwd · (T4) no UI-thread full-tree
work on watcher bursts · (T5) bounded memory (50k index / 5k per dir).

| Variant | T1 | T2 | T3 | T4 | T5 | Notes |
|---|---|---|---|---|---|---|
| **A. Keep 1-lite, tweak caps** | ✓ (already) | ✗ full 50k tree + duplicate files kept (§1.2/L1, est. +10–15 MiB) | ✗ L2/L3 windows remain | ✗ L5 remains (sync rebuild) | ~ (caps exist, silent truncation L6) | Lowering the full-walk cap (e.g. 5k) would bound RSS but silently drop most files from the palette on big trees and still leaves L2/L4/L5. Raising caps worsens everything. Cheapest option; fails the plan's own targets. |
| **B. Hybrid: lazy tree (S1–S3) + chunked bg palette index (S4)** | ✓ (root sync listing, unchanged) | ✓ tree = root level + opened dirs; index = ≤50k paths once (~4–6 MiB) | ✓ expand lists on demand; palette fills via batches after one walk | ✓ watcher → per-dir re-lists on worker | ✓ 5k/dir with row, 50k index with flag | **Recommended.** No `tide-walker-api` change; S5 streaming deferred behind a measurement gate. |
| **C. Full Phase 1 incl. streaming walker (B + S5)** | ✓ | ✓ (best: no transient 50k `Vec<WalkEntry>` on worker) | ✓✓ first palette results arrive during the walk | ✓ | ✓ | Marginal gain over B (first-batch latency, worker transient memory). Worthwhile only if benchmarks show the wait matters. |
| **D. Lazy palette on first Ctrl+P** (index built on demand instead of at startup) | ✓ | ✓✓ (no index cost if palette never opened) | ✗ first palette open on a huge tree sits empty/"indexing" with nothing | ✓ (needs watcher patching over a not-yet-built index: created-files before first index must queue or be picked up by the eventual walk — doable via the same generation machinery) | ✓ | Attractive steady-state saving, but contradicts the plan's "background index … never blocks the first frame" (it doesn't block the *frame*, it blocks the *palette*). Revisit only if S6 RSS shows the eager index is the binding constraint. Recorded as Q14. |

**Ruling guidance for Claude:** 1-lite is sufficient *only* for T1. The
plan (§2, §4 decision 4: "Explorer: LAZY per directory") explicitly
accepted lazy as the design; 1-lite was a stopgap whose own plan entry says
"pending Claude's ruling vs true lazy nodes". Against the written targets,
A fails T2/T3/T4. B meets all five with the smallest contract change. If
Claude prefers to stop earlier, the honest stopping point is after S3
(tree lazy, palette still one-shot-files) — that already fixes L2/L4/L5 and
most of L1; S4 is then a smaller follow-up. Stopping at 1-lite should be
recorded as accepting L1–L6 against the §2 targets.

---

## 7. Open questions, risks, effort

### Open questions for the reviewer (recommended default in brackets)

- **Q1. Synthetic rows selectable?** [Default: yes, v1 (§2.7). Skipping
  them in keyboard nav is cleaner UX but touches six nav sites + clamp
  invariants; revisit after S2 tests exist.]
- **Q2. Root-anchored listing cost vs `parents(true)`.** [Default:
  root-anchored (§2.8). Cost: re-enumerating shallow levels per expand on
  the worker. Alternative — `WalkOptions` parent-ignore flag — breaks the
  "depends only on the tree under the root" invariant. If expands on a
  45k-entry root feel slow in practice, add a level cache in the lister.]
- **Q3. Root truncation count.** [Default: unknown-count row ("… more
  entries not shown") for the synchronous root probe; exact count for
  async re-lists (§2.8). The plan says "N more" — exact-everywhere would
  require enumerating the root dir unbounded on the UI thread.]
- **Q4. Keep-stale-while-revalidate on invalidate.** [Default: keep stale
  children visible + synthetic row (§2.5). Clearing instead is simpler to
  reason about but flickers on every build touch of an open dir.]
- **Q5. Watcher thrash guard.** [Default: none in v1 beyond coalescing +
  supersede (§4.4). Add per-dir 150 ms request spacing only if profiling
  shows worker waste.]
- **Q6. Scroll yank on apply.** [Default: `ensure_explorer_visible` only
  when the selected index changed or fell out of window (§2.6 step 5) —
  deviate from `refresh_explorer_and_files` parity deliberately.]
- **Q7. Selection on reveal landing.** [Default: no jump — parity with
  today's `expand_to_path` (§1.3.6). Reviewer may prefer selecting the
  opened file in the sidebar when its listing lands.]
- **Q8. Truncated-index surfacing.** [Default: `files_truncated` flag +
  palette empty-state text only; no status-line write on `Done` (§3.1).]
- **Q9. Palette indexing indicator placement.** [Default: prompt-line
  suffix + empty-state line, no geometry change (§3.4). A real footer row
  requires `palette_box` capacity surgery shared with hit-testing.]
- **Q10. Rescan scope.** [Default: invalidate loaded dirs + palette
  restart (§4.3). Alternative: root-only re-list + mark other loaded dirs
  `Unloaded`-clear — cheaper, loses open-subtree contents until re-expanded.]
- **Q11. Worker panic containment.** [Default: `catch_unwind` in
  `dir_listing_worker_loop` (§2.3) + respawn-on-disconnect in the pump;
  nodes stuck in `Loading` after a hard worker death need the
  invalidate path to recover — accepted.]
- **Q12. Theme token for error rows.** [Default: `"text"` style (§2.5).
  A dedicated `explorer_error` token needs a `tide-theme` addition and
  ratatui fallback check.]
- **Q13. Root state representation.** [Default: `root_truncation` +
  `root_loading` fields on `ExplorerTree` (§2.1). Symmetric
  `root_state: NodeLoadState` is the alternative.]
- **Q14. Eager vs on-demand palette index.** [Default: eager background
  index per plan (§3.3); variant D in §6 if RSS binds.]

### Risks

- **Ignore-semantics divergence** (§1.3.2) is the top correctness risk;
  mitigated by root-anchored listing + the S3 fixture test. Any future
  "optimization" to walk the subdir directly reintroduces it silently —
  the fixture test is the guard.
- **Selection-by-index drift** (§2.6): every splice site must go through
  `restore_explorer_selection`. The `tide-app` explorer test suite is
  large; S2 must keep it green without weakening assertions.
- **Watcher path-form mismatch** (§4.1 last row): canonical/relative
  remapping is heuristic; a miss degrades to "ignore" (stale until next
  event/rescan), never to a wrong unlink. Acceptable.
- **Worker lifecycle:** detached threads blocked on `recv` at process exit
  are killed by exit; result sends after the CLI drops its receiver fail
  and the loop exits (§2.2). No join handles needed (precedent: the
  link-opener reaper thread in bootstrap).
- **200 ms result latency** (§2.2): "…" may show for up to a poll cycle
  after the worker finished while idle. Same bound as today's watcher
  application; Phase 3 (blocking wait) removes it.
- **Root-anchored listing cost on pathological roots** (Q2): bounded by
  shallow-level sizes; worker-thread only, so worst case is a slow "…",
  never a frozen UI.

### Effort summary

| Slice | Size | Cumulative state |
|---|---|---|
| S1 explorer model | S–M (½–1 d) | No behavior change |
| S2 app plumbing (simulated worker) | M (1–2 d) | No prod behavior change |
| S3 lister + CLI worker + watcher-tree | M (1–2 d) | Tree fully lazy; palette one-shot files |
| S4 palette batches + retire refresh | M–L (~2 d) | Full Phase 1 (hybrid B) |
| S5 streaming walker (optional) | S (½ d) | Variant C |
| S6 cleanup/docs/bench | S (½ d + bench) | Recorded numbers |

Total to hybrid B: roughly 4–7 engineer-days including tests, in four
independently mergeable slices. The dominant risks are concentrated in S2
(selection invariants) and S3 (ignore semantics + watcher mapping), both
covered by named tests above.
