# Windowed layout (Phase 2c design spike)

Status: DESIGN ONLY — no code. This is the spike required by
`docs/plans/performance.md` Phase 2 ("write
`docs/architecture/windowed-layout.md` … and get it reviewed before
coding"). It follows the decided order 2a → 2e → 2b → this spike →
2c → 2d/2f as needed → 2g. A follow-up engineer should be able to
code slice 1 (§6) from this document alone.

Conventions: "line" always means a visual (laid-out) line unless
qualified as a source line. Byte offsets are UTF-8 `ByteOffset`s;
they are never mixed with grapheme indexes or terminal cells
(`docs/architecture/phase6-grapheme-window.md`).

Files/names cited are the ones read for this spike:
`tide-layout/src/{lib,cache,rendered,source_lines,tables,selection,search}.rs`,
`tide-render-model/src/model.rs`, `tide-hit-test/src/{lookup,position,index}.rs`,
`tide-document/src/{block,document}.rs`, and in `tide-app`:
`view.rs` (`refresh`, `ensure_cursor_visible`, `resolve_images`,
`snapped_cursor_position`), `app.rs` (`App` fields), `edit.rs`
(`move_visual`), `input.rs` (page/half-page, `Resize`, Home/End),
`mouse.rs`, `find.rs`, `outline.rs`, `session.rs`.

---

## 1. Problem, with measured numbers

Targets (`docs/plans/performance.md` §2, `docs/architecture/perf-budget.md`):

| Metric | Budget | Baseline (2026-12-13) |
|---|---|---|
| First frame, 5 MB doc | ≤ 100 ms | 0.5 MB ~260 ms; 2.5 MB ~1.2–1.3 s; 0.84 MB generated ~412–433 ms after Phase 1-lite |
| RSS, large doc | ≤ 20 MiB + 5× doc size | 0.5 MB doc → 129 MiB (~250×); 2.5 MB → 396 MiB (~155×) |
| Keystroke / cursor move, 1 MB | ≤ 16 ms | Down ~45 ms (0.5 MB); criterion insert-refresh 0.5 MB 197 ms, 2.5 MB 1.18 s, 10 MB 8.7 s; cursor-down 0.5 MB 37 ms, 2.5 MB ~276 ms |
| First frame, small file any cwd | ≤ 30 ms p95 | met by Phase 1-lite ($HOME/`/` ~9–10 ms) — not this spike's concern |

Root cause restated against the current code (each claim verified):

1. **Every refresh lays out every block.** `App::refresh`
   (`tide-app/src/view.rs`) calls
   `LayoutCache::layout_cached(&self.document, &source, …)` which on a
   miss calls `layout_with_syntax` (`tide-layout/src/lib.rs`), a
   single loop over `document.blocks` building the whole
   `RenderModel`. The model stores, per span, a `Vec<SourceRange>`
   (`Span.grapheme_sources`, `tide-render-model/src/model.rs`) — i.e.
   the per-grapheme mapping the plan already flags (16 B/grapheme).
2. **The layout cache can retain 4 whole models**
   (`DEFAULT_LAYOUT_CACHE_CAPACITY = 4`, `cache.rs`), and computing
   its key is itself O(source) (`SourceFingerprint::new(source, …)`
   hash + `document_fingerprint(document)`) plus O(pixels) for
   `images_hash` — so even a hit is not free on a big doc.
3. **Parsing is still whole-document per revision.**
   `refresh` calls `parser.parse_cached(&source, revision)`; on an
   edit revision this is a full reparse into a `Document` whose
   `Block`s each hold `text: String` *and*
   `grapheme_sources: Vec<SourceRange>` (`tide-document/src/block.rs`).
   (Working-tree update vs the plan text: `CachingParser` now also
   has a 32 MiB byte budget and keeps at most one ≥1 MiB parse —
   `tide-markdown-api/src/cache.rs` — so the plan's "parse cache
   (cap 2 docs)" is already partly superseded by 2e.)
4. **Two whole-document walks ride along on every refresh:**
   `App::resolve_images` iterates all `document.blocks` and
   metadata-checks/decodes every sole block image
   (`view.rs`), and find does
   `find_matches(&self.buffer.text(), …)`, which allocates a full
   `to_ascii_lowercase()` copy of the buffer per recompute
   (`find.rs: find_matches`, used by `recompute_find` and
   `repeat_find`).
5. **Hit-testing restyles/scans against the whole model:**
   `apply_search` (`tide-layout/src/search.rs`) calls
   `search_style` per grapheme, which linearly scans *all* find
   matches (`matches.iter().any(...)`) — O(graphemes × matches) on
   the materialized path today; `SourceIndex::build` is one pass
   over every grapheme source (`tide-hit-test/src/index.rs`).

**Hard conclusion for the reviewer:** windowed layout (2c) removes
item 1 (and, with care, the retained-model part of item 2). It does
not by itself remove items 3–5, which stay O(document) per edit.
2c is necessary for the RSS/keystroke targets but not sufficient;
§7 quantifies what remains. Any claim that 2c alone reaches
"5 MB in 100 ms" is false while `App::new`/`refresh` still parse
the whole buffer synchronously (perf-budget already attributes the
0.84 MB ~420 ms mostly to that parse).

### 1.1 What "the model" means today (the assumption being broken)

Today there is exactly one `RenderModel { revision, width,
lines: Vec<Line>, images: Vec<ImageSlot> }` and every consumer
assumes `lines` is the complete document in absolute line indexes:

- `App.scroll_line` is an absolute index into `model.lines`;
  `ensure_cursor_visible` clamps with
  `model.line_count().saturating_sub(rows)` (`view.rs`),
  mouse-wheel does the same (`mouse.rs: handle_mouse_wheel`),
  session restore does the same (`session.rs:
  apply_document_view_state`).
- The renderer draws `model.lines.iter().skip(scroll_line).take(h)`
  (`tide-render-ratatui/src/draw.rs`), draws the scrollbar from
  `model.lines.len()`, overlays `ImageSlot`s by
  `slot.line_start.checked_sub(scroll_line)`, and places the cursor
  by `cursor_line.checked_sub(scroll_line)`.
- `link_runs(model, scroll_line, body)` skips the same way.
- Hit-testing: `source_at`/`source_at_clamped` index
  `model.lines[line]`; `position_of_source[_snapped]` scan lines in
  order; `SourceIndex` stores slice line indexes and is documented
  "built from the model that will be queried" (`index.rs`).
- `edit.rs::move_visual` steps one visual line at a time on the
  model (`position_of_source_snapped` + `source_at` per step);
  `input.rs` implements PageUp/PageDown/HalfPage as
  `for _ in 0..steps { self.move_visual(±1) }` *on the same model*
  before `after_cursor_move` refreshes.
- Tests all over `tide-app/src/tests.rs` read
  `app.view().model.lines[0]`, `model.line_count()`, exact
  `scroll_line` values, and `model.images.len()`.

## 2. Proposed architecture

### 2.1 Key correction to the plan wording: the unit is not the block

The plan says "lay out only blocks within [scroll−margin,
scroll+rows+margin]". The current `layout_with_syntax` loop does
not lay out block-by-block; it lays out **units**, and unit
boundaries are decided by state accumulated across the whole
document:

| Unit | Rule in current code | Consequence for windowing |
|---|---|---|
| Normal block | one `Block` via `block_lines` | unit = 1 block |
| Table grid | consecutive `TableCell` blocks sharing `table_id` (`tables.rs::is_table_cell`, `table_grid_lines`) | unit = whole table segment; never split at a window edge (slice 1–3) |
| Table fallback | whole consecutive cell run when any cell lacks `TableCellInfo`, or per segment when the grid doesn't fit (`fallback_cell_lines`: blank line between cells) | unit = whole run/segment |
| Tight list run | *not* a layout unit, but separator suppression: no blank separator between consecutive emitted `ListItem` units at the same `quote_level` (`previous_list_item` in the loop) | separator of a unit depends on the previous *emitted* unit |
| `<details>` units | `hidden_details_blocks` (whole-doc stack scan) marks hidden blocks; `Open` with a Summary sibling and `Close` emit nothing; `Open` without one emits a synthetic label (`synthetic_details_line`); `Summary` emits `summary_lines` | hidden/non-emitting units have height 0 and no separator; `details_summary_ids` needs a whole-doc pre-scan today |
| Block image | `pending_image_slot` replaces the block's lines with `slot.rows` placeholder lines and stamps `ImageSlot.line_start` after the separator (`lib.rs`) | unit height = slot rows (1–20), not text lines |
| Plain-text rows | `plain_text_lines`: one unit per *source row* of the source string; the `Document` is empty for code files (`refresh` B08 branch) | block-based windowing does not apply at all (§3.9) |

Separator rule (must be reproduced exactly): the blank separator
`Line::new()` precedes every emitted unit except the first emitted
unit, unless the current and previous emitted units are both list
items at the same quote level. Non-emitting units (hidden details,
structural Open/Close) neither emit a separator nor update
`first_unit`/`previous_list_item`.

**Design decision D1.** Introduce an explicit, exported unit
decomposition in `tide-layout` as the single source of truth, and
refactor `layout_with_syntax` to iterate it. Windowing, height
estimation, and the existing full layout then share one definition
of units, separators, and emission — they cannot drift.

```rust
// tide-layout/src/lib.rs (new; names proposed)
pub struct LayoutUnit {
    pub block_start: usize,     // first block index of the unit
    pub block_end: usize,       // exclusive
    pub kind: UnitKind,         // Block | TableGrid | TableFallback | PlainRow(usize)
}
pub fn layout_units(document: &Document, opts: &LayoutOptions)
    -> Vec<LayoutUnit>;         // pure scan of blocks + details stack;
                                 // no source text, no pixel data needed
```

Notes: `layout_units` needs `collapsed_details` (for hidden flags,
stored per unit as `hidden: bool` computed by the same stack
algorithm as `hidden_details_blocks`) and `reveal_active_block` +
cursor only for the *cursor unit's* hidden exception — see §2.4:
cursor-in-hidden-details is unhidden only when reveal is on and the
cursor is inside that block. That exception is applied at
materialization time, not in the unit decomposition, because it
depends on the cursor byte, which the height index must not key on
(§2.3). Table fallback-vs-grid classification in `layout_units`
must mirror the loop: a run where *any* cell lacks `TableCellInfo`
is one fallback unit for the whole run; otherwise units are
per-`table_id` segments, each materialized via `table_grid_lines`
with fallback to `fallback_cell_lines` if it returns `None`.

### 2.2 The height index (prefix sums over units)

New file `crates/markdown/tide-layout/src/height.rs`:

```rust
pub struct HeightIndex {
    revision: Revision,
    key: HeightKey,              // see below
    units: Vec<UnitHeight>,      // parallel to layout_units(..)
    prefix: Vec<usize>,          // prefix[i] = absolute line of unit i's
                                 // separator (or content if no separator)
    total_lines: usize,          // == prefix.last() / virtual line count
}
struct UnitHeight {
    separator: u32,              // 0 or 1 (blank line before content)
    content: u32,                // lines emitted by the unit (0 if hidden/non-emitting)
    exact: bool,                 // true once materialized at this key
}
impl HeightIndex {
    pub fn build(document: &Document, source: &str, opts: &LayoutOptions,
                 images_present: &dyn Fn(&str) -> Option<(u32, u32)>) -> Self;
    pub fn total_lines(&self) -> usize;
    pub fn unit_at_line(&self, line: usize) -> Option<usize>;       // binary search
    pub fn unit_at_byte(&self, document: &Document, byte: usize) -> Option<usize>;
    pub fn range_for_lines(&self, first: usize, last_exclusive: usize) -> Range<usize>;
    pub fn refine(&mut self, unit: usize, content_lines: usize);    // O(units) suffix repair, slice 1
}
```

`HeightKey` = { `content_width` (opts.width minus paddings, exactly
as `layout_with_syntax` normalizes it), `tab_width`,
`collapsed_details` (sorted-hash, reuse the FNV approach in
`cache.rs::collapsed_details_hash`), `image_mode`,
`plain_text` }. Deliberately **not** in the key: cursor byte,
selection, search matches/current, syntax presence/epoch, left
padding (folded into content width), pixel *contents* (only
pixel *dimensions* per destination affect heights, §3.7). Heights
are style-independent: `finish_unit_lines` (pad/search/selection)
never changes line counts.

Separator attribution: `separator` is charged to the *following*
unit (height of unit i = separator_i + content_i), so
`prefix[i+1] - prefix[i]` is the full advance and
`unit_at_line` binary-searches `prefix`. The first emitted unit
has `separator = 0`. Hidden/non-emitting units have
`separator = content = 0` and never satisfy `unit_at_line` (skip
zero-advance units when resolving a line; mandated-unit lookup by
byte uses `unit_at_byte`, not lines).

`refine` suffix repair is O(units) with a plain `Vec<usize>` prefix
(slice 1). Units are ≪ lines (one per block/table), so this is
cheap next to any layout pass. A Fenwick tree is a later
optimization only if profiling demands it (§8, Q2) — do not build
one speculatively.

Memory: `HeightIndex` is O(units) small integers (~24 B/unit) —
vs O(graphemes) for the full model. This is the RSS win.

### 2.3 What the "model" becomes

`RenderModel` gains two fields (additive; `RenderModel::new`
defaults keep every existing hand-built-model test compiling):

```rust
pub struct RenderModel {
    pub revision: Revision,
    pub width: usize,
    pub lines: Vec<Line>,        // materialized slice only (windowed builds)
    pub images: Vec<ImageSlot>,  // slots in the slice; line_start is ABSOLUTE
    pub line_offset: usize,      // absolute line of lines[0]; 0 for full layout
    pub virtual_line_count: usize, // total lines incl. unmaterialized; 0 = "unset"
}
impl RenderModel {
    pub fn line_count(&self) -> usize { self.lines.len() } // unchanged: slice length
    pub fn virtual_line_count(&self) -> usize;  // max(virtual_line_count, line_offset+lines.len())
}
```

Full `layout_with_syntax` sets `line_offset = 0` and
`virtual_line_count = lines.len()` at the end. Hand-built models
in tests (which set `model.lines` directly after `new`) get
`virtual_line_count() == lines.len()` via the fallback, so
`tide-hit-test` tests are untouched.

New entry point in `tide-layout`:

```rust
pub fn layout_window(document: &Document, source: &str, cursor: Option<usize>,
                     opts: LayoutOptions, highlighter: Option<&dyn SyntaxHighlighter>,
                     index: &HeightIndex, units: Range<usize>) -> RenderModel;
```

`layout_window` runs the *same* per-unit code path as
`layout_with_syntax` (extracted as `layout_unit(...) -> (Vec<Line>,
Option<PendingImageSlot>)` in slice 0) for exactly
`units[first..last]`, then:

- emits each unit's separator iff `index.units[i].separator == 1`
  (the index already encoded the first-emitted/tight-list rules —
  the window function must not re-derive them from window-local
  state; this is the single most bug-prone point, §8 Q1);
- applies `finish_unit_lines` per unit with the caller's full
  `opts.selection` / `opts.search_matches` (clipped by the caller,
  §3.4) — restyling is per-line and needs no context outside the unit;
- stamps `ImageSlot.line_start` as absolute lines
  (`index.prefix[unit] + separator + line_offset_within_unit`);
- sets `line_offset = index.prefix[first] + separator_first`
  (i.e. the absolute line of `lines[0]`), and
  `virtual_line_count = index.total_lines()` *before* refinement;
  the caller then calls `index.refine` per materialized unit and
  `model.virtual_line_count` is re-read from the index in `App`
  (the model field is a snapshot for the renderer; the index is
  authoritative inside `App`).

Extraction requirement (slice 0): `layout_with_syntax`'s loop body
— table branch, `hidden_details` branch, details-part match,
`block_lines`, `pending_image_slot`, separator push,
`finish_unit_lines`, slot stamping — must be factored so both
drivers call it. The loop's accumulated state
(`first_unit`, `previous_list_item`, `details_summary_ids`,
`table_widths`, `hidden_details`) is precomputed by the unit/height
scan instead of threaded through the window driver.

### 2.4 Materialization window policy (App-side, in `refresh`)

`App` gains fields (`app.rs`):

```rust
pub(crate) height_index: Option<tide_layout::HeightIndex>,
pub(crate) materialized_units: Range<usize>, // empty range when full layout
```

`refresh()` becomes, when windowed mode is active (§6 slice 2
defines activation; default proposal: estimated total lines >
`8 * body_rows` **and** > 512 lines — small documents keep today's
full-model behaviour bit-for-bit, which also keeps nearly all
existing tests valid):

1. Snapshot source / parse as today (unchanged in slice 1–3).
2. Build-or-reuse `HeightIndex` (reuse iff `key` matches §2.2 and
   `revision == document.revision`; cursor/selection/search moves
   do **not** invalidates it).
3. Compute the mandated unit set:
   - **visible**: units intersecting
     `[scroll_line − margin, scroll_line + rows + margin)`,
     `margin = body_rows` (one screen above/below). Margin must be
     ≥ one page because PageDown steps `body_rows` times on the
     pre-refresh model (§3.3).
   - **cursor unit**: unit containing `self.cursor`
     (`height_index.unit_at_byte` via `Document::block_index_at_byte`
     — today a linear scan; O(blocks) per refresh is acceptable in
     slice 1, see §8 Q6). Always mandated: after a successful
     `refresh`, `snapped_cursor_position` must resolve exactly.
   - **selection ∩ visible**: units intersecting
     `selection ∩ [scroll_line, scroll_line+rows)` in line space.
     The full selection extent is *not* mandated (§3.5).
   - **find-current: not mandated while the bar is open** (§3.4).
     It becomes the cursor on `accept_find`, and then the cursor
     rule applies.
   - outline/palette jump targets become the cursor via
     `after_cursor_move`, so the cursor rule covers them (§3.4).
4. Mandated set → single contiguous hull
   `[min_unit, max_unit]`, expanded outward until ≥ the visible
   range is covered *or* the estimated line count of the hull
   exceeds `MAX_MATERIALIZED = 6 * body_rows + 200` lines (tunable
   constant; a single unit taller than the cap is always taken
   whole — units are atomic in slices 1–3).
5. If the hull would exceed the cap because the cursor is far from
   the scroll window (wheel-scrolled away), priority is:
   visible window first, cursor second; if both cannot fit, take
   the visible window, layout, run the scroll-anchoring step (§4.2),
   and if `ensure_cursor_visible` logic then moves `scroll_line`
   to the cursor unit, repeat steps 3–4 **once** with the new
   scroll position (bounded 2-pass loop in `refresh`; the second
   pass's window contains cursor + visible by construction
   because `ensure_cursor_visible` puts the cursor on screen).
   Never loop more than twice; if still inconsistent, fall back to
   materializing `[cursor_unit − margin_units, cursor_unit +
   margin_units]` and set `scroll_line` from the index.
6. `layout_window(...)` for the hull; `index.refine(unit,
   actual_lines)` for each; rebuild `SourceIndex` from the slice
   (§3.2); store `materialized_units`.
7. The `LayoutCache` is bypassed in windowed mode (§2.5).

Wheel scrolling (`handle_mouse_wheel`) currently only adjusts
`scroll_line` and returns `Redraw` *without* `refresh`. In
windowed mode that would draw a stale slice at a new offset.
`handle_mouse_wheel` must call `refresh()` when windowed (it is
already `&mut self` → returns `Action` today; changing it to
propagate refresh errors follows the existing pattern in
`handle_mouse_press`/`after_cursor_move`; recoverable errors
become `self.status` per the `AppError::Io` convention in
`handle_event`, never a propagated `Err` — CLAUDE.md invariant).

### 2.5 Cache interaction

- **Full mode (small docs):** `LayoutCache` unchanged, including
  its key. All existing cache tests stay valid.
- **Windowed mode:** no whole-model cache. Per refresh we lay out
  at most ~3 screens of units; a scroll by one line re-lays the
  window (bounded work). `LayoutCache` keying on
  `SourceFingerprint` + `document_fingerprint` + `cursor_blocks` +
  search/selection/image hashes was designed for whole models and
  its key computation alone is O(source + pixels) — retaining it
  would defeat the purpose. A per-unit cache keyed by
  `(unit_start, revision, content_width, tab_width,
  cursor_in_unit, selection_overlap_range, search_overlap_range,
  collapsed_hash, image_pixels_hash_for_this_dest, syntax_epoch)`
  capped **by bytes** (2e) is the follow-up (§8 Q3); slice 2 ships
  without it behind the activation threshold, so the cost is
  bounded by the window size.
- `HeightIndex` reuse across refreshes is the cache that matters
  in windowed mode: rebuild triggers are revision change (edit /
  undo / redo / reload / open), content-width or tab-width change
  (resize, config), `collapsed_details` change (toggle), and
  image-mode change. Cursor/selection/find-query changes do not
  rebuild it.
- `CachingParser` (parse cache) is untouched by 2c; its working-tree
  byte budget already applies. Note `refresh` still calls
  `parse_cached` which fingerprints the source on every call —
  Phase 6's limitation 1 (revision-only probes) is a prerequisite
  for the 5 MB/100 ms target, not part of 2c (§7).

### 2.6 Renderer changes (small, mechanical)

`tide-render-ratatui/src/draw.rs`:

- body Paragraph: `skip(scroll_line.saturating_sub(model.line_offset))`
  instead of `skip(scroll_line)` (keep the overflow-safe
  skip/take style the code already uses for `usize::MAX` scroll).
- `draw_body_scrollbar(..., model.virtual_line_count(), scroll_line)`
  instead of `model.lines.len()`. Thumb position/size then track
  the *estimated* total (§4.3).
- `draw_image_slots`: unchanged formula
  (`slot.line_start.checked_sub(scroll_line)`) because `line_start`
  is absolute in both modes.
- cursor placement: unchanged (`checked_sub(scroll_line)`), given
  `view()` cursor lines are absolute (§3.2).
- `link_runs`: same skip adjustment as the Paragraph.

`tide-bootstrap::draw_frame_with_body` / `osc8_links_for_view`
pass `view.scroll_line` through unchanged — no signature change.

## 3. Behaviour spec per consumer

Invariant after every successful `refresh` in windowed mode:
**(I1)** the cursor unit is materialized; **(I2)** every line in
`[scroll_line, scroll_line + body_rows)` is materialized (or is a
separator/zero-content line inside a materialized unit);
**(I3)** `model.line_offset + model.lines.len()` spans exactly the
materialized units' lines; **(I4)** `height_index.total_lines()`
equals the true line count iff every unit is `exact`, else it is
the current estimate (§4). Drawing never reads outside the slice.

### 3.1 `line_count` and the scrollbar

- `RenderModel::line_count()` keeps meaning "slice length"
  (tests + renderer slice logic rely on it). Everything that
  today means "document lines" switches to
  `virtual_line_count()`: `ensure_cursor_visible`
  (`view.rs:265`), wheel clamp (`mouse.rs:283`), session restore
  clamp (`session.rs:121`), `draw_body_scrollbar` (above), and
  `move_visual`'s `last` bound (`edit.rs:680`).
- In `App`, prefer `self.height_index.total_lines()` when present,
  else `model.virtual_line_count()` — one helper,
  `fn virtual_line_count(&self) -> usize` in `view.rs`, used by all
  four clamp sites so they cannot drift.
- Scrollbar thumb: computed from `(virtual_total, scroll_line,
  viewport)` by the existing `draw_scrollbar`. With estimates it
  drifts as units refine (§4.3); it must never claim a larger
  total than the last estimate (monotone within a single frame —
  guaranteed since refinement happens before draw).

### 3.2 Hit-testing, both directions

**Source → cell** (`position_of_source_snapped`,
`SourceIndex::position_of_source_snapped_indexed`,
`App::snapped_cursor_position`): in slice-mode the slice is a
contiguous sub-model; monotonicity (the `SourceIndex` build
checks) is preserved within the slice, and its `uses_linear_fallback`
cases (tables, code cards) still fall back correctly *within the
slice*. Required change: `tide-hit-test` lookup functions must
translate between absolute lines and slice indexes via
`model.line_offset` — `source_at`/`source_range_at`/
`exact_position_in_line` index `lines[line − line_offset]`;
`position_of_source[_snapped]` return `slice_line + line_offset`.
`CellPosition.line` remains absolute everywhere in `App`
(`view().cursor`, `ensure_cursor_visible`, mouse) — no consumer
changes beyond the clamp sites in §3.1. The documented guarantee
"indexed == linear for every byte" is **downgraded** in windowed
models: for a byte in an unmaterialized unit both return the next
materialized grapheme after it (the linear snapped semantics on
the slice), which is wrong as a cursor position. Therefore:

- `snapped_cursor_position` is only called after `refresh`
  establishes I1, so the cursor byte is materialized and results
  are exact. Add a debug assertion (test builds) that the cursor
  unit ∈ `materialized_units`.
- Any *new* caller asking for an arbitrary byte's position must go
  through `height_index` first (§3.3) — materialize, then ask.

**Cell → source** (`source_at_clamped` via
`App::source_byte_at_cell`, used by click/drag): mouse events can
only name visible rows (`row < body_rows`), and I2 guarantees
those lines are materialized, so clicks/drags are exact. Two
spec changes, both to prevent silent mis-hits rather than to
enable new ones:

- `source_at_clamped` on a windowed model must not clamp a line
  outside `[line_offset, line_offset + lines.len())` into the
  slice. For lines inside the slice it keeps today's semantics
  (past-end column → last grapheme end; empty separator line →
  preceding grapheme end). Outside → `None`. `source_byte_at_cell`
  already returns `Option` and its callers (`handle_mouse_press`,
  `handle_mouse_drag`) already no-op on `None`. (Today's
  clamp-to-last-line behaviour for `line = 99` has a test —
  `clamped_lookup_tolerates_pointer_overshoot` on a *full* model,
  `line_offset = 0`, `virtual == slice`, so it is unaffected.)
- Drag-to-edge autoscroll does not exist today (drag clamps the
  row; the user scrolls with the wheel between drag events, and
  each wheel tick in windowed mode refreshes — §2.4). A drag event
  arriving with `scroll_line` changed since the press therefore
  resolves against the new window, exactly as it resolves against
  today's new model after any intervening refresh. No
  fling/physics scrolling exists to specify.

`SourceIndex` is rebuilt from the slice in `refresh` as today
(one pass over slice grapheme sources — cheap because the slice
is bounded). Its `line_index` entries must store *slice* indexes
for internal lookups, with the offset added on return (§3.2
above). The existing tests in `tide-hit-test/src/lib.rs` build
full models (`line_offset = 0`) and must pass unchanged; add
windowed variants in slice 1 (build a full model, slice it,
assert absolute positions equal).

### 3.3 `move_visual`, PageUp/PageDown/HalfPage, Home/End

Today: `move_visual(±1)` (`edit.rs`) resolves the cursor's cell via
the *linear* `position_of_source_snapped` (not the index), then
walks ±1 line at a time calling `source_at` at the goal column
until a sourced line is found (skipping blank separators). Page
keys loop it `body_rows` times (`input.rs` PageUp/PageDown arms);
half-page loops `body_rows/2`.

Problem: a page step can land below the materialized window
(margin is one screen; a page is one screen — it fits *only* if
the window extends a full screen below the cursor line, which I1
+ visible-window mandate gives today, but a cursor at the very
bottom margin edge + one page overshoots by the scroll-off
margin).

Spec (slice 3):

- Keep `move_visual(±1)` semantics for the common case (target
  line materialized).
- Extract `fn materialize_unit_containing_byte(&mut self, byte)`
  and `fn materialize_unit_at_line(&mut self, line)` in `App`
  (call `refresh` with an added mandated unit — implement as a
  `pending_mandate: Option<usize>` field consumed by the next
  `refresh`, or a `refresh_with_mandate(unit)` variant; the field
  is simpler and `refresh` is `&mut self`).
- Rewrite the page/half-page arms to a single targeted move
  instead of N `move_visual` calls: compute the cursor's absolute
  line L (exact, I1), goal line `G = L ± steps` clamped to
  `[0, virtual_line_count)`, find the unit containing G
  (`index.unit_at_line`), adjust G forward/backward to the first
  *sourced* line of that unit (via the unit-height scan: skip
  separator lines and zero-content units — the same skip loop as
  today's `move_visual`, now over index metadata), materialize
  that unit, then `source_at` at the goal column on the refreshed
  slice. Column preservation: goal column is the cursor's column
  from `position_of_source_snapped` pre-move (unchanged).
- Single Up/Down (`move_visual(±1)`): if the target line's unit is
  not materialized, materialize it first (same helper), then step.
  Because `after_cursor_move` refreshes anyway, folding the
  materialization into that refresh via `pending_mandate` avoids a
  double layout: set the mandate, move the cursor byte using the
  *index + freshly materialized unit*… — implementation order in
  slice 3: (1) compute target unit from L±1 via index, (2) set
  mandate + `refresh()`, (3) `source_at` on the new slice to place
  the cursor, (4) `ensure_cursor_visible`. Do not keep the
  loop-N-times shape for pages.
- `MoveHome` uses `first_source_on_line(pos.line)` and `MoveEnd`
  uses `source_at(.., column = model.width)` (`input.rs`) — both
  operate on the cursor's own line (materialized, I1): unchanged.
- `g`/`G`/Ctrl+Home/Ctrl+End set the cursor byte to 0/EOF and go
  through `after_cursor_move` → cursor mandate: unchanged, and
  these are the cheap "jump to unmaterialized region" paths.

### 3.4 Find and outline

**Find** (`find.rs`): matches are computed over the full buffer
text (`find_matches(&self.buffer.text(), &query)`) and stored as
`Vec<SourceRange>` in `FindState` — **unchanged by windowing**
(the buffer is not windowed; only layout is). `refresh` passes
`find.matches.clone()` into `LayoutOptions.search_matches` today.
Windowing changes:

- Pass only matches overlapping the materialized hull's source
  range (binary search on the sorted, non-overlapping match list
  by `start`), plus `search_current` if it overlaps. This is
  behaviour-identical for materialized lines and removes the
  O(matches) hash in `LayoutCacheKey` (bypassed anyway, §2.5) and
  most of `apply_search`'s per-grapheme scan. `apply_search`'s
  `search_style` still scans the passed slice per grapheme —
  with only overlapping matches passed, a line can intersect at
  most a handful; the quadratic worst case (query `"a"` on a
  5 MB doc: ~10⁶ matches in `FindState`, but only those
  overlapping the window are passed) is contained. The
  full-buffer `to_ascii_lowercase()` clone in `find_matches`
  remains O(n) per find keystroke — pre-existing, tracked in §7,
  non-goal here.
- While the bar is open, `handle_find_key` cycles `current` and
  refreshes but **never scrolls** (verified: no
  `ensure_cursor_visible` call in `find_next`/`find_prev`/the
  key handler) — the current match may be off-screen today and
  stays off-screen. Therefore the find-current unit is *not*
  mandated (§2.4); mandating it would change behaviour (visible
  jump while typing) and could materialize the whole document
  when the next match is at EOF. On `accept_find` the cursor
  moves to the match start and the cursor mandate materializes
  it. Known wart carried over unchanged; see §8 Q4.
- `repeat_find` (`n`/`N`) recomputes matches over the buffer and
  jumps the cursor: covered by the cursor mandate.

**Outline** (`outline.rs`): `open_outline` collects headings from
`self.document.blocks` (`BlockKind::Heading`, `block.source`,
`block.text`) — the `Document` is still fully parsed in slices
1–3, so **outline is unaffected** except that
`jump_to_outline_selection` sets the cursor byte and calls
`after_cursor_move`, which mandates the target unit. Empty-label
skipping, nearest-heading-at-or-after-cursor selection, and the
`FileKind::Code` refusal (empty document, B08) are all unchanged.

### 3.5 Selection rendering across the window boundary

Selection is a byte range (`App::selection()` →
`LayoutOptions.selection`), restyled per grapheme in
`finish_unit_lines → apply_selection` (`selection.rs`, half-open
overlap on grapheme sources). Windowing:

- Materialized lines always receive the full selection range, so
  a selection crossing the window edge renders correctly on every
  drawn line; lines outside the window simply aren't drawn.
- Mandate = selection ∩ visible lines only (§2.4). Mandating the
  whole extent is rejected: Ctrl+A (`SelectAll`: anchor 0,
  cursor EOF) would materialize the document on every refresh.
  Copy/cut/paste already go through `buffer.slice(selection)`
  (`selected_text`), never through the model — unaffected.
- Anchor off-window: plain Left/Right collapse to the selection
  start/end (`input.rs` MoveLeft/MoveRight arms use
  `selection()` byte range, not the model) — unaffected.
  Shift-extending moves use grapheme stepping on the buffer
  (`buffer.grapheme_before/after`, Phase 6) plus `move_visual`
  for Up/Down (§3.3) — covered there.
- Zero-length synthetic sources (quote bars, table borders,
  details indicators) inside the selection restyle by the same
  overlap formula in `selection.rs` — unchanged, per-unit.

### 3.6 Details folding

`hidden_details_blocks(document, collapsed, cursor, reveal)`
(`lib.rs`) is a whole-document stack scan producing `Vec<bool>`.
In the unit decomposition it becomes a per-unit `hidden` flag
computed once in `layout_units`/`HeightIndex::build` (O(blocks),
no graphemes). Behaviour:

- Hidden units: height 0, no separator, never materialized for
  display — but if the *cursor* is inside a hidden block with
  reveal on (Insert mode), today's exception unhides that block
  (`is_hidden = false` when `reveal_active_block &&
  block.source.contains(cursor)`). In windowed mode the cursor
  unit is mandated; materializing it must apply the same
  exception (the unit layout function receives `cursor` and
  `opts.reveal_active_block` exactly as today). Its height then
  differs from the index estimate (0 → source lines): `refine`
  records the delta and anchoring (§4.2) keeps the view stable.
  Toggling via `toggle_details_at_cursor` (Normal Enter/Space)
  mutates `collapsed_details` → `HeightKey` changes → index
  rebuild (§2.5). Parse-local id renumbering after edits is a
  pre-existing hazard (`collapsed_details` docs in `app.rs`) —
  windowing neither fixes nor worsens it.
- `Open` without a Summary sibling emits one synthetic line
  (`synthetic_details_line`): content height 1 (exact).
  `Open` with sibling / `Close` in rendered mode: non-emitting,
  height 0. `Summary`: height = rendered lines of the stripped
  inner text (§4.1).

### 3.7 Image slots

Today `resolve_images` walks the whole document (mirroring
`pending_image_slot`'s predicate: sole `Image` inline,
`block.text == span.text`, Paragraph/BlockQuote) and decodes
every destination on every refresh (bounded by the LRU
`image_cache`, `MAX_CACHED_IMAGES = 16`, but the returned
`HashMap<String, DecodedPixels>` clones all resolved pixels into
`LayoutOptions.images`). Windowing:

- **Heights**: an unmaterialized sole-image unit is estimated as
  the *card* height (3 rows, `pending_image_slot` Card branch)
  unless pixel dimensions for its destination are already known
  from `image_cache` (dims only — the estimator needs
  `(width, height)`, not RGBA; with dims it can run the exact
  `pending_image_slot` geometry: `cols0 = min(available, pw)`,
  `rows0 = ceil(ph·cols0/pw/2)`, cap 20 rows with width recomputed).
  Estimation error per image unit ∈ [−2, +17] lines (card 3 vs
  pixel rows 1–20); refinement on materialization is the only
  inexact step in §4.1.
- **Resolution**: slice 2 keeps `resolve_images` whole-document
  *collection* (it's O(blocks) metadata checks; decode only on
  cache miss) but slice 3 restricts *decoding/cloning* to
  destinations in materialized units: `LayoutOptions.images`
  passed to `layout_window` contains only those. `pending_image_slot`
  declines (card) exactly as today when a destination has no
  entry — so an unmaterialized image's slot appearing later as a
  pixel slot may change its height; anchoring (§4.2) applies.
  Note the pre-existing TOCTOU/no-negative-cache semantics of
  `resolve_images` are unchanged.
- `ImageSlot.line_start` across the window: absolute (§2.3), so
  `draw_image_slots` needs no change. Slots for units outside the
  hull are absent from `model.images` — they are off-screen by
  construction (I2).

### 3.8 Tables spanning the window edge

A table grid is one unit (§2.1): the window either contains the
whole grid or none of it. There is no "half a grid" rendering in
slices 1–3 (splitting `table_grid_lines` output by physical line
would still need the whole grid's column widths — `table_grid_lines`
computes natural widths then shrink-to-fit — so partial materialization
saves nothing on width computation; it would only save span
allocation for off-screen rows, a slice-4+ refinement, §8 Q5).
Height estimation for a grid unit (§4.1) runs the same width
computation over all cells (cheap: `cell_text_width` per cell) and
a width-only wrap count per cell. The cell-per-line fallback
(`fallback_cell_lines`) is likewise one unit: height = Σ cell
heights + (cells − 1) blanks. `table_column_widths(document, …)`
is a whole-document pre-pass today; in the unit scan it is still
computed whole-doc once per `HeightIndex::build` (O(cells)) and
passed to the unit layout function — do not recompute it per unit
on materialization.

### 3.9 Plain-text (code file) mode

`FileKind::Code` ⇒ `Document::new(revision)` (empty) and layout is
driven by `plain_text_lines(source, …)`: source rows split on
`\n`, gutter width from the *total row count's* decimal digits,
hard wrap at `width − paddings − gutter`. Block-based windowing
cannot apply. Options:

- **Slice 1–3: plain mode stays on the full layout path.**
  `refresh` branches: `plain_text ⇒` today's
  `layout_cache.layout_cached(...)` with an empty document; the
  `HeightIndex` is not built. Large code files do not benefit —
  acceptable because (a) 2c's targets are stated for Markdown
  documents, (b) code files are read-only when non-empty, and
  (c) 2g's size guard can cover pathological code files.
- **Slice 4 (optional, §6):** plain units = source rows
  (`plain_source_rows` logic), gutter digits from the buffer line
  count (rope `line_of_byte`/`byte_of_line` via `tide-buffer-crop`
  rather than counting `\n` in a snapshot — Phase 6 machinery),
  per-row height = hard-wrap count (§4.1). This is a separate
  design detail; do not let it block the Markdown slices.

## 4. Estimate-then-refine semantics

### 4.1 Estimation function per unit kind

All estimators take the unit's `Block`(s), the normalized content
width `W` (after left/right padding subtraction, `max(1)`), and
`tab_width`. They compute **line counts only** — no `Span`,
`String`, or `SourceRange` allocation. The central one replicates
`rendered_lines` (`rendered.rs`) width-only:

```
fn estimate_rendered_height(block, W, tab_width, table_column_width: Option<usize>) -> usize
  - words = tokenize block.text graphemes by whitespace
    (" "|"\n"|"\r\n"|"\r"|"\t" separate; whitespace collapses to one
    joining space — replicate rendered.rs exactly)
  - task collapse: if block.task.is_some(), the first 3 graphemes
    ("[x]"/"[ ]") count as one glyph of width grapheme_width("☑"/"☐")
  - word width = Σ grapheme_width(g)  (tide_text; tabs never occur
    inside words — they are separators)
  - pre-split words wider than avail_full = W − max(prefix_width,
    continuation_width) into grapheme chunks (rendered.rs rule)
  - greedy pack: first line budget uses prefix_width, continuation
    lines use continuation_width (quote bars 2·quote_level, alert
    label on first line only, list marker/continuation indent via
    effective_list_depth — extract shared helpers
    prefix_widths(block) -> (usize, usize) used by BOTH
    rendered_lines and the estimator; drift here is the top risk)
  - 0 words => 1 line; table_column_width => same count (padding
    in pad_table_lines never changes line count)
```

This is **exact** for the rendered form (error 0), not an
approximation — it is the same algorithm minus styles/destinations/
sources. Its cost is O(graphemes in block) time with O(1) extra
space (streaming word widths; pre-split chunking is simulated, not
materialized). A cheaper `ceil(total_width / avail)` estimator was
rejected: greedy word-boundary waste makes it a biased lower bound
(erratic ±30% on prose), which would make every scrollbar position
and `unit_at_line` result unstable near refine boundaries. Exact
width-only simulation is the right trade: the win vs full layout
is allocation avoidance (no `Vec<SourceRange>` per grapheme, no
style vectors, no span grouping), which is where the RSS/CPU is.

Per-kind table (content heights; separator handled by the index):

| Unit content | Estimator | Exact? |
|---|---|---|
| Paragraph / BlockQuote / ListItem / Heading / Other (rendered) | `estimate_rendered_height` | yes |
| Same, revealed (cursor inside, Insert) | n/a — cursor unit is materialized, height from actual `source_lines` output via `refine` | exact after refine |
| `CodeBlock`, rendered, `W ≥ 8` | `2 + body_lines`, body lines counted by splitting `block.text` on `\n`/`\r\n`/`\r` graphemes with `code_card_lines`' trailing-line rule (final partial line counts iff non-empty or body empty) | yes |
| `CodeBlock`, rendered, `W < 8` | same body count, no borders (`code_lines`) | yes |
| `CodeBlock`, revealed fenced | materialized only (cursor) | exact after refine |
| `HtmlBlock` | `source_lines` chunk count over `source[block.source]` clamped to char boundaries: `count('\n') + 1` adjusted for empty slice → 1 (replicate `source_line_chunks`/`source_lines` empty push) | yes |
| `ThematicBreak` | 1 | yes |
| Table grid | replicate `table_grid_lines` width phase (`cell_text_width` per column, shrink widest-leftmost to `MIN_COL_WIDTH=3`, fail ⇒ fallback estimator), height = 2 borders + Σ_rows max_cell_height + (1 if header row exists) | yes for rendered cells (revealed-cell case is cursor-materialized) |
| Table fallback | Σ `estimate_rendered_height(cell, table_column_width)` + (n_cells − 1) | yes |
| Details Summary (rendered) | `estimate_rendered_height` over the *stripped* inner text (`stripped_summary` grapheme counts) with indent width = indicator width — reuse `stripped_summary` itself (it clones inner text + sources; acceptable O(block) at index build, or add a count-only variant if profiling shows it) | yes |
| Details Open synthetic / Summary fallback | 1 | yes |
| Hidden / structural Open/Close | 0 | yes |
| Sole-image block | card rows = 3, or exact `pending_image_slot` geometry if pixel dims known (§3.7) | **no** (error ≤ 17 lines/unit) |
| Plain row (slice 4) | hard-wrap count streaming graphemes, tab = `tab_width` pieces, grapheme wider than content width occupies its own line | yes |

Revealed-form heights for *non-cursor* units never occur: reveal
applies only to the block containing the cursor (`block_lines`
checks `inside && opts.reveal_active_block`), and that unit is
materialized. In Normal mode (`reveal_active_block = false`)
everything is rendered-form. Conclusion: **the only estimated
heights that can be wrong are sole-image units whose destinations
have no known pixel dimensions.** All other refinement deltas
should be 0; a non-zero delta in tests is a bug alarm (see the
oracle test in §6 slice 1).

### 4.2 Refinement and must-not-jump rules

Refinement happens synchronously inside `refresh` before any
draw, so a frame never shows estimated heights for materialized
units. Rules:

1. **Anchor preservation.** Before laying out a new hull, record
   the anchor `(anchor_unit, offset_in_unit)` = unit containing
   `scroll_line`, `offset = scroll_line − (prefix[unit] +
   separator)`. After `refine` calls, adjust
   `scroll_line += Σ deltas of units strictly above anchor_unit`
   (deltas of the anchor unit itself do not move its first content
   line, which is what the eye tracks). Clamp to
   `[0, total − rows]`.
2. **Cursor before visibility.** `ensure_cursor_visible` runs
   only after refinement, using exact cursor-unit height (I1) and
   prefix sums that include all refined units above the cursor.
   Scroll-off margin semantics (`config.editor.scroll_off`
   clamped to `(rows−1)/2`) unchanged.
3. **No async refinement in slices 1–3.** If 2f (off-thread) is
   adopted later, a stale frame may be drawn with estimated
   heights, but rule 1 must be applied when refined results land:
   adjust `scroll_line` by the above-anchor delta, never by
   re-deriving it from the cursor.

### 4.3 Scrollbar behaviour with estimates

Thumb size ∝ `rows / total_lines`. Estimate error is confined to
image units (§4.1) plus the pre-refinement state of units just
outside the hull (which are exact-by-construction for all other
kinds). In practice the thumb is stable; the only visible effect
is a jump when a tall pixel image (20 rows vs estimated 3)
materializes above the viewport — anchor preservation (§4.2.1)
keeps *content* still; the thumb moving slightly is acceptable
and unavoidable without decoding all images eagerly (rejected,
§3.7). No special thumb rendering is needed.

## 5. Incremental interaction

- **Edits** (insert/delete/replace via `History`, undo/redo,
  `open_file`, `handle_external_change`): revision changes ⇒
  reparse (unchanged) ⇒ `HeightIndex` rebuilt wholly in slices
  1–2. The plan's "invalidate from edit point onward" is *not*
  implementable until 2d (incremental reparse) exists, because a
  fresh `Document` has new `Block` identities for every block —
  there is nothing stable to splice onto. (Verified correction:
  `tide-document/src/dirty.rs` today is `DirtyTracker`, a
  saved-revision tracker for dirty-state detection — it contains
  no block-dirty ranges, despite the plan's "(tide-document/src/
  dirty.rs exists)" note for 2d.) Whole-index rebuild cost is
  O(blocks + Σ graphemes) width-only — orders below today's
  full layout + source-index build. Splice-from-edit-point is
  specified as a 2d follow-up (§6 slice 5), keyed by the first
  block whose `source.start ≥ edit_start` in the new document.
- **Resize** (`TerminalEvent::Resize` in `input.rs`): width/height
  change ⇒ content width changes ⇒ index rebuild (heights depend
  on W), then existing B05 clamp via
  `ensure_cursor_visible` against `virtual_line_count`. Height
  change alone (same width) does not invalidate heights, only the
  window/margin recomputation.
- **Config changes**: `tab_width` ⇒ key change ⇒ rebuild.
  `image_mode` ⇒ key change ⇒ rebuild (card vs pixel geometry).
  `scroll_off` ⇒ no rebuild (view-only). Sidebar toggle changes
  effective body width (layout width is full terminal width;
  padding is carved inside layout — sidebar does not change
  `LayoutOptions.width`, verified in `view.rs`/`draw.rs`
  `body_rect_with_width`) ⇒ no rebuild. Syntax highlighter
  attach (`with_syntax_highlighter`, `syntax_epoch` bump) ⇒ no
  height rebuild (heights are style-independent); it only affects
  materialized unit styling.
- **Details toggle / task toggle**: details ⇒ key change ⇒
  rebuild. Task toggle is a 1-byte source edit ⇒ revision change
  ⇒ rebuild via the edit path (its height effect is nil — `[ ]`→
  `☑` collapse is already in the estimator — but correctness
  first).
- **Mode switch** (Insert↔Normal flips `reveal_active_block`):
  heights of rendered-form units unchanged; the cursor unit's
  revealed/rendered form changes, handled by materialization +
  `refine`. No index rebuild.

## 6. Migration plan (each slice keeps `cargo test --workspace`,
clippy `-D warnings`, fmt, and the boundary script green)

Activation design for test stability: windowed mode is active in
`App` only when `estimated_total_lines > 512 && estimated_total >
8 * body_rows` (constants in `view.rs`). Below that, `refresh`
takes today's exact path. This keeps the ~4.7k-line `tide-app`
test suite (small fixtures, `model.lines[0]` assertions,
deterministic `scroll_line` expectations) on the full model, and
dedicated windowed tests construct ≥2000-line documents or call
the `tide-layout` APIs directly. **Do not lower the threshold to
make tests "cover" windowing — write dedicated tests instead.**

- **Slice 0 — extract units (refactor, no behaviour change).**
  In `tide-layout`: add `LayoutUnit`/`layout_units` (§2.1) +
  `prefix_widths` helper extraction in `rendered.rs`; refactor
  `layout_with_syntax` to iterate units via a shared
  `layout_unit` function. Gate: all existing `tide-layout` tests
  pass byte-identically (they assert exact `model.lines` texts —
  the strongest regression net). Effort: 2–4 days.
- **Slice 1 — height index + oracle (`tide-layout` only, no App
  wiring).** Add `height.rs` (§2.2, §4.1) and `layout_window`
  (§2.3). Tests: (a) **oracle test** — for a corpus of fixtures
  (paragraphs, tight/loose lists, quotes/alerts, code cards,
  HTML, thematic breaks, tables incl. fallback + narrow-width
  degrade, details collapsed/expanded/summary-less, sole images
  card+pixel, tasks, CJK/emoji/combining widths, CRLF), assert
  `HeightIndex` total == full `layout` line count and every
  unit's estimated content height == its actual slice of lines in
  the full model (image units: assert |error| ≤ 17 and exact when
  dims supplied); (b) `layout_window` over `[0, all)` ==
  `layout_with_syntax` exactly (lines, images with absolute
  `line_start`, styles); over a middle range ==
  corresponding slice of the full model with correct
  `line_offset`; (c) `tide-hit-test` windowed absolute-position
  tests (§3.2). Effort: 3–5 days. **This is the slice a follow-up
  engineer codes from this doc.**
- **Slice 2 — App + renderer integration (inert below threshold).**
  `RenderModel.line_offset/virtual_line_count`; `tide-hit-test`
  offset translation; `draw.rs` skip/scrollbar changes;
  `App.height_index/materialized_units/virtual_line_count()`;
  `refresh` windowed path (§2.4) + wheel-refresh; clamp sites
  (§3.1). Tests: big-doc fixtures (2000+ lines) asserting I1/I2,
  `view().cursor` exact after jumps (`G`, outline jump, find
  accept), wheel scroll materializes, resize clamp (b05-style),
  session restore clamp. Effort: 4–7 days.
- **Slice 3 — movement across the boundary.** `move_visual`
  restructure + page/half-page targeted moves (§3.3);
  find-match clipping (§3.4); image decode restriction (§3.7).
  Tests: PageDown/Up/HalfPage across unmaterialized regions with
  column preservation, Down-arrow stepping over the hull edge,
  Home/End at edges, `n`/`N` to a far match, Shift+Up/Down
  selection extension across the edge. Effort: 3–5 days.
- **Slice 4 — plain-text units (optional).** §3.9 second bullet.
  Effort: 2–4 days.
- **Slice 5 — incremental splice (only with 2d).** Rebuild index
  from first changed block; per-unit cache (§2.5). Effort: TBD
  with 2d.

**Faithful-invariant risks** (tests that encode documented
behaviour and will break if windowing is wrong): `tide-app`
scroll-off margin tests (exact `scroll_line` values for small
docs — protected by the activation threshold); `tide-layout`
tests asserting separator placement (tight lists, details,
tables — protected by slice 0's byte-identical refactor and
slice 1's oracle); `tide-hit-test` round-trip tests (full models
— protected by `line_offset = 0` defaults); image-slot tests
asserting `model.images.len()` (full path for small docs;
windowed tests must assert slot presence only for materialized
units). Update `README.md`/keymap docs if any observable
behaviour changes — by design none should below the threshold,
and above it only performance (plus §3.4's carried-over wart).

**Fuzz probes** (`docs/plans/bughunt-probes.rs.txt`): these are
paste-in `tide-app` tests (`App<CropBuffer, PulldownParser>`,
helpers `app_at`/`key`/`ctrl`/`click`) asserting correct
behaviour; per the plan they are ported first (Phase 2 header)
and kept green throughout. Windowed-mode caveats when running
them: probes access `app.model.line_count()` and
`app.scroll_line` directly (e.g. `b05_resize_taller_must_clamp_scroll`
recomputes `max` from `model.line_count()`) — below the activation
threshold these remain exact, so probes pass unchanged; add
*b05-windowed* variants with 2000-line fixtures asserting against
`virtual_line_count()` and I1/I2 instead of editing the originals.
Recommended probe additions for slices 2–3: page-down across hull
edge preserves column; click after wheel-scroll into unmaterialized
region lands on the drawn line; `G` then `g` round-trip cursor
byte; find-accept to far match; toggle details above viewport
keeps anchor line stable. Run command (once ported into
`tide-app/src/tests.rs`):
`mise exec -- cargo test -p tide-app` (+ workspace suite at each
slice boundary).

## 7. Alternatives considered

1. **Full layout + tuning (stop after 2a/2e/2b).** 2b (compact
   grapheme sources) cuts span memory ~5–10× but the model still
   holds O(lines × spans) `String`s and every cursor move still
   re-lays-out/re-styles the document (criterion cursor-down
   276 ms @2.5 MB is mostly *layout + index build*, not just span
   size). RSS target (≤5× doc) is unreachable with a full model +
   full `Document` + caches simultaneously. Rejected as sufficient,
   retained as complementary (2b still worth doing; it also
   shrinks materialized slices and the `Document` itself).
2. **Off-thread parse/layout (2f) alone.** Hides latency behind a
   stale frame but keeps peak RSS (stale + fresh models) and the
   per-keystroke CPU burn; event-model.md already allows
   revision-tagged background results, so 2f composes with 2c
   later. Alone it meets neither RSS nor CPU targets. Rejected
   as a substitute; compatible as a follow-up.
3. **Incremental reparse (2d) alone.** Cuts parse cost per edit
   but layout remains whole-document, and `dirty.rs` does not
   contain the block-dirty machinery the plan assumes (§5) — 2d
   is a bigger prerequisite than it looks. Windowing (§2) is
   designed so 2d can later splice into it (slice 5).
4. **Renderer-only windowing (keep full model, draw a slice).**
   Already effectively true (`skip/take` in `draw.rs`); saves no
   layout time or memory. Rejected.

**Recommendation stands:** 2c as specified here, sequenced after
2a/2e/2b, with the honest caveat (§1) that parse-side O(n)
(fingerprint per `parse_cached`, whole `Document`, `cached_source`
clone per revision, `resolve_images` walk, `find_matches` clone)
caps the achievable first-frame/RSS gains until 2d/Phase-6-style
revision-only cache probes land. 2g (16 MiB plain-mode guard)
remains the safety net above that.

## 8. Open questions for the reviewer, risks, effort

### Open questions (numbered; Q1–Q3 are the hardest)

1. **Separator attribution at the hull edge.** Charging the
   separator to the following unit (§2.2) makes `layout_window`
   trivially correct *if* the index's separator computation
   exactly mirrors `layout_with_syntax`'s `first_unit` +
   `previous_list_item` state machine — including across tables
   (unit start block is a `TableCell`, so `current_list_item` is
   `None`), hidden details units (state untouched), and the
   fallback-vs-grid classification. Is there any current
   behaviour where separator state depends on a *non-emitted*
   unit's kind? (Read of the loop says no — `previous_list_item`
   updates only after `if !emit_unit { continue }` — but the
   reviewer should re-verify against `summary_lines` fallback
   paths.) Mitigation is slice 1's oracle test over adversarial
   fixtures; if it fails anywhere, the unit decomposition is wrong.
2. **Exact width-only estimator vs cheap estimator.** §4.1
   replicates `rendered_lines`' greedy wrap (incl. task collapse,
   overwide pre-split, alert/list prefixes). The refactor surface
   (`prefix_widths` extraction) touches the hottest layout path.
   Alternative: `ceil(total_width/avail)` estimate (O(1) per block
   after a grapheme-width sum, still O(graphemes)) with error
   bounds ~±1 line per wrap boundary accumulating to large drift
   over 50k blocks — scrollbar/`unit_at_line` would be visibly
   wrong and anchoring would churn. Is exactness worth the
   coupling? (Author's position: yes — it's the same code path
   slice 0 already extracts.)
3. **Per-unit layout cache: now or later?** Without it, every
   scroll tick re-lays ~3 screens (fine), but every *keystroke*
   in a windowed doc also re-lays the window (bounded, ~3 screens
   — acceptable) and re-runs `finish_unit_lines` with clipped
   matches. A bytes-capped per-unit cache (§2.5) would make
   cursor-only moves in Normal mode near-free (only cursor-block
   reveal changes when crossing blocks). Is the added key
   complexity (selection/search overlap ranges per unit) worth it
   in slice 2, or defer to slice 5 with profiling?
4. **Find-current visibility wart.** Should windowing *fix* the
   pre-existing "current match doesn't scroll into view while the
   bar is open" behaviour by mandating its unit (accepting the
   hull-cap priority problem in §2.4.5), or preserve it exactly?
   (Author: preserve in 2c; treat as separate UX fix.)
5. **Giant single units.** A 5 MB single paragraph, a 100k-line
   code block, or a 500-row table is one atomic unit; windowing
   gains nothing inside it and `layout_window` still allocates
   its full span vec. Intra-unit windowing (split `rendered_lines`
   output by line range; split code-card body lines) is possible
   later but complicates hit-testing (goal column on partially
   materialized lines). Accept as slice 1–3 limitation? Note the
   plain-text path (§3.9 slice 4) has the same issue per source
   row but rows are usually small.
6. **`Document::block_index_at_byte` is a linear scan.** §2.4
   calls it per refresh (cursor mandate) plus per movement op.
   Blocks are in document order but may abut/overlap at
   boundaries (end-inclusive `contains`); a binary search needs
   a validated non-overlap invariant from the parser. Fix in
   `tide-document` as part of slice 2, or keep O(blocks)?
7. **Activation threshold tuning.** 512 lines / 8×rows (§6) is a
   guess. Too low: behaviour-change risk for mid-size docs and
   test churn. Too high: 0.5 MB docs (~10–30k lines) already
   qualify, so the target cases are covered either way. Needs a
   bench-driven pick (`perf_refresh` criterion + RSS script)
   before slice 2 merges.
8. **Image-height estimate source.** §3.7 uses dims from the
   existing `image_cache` when available, else card=3. A
   header-only probe (decode dims without full decode) would make
   image heights exact at index-build time — but the loader API
   (`ImageLoader` closure returning `DecodedPixels`) has no dims
   query today. Add one, or accept estimate-then-refine for
   images only?

### Risks (ranked)

- **R1 (high): unit/separator drift** — silent blank-line
  misplacement at window edges. Mitigated by slice 0 byte-identical
  refactor + slice 1 oracle; residual risk if fixtures miss a
combination (e.g. tight list interrupted by a collapsed details block).
- **R2 (high): `move_visual` rewrite regressions** — column
  preservation across rendered/revealed/wrapped/table lines is
  heavily tested today; the targeted-move rewrite (§3.3) must
  reproduce the skip-sourceless-lines walk exactly.
- **R3 (medium): height-estimator drift** in `rendered_lines`
  (any future change to wrapping must update the estimator — same
  PR, oracle test enforces).
- **R4 (medium): expectations.** 2c alone won't hit
  5 MB/100 ms (parse-bound, §1). Stakeholders must not read
  "windowed layout landed" as "targets met".
- **R5 (low): `SourceIndex` monotonicity on slices** — slices of a
  monotonic model are monotonic; non-monotonic shapes (tables,
  cards) fall back to linear over the slice, which is *faster*
  than today. Low risk.
- **R6 (low): session restore** — stored `scroll_line` is absolute
  and now interpreted against estimated totals; `apply_document_
  view_state` already clamps + `ensure_cursor_visible` fixes the
  rest. Persisted scroll may land a few lines off after image
  refinement — cosmetic.

### Effort summary

Slice 0: 2–4 d · Slice 1: 3–5 d · Slice 2: 4–7 d · Slice 3: 3–5 d ·
Slice 4 (optional): 2–4 d · Slice 5 (with 2d): TBD. Total for
slices 0–3 (the shippable 2c): ~2–4 weeks including tests/reviews.
These are single-engineer estimates at this codebase's density of
invariants; slice 0's gate (byte-identical output) is the
schedule risk.

## 9. Non-goals

- No incremental/downstream-splice reparse (2d) and no off-thread
  parse/layout (2f) — both compose later (§7); 2c slices 1–3 are
  fully synchronous, matching `docs/architecture/event-model.md`'s
  "workers never mutate app state" without adding workers.
- No change to parsing, `Document`/`Block` representation, or
  per-grapheme source storage (2b's territory; 2c must not depend
  on it, though it composes).
- No change to find matching semantics, the find-bar no-scroll
  wart (§3.4 Q4), outline contents, or any keybinding/behaviour
  for documents below the activation threshold.
- No intra-unit windowing (giant paragraph/code block/table rows,
  Q5) and no plain-text windowing in slices 1–3 (§3.9).
- No new dependencies; no new config keys in slices 0–3 (the
  activation threshold is a constant, tuned by benches — Q7).
- No async runtime, no `unsafe`, no `panic = "abort"` changes —
  workspace invariants untouched. No protocol/OSC-8 changes beyond
  the mechanical `link_runs` skip adjustment (§2.6).
- Not a fix for `resolve_images`' whole-document collection cost,
  `find_matches`' full-buffer lowercase clone, `parse_cached`'s
  per-call fingerprint, or `cursor_line_col`'s O(n) count — all
  pre-existing O(n) items catalogued in §1/§7 for their own slices.

---

### Appendix: slice 1 acceptance checklist (for the implementing engineer)

1. `layout_units` exists; `layout_with_syntax` iterates it via a
   shared `layout_unit`; all pre-existing `tide-layout` tests pass
   unmodified.
2. `HeightIndex::build` + `estimate_rendered_height` (shared
   `prefix_widths` with `rendered.rs`) implemented per §4.1 table.
3. Oracle test green incl. image error bound; `layout_window`
   full-range == `layout_with_syntax`; mid-range slice equality
   with absolute `line_start`s.
4. `tide-hit-test` absolute-position tests on sliced models green;
   full-model tests unmodified.
5. `cargo test --workspace`, clippy `-D warnings`, `cargo fmt
   --check`, `scripts/check-dependency-boundaries.sh` green.
   No `tide-app` changes in slice 1.
