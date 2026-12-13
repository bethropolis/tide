# Off-thread parse/layout (Phase 2f design)

Status: DESIGN ONLY — no code. Companion to `docs/plans/performance.md` Phase 2 item 2f
("Off-thread parse/layout for docs above a threshold, revision-tagged, showing the stale
frame meanwhile") and `docs/architecture/event-model.md` ("Background parse/layout/search
results carry input revisions or request IDs. Workers never mutate application state
directly"; threads+channels, no async runtime).

> **Recommendation: build 2f AFTER 2c's App wiring (slices 2–3 of `windowed-layout.md`),
> and only its inert plumbing (slice 1 below) before slice-0 numbers say so.** 2c removes
> whole-document layout from the keystroke path; what remains per edit is whole-document
> *parse* (+ fingerprinting, height-index build, image walk). If post-2c/post-2b numbers
> meet the 16 ms @1 MB budget, 2f's enable slice (slice 2) should never be built (§8 kill
> criteria). If they do not — likely at 2.5–5 MB — 2f is the only remaining lever short of
> 2d incremental reparse, and slices 0–1 are cheap enough to land ahead of that decision.

§6 is the implementable slice plan; slice 1 can be coded from §2–§3 alone. "Today" = the
working tree as read (2a, 2b, 2e, 2g landed; 2c slices 0–1 landed in `tide-layout` only).
Proposed new names are written as-is.

---

## 0. Verified facts and corrections to plan assumptions

Read directly; several correct the plan/tasking text.

1. **2d is designed but unbuilt** (`docs/architecture/incremental-reparse.md`, landed in
   parallel with this doc; its §0/§1 make the same corrections independently). Its slice 0
   overlaps §6 slice 0 below — run the parse/layout split **once**, shared. `dirty.rs` is
   `DirtyTracker` only, no dirty ranges (both docs agree).
2. **2c slices 0–1 are in the tree**: `tide-layout` has `units.rs` (`layout_units`),
   `height.rs` (`HeightIndex::build/total_lines/refine/matches`), `layout_window`, and
   `RenderModel` gained `line_offset`/`virtual_line_count`. **No App wiring**: `grep
   HeightIndex|layout_window` in `tide-app/src` finds nothing; `refresh()` still lays out
   the whole document via `LayoutCache::layout_cached`.
3. **2b has landed** (`GraphemeSources` compact representation in `tide-render-model`,
   charged by `heap_bytes()` in the layout estimator). The quoted criterion numbers —
   insert refresh 0.5 MB **197 ms**, 2.5 MB 1.18 s, 10 MB 8.7 s; cursor-down 0.5 MB 37 ms
   (`perf-budget.md`) — **pre-date 2b** and must be re-measured before picking a threshold
   (slice 0).
4. **`refresh()` does not recompute find.** `recompute_find` (full-buffer `buffer.text()` +
   `to_ascii_lowercase()` in `find_matches`, `find.rs`) is called by find handlers and
   `repeat_find` *before* their `refresh()`; `refresh` only clones `find.matches` into
   `LayoutOptions`. Find's O(n) cost is therefore outside 2f (§3.4).
5. **An `Err` from `handle_event` no longer terminates the editor** in
   `tide-cli/src/main.rs` (B01: warn + redraw + continue), despite older CLAUDE.md text.
   `refresh()?` sites still propagate `AppError::Parse` to that catch.
6. **`CachingParser` is already thread-shaped**: state behind a `Mutex`, inner parse
   called *outside* the lock, `MarkdownParser: Send + Sync` with `parse(&self)`; the
   `&mut self` `parse_cached` is only a fast-path spelling. Production `PulldownParser`
   is a stateless unit struct. A worker needs no clone of the App's parser (§2.2). By
   contrast **`LayoutCache` is `&mut self`, not thread-safe**; a worker must own it
   exclusively.
7. **`refresh()` ends with `self.status = self.default_status()`** unconditionally,
   clobbering transient statuses set before it (callers set theirs *after* `refresh()` —
   e.g. "Reloaded (changed on disk)" in `handle_external_change`). Async apply must
   reproduce-or-avoid this (§3.3).
8. **`resolve_images` is synchronous UI work inside every `refresh`** when a loader is
   wired and `image_mode != Card`: O(blocks) collection walk (sole-image predicate),
   `metadata` per destination, decode on cache miss (LRU, `MAX_CACHED_IMAGES = 16`, **no
   negative cache**), pixels cloned into `LayoutOptions.images`. §3.5 decides its fate.
9. **The lazy-explorer pump is the precedent to copy exactly**: App outbox + `drain_*`;
   CLI channels lazily spawned; pump at loop top (a) and after terminal+watcher
   handling (b); `apply_* -> bool` drops stale; bootstrap worker loop with per-request
   `catch_unwind`; pending retained across respawns; shutdown = drop senders, no join.
   `tide-app` has no threads today — a deliberate invariant (§2.1).
10. **Bootstrap does not depend on `tide-layout`/`tide-hit-test`/`tide-markdown-api`/
    `tide-document`** (its `Cargo.toml` has `tide_render_model`/`tide_explorer` only). A
    bootstrap worker needs those four workspace edges added (§2.3); re-run the boundary
    script as the slice gate.

---

## 1. Problem: what still blocks the UI, and where off-thread wins

### 1.1 Remaining per-refresh costs after 2a/2b/2e (pre-2c-App-wiring)

Every edit/cursor move funnels through `App::refresh` (`view.rs`) via `after_cursor_move`
or the edit paths. Verified cost centres inside `refresh`:

| # | Work | Complexity | Notes |
|---|---|---|---|
| a | `Arc::from(buffer.text())` snapshot on revision change | O(n) copy | `cached_source` Arc keyed by revision+len amortises repeats; copy is memcpy-class at ≤16 MiB (2g). |
| b | `parser.parse_cached(&source, revision)` | O(n) source **hash on every call** (`SourceFingerprint::new`), full parse on miss, `Document` clone on hit | 2e: 32 MiB budget; ≥1 MiB parses retained alone. |
| c | `resolve_images(&parsed)` | O(blocks) walk + metadata/dest + decode on miss; pixels cloned | Loader wired ∧ mode≠Card only. Broken images re-stat every refresh (no negative cache). |
| d | `layout_cache.layout_cached(…)` | Key O(source hash + document fingerprint + images hash over **all RGBA**) **even on hit**; miss = `layout_with_syntax` whole doc; hit = whole-model clone | 2e: 32 MiB budget, single-entry floor. |
| e | `SourceIndex::build(&model)` | O(grapheme sources) every refresh | Unconditional at end of `refresh`. |
| f | (find only) `find_matches(&buffer.text(), …)` | O(n) clone+lowercase per find keystroke | Outside `refresh` (fact 4); not 2f's problem. |

Post-2c-App-wiring, (d) becomes O(window) layout **plus** `HeightIndex::build`
O(blocks + Σ grapheme widths) per *revision* change, and (e) becomes O(slice). Items
(a), (b), (c) stay O(n) per edit regardless of 2c. **That is the case for 2f: after 2c,
parse (b) — and the source hash inside it — is the per-edit floor** (windowed-layout.md
§1/§7 concedes 2c alone cannot hit "5 MB in 100 ms" while parse is synchronous).

### 1.2 Crossover estimate (to be replaced by slice-0 data)

Channel/thread fixed costs are *not* the crossover term: `mpsc` send of a struct holding
an `Arc<str>` is ~µs-class; moving `Document`/`RenderModel`/`SourceIndex` through a
channel is a pointer move (no serialisation); one-time lazy spawn (~0.1–1 ms) amortises
to zero. The real costs of async for a single keystroke are: **echo latency** (typed
char invisible until the result lands; ≤200 ms only if idle after the keystroke, since
pump (b) runs right after event handling — during active typing there is no poll wait)
and **wasted work** (a superseded in-flight parse still burns a core; §5). UI stays
responsive; CPU does not drop.

Against the 16 ms frame budget, async wins once sync (b)+(d)+(e) exceeds roughly
**20 ms**; below that, echo latency + stale artefacts (§3) buy nothing. Pre-2b slopes
(fact 3: re-measure) put 20 ms at ~50 KB (insert slope 0.38 ms/KB) to ~300 KB
(cursor-down slope 0.07 ms/KB); 2b+2c plausibly cut slopes 3–10×, pushing crossover up.

**Threshold policy (proposal; slice 0 sets the number):**

```rust
// tide-app/src/view.rs (new const; tune by slice-0 benches)
pub(crate) const OFF_THREAD_MIN_SOURCE_BYTES: usize = 256 * 1024;
```

Eligibility = §3.2 predicate. 256 KiB: below the 1 MiB parse-cache "large" line, above
the pre-2b cursor-down crossover estimate. **A constant, not a config key, in v1**
(windowed-layout's stance); slice 0 may move it within 64 KiB–1 MiB. An estimated-time
predicate was rejected: timing-dependent behaviour is not deterministically testable.

---

## 2. Design: who owns the worker (decision)

### 2.1 Options

**(A) App-owned worker** — rejected: contradicts the lazy-explorer decision (fact 9);
every `tide-app` test would construct-or-avoid a thread. **(B) CLI-owned loop** —
rejected: provider selection moves into `tide-cli` (rule 4 violation) plus domain edges.
**(C) Chosen — hybrid mirroring dir-listing:** App owns *ids, outbox, stale-drop apply,
sync fallback*; CLI owns *thread + channels + pump* (copied from `pump_dir_listings`);
bootstrap owns *worker loop + concrete service*. Tasking option (b) with (a)'s
worker-owned caches; no new pattern anywhere.

### 2.2 The generic-`P` problem, resolved

`App<B, P: MarkdownParser>` keeps its `CachingParser<P>` for the sync path (how
`tide-app` tests stay provider-free). The worker service is generic over the same `P` —
**in bootstrap, where concreteness is allowed**:

```rust
// tide-bootstrap (new; P is concrete PulldownParser at the CLI call site)
pub struct RenderService<P: MarkdownParser> {
    parser: tide_markdown_api::CachingParser<P>,
    layout_cache: tide_layout::LayoutCache,
    syntax: Option<Arc<dyn tide_syntax_api::SyntaxHighlighter>>,
    images: Option<tide_app::ImageResolver>, // slice 3 only (§3.5)
}
pub fn render_worker_loop<P: MarkdownParser>(
    requests: Receiver<tide_app::RenderRequest>,
    results: Sender<tide_app::RenderResult>,
    service: RenderService<P>,
) { /* recv → coalesce-to-latest → catch_unwind(job) → send */ }
pub fn render_service() -> RenderService<PulldownParser> { … } // CLI convenience
```

Single worker thread owns `RenderService` mutably: `LayoutCache` needs no `Mutex` (fact
6). `SyntaxHighlighter: Send + Sync` crosses as `Arc<dyn …>`; `syntax_epoch` rides in the
request. The App's own caches remain as the **sync fallback** (below threshold, forced
ops, worker down, pump-less embedders). Results are deterministic in (source, revision,
options, epoch, P) so either path yields identical output — but hit/miss *stats* split:
`parse_cache_stats()`/`layout_cache_stats()` keep meaning "sync cache" (document it);
slice 2 adds render counters.

### 2.3 Carriers (in `tide-app::types`, beside `DirListingRequest`)

Only Tide-owned/domain types — no provider types in the app's public API (rules 1–2):

```rust
pub struct RenderRequest {
    pub request_id: u64,                  // App-minted, never 0
    pub revision: Revision,
    pub source: Arc<str>,                 // cached_source snapshot; shared, never re-copied
    pub cursor: Option<usize>,            // Some(self.cursor), as layout_cached receives today
    pub options: LayoutOptions,           // width/tab/padding/plain/reveal/collapsed/
                                          // selection/search_matches+current/image_mode.
                                          // images: EMPTY in slices 1–2 (§3.5)
    pub syntax_epoch: u64,
    pub bound_path: Option<PathBuf>,      // slice 3; v1: carried, unused
    pub scroll_line: usize,               // windowed hull inputs (§4); v1: ignored
    pub body_rows: usize,
}
pub struct RenderOutcome {
    pub document: Document,
    pub model: RenderModel,
    pub source_index: tide_hit_test::SourceIndex,      // built worker-side (kills cost (e))
    pub height_index: Option<tide_layout::HeightIndex>, // post-2c-App-wiring (§4)
}
pub struct RenderResult {
    pub request_id: u64,
    pub revision: Revision,
    pub result: Result<RenderOutcome, String>, // Err: "parse failed: …" / "render panicked"
}
```

App surface (`view.rs`, mirroring `explorer.rs`):

```rust
pub fn drain_render_request(&mut self) -> Option<RenderRequest>; // depth-1 outbox take
pub fn apply_render_result(&mut self, result: RenderResult) -> Result<bool, AppError>;
pub fn with_render_offload(mut self, enabled: bool) -> Self;     // builder; default OFF
pub fn render_stats(&self) -> RenderStats; // submitted/applied/dropped_stale/forced_sync
```

Bootstrap re-exports the carriers (as it does `DirListingRequest`,
`lib.rs:20`) so `tide-cli` needs no new edges. Bootstrap `Cargo.toml` additions (fact
10): `tide-layout`, `tide-hit-test`, `tide-markdown-api`, `tide-document` — all already
workspace-managed; boundary script is the slice gate.

---

## 3. Protocol and stale-frame semantics

### 3.1 Submission (inside `refresh`, new async branch)

`refresh()` keeps its synchronous prologue — snapshot, cursor/anchor snap against the
*new* snapshot, plain/image-preview derivation — because edits must apply and snap
immediately. Then:

```rust
if self.should_offload(revision, &options) {   // predicate §3.2
    self.submit_render(revision, source, options);
    return Ok(());                             // stale frame stays drawn
}
// …existing synchronous parse/layout/index path unchanged…
```

`submit_render` mints `request_id` from new `next_render_id: u64` (starts 1, saturating,
never reused — the `next_dir_listing_id` rule), replaces `render_outbox:
Option<RenderRequest>` (depth 1) and `pending_render: Option<PendingRender>`:

```rust
struct PendingRender {
    request_id: u64, revision: Revision, width: usize, syntax_epoch: u64,
    submitted_at: Instant, submitted_status: String, // §3.3, §3.6
}
```

It writes `self.status = self.default_status()` (Ln/Col from the buffer rope index
post-2a; no model needed) so the status line tracks the cursor during flight, and does
**not** call `ensure_cursor_visible` (reads the stale model; corrected on apply).

### 3.2 Eligibility and force-sync (exhaustive v1 list)

Async only if **all** hold: offload enabled ∧ `source.len() ≥ OFF_THREAD_MIN_SOURCE_BYTES`
∧ not plain-text ∧ not image-preview ∧ `revision != self.model.revision` (an edit
happened; cursor/selection/search/width-only changes stay synchronous — §3.4) ∧ bound
path/`file_kind` unchanged since applied model ∧ no lag-budget breach (§3.6) ∧ §3.5 image
gate. Slice 2 adds a private `refresh_inner(force_sync: bool)`; plain `refresh()` =
`refresh_inner(false)`, and these sites call the force variant:

| Site | Why sync |
|---|---|
| `App::new`, `with_config`, `with_syntax_highlighter`, `with_image_loader` | Construction-time; no pump may exist; builders must leave a consistent model (tests assert on it). |
| `open_file`, `handle_external_change` (`edit.rs`) | New document: session view-state restore reads/clamps the model; `file_kind` just re-derived. First frame never stale in v1 (§4.3, Q2). |
| Resize arm (`input.rs`) | Width changed, revision same ⇒ already ineligible; listed for completeness. Resize *during* flight drops the result (§3.3). |

**Model-reading operations must force-sync before reading `self.model`** — a stale model
silently mis-resolves (wrong byte edited). This answers "what happens on the next
keystroke": these ops refuse staleness. v1 list, each calling
`require_current_model()?` (sync-refresh iff `model.revision != buffer.revision()`):

- `edit::move_visual` (`position_of_source_snapped` + `source_at` on `self.model`; a byte
  past the stale doc's end would clamp to the wrong line);
- `input.rs` MoveHome/MoveEnd (`first_source_on_line`, `source_at`);
- mouse press/drag (`source_byte_at_cell` → `source_at_clamped`) — first motion event
  after an edit pays one sync refresh, rest of the drag is current again;
- `find::accept_find`, `find::repeat_find`, outline jump: set cursor to a far byte, then
  `after_cursor_move`/`ensure_cursor_visible` — must resolve in a current model.

Everything else (typing, backspace, undo/redo, paste, toggles, save) is buffer-first and
submits async when eligible. Save never reads the model.

### 3.3 Apply: stale-drop, supersede, status

```rust
pub fn apply_render_result(&mut self, result: RenderResult) -> Result<bool, AppError>
```

1. **Drop** (`Ok(false)`, no state/status change) if: no `pending_render`;
   `request_id` mismatch; `result.revision != buffer.revision()` (superseded by a newer
   submit); pending width/syntax_epoch ≠ current (resize/config during flight). The
   dir-listing id check, plus revision/width/epoch belt-and-braces.
2. On `Err(msg)`: clear pending, **sync-fallback** (`refresh_force_sync()`; propagate its
   error if it also fails — CLI logs + redraws per fact 5), then set status
   `"render failed, recomputed: {msg}"` *after* the sync refresh (fact 7 ordering).
3. On `Ok(outcome)` at the current revision: swap `document`, `model`, `source_index`,
   `height_index` **together** (extends refresh's existing "(model, index) replaced only
   here, together" invariant); clear pending; `ensure_cursor_visible()` against the new
   model; status: **only if `self.status == pending.submitted_status`** set
   `default_status()`, else leave the caller's transient message alone.

`bool` = applied (dir precedent): CLI arms `RedrawGate` iff true or the Err-fallback ran.

### 3.4 Edit-during-flight, cursor-only moves, find

- **Edit during flight**: edit path → `refresh()` → `submit_render` supersedes (new id,
  outbox/pending replaced). In-flight job finishes, result dropped by id check. A
  not-yet-started job in the channel is **coalesced in the worker loop** (drain
  `try_recv`, keep newest — waste bounded to 1 running job). CLI pending is one
  `Option<RenderRequest>` slot replaced on drain, *not* the dir-listing `VecDeque`
  (that retention rationale — nodes must not lose requests — inverts here: losing a
  superseded request is the point).
- **Cursor-only moves** (revision unchanged): synchronous (§3.2). Post-2c they are window
  materialisations; pre-2c, layout-cache hits. Async cursor moves are Q3 (stale
  `snapped_cursor_position` still resolves the byte on a same-revision model, but
  Insert-mode reveal lags a block and `ensure_cursor_visible` fights §3.1).
- **Selection-only changes**: synchronous (options changed, revision same). Post-2c
  per-unit restyle is the fix, not 2f.
- **Find**: `refresh` never recomputes (fact 4). Bar open ⇒ buffer uneditable (modal),
  so find-keystroke refreshes are revision-unchanged → sync; the O(n) `find_matches`
  clone stays UI-side in v1. `accept_find`/`repeat_find` force-sync (§3.2). The
  pathological 1M-range query-"a" `search_matches` clone cannot ride an async request
  in v1 (revision-changed rule).

### 3.5 Images: synchronous in slices 1–2, offloaded in slice 3 if justified

`resolve_images` needs the *parsed* document, so in a single-phase job it runs
worker-side or not at all. **Slices 1–2**: eligibility additionally requires
`image_loader.is_none() || image_mode == Card` — image-bearing large docs stay sync
(avoids: an edit *adding* a sole-image destination rendering a card indefinitely).
**Slice 3** (gated on slice-0 data): extract `pub struct ImageResolver { loader, cache,
clock }` into `tide-app::types` (moving `ImageCacheKey`/`Entry`/`fnv1a64` from `app.rs`);
`App` holds `image_resolver: Option<…>` instead of loader/cache/clock fields
(`cached_image_count()` delegates). Bootstrap builds its own from the same loader closure
(extract `fn image_loader(svg_bg)` in `build_app_with_config`). Worker: parse →
`resolver.resolve(&document, bound_path, target)` (semantics unchanged) → layout. Two
caches (≤16 each) may each decode a destination once. Gate drops in slice 3.

### 3.6 Lag budget

If `refresh()` is entered with `pending_render` older than **150 ms**, force-sync instead
of submitting: worker wedged/dead/too far behind. Bounds the no-pump embedder case too
(first eligible edit submits; ≤150 ms later a refresh syncs — never permanently stale).

### 3.7 What the user sees during flight (explicit)

Buffer/cursor/anchor/status Ln-Col: current. Document/model/scroll/reveal: last applied
revision. `view()` resolves the cursor via the stale `SourceIndex` (clamps, never
panics; §3.2 covers every op that would *act* on a wrong position). Insert reveal lags
one job — the artefact the threshold exists to bound.

---

## 4. Interaction with 2c (windowing) and 2d (incremental reparse)

### 4.1 Is 2f still needed after 2c?

2c makes layout O(window), index O(slice), but per edit the UI still pays snapshot (a),
fingerprint + full parse + `Document` build (b), `HeightIndex::build` O(n), image walk
(c). Whether (a)+(b)+index-build clears 16 ms @1 MB is a measurement (slice 0 should run
*after* 2c slices 2–3 land, or add the height-build term). Scale guide: <~300 KB sync
forever; ~0.3–2 MB slice-0 decides; >~2 MB parse alone plausibly busts 16 ms, so 2f (or
2d) is needed for interactive editing. First frame @5 MB ≤100 ms needs off-thread *open*
(Q2) or 2d — neither in v1.

### 4.2 Protocol-ready for windowing (design now, wire later)

`RenderRequest` carries `scroll_line`/`body_rows`; `RenderOutcome` carries
`height_index`. When 2c App wiring lands: the **worker builds `HeightIndex`** from its
fresh `Document` and returns it (App building it re-imposes O(n) UI cost and defeats the
offload); the **hull computation must be callable worker-side** — windowed-layout.md
§2.4 puts mandated-window selection in `App::refresh`, so extract a pure `tide-layout`
fn (`window_hull(index, cursor, scroll_line, rows) -> Range<usize>`) both sides call
(slice-2 prerequisite *iff* 2c-App lands first; if 2f slice 2 lands first the fields are
simply unused until then). Refinement-on-apply follows windowed-layout.md §4.2 rule 3
(scroll adjust by above-anchor delta, never re-derive from cursor) — full-layout v1 has
no estimates (only image units are inexact post-2c). Post-2c the worker drops
`layout_cache` (`layout_window` direct, per windowed §2.5) — slice-1 service shape
anticipates field removal, not redesign.

### 4.3 Sequencing

**2c slices 2–3 → shared slice 0 (with `incremental-reparse.md`) → 2f slice-2 enable
decision.** Slice 1 (inert) may land any time after 2b/2e, i.e. now. If 2d lands, the
worker's parse shrinks to the dirty range — protocol unchanged (full snapshot in, full
`Document`+model out; worker splices against its retained parse-cache entry) — but the
threshold rises sharply and 2f may become unnecessary except for whole-document pastes.
Do not build 2d *for* 2f.

---

## 5. Failure, ordering, shutdown, memory

- **Panic**: `catch_unwind(AssertUnwindSafe(job))` per job (exact dir-listing precedent;
  `panic = "abort"` stays forbidden, unwinding available) → `Err("render panicked")` →
  §3.3 fallback. Panic *outside* the job kills the thread → CLI pump sees `Disconnected`,
  drops handles, respawns on next submit; App pending hits the lag budget and syncs.
- **Parse errors** (none today from pulldown): worker maps to `Err`; §3.3 sync-retry
  surfaces the real `AppError::Parse` to the B01 catch. Never keep a stale frame silently
  over a parse error.
- **Ordering**: single thread + FIFO + latest-id check ⇒ applied in order or dropped; no
  reordering hazard. Coalescing is the only skip, safe because a newer snapshot strictly
  supersedes.
- **Cancellation**: none mid-job (monolithic parse). Cooperative parse/layout phase
  check via `Arc<AtomicU64>` latest-wanted rejected for v1 (extra coupling to save at
  most the layout phase of a doomed job); revisit only if slice 0/2 shows dropped-job
  CPU dominating.
- **Shutdown**: `run()` locals drop at loop exit → worker `recv` errors → exit; result
  sends fail once receiver drops. Detached, no join (dir precedent); exit mid-parse
  harmless.
- **Memory** (worst case): App stale `Document`+model+index; worker shared `Arc<str>`
  (≤16 MiB, 2g), fresh `Document`+model, two 2e caches (32 MiB budgets, single-entry
  floor). Peak ≈ stale + fresh + ~64 MiB, doc-count independent. Channel depth is
  protocol-bounded (≤1 outbox + ≤1 CLI slot + ≤1 queued + ≤1 in flight + ≤1 awaiting
  pump). No new budget constants in v1; 2e's are reused.

---

## 6. Migration slices (each keeps test+clippy+fmt+boundary green)

### Slice 0 — measurement only (1–2 d)

Extend `perf_refresh.rs` (shared with `incremental-reparse.md` slice 0 — run once) on
generated docs at 0.1/0.5/1/2.5/5 MB: (i) parse-only, (ii) parse-cache miss/hit
(fingerprint isolated), (iii) layout-only miss/hit, (iv) `SourceIndex::build`, (v) insert
(existing), (vi) cursor-down (existing), (vii) `resolve_images` image-bearing variant,
(viii) post-2c `HeightIndex::build`. Record medians in `perf-budget.md`; **pick
`OFF_THREAD_MIN_SOURCE_BYTES`** = smallest size with median sync edit-refresh ≥20 ms.
*No production changes.*

### Slice 1 — plumbing behind threshold=∞ (3–5 d, behaviour-identical)

`OFF_THREAD_MIN_SOURCE_BYTES = usize::MAX` ⇒ `should_offload` always false; async branch
exercised only via direct unit tests of `submit_render`/`apply_render_result`.

- `tide-app/src/types.rs`: carriers (§2.3), exported from `tide_app::lib`. Bootstrap:
  re-exports, `RenderService<P>` + `render_worker_loop` + `render_service()`, four Cargo
  edges (fact 10).
- `tide-app/src/app.rs`: `render_outbox`, `pending_render`, `next_render_id`,
  `render_offload_enabled=false`, stats counters; `with_render_offload` builder.
- `tide-app/src/view.rs`: `refresh_inner(force_sync)` split (`refresh()` delegates);
  `submit_render`, `drain_render_request`, `apply_render_result`, `require_current_model`
  (call-site wiring is slice 2).
- `tide-cli/src/main.rs`: `render_request_tx`/`render_result_rx`/`render_pending:
  Option<RenderRequest>`; `pump_render_jobs` cloned from `pump_dir_listings` (forward →
  try_recv-all → apply → arm gate iff applied → forward again) at pump points (a)/(b);
  lazy spawn on first forward running `render_service()`.
- Tests (deterministic, `tests_lazy.rs` style — manual drain/apply): stale-by-id and
  stale-by-revision drops, four-field swap, Err→sync fallback + status, submitted-status
  preservation, threshold predicate boundary (call the predicate directly; do **not**
  lower the const for tests). Bootstrap stub-parser tests: panic→`Err`,
  coalesce-to-latest behind a gated job. One CLI pump integration test mirroring the
  barrier-lister test.
- **Gate: full workspace suite green with zero existing-test modifications.**

### Slice 2 — enable above threshold + stale-frame policy (3–5 d)

Set threshold from slice 0; bootstrap `.with_render_offload(true)` in
`build_app_with_config`. Wire `require_current_model()` at §3.2 sites and
`refresh_force_sync()` at the §3.2 table; lag budget live. Deterministic tests: edit-
during-flight supersede; echo deferred (`buffer.revision() > model.revision` while
pending, `view()` cursor at EOF byte does not panic); Down during flight forces sync;
resize-during-flight drops result; worker-Err fallback usable + status text; lag-budget
backdated `submitted_at` ⇒ next refresh syncs; below-threshold/plain/image-gated docs
never submit (`render_stats().submitted == 0`). Note the stale-frame artefact in
`tide-app`/root README limitations (only if documented behaviour changes). Bench/pty
re-run: insert bench now measures submit-only (note it); `scripts/bench/` on 2.5 MB for
input-processing vs echo latency; record in `perf-budget.md`.

### Slice 3 — image offload (conditional, 2–3 d)

Gate: slice-0(vii) ≥16 ms median on any ≥threshold image-bearing doc, or ≥25% of its
edit-refresh cost. Extract `ImageResolver` (§3.5; existing image tests must pass
unmodified), wire worker-side resolution, drop the §3.5 carve-out. Tests: async
sole-image doc slots pixels not cards; broken-image doc cards off-thread as sync;
data-URI resolves worker-side; worker cache reuse (counting stub loader, bootstrap test).

**Not in any slice**: open/startup offload (Q2), cursor/selection-only offload (Q3),
plain-text offload, find-recompute offload (§3.4), config keys, async runtime, per-unit
layout cache (windowed §8 Q3 owns it).

---

## 7. Alternatives considered

1. **Stay synchronous; 2c + 2d only.** The baseline to measure against. If slice 0
   (post-2c) shows ≤16 ms @1 MB and ≤~80 ms @5 MB, 2f dies (§8). 2d alone still leaves
   `HeightIndex::build` + fingerprint O(n) per edit — not a reason to skip slice-1
   plumbing, but a reason to sequence the *enable* decision after 2d's slice 0.
2. **Debounce/coalesce edits instead of threading.** Dirty-flag, refresh once at burst
   end. Saves burst CPU; costs echo latency on *every* edit including small docs, saves
   nothing for a lone keystroke in a huge doc (the felt case), breaks handlers'
   current-model-on-return assumption at ~15 `refresh()` sites. Dominated by 2f.
3. **Async runtime.** Rejected by `event-model.md`; one thread + `mpsc` is established
   (watcher, listings, palette index). No new deps.
4. **Parse-only offload (layout sync).** Halves the win, doubles poll waits; layout is
   the bigger pre-2c term and height-bound post-2c. Rejected (images, the only
   two-phase-shaped concern, handled in §3.5).
5. **App-owned thread / injected submitter.** §2.1(A); rejected on precedent.

---

## 8. Open questions, risks, kill criteria

### Open questions (Q1–Q3 hardest)

1. **Threshold value.** 256 KiB is a guess pending slice 0 post-2b (ideally post-2c-App).
   Ship slice 2 on pre-2c numbers with re-tuning, or wait for 2c numbers?
2. **Startup/open offload.** Force-sync in v1 ⇒ first frame @5 MB stays parse-bound.
   Async open (sidebar/status + provisional empty model first) breaks builders'
   assume-refresh-completed pattern (`with_config` re-derives `file_kind` from
   `byte_len`); own design needed. Worth it, or does 2d own the first-frame target?
3. **Cursor/selection-only changes.** Sync in v1 (§3.4). Fine post-2c; if 2f slice 2
   precedes 2c-App, cursor-down cost remains — extend eligibility to "options changed"
   (needs reveal-cursor snapshot semantics) or accept?
4. **Force-sync list completeness.** §3.2 from grepping `self.model` readers. Mouse
   drag force-syncs once per drag-after-edit — acceptable? Any reader missed?
5. **HeightIndex ownership post-2c** (§4.2): worker-built + `window_hull` extraction, or
   reuse App-built indices if 2c-App lands first (accepting O(n) UI build per edit)?
   Decide when the second of {2c-App, 2f-2} is scheduled.
6. **Images gate.** "Large image docs stay sync until slice 3" acceptable, or pull the
   `ImageResolver` extraction into slice 2 (~1–2 d)?
7. **Lag budget 150 ms** — guess. Too small ⇒ sync-thrash under burst; too large ⇒
   wedged-worker staleness. Slice-2 pty bench should inform.
8. **Stats observability.** Split caches (§2.2): is `render_stats()` enough, or must
   worker-cache counters reach `perf-budget` scripts (needs a stats reply path — out of
   v1)?
9. **Respawn churn.** Deterministically panicking parse input: per-job `catch_unwind`
   keeps the thread alive and §3.3 sync-retries, so no respawn loop — accept?

### Risks (ranked)

- **R1 (high): stale-model misuse.** A missed force-sync site silently edits the wrong
  byte. Mitigated by §3.2's grep-derived list + tests; residual = future `self.model`
  readers forgetting `require_current_model`. Consider a `debug_assertions` check
  (`model.revision == buffer.revision() || pending.is_some()`) at hit-test entry points
  in slice 2.
- **R2 (high): threshold from stale numbers.** Pre-2b figures (fact 3) enable 2f too
  early, imposing stale artefacts on docs that no longer need it. Slice 0 gates slice 2.
- **R3 (medium): status clobbering** (fact 7) — transient messages eaten by late apply.
  Mitigated §3.3.3; test it.
- **R4 (medium): burst CPU waste.** Dropped jobs burn a core during fast typing in huge
  docs (thermal coupling could slow the awaited parse). Bounded to 1 in-flight job;
  measure dropped ratio (`render_stats`) in slice-2 bench.
- **R5 (low): cache-divergence confusion** in stats hunts (§2.2); `Instant` in
  `PendingRender` breaks no current equality test. Noted only.

### Kill criteria

Build **slice 2 never** if post-2b + post-2c-App slice-0 medians show sync
edit-refresh **≤16 ms @1 MB and ≤80 ms @5 MB**. Kill **slice 3** if slice-0(vii)
`<25%` of edit cost on image-bearing ≥threshold docs. Kill 2f entirely if slice-2 pty
A/B shows stale frames visible on a majority of keystrokes at the chosen threshold —
first raise the threshold; kill only if no threshold ≤16 MiB (2g cap) separates
"sync fine" from "stale visible".

### Effort

Slice 0: 1–2 d · Slice 1: 3–5 d · Slice 2: 3–5 d · Slice 3 (conditional): 2–3 d.
Slices 0–2 ≈ 1.5–2.5 weeks excluding the 2c dependency. **Only slice 1 is recommended
unconditionally.**

---

## 9. Non-goals

- No async runtime/pool (one static worker thread); no `event-model.md` semantics change
  (dir-listing is instance 1, this is instance 2).
- No startup/open, cursor/selection/plain-text/find offload; no config keys.
- No 2d reparse or 2c App wiring (composition/sequencing only, §4).
- No behaviour change below threshold in any slice; no new external dependencies
  (bootstrap gains four workspace-internal edges, §2.3).

---

## Status update — 2026-12-13 (appended; design above unchanged)

- **Q1 ruled:** threshold = **512 KiB (`512 * 1024`)**, user decision
  2026-12-13 (supersedes the 256 KiB proposal in §1.2). Basis:
  post-2c/2d re-measurement in `perf-budget.md` — insert-char refresh
  **24.8 ms @0.5 MB** (137 ms @2.5 MB, 671 ms @10 MB), i.e. 0.5 MB is
  the smallest measured size at/above the §6 slice-0 ≥20 ms criterion;
  actual parse share ~17% @0.5 MB (remainder method), the non-parse
  remainder dominating.
- **Slice 1 landed** (inert plumbing, threshold ∞, behaviour-identical).
- **Slice 2 in progress** (parallel worker, enablement in flight at
  512 KiB) — not done/verified by this note. Slice 3 (images) remains
  gated per §6 slice 3.

## Status update — 2026-12-13 (slice 2 landed; appended)

- **Slice 2 landed** (uncommitted): threshold live at
  `OFF_THREAD_MIN_SOURCE_BYTES = 512 * 1024`
  (`crates/application/tide-app/src/view.rs:41`, user Q1 ruling
  2026-12-13); production opt-in `.with_render_offload(true)` in
  `tide-bootstrap` `build_app_with_config`
  (`crates/application/tide-bootstrap/src/lib.rs:278`), capability
  default still off in `App::new`; `refresh` submits via
  `submit_render` on eligible edits (depth-1 supersede); force-sync
  sites wired (builders, `open_file`, `handle_external_change`,
  resize, `require_current_model` readers incl. mouse hit-test and
  the visual/Home/End/`after_cursor_move` funnel); 150 ms lag
  budget live; CLI pump spawns the worker on first request (Card-mode
  pump test in `tide-cli`). `tests_render_offload.rs` now 18 tests.
- **Image-gate dormancy caveat (load-bearing):** the §3.5 gate
  (`image_loader.is_some() && image_mode != Card` ⇒ no offload)
  makes the production enable **inert for Auto/HalfBlock
  documents** — bootstrap always wires an image loader and the
  default `image_mode` is `auto`, so only Card-mode configs offload
  until slice 3 (image offload / gate removal).
- **Bench/pty re-run pending:** the §6 slice-2 bench/pty re-run was
  not done by the implementer (deferred); a later
  final-verification pass owns it. No numbers are claimed here.
