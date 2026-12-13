# Incremental reparse (Phase 2d design spike)

Status: DESIGN ONLY — no code. Spike for `docs/plans/performance.md`
Phase 2 item 2d, in the decided order 2a → 2e → 2b → 2c spike →
2c → **2d/2f as needed** → 2g. A follow-up engineer should be able
to code slice 1 (§5) from this document alone.

Conventions: byte offsets are UTF-8 `ByteOffset`s; "pre-edit" =
before an edit, "post-edit" = after. `SourceRange` is half-open
except for end-inclusive `Document::block_at_byte` containment.

Files cited: `tide-document/src/{block,document,dirty}.rs`;
`tide-markdown-api/src/{parser,cache,fingerprint}.rs`;
`tide-markdown-pulldown/src/{lib,events,frame,emit,inline}.rs`;
`tide-history/src/{change,history}.rs`;
`tide-buffer-api/src/outcome.rs`;
`tide-app/src/{view,edit,input,app,tests_fuzz}.rs`;
`tide-app/benches/perf_refresh.rs`.

---

## 0. Corrections to the plan's premises (verified)

1. **`dirty.rs` has no incremental machinery.** It is `DirtyTracker
   { saved_revision }` only (as `windowed-layout.md` §5 corrected).
   New dirty-range/expansion/splice code goes in that module; nothing
   is reused.
2. **"Edits know their byte ranges" is half true.** `Change { range,
   deleted, inserted, cursor_before }` and `EditOutcome { revision,
   range, deleted, inserted_len }` (with `inserted_range()`,
   `len_delta()`) carry ranges, and `History::insert/delete/replace`
   return the `EditOutcome` — but `tide-app` discards it everywhere
   (`edit.rs::insert_text/delete_selection/toggle_task_at_cursor`;
   `input.rs` Backspace/Delete), and `History::undo/redo` return
   **only the cursor**. Undo/redo ranges are unrecoverable today.
   Plumbing (§3.1, slice 1) is new work, not a free by-product.
3. **One production parser impl.** `impl MarkdownParser for` =
   `PulldownParser` (`tide-markdown-pulldown/src/lib.rs:48`),
   `CachingParser<P>` (`cache.rs:393`), test stubs only. An additive
   defaulted trait method (§3.2) has near-zero blast radius.
   `App` always wraps: `parser: CachingParser::new(parser)` (`app.rs:376`).
4. **`CachingParser` is not revision-only.** Key = `SourceFingerprint`
   (revision + whole-source hash + len) + capabilities
   (`fingerprint.rs:29-37`); the hash is O(n) on *every* call, hit or
   miss. Windowed reparse does not remove it (Phase-6 prerequisite,
   windowed-layout §2.5). Retention: 32 MiB byte budget, ≥1 MiB
   source alone, capacity 2 FIFO (2e done).
5. **A Tide `Block` ≠ a pulldown leaf.** Loose-list/footnote
   paragraphs merge into the enclosing `ListItem`/`Other` leaf
   (`events.rs` `Tag::Paragraph`, `frame::enclosing_container`); one
   `HtmlBlock` leaf splits into many Tide blocks
   (`emit::details_leaf_blocks`). Expansion must work at
   container-group granularity (§2).
6. **Footnotes are weaker than links.** `FootnoteReference` spans
   carry `destination: None`, `text == label` regardless of the
   definition. The hazard is the definition *container* (C9), not
   references (pending Q1).

## 1. Problem, in numbers — and what is unmeasured

Budget (`perf-budget.md`): ≤16 ms keystroke/cursor-move on 1 MB;
RSS ≤ 20 MiB + 5× doc; first frame ≤100 ms for 5 MB.

Measured (`perf_refresh.rs`, generated docs): **insert-char refresh
0.5 MB = 197 ms, 2.5 MB = 1.18 s, 10 MB = 8.7 s; cursor-down 0.5 MB
= 37 ms, 2.5 MB = 276 ms.** Startup: 0.5 MB ≈260 ms, 0.84 MB
≈412–433 ms ("mostly synchronous parse" per perf-budget —
attributed, never decomposed).

Neither bench isolates parse. Insert = edit (new revision) →
`buffer.text()` snapshot clone → `parse_cached` **miss** → full
reparse → `resolve_images` walk → full layout → `SourceIndex::build`.
Cursor-down = no revision change → parse **hit** (still pays O(n)
fingerprint hash + whole-`Document` clone, `cache.rs:332`) → layout
recomputed (cursor in key) → index rebuild. So cursor-down ≈
layout+index+fingerprint, and insert−cursor-down (≈160 ms) only
*bounds* parse from above. **The parse-only share of 197 ms is
unmeasured**; any "2d fixes keystrokes" claim is ungrounded pre-slice-0.

### Slice 0 (§5) — precise bench proposal

Extend `tide-app/benches/perf_refresh.rs` (criterion already a
dev-dep there; do not add it to `tide-markdown-pulldown`), reusing
`generated_doc()` at 0.5/2.5 MB:

1. `parse_direct`: `PulldownParser::parse`, fresh `Revision` per iter.
2. `parse_cached_miss`: `CachingParser::parse_cached` with incrementing
   revision; `parse_cached_hit`: constant revision (fingerprint+clone).
3. `fingerprint_only`: `SourceFingerprint::new(&source, rev)`.
4. `layout_only`: parse once; `LayoutCache::layout_cached` alternating
   two cursors (tide-layout is already a tide-app dep).
5. `parse_cached_mid_edit`: parse at rev 0, flip one byte at 50 %,
   time `parse_cached(new, rev 1)` alone — the number 2d needs.

Record in `perf-budget.md`. **Gate:** parse-miss <15 % of insert at
0.5 MB ⇒ defer 2d; ≥25–30 % ⇒ proceed. Re-run post-2c (windowed
layout shrinks layout's share, raising parse's; the post-2c ratio decides).

## 2. Why naive block-range reparse is unsound

`PulldownParser::parse` = `events::run`: `Parser::new_ext` +
`into_offset_iter()` through a stateful adapter. **No resumable API
exists** — windowed reparse = substring parse + offset rebasing.
State a substring loses: `stack: Vec<Frame>` (`quote_context` stamps
`quote_level/quote_kind` at leaf creation, `events.rs:46-61`);
`lists: Vec<ListCtx>` (ordered `next_number`; stack height →
`ListItem.prefix` indent + `list_depth`); `tables: Vec<TableCtx>`
(alignments, `table_id` from `next_table_id`, `row`, `column`);
`emit::DetailsState { open, next_id }` (stamps `Body` at emission);
and pulldown's first pass, which collects **link reference
definitions document-wide before inline resolution** (`[hello][world]`
resolves from a later def; the def emits no block —
`link_reference_definitions_do_not_leak_as_blocks`).

Cross-boundary constructs (each breaks "reparse edited blocks, splice"):

- **C1 Reference links.** Editing `[b]: https://x` changes the *use*
  block's `InlineSpan.destination`; editing the use's label
  un-links it. Defs have no block, so no block range contains them.
- **C2 Lists.** Blank-line insert/delete flips tight↔loose (paragraphs
  merge into items with a synthetic space + point source,
  `events.rs:119-129`); inserting an ordered item renumbers all later
  `prefix`es; lazy continuations belong to items silently; depth is
  stack-derived.
- **C3 Setext.** `Title\n===` is one `Heading`; `---` after a
  paragraph is H2, not HR. Editing either line reclassifies the other.
- **C4 Tables.** Header row is a paragraph until the delimiter row;
  delimiter edits rewrite every cell's `TableCellInfo {align, header,
  column, table_id, row}`. Mid-table starts lose `TableCtx`.
- **C5 HTML/`<details>`.** One `HtmlBlock` leaf may glue
  open+summary+body+close (no blank lines); Tide re-splits it.
  `DetailsState.open` stamps intervening leaves `Body`; unclosed ⇒
  stamps to EOF. One tag edit re-stamps/splits/merges the span.
- **C6 Blockquotes/alerts.** Quote stamps are stack-derived; lazy
  lines continue quoted paragraphs; editing `[!NOTE]` flips
  `QuoteKind` for the whole quote.
- **C7 Fences/indented code.** An inserted ```` ``` ```` swallows
  blocks to its closing fence/EOF; indented code needs blank-line +
  container context.
- **C8 Paragraph interruption.** Heading/list/fence/quote/HTML/
  delimiter lines interrupt; deleting one merges two paragraphs.
- **C9 Footnote definitions.** `Other`+`footnote_label` containers
  merge following paragraphs (C2 rules). Label rename orphans refs.
- **C10 Task markers.** `TaskListMarker` fires only in an item's
  first paragraph; starting at the text line loses `Block.task`.

### 2.2 Safe reparse starts ("parser-safe reset points")

Offset `S` is safe iff parsing `source[S..]` from empty state
reproduces the full parse from `S`. Checkable against the old
`Document` + new source (conservative — containers are invisible in
the flat list, Q5):

1. `S` at a line start; gap from previous old block's end to `S`
   contains a blank line (or `S==0`). No blank line ⇒ `S` may be a
   lazy continuation / setext underline / table delimiter.
2. Nothing open at `S`: block at `S` must not have `quote_level>0`,
   `list_depth>0`, `table_cell.is_some()`, `details_part.is_some()`,
   `footnote_label.is_some()`, or kind `HtmlBlock`/`CodeBlock`/
   `Other`/`ListItem`. (Fenced code included whole from its opener
   is the one exception — v1 still rejects it; over-expansion OK.)
3. Block at `S` is `Heading`, `ThematicBreak`, or unquoted
   `Paragraph` after a blank line.

End/resync is symmetric: window end `E` safe iff a block starts at
`E` (shifted), satisfies the above in the old doc, and the post-edit
gap before it contains an edit-untouched blank line. Worst case
`E = len` always safe. **No boundary fixes C1**: a window may use a
label defined outside or define one used in the kept suffix — hence
the global triggers in §3.1a step 4.

## 3. Proposed design

### 3.1 Dirty-range tracking: History → `refresh`

```rust
// tide-document/src/dirty.rs (next to DirtyTracker)
pub struct EditSpan {
    pub range: SourceRange, // hull of inserted_range()s, POST-edit coords
    pub len_delta: isize,   // Σ(inserted.len() − deleted.len())
}
```

**History surfacing** (`tide-history`): add
`last_applied: Option<AppliedEdit>` (`AppliedEdit { range, len_delta }`,
local type; `tide-app` converts to `EditSpan` — no new dep edge).
`record()` sets it from the `Change` (`inserted_range()`, delta as
above). `undo()/redo()` set it from the group's changes: change *i*'s
`inserted_range()` is in its own era's coordinates — transform into
final coords by adding Σ deltas of changes applied after *i* (undo:
iterate group reversed, accumulating); hull = `[min start, max end)`.
Clear it on undo/redo `Err` (buffer suspect ⇒ whole-doc). Accessor:
`pub fn take_last_applied(&mut self) -> Option<AppliedEdit>`.

**App capture** (`tide-app`): field `pending_edit` (`app.rs`, init
`None`; slice 1 stores `tide_history::AppliedEdit` directly — no
`tide-document` change yet; slice 2 converts to `EditSpan`).
Capture the already-returned `EditOutcome`
in `edit.rs::insert_text/delete_selection/toggle_task_at_cursor` and
`input.rs` Backspace/Delete; Undo/Redo arms set it from
`history.take_last_applied()`. `replace_buffer_contents` (open/
reload, bypasses History) clears it. Invariant in `refresh`: revision
advanced + `pending_edit` present ⇒ span describes the change from
`self.document`'s revision; revision advanced + absent ⇒ whole-doc
(also covers open/reload). Cursor-only refreshes: pending must be
`None` (debug_assert). Multi-edit merging before one refresh (only
undo groups in practice — typing refreshes per keystroke): store
spans in pre-first-edit coords, merge
`(start=min(a.start, b.start−a.delta), end=max(a.end, b.end−a.delta),
delta=a.delta+b.delta)`, convert once at `refresh`. Slice 1 drains
the span into a test-visible `edit_span_stats()` counter only;
parse path unchanged (zero behaviour change).

#### 3.1a Expansion (`tide-document/src/dirty.rs`)

```rust
pub fn expand_dirty_window(old: &Document, source: &str,
                           edit: EditSpan) -> Option<SourceRange> // None ⇒ full parse
```

Work in post-edit coords (prefix blocks unshifted; suffix shifted by
`len_delta`):

1. `b_lo` = first block containing/overlapping the edit (pre-edit
   containment; gap insertions start at the following block);
   `b_hi` = first block starting at/after edit end (post-shift).
2. **Backward:** while block `b_lo` is not a safe start (§2.2),
   `b_lo -= 1`. Group rules force including the previous block
   regardless: same `table_id`, same `details_id`, contiguous
   `ListItem` run, `quote_level>0` run, `Other`+`footnote_label`.
3. **Forward:** while `b_hi` exists and (not safe start) OR (post-edit
   gap from last included block's end contains no blank line) OR
   (same group as last included): `b_hi += 1`. (Deleting a blank line
   is caught here: the following block loses its blank gap ⇒ included,
   and its successor is then re-tested.)
4. **Global triggers ⇒ `None`:** any window line matching
   `^\s{0,3}\[[^\]]+\]:` or `^\s{0,3}\[\^…\]:` (ref/footnote def, C1/C9);
   window text contains `<details`/`</details`/`<summary`
   (case-insensitive ASCII, O(window); C5 segmentation — v1 punts, Q4);
   any kept block has a `Link` span with `label.is_some()` (resolved
   reference link whose def may be outside — covers mid-paragraph
   defs *by their effect*, Q2); window ≥50 % of source (constant).
5. Window = `[blocks[b_lo].source.start, blocks[b_hi].start +
   len_delta)` (`0`/`len` at edges). `None` if start isn't a line
   boundary in `source` (defensive).

### 3.2 Windowed trait API (`tide-markdown-api`)

```rust
pub struct WindowedParseRequest<'a> {
    pub source: &'a str, pub revision: Revision,
    pub window: SourceRange,        // post-edit range to reparse
    pub previous: &'a Document,     // pre-edit document
    pub len_delta: isize,
}
pub trait MarkdownParser {
    fn parse(&self, source: &str, revision: Revision)
        -> Result<Document, ParseError>;
    /// Full spliced Document, or Ok(None) unless provably identical
    /// to parse(source, revision). Default: Ok(None).
    fn parse_windowed(&self, req: WindowedParseRequest<'_>)
        -> Result<Option<Document>, ParseError> { Ok(None) }
    fn capabilities(&self) -> ParserCapabilities { /* unchanged */ }
}
```

`previous`+`len_delta` are in the request so the implementor can seed
counters from the prefix and verify resync against old suffix starts —
`App`'s expansion is not trusted (implementor re-checks §2.2's
predicate — shared fn in `tide-document::dirty` — plus alignment;
mismatch ⇒ `None`).

**`CachingParser`:** inherent `parse_cached_windowed(&mut self, req)`
(fingerprint lookup → hit returns clone; miss delegates to
`inner.parse_windowed`; `Some(doc)` inserted under the same key/
budget/eviction — factor `parse_inner`'s insert block out; `None` ⇒
caller falls back to `parse_cached`). `App` calls it directly
(`parser: CachingParser<P>` is concrete). Cache-key correctness is
unaffected: the key identifies `(source, revision, capabilities)`
regardless of how the `Document` was produced; soundness rests on
the trait contract. Add `windowed_hits/misses/fallbacks` to
`ParseCacheStats` (in-crate literals updated; Q7).

### 3.3 Splice, renumbering, rebasing (`tide-document`)

```rust
impl Document {
    /// Replace blocks [start,end) (pre-edit indexing) with new_blocks
    /// (post-edit coords), shift suffix by len_delta, renumber suffix
    /// table_id/details_id, return old->new details_id remap if unambiguous.
    pub fn splice_window(&mut self, start: usize, end: usize,
        new_blocks: Vec<Block>, len_delta: isize,
        revision: Revision) -> Option<HashMap<u64, u64>>
}
```

- **Prefix** `blocks[..start]`: untouched — same elements (2c splices
  onto this, §7). **Window** blocks: implementor-seeded (§3.4), so
  final-coordinate ids; ordered prefixes recomputed by pulldown
  (correct iff window doesn't start mid-list — §2.2).
- **Suffix:** shift `block.source`, all `grapheme_sources`, all
  `inlines[].source` by `len_delta` (i64 intermediate, saturating).
  Shift `table_id` by Δ = distinct ids in new − distinct in old
  window; `details_id` likewise over `Open` blocks. Constant shift
  sound iff boundary stack-empty both sides (§2.2). In-place
  `Vec::splice` — no whole-doc clone on the App path (cache insert
  still clones once, as today). Cost O(suffix graphemes) writes
  (~8 MB @0.5 M graphemes, low-ms). O(1) base-offset alternative
  **rejected for v1**: changes `Block` + every consumer (layout,
  hit-test, fingerprint) — that's 2b's blast radius.
- **`collapsed_details` rule:** remap = prefix identity; window ids
  matched by ordinal among `Open` blocks (nth old ↔ nth new); suffix
  shifted by Δ. `App` applies it (drops unmapped). Δ=0 + no details
  in window ⇒ untouched fast path. Ambiguous ⇒ `None` ⇒ `App` clears
  the set (lose fold state, never fold the wrong element — already
  strictly better than today's full-reparse silent mispointing,
  `app.rs:220-227` documents that hazard).

### 3.4 Pulldown implementor

`PulldownParser::parse_windowed(req)`:

1. Verify window start is a line boundary; block at `req.window.start`
   in `previous` (shifted) passes the shared safe-start predicate;
   else `None`.
2. Seed from prefix blocks (ending ≤ window start): `next_table_id =
   1+max table_id (0 if none)`; `DetailsState { open: vec![],
   next_id: 1+max details_id (1 if none) }`. `events::run` gains a
   `WindowSeed { next_table_id, details_next_id }` param (whole-doc
   `parse` passes `{0,1}`).
3. `events::run(&source[window], …)` — substring-relative offsets;
   `inline::append_mapped`'s exact-match stays correct (its `source`
   is the slice).
4. Rebase all blocks by `window.start` (shared `shift_block` helper,
   §3.3).
5. **Resync-verify:** first block start == shifted old `b_lo` start;
   last block end ≤ window end; next old suffix block (shifted)
   starts after last end with a blank-line gap between. Any mismatch
   ⇒ `None`.
6. Clone `previous`, `splice_window(...)`, return. (Moving splice
   into `App` is a slice-5 refinement.)

C1 is invisible to steps 1–5 — covered only by §3.1a step-4 triggers.
The §4 oracle is the arbiter.

## 4. Correctness oracle

**Equality, precisely:** derived `PartialEq` on `Document`
(revision + every `Block` field incl. ids, grapheme sources, inline
order/destinations/labels, stamps). No "ignore renumbered ids" —
renumbering exists to make exact equality hold. A
`first_divergence(a,b)` test helper names the differing block/field.
`Ok(None)` always acceptable; `Some(wrong)` is a hard failure.

1. **`tide-document` splice unit tests** (hand-built blocks): shift
   (+/−delta, zero-length & inline sources), table/details Δ-renumber,
   remap on add/remove-open, prefix identity, `validate()` +
   grapheme-count invariant post-splice.
2. **`tide-markdown-pulldown` fixtures** (doc → edit → `Some`-equal /
   `None`): ref-link def-after-use, edit def URL (⇒`None`), edit
   prose in ref-link doc elsewhere (⇒`Some`); shortcut/collapsed refs
   (`[b]`, `[b][]`, Q2); setext insert/delete/underline ambiguity;
   loose↔tight blank-line toggle; ordered renumber; lazy continuation;
   nested depth; task byte-flip; `<div>` swallow; HTML-block edit;
   details tag insert/delete (⇒`None` v1) + body edit (⇒`None` v1);
   fence insert (swallow-to-EOF ⇒`Some`) + fence-body edit;
   `[!NOTE]→[!TIP]`; `>` lazy prefix; para→table-header via delimiter
   insert; align `:--:` edit; row append; footnote multi-para def +
   label rename (Q1); edits at 0/EOF, delete-all, insert-all, CRLF
   boundary, combining-grapheme edge, edit in link/code/emphasis.
3. **App differential fuzz** (`tide-app/src/tests_incremental.rs`):
   reuse `tests_fuzz.rs` style verbatim — same LCG `Rng`
   (6364136223846793005/1442695040888963407, `>>33`), seed
   `seed*7919+13`, same docs (kitchen-sink, tables-and-code, lists,
   inline unicode); reduced 8 seeds × 200 events. After every
   revision-changing event assert
   `app.document == PulldownParser::parse(&app.buffer_text(), rev)`;
   assert windowed path exercised (`windowed_hits>0` — non-vacuous)
   and record fallback rate (ship criterion: <50 % of kitchen-sink
   edits; data for §6). Collapsed-details remap test: collapse,
   insert a details above, same element (by summary text) stays folded.

Regression net: `tide-app/tests.rs` (exact scroll/model assertions —
byte-identical below fallback), fuzz probes, layout tests.

## 5. Migration slices (each: workspace test + clippy `-D warnings`
+ fmt + boundary script green; `mise exec -- cargo …`)

- **Slice 0 — measurement** (§1). `perf_refresh.rs` + `perf-budget.md`.
  0.5–1 d, no risk, no new deps. **Gate for slices 2–4.**
- **Slice 1 — plumbing, no behaviour change.** `tide-history`
  (`AppliedEdit`, `take_last_applied`, undo hull, clear-on-Err);
  `tide-app/app.rs` (`pending_edit`, `edit_span_stats()`); capture in
  `edit.rs`/`input.rs`; drain-only in `view.rs::refresh`. Tests:
  insert/delete/replace/paste/task-toggle spans, undo/redo/group
  hulls, open/reload ⇒ none. 1–2 d, low risk (transform unit-tested).
  **Implementable from this doc alone.**
- **Slice 2 — API + expansion + splice (dormant).** `dirty.rs`
  (`EditSpan`, predicate, `expand_dirty_window`), `document.rs`
  (`splice_window`), `parser.rs` (request + defaulted method),
  `cache.rs` (delegate, factored insert, stats). Tests §4.1 + trigger
  unit tests. Nothing calls it yet. 2–3 d, medium risk.
- **Slice 3 — pulldown impl behind oracle.** `lib.rs`/`events.rs`/
  `emit.rs` (`WindowSeed`, resync). Tests §4.2. 3–5 d, **high risk**
  (expect oracle failures; iterate expansion). Exit: every `Some`
  equals full parse on the fixture corpus.
- **Slice 4 — App wiring.** `view.rs::refresh`: windowed attempt when
  span present + non-plain + non-image-preview + old revision matches;
  apply details remap; `parse_cached` fallback. Tests §4.3 + full
  suite. 1–2 d, medium risk.
- **Slice 5 (optional)** — ref-label index (allow labelled windows by
  scanning for the specific def); relax details trigger; prefix-to-EOF
  variant; splice-in-App (avoid clone). Only on §4 data.

Total 0–4: ~1–2 weeks; slice 3 dominates.

## 6. Alternatives and recommendation

1. **Whole-parse + bigger caches (post-2e status quo).** Helps hits
   only (cursor moves, undo bounce); every edit is a guaranteed miss.
   Right answer iff slice 0 shows parse share small.
2. **Off-thread parse/layout (2f).** Stale frame hides latency; CPU
   and dual-retention RSS remain. Composes with 2d. Right first move
   if parse is moderate but layout dominates (perceived latency is
   the binding budget).
3. **Prefix-only splice (window → EOF).** Trivial forward resync;
   saves only prefix parse (great at doc bottom, useless at top).
   Fallback variant if §3.1a step 3 fails the oracle.
4. **Own incremental parser (rewrite).** Robust boundaries by
   construction, but Tide pins many pulldown behaviours (alert
   first-pass, HtmlBlock gluing + `details_leaf_blocks`, task
   grapheme mapping, loose-list merging, `append_mapped` fallbacks).
   Multi-month conformance project; justified only if §4.3 fallback
   rate >50 %.
5. **2b first.** Shrinks parse output + suffix-shift cost; orthogonal,
   already sequenced. Doesn't cut parse time asymptotically.

**Recommendation:** slice 0 now; slice 1 regardless (cheap, unblocks
§7). Slices 2–4 only if post-2c parse share ≥~25 % of insert-refresh
@0.5 MB and slice 3's exit criterion is reachable without endless
rule churn. Below ~15 %, park 2d behind 2g + 2f permanently.

## 7. Contract with 2c (windowed layout)

`windowed-layout.md` §5 defers height-index splice-from-edit to 2d.
Terms: (a) prefix blocks are element-identical → `HeightIndex` may
retain prefix unit heights; suffix heights are byte-delta-invariant
but boundaries from `first_changed_block` must be recomputed
(rebuild-from-there is acceptable v1; reuse-by-identity optional).
(b) Boundaries are parser-safe resets (empty stack) → layout boundary
state is trivial; `HeightIndex` needs only a per-boundary snapshot of
"previous emitted unit was list-item@quote0" for the first rebuilt
unit's separator. (c) `splice_window` returns
`SpliceInfo { first_changed_block, len_delta, details_remap }`;
`refresh` passes it to index maintenance in the same call.
Full-parse fallback ⇒ `FullReplace` ⇒ whole rebuild (2c slices 1–2
behaviour). 2c must never splice its index onto a `Document` that
didn't come through `splice_window` at a matching revision. Details
remap changes `HeightKey.collapsed_details` ⇒ rebuild affected
heights (whole index v1 acceptable).

## 8. Open questions

1. **Q1 (hardest): footnote refs without defs.** Does pulldown 0.13
   emit `FootnoteReference` when `[^x]` has no definition? §3.1a
   step 4's exemption assumes yes. §4.2 fixture decides; if no,
   footnote uses join the blanket trigger.
2. **Q2: ref-def detection soundness.** The step-4 line scan misses
   mid-paragraph defs. Is the suffix-`label.is_some()` trigger
   sufficient (defs act *by* producing labelled spans)? Shortcut
   refs (`[b]`) becoming links leave no prior span — oracle covers;
   reviewer sweep for other effect-without-span constructs.
3. **Q3: expansion completeness.** Flat-block inference of "stack
   empty" may miss: lazy quote across a blank boundary? list item
   containing a cross-window fence? §4.3 fuzz is the net; ship only
   with `Some⇒equal` green.
4. **Q4: details-trigger scope.** Blanket fallback on any details
   tag in window — too blunt for details-heavy docs? Name the
   relaxation criterion (oracle green on details fixtures) now.
5. **Q5: safe-start inference.** Verify: can a standalone
   `Paragraph` (list_depth 0) occur inside a list in Tide's model?
   Loose-item paragraphs merge into items, suggesting no — confirm
   no sequence reads "safe" while pulldown's stack is non-empty.
6. **Q6: History API shape.** Stored `last_applied`+`take_…` vs
   changing `undo()/redo()` returns (only `tide-app` calls them).
   Stored risks forgotten clears; author prefers stored.
7. **Q7: `ParseCacheStats`.** New fields break in-crate literals
   (acceptable) — or separate `windowed_stats()`. Pick in slice 2.
8. **Q8: CRLF boundaries.** Oracle fixture covers; confirm pulldown
   ranges never split `\r\n` at block starts (no `\r`-only handling).
9. **Q9: activation threshold.** Always-on when a span exists
   (author: yes — fallback is the net, maximises new-path coverage)
   vs ≥1 MiB only (`PARSE_CACHE_LARGE_SOURCE_BYTES` precedent).
10. **Q10: resync-check ownership.** Implementor (§3.4) vs App-side
    post-splice verification. One impl today ⇒ implementor; revisit
    if a second parser lands.

## 9. Non-goals

No 2b/`Block` representation change (O(1) base offset deferred, §3.3);
no 2f/off-thread; no async, no new deps, no config keys (slices 0–4);
no `unsafe`; no windowed parse for plain-text/image-preview/
over-limit files; no cross-session `collapsed_details` persistence;
no forking pulldown-cmark; no behaviour change anywhere fallback
applies (oracle-enforced byte-identical).

---

### Appendix: slice 1 acceptance checklist

1. `History::take_last_applied`: correct hull+delta for
   insert/delete/replace, undo, redo, multi-change group undo/redo;
   cleared on undo/redo `Err`.
2. `pending_edit` set by all forward paths (`insert_text`,
   `delete_selection`, task toggle, Backspace/Delete, paste/replace)
   and Undo/Redo arms; cleared by `replace_buffer_contents`.
3. `refresh` drains pending every call into `edit_span_stats()`;
   parse path byte-identical (`parse_cached` untouched).
4. Tests: grouped/ungrouped typing, Backspace, Delete, selection
   replace, task toggle, undo, redo, undo-of-group spans; open/reload
   ⇒ none. Workspace test/clippy/fmt/boundary green. No
   `tide-markdown-api`/`tide-document` changes.
