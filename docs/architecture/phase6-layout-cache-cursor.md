# Phase 6 experiment — layout-cache cursor key normalisation (2026-12-12)

Source revision: branch `agent/p6-layout-cache-cursor` from `dev` @ `ea889a0`
(guide §10.2, slice (3) of the Phase 6 brief). Owned crate: `tide-layout`
only. No public API, contract, dependency, root-manifest, or CI changes
(`LayoutCacheKey` is private to `cache.rs`).

## Problem

`LayoutCacheKey` keyed on the exact cursor byte. Every Normal-mode cursor
move therefore missed the capacity-4 LRU and re-laid-out the whole
document — even though in Normal mode (`reveal_active_block == false`)
layout does not depend on the cursor at all, and in Insert/reveal mode it
depends only on *which block* contains the cursor. `baseline-audit.md` §3
already flagged this ("layout-cache key includes the cursor, so every
move re-lays out"); guide §13.2 requires "Normal-mode cursor movement
does not cause unnecessary full layout".

## Cursor-sink audit (why the byte is not an input)

Every use of `cursor` in `tide-layout` at `ea889a0` reduces to
`opts.reveal_active_block && block.source.contains(cursor)` for some
block (the `contains` in `block_lines`/`cell_physical_lines` is always
conjunctively gated by the reveal flag before it can change output):

| Sink | Gate |
|---|---|
| `hidden_details_blocks` (`lib.rs`) | `reveal_active_block && contains` unhides the cursor's block |
| pending block-image slot (`lib.rs`) | `revealed = reveal && contains` declines the slot |
| details Open/Close/Summary arms (`lib.rs`) | `revealed = reveal && contains` |
| `block_lines` code-fence + generic reveal (`lib.rs`) | `inside && reveal_active_block` |
| table `cell_physical_lines` (`tables.rs`) | `reveal_active_block && inside` |

No sink reads the exact byte (cursor position within a block, column, or
grapheme index never reaches a span). The output is therefore a function
of `(reveal_active_block, {blocks containing the cursor}, other key
fields)`. `SourceRange::contains` is end-inclusive, so a cursor on a
shared block boundary contains both blocks; the containing-*set* (not a
single block index) preserves exactly that.

## Change

`cache.rs`: the key field `cursor: Option<ByteOffset>` becomes
`cursor_blocks: Vec<usize>` — the containing-block indexes when reveal
is active, empty when reveal is off, the cursor is `None`, or it is in
no block (all three lay out identically; the separate
`reveal_active_block` key field keeps reveal-off distinct from
reveal-on). No dependency is omitted from the key (guide §10.2): the
byte is replaced by the coarser quantity layout actually reads, proven
by the sink audit above and pinned by cached-vs-direct equality asserts
in the tests. Cost of computing it is one O(blocks) scan per call,
against an existing O(source + document) fingerprint hash per call.

## Measurements (before / after, same harness)

Temporary integration-test harness (run, recorded, then deleted — the
committed regression evidence is the counter tests below): 2,000-block
document (120,890 bytes), warmed cache, 200 cursor moves per scenario,
`--release --locked`, Linux x86_64, shared machine (wall times below are
single-run and noisy; counters are exact).

| Scenario | Before | After |
|---|---|---|
| A: Normal mode, cursor moves across doc | 63.2 s, 200 misses / 1 hit | 5.33 s, 1 miss / 200 hits |
| B: reveal on, moves within block 0 | 65.5 s, 200 misses / 1 hit | 4.88 s, 1 miss / 200 hits |
| C: reveal on, moves across blocks (true miss by design) | 29.0 s, 200 misses | 75.8 s, 200 misses (counters unchanged; wall time varied 29–76 s across runs under load — no semantic change) |

A hit still costs ~25 ms on this document: `layout_cached` re-hashes the
full source (`SourceFingerprint`, SipHash) and every block text
(`document_fingerprint`), then clones the whole `RenderModel`. That
pre-existing cost (documented in `cache.rs`) bounds the win and is not
addressed here (see follow-ups).

## Tests

- Updated `cache_any_key_change_misses_and_recomputes`: the cursor step
  (reveal off) is now a hit; all downstream counters adjusted.
- Added `cache_cursor_move_without_reveal_hits`: `None`/0/mid-block/
  second-block/EOF all hit one entry when reveal is off.
- Added `cache_cursor_move_within_block_with_reveal_hits`: moves
  within block 0 hit and still reveal block 0 only.
- Added `cache_cursor_move_across_blocks_with_reveal_misses`: crossing
  blocks misses and swaps the revealed block; the end-inclusive block
  end hits its block's entry; a no-block cursor keys like `None`.

All new/updated steps go through the existing `cached_model` helper,
which asserts the cached result equals direct `layout_with_syntax` for
the same inputs — a wrong hit across different inputs fails the test.

## Limitations / follow-ups (proposed, not in this slice)

1. App-level `refresh()` still clones `buffer.text()` on every cursor
   move and `parse_cached` clones the `Document` on a hit
   (`tide-app/src/view.rs`, `tide-markdown-api/src/cache.rs`). A
   revision-keyed snapshot / skipping refresh when only the cursor
   changed within a block (Normal mode) is the next slice; it needs no
   new buffer API for the layout part now that the key is stable.
2. Fingerprint cost per hit (full-source SipHash + document hash +
   model clone). A revision+length fingerprint would need an integrator
   decision: the current hash guards callers who reuse a revision for
   different text (staleness contract in `fingerprint.rs`).
3. Capacity-4 LRU still churns when alternating many blocks in reveal
   mode; revisit capacity only with measurements (guide §10.2).
4. Out of scope here, noted during the audit: the CLI redraws on every
   200 ms poll even when idle (`tide-cli/src/main.rs` loop draws
   unconditionally; `Action::Redraw | Action::None` are both ignored),
   and `tide-app` input paths still call `buffer.text()` for grapheme
   moves although `TextBuffer::grapheme_before/after` now exist
   (`CropBuffer`'s implementations still snapshot internally — windowed
   segmentation is deferred there). Separate smallest slices.

## Verification (this branch)

- `cargo fmt --all -- --check` — pass
- `cargo test --locked -p tide-layout` — pass (72 tests, incl. 3 new)
- `cargo clippy --locked -p tide-layout --all-targets -- -D warnings` — pass
- `bash scripts/check-dependency-boundaries.sh` — pass
- `cargo test --locked -p tide-app` (downstream consumer, 111 tests) — pass
- `cargo check --locked --workspace` — pass
