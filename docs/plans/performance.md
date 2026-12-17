# Plan: instant start, low memory, low CPU

Status: PLAN ONLY (no source changed). Baseline measured 2026-12-13, release build
(`cargo build --release -p tide-cli`, 5.2 MiB binary), Apple Silicon, 140x40 pty.
Harness: `scripts/bench/first-frame.py`, `scripts/bench/mem-cpu.py` (python3, pty; no new deps).
Run: `python3 scripts/bench/first-frame.py $PWD/target/release/tide <cwd> [file]`.

## 1. Baseline (measured)

Built from a clean `git archive HEAD` (commit ab6e621) in a separate dir, because the
working tree was being edited concurrently by another agent. Each run used an isolated
`XDG_CONFIG_HOME` (no-arg launches restore the last session — without isolation, a
previously opened big file inflated "empty buffer" numbers and my runs wrote
`~/.config/tide`, which I removed). **Always set `XDG_CONFIG_HOME=$(mktemp -d)` when benchmarking.**

| Scenario | Result |
|---|---|
| `tide --version` | ~0 ms, 7 MiB RSS |
| Start, small .md, cwd = repo | 55-65 ms to first frame |
| Start, no args (empty buffer), cwd = repo | 15-43 ms |
| Start, no args, **cwd = $HOME** | **blank alt-screen for >= 4 s, no first frame** (earlier warm runs: 1.4-2.3 s) |
| Start, no args, **cwd = /** | **1.2-3.3 s** |
| Start, 0.5 MB .md | ~260 ms |
| Start, 2.5 MB .md | ~1.2-1.3 s |
| RSS, empty buffer | 11 MiB |
| RSS, 0.5 MB doc | **129 MiB** (~250x doc size); 271 MiB after typing 11 chars |
| RSS, 2.5 MB doc | **396 MiB** at start, 460 MiB after scrolling (~155-180x) |
| Down-key latency, 0.5 MB doc | ~45 ms (budget for "instant": < 16 ms) |
| Idle CPU (no input) | 0.00 s over 5 s — **already good** (200 ms poll + redraw gate) |
| 2.5 MB doc, 12 keystrokes | ~5 s CPU backlog -> UI stalls; each edit is O(document) |

Root cause of the worst startup case: the explorer/palette tree is built **synchronously
before the first frame** with an unbounded walk (`build_app_with_config` ->
`rebuild_explorer_and_files`). Everything in a small project is fast; launching from a big cwd blocks.
Caveats: single machine, `ps` RSS sampling, "first frame" = first >200 bytes of pty output.

## 2. Targets

- First frame <= 30 ms p95 for any small file, **in any cwd** (incl. `$HOME`, `/`).
- First frame <= 100 ms for a 5 MB doc (visible region first).
- RSS: <= 20 MiB empty; <= 20 MiB + 5x document size for large docs.
- Keystroke / cursor move <= 16 ms on a 1 MB doc.
- Idle CPU stays 0; paste/typing bursts are coalesced into one frame.

## 3. Phases (ordered by payoff / risk)

### Phase 0 — measure, keep numbers honest
- [x] `scripts/bench/*` (drafted by Claude; committed pending the fix-pass commit) + `docs/architecture/perf-budget.md` with targets and measured numbers.
- [x] `dhat` (feature `dhat-heap` on `tide-cli`, off by default) and `criterion` (`tide-app/benches/perf_refresh.rs` on generated 0.5/2.5/10 MB docs) added as dev-only deps. macOS `sample`/`leaks` not yet run.
- [x] Env `TIDE_TRACE_STARTUP=1` prints phase timings (session restore, file read, app build/parse/layout, explorer listing, clipboard, terminal, first draw) to stderr via `tracing` target `tide_startup`.

### Phase 1 — startup: first frame immediately, lazy explorer, background file index
Biggest win: $HOME >= 4 s / `/` 1.2-3.3 s -> <30 ms.
- [x] **Lazy explorer tree** (done S1–S3, design in `docs/architecture/lazy-explorer.md`): per-directory `Unloaded | Loading | Loaded | Error` nodes in `tide-explorer`, root-anchored single-level listings (root `.gitignore` rules apply at every depth), synthetic `…`/Error/`… N more` rows, resumable `open_file` reveal through unloaded ancestors. (Walker clause note: a literal subdir walk would leak parent-ignore rules, hence root-anchored filtering.)
- [x] Listing on a worker thread (done S3): bootstrap `dir_lister(root)` + `dir_listing_worker_loop` (catch_unwind per request), CLI pump drains `App` outbox and applies id-checked results (`apply_dir_listing`, stale dropped); sidebar shows `…` under loading dirs; per-dir cap 5,000 with exact truncation counts.
- [x] **Palette file index decoupled from the tree** (done S4; S5 streaming walker still measurement-gated): the background full walk now applies files-only (`App::set_files_index_complete`) plus watcher create/remove patches; palette never regresses to root-only. Streaming generation-tagged batches + "indexing… N files" UI landed in S4 (see lazy-explorer doc §5); the S5 streaming walker remains open/gated on measurement.
- [x] **Watcher** (done S3): pure `watcher_actions` mapping invalidates only loaded parent dirs (rescan invalidates loaded dirs), palette create/remove patches, own-save echo untouched; whole-tree watcher rebuild path deleted (finishes B10 properly).
- [x] **Phase 1-lite (done 2026-12-13, superseded by true lazy explorer S1–S4+S6):** `build_app_with_config` lists only the root level synchronously (`rebuild_explorer_root_only`, depth 1, cap 5,000); the CLI spawns the capped full walk on a background thread after the first frame and applies it once via `refresh_explorer_and_files` (watcher rebuilds skipped while in flight). First frame in `$HOME`/`/` is now ~10 ms. True lazy per-directory nodes, the S4 palette index and per-dir watcher invalidation have since landed (items above); S5 streaming walker remains measurement-gated.
- [x] Clipboard: probed/constructed once at startup (`tide-bootstrap`), no longer twice. (Lazy-on-first-copy still open.)
- [x] Syntect: measured via `TIDE_TRACE_STARTUP` (inside `app_build_parse_layout`, ~1 ms at small docs) — stays lazy, no warm thread needed.
- [x] Tests: lazy node-state/stale-drop unit tests (S1/S2), barrier-lister integration test (`…` row while gated, children after release — tide-cli tests), bootstrap `dir_lister` tests. README explorer/palette/limitations update still pending (docs follow-up).
- [x] Re-ran `scripts/bench/first-frame.py` in `$HOME` and `/` (~9–10 ms after 1-lite; S3 keeps the same startup shape); numbers recorded in `docs/architecture/perf-budget.md`.

### Phase 2 — memory and per-key CPU on big documents
Root cause hypothesis (verify in Phase 0): whole-document everything on every edit/cursor move —
`buffer.text()` full String clone, full Markdown reparse (`CachingParser` keyed by revision),
full layout of every block, per-**grapheme** `SourceRange` (16 B) stored in every `Span`
(`tide-render-model`), plus duplicate copies: `App.cached_source`, `Document` block texts,
`RenderModel` span texts, parse cache (cap 2 docs), layout cache entries. `snap_to_grapheme_boundary`,
`cursor_line_col`, find recompute are O(n) per refresh.
**Decided order: 2a -> 2e -> 2b -> design spike -> 2c -> 2d/2f as needed -> 2g.** Each step must keep the fuzz probes (`docs/plans/bughunt-probes.rs.txt`, port them first) and all tests green. Options:
- [x] **2a. Kill O(n) per-key helpers** (done): windowed `GraphemeCursor` snap in `tide-text` (from-start fallback only for >1024-byte clusters), `cursor_line_col` via the rope line index (no `buffer.text()`), no-clone-on-cursor-move regression test. Note: cursor-down 0.5 MB barely moved (~36 ms) — remaining cost is full parse/layout (2c).
- [x] **2b. Compact grapheme sources** (done): `GraphemeSources` compact representation in `tide-render-model`, charged by `heap_bytes()` in the layout estimator (see `docs/architecture/off-thread.md` fact 3). Original plan: replace `Vec<SourceRange>` per span with a base offset + run
  encoding when the span maps contiguously to source (the common case); fall back to the vector only
  for synthetic graphemes (quote bars, table padding). Expected memory /5-10x. Touches
  `tide-render-model::Span`, `tide-layout`, `tide-hit-test`, `tide-render-ratatui` — large blast radius; do after 2a with the fuzz probes (`docs/plans/bughunt-probes.rs.txt`) as a safety net.
- [x] **Design spike before 2c** (done): `docs/architecture/windowed-layout.md` written (prefix-height index, estimate-then-refine heights, how `line_count`, scroll clamp, hit-test, find, outline, selection, details folding and image slots behave for unmaterialized blocks).
- [x] **2c. Viewport-windowed layout** (done, slices 0–4; slice 4 = plain/code windowing, exact estimator oracle): lay out only blocks within [scroll - margin, scroll + rows + margin];
  estimate heights for the rest (prefix-height index) and refine as blocks materialize. Needed for the
  "5 MB in 100 ms" target; most invasive (scroll bar/line_count, hit-test, find, outline all assume a full model).
- [x] **2d. Incremental reparse** (done, slices 0–4; slice 5 deferred — remaining splice-in-App work, trigger relaxations, fuller fuzz): reparse only the dirty block range (`tide-document/src/dirty.rs` exists) and splice.
- [x] **2e. Cap caches by bytes** (done): 32 MiB byte budget on both parse and layout caches (insert-time size estimators, LRU/FIFO eviction preserved per cache), parse entries ≥1 MiB retained alone; single oversized entry still cached alone.
- [x] **2f. Off-thread parse/layout** for docs above a threshold, revision-tagged, showing the stale frame meanwhile (matches event-model.md). Slices 1–2 done (2026-12-13): threshold live at 512 KiB (`512 * 1024`, `OFF_THREAD_MIN_SOURCE_BYTES` in `tide-app/src/view.rs`, user Q1 ruling 2026-12-13), production opt-in in bootstrap, force-sync sites + 150 ms lag budget wired. Caveat: the §3.5 image gate makes production enablement inert for Auto/HalfBlock documents (bootstrap always wires an image loader; default `image_mode=auto`) — only Card-mode configs offload until slice 3. Slice 3 (image offload / gate removal) still open/gated; bench/pty re-run per `off-thread.md` §6 slice 2 pending (final-verification pass owns it — no numbers recorded yet).
- [x] **2g. Large-file guard** (done): `editor.max_markdown_bytes` (default 16 MiB, `0` rejected in validation) in config-model/-toml; over-limit Markdown downgrades to read-only plain (Code) with a persistent status hint, re-derived on open/reload/`with_config`.

### Phase 3 — watcher / event loop CPU
- [x] Drain pending terminal events before drawing (zero-timeout drain after the first poll, capped at 128/frame; typed/paste bursts -> one frame).
- [x] Debounce watcher bursts (~150 ms quiet period, `watcher_batch_due`); Tide's own save event ignored via the B19 fingerprint (fix pass); full tree rebuild skipped when events are only content-modifies of the bound file (B10, fix pass).
- [x] Filter nested `node_modules`/`target` at any depth (B20, fix pass; root `.git` prefix retained).
- [x] Kept the 200 ms idle poll (idle CPU already 0; blocking wakeup deferred).

### Phase 4 — guardrails
- [x] CI job (non-gating): `.github/workflows/bench.yml` (manual + push-to-dev + weekly; release build, first-frame in repo/`$HOME`/1 MiB doc, RSS on 1 MiB; WARN-only verdicts with generous thresholds vs measured values; logs uploaded as artifacts). First real runner run still pending a push.
- [~] Regression tests: `no full-buffer clone on cursor move` (assert `source_cache_stats`) done under 2a; a size-scaled test asserting RSS/alloc growth is linear with a small constant still open.

## 4. Decisions (answered by user 2026-12-13)
1. **Profiling deps: YES.** Dev-only: `dhat` (heap profiling, behind a `dhat-heap` cargo feature on `tide-cli`, off by default, never in release) and `criterion` (`[dev-dependencies]` of the crates that get benches). Versions go in root `[workspace.dependencies]`; document the reason in `docs/architecture/dependency-rules.md`. Still run the boundary script.
2. **Large docs: do the cheap fixes AND windowed layout (2c).** (User answered "yes" to "stop after cheap fixes, or also 2c?" — read as: do both. Confirm if that was meant as "stop at cheap fixes".) Order: 2a -> 2e -> 2b -> design spike -> 2c.
3. **File-size cutoff (2g): YES**, as a safety net. Proposal: config key `editor.max_markdown_bytes`, default 16 MiB; above it the file opens as plain source (no Markdown semantics) with a status hint. Tune the default after 2c lands.
4. **Explorer: LAZY per directory.** Consequences, designed in Phase 1 below.

## 5. Interactions with the bug log
- B10/B11/B20 are Phase 1/3 items — fix them as part of this plan.
- B17 (per-keystroke cost) = Phase 2a-2d.
- B05/B06 etc. are independent (see `bridge.md`).
