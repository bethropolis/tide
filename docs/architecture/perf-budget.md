# Performance budget

Targets from `docs/plans/performance.md` §2. Numbers are re-measured
with `scripts/bench/first-frame.py` / `scripts/bench/mem-cpu.py`
against a release build, **always** with an isolated
`XDG_CONFIG_HOME=$(mktemp -d)` (no-arg launches restore the last
session). Phase timings: set `TIDE_TRACE_STARTUP=1` — startup phases
(session restore, initial file read, app build/parse/layout, explorer
walk, clipboard, terminal, first draw) are logged to stderr via
`tracing` (target `tide_startup`).

| Metric | Budget | Baseline 2026-12-13 (clean HEAD `ab6e621`) | Current (fix pass + Phase 0/1-lite) |
|---|---|---|---|
| First frame, small file, any cwd (incl. `$HOME`, `/`) | ≤ 30 ms p95 | 55–65 ms in repo; **≥ 4 s in `$HOME`**; 1.2–3.3 s in `/` | repo warm 28–33 ms (first cold run 1.5 s); **`$HOME` 9–10 ms; `/` 9–10 ms** |
| First frame, 5 MB doc | ≤ 100 ms | 0.5 MB ~260 ms; 2.5 MB ~1.2 s | 0.84 MB generated doc ~412–433 ms (still synchronous full parse in `App::new`; Phase 2c territory) |
| RSS, empty buffer | ≤ 20 MiB | 11 MiB | not re-measured this pass |
| RSS, large doc | ≤ 20 MiB + 5× doc size | 0.5 MB doc → 129 MiB; 2.5 MB → 396 MiB | re-measured 2026-12-13 post 2a/2b/2e (bench-block docs, median of 4): 0.5 MiB 145 MiB after start (100–183), 314 MiB after typing; 2.5 MiB 764 MiB after start (701–850), ~663–706 MiB after navigation. Budget still unmet — see re-measurement below |
| Keystroke / cursor move, 1 MB doc | ≤ 16 ms | Down ~45 ms (0.5 MB); 12 keystrokes on 2.5 MB ~5 s backlog | criterion re-measured 2026-12-13 post 2a/2b/2e (median/min of 3 runs): insert 0.5 MB **191 ms** (189), 2.5 MB **1.04 s** (0.99 s), 10 MB **5.79 s** (5.47 s); cursor-down 0.5 MB 33 ms, 2.5 MB 248 ms (232–388 ms across runs, wide CI) |
| Idle CPU | 0 (no growth over 5 s) | 0.00 s — already good | unchanged (redraw gate retained) |

Profiling tools (dev-only, approved 2026-12-13): `dhat` heap
profiling behind the `dhat-heap` feature of `tide-cli`
(`cargo run --release -p tide-cli --features dhat-heap` writes
`dhat-heap.json`), and `criterion` benches in
`crates/application/tide-app/benches/perf_refresh.rs`
(`cargo bench -p tide-app --bench perf_refresh`, generated
0.5/2.5/10 MB documents, no fixtures). Neither ships in release
builds. macOS `sample`/`leaks` remain useful ad-hoc.

## Measurements (2026-12-13, fix pass + Phase 0/1-lite, this machine)

Release build of the working tree, isolated `XDG_CONFIG_HOME`,
`scripts/bench/first-frame.py` (3 runs each):

- cwd = repo: 1500 ms cold first run, then 33 ms / 28 ms warm.
- cwd = `$HOME`: 10 / 10 / 9 ms. cwd = `/`: 9 / 9 / 10 ms.
  (`TIDE_TRACE_STARTUP=1` in `$HOME`: root listing 2 ms, clipboard
  ~0 ms after the single-probe fix, first draw ≈10 ms after launch.)
- 0.84 MB generated `.md`: 433 / 415 / 412 ms.

Criterion (`--sample-size 10`, median): insert-char refresh —
0.5 MB 197 ms, 2.5 MB 1.18 s, 10 MB 8.7 s; cursor-down refresh —
0.5 MB 37 ms, 2.5 MB 276 ms. Phase 1-lite fixed the startup/cwd
term; the per-keystroke terms are Phase 2 (2a/2e/2b/2c).

### Re-measurement (post 2a/2b/2e) — 2026-12-13, ~02:32–03:05 EAT

Working tree (HEAD `ab6e621` + uncommitted bug-fix pass, Phase 1,
2a windowed grapheme snap + line-indexed `cursor_line_col`, 2e
byte-capped caches at 32 MiB, 2b compact grapheme sources).
Release binary built 02:47 EAT (`mise exec -- cargo build --release
-p tide-cli`, 8,341,984 bytes; blaze not used — crashes on this
machine). Criterion settings identical to the previous pass:
`mise exec -- cargo bench -p tide-app --bench perf_refresh --
--sample-size 10 --warm-up-time 1 --measurement-time 2`, run 3×;
the bench harness defines cursor-down only for 0.5/2.5 MB (no 10 MB
cursor bench). RSS/first-frame used isolated
`XDG_CONFIG_HOME=$(mktemp -d)` per run as above.

Criterion (point estimate per run; median/min across the 3 runs):

| Metric | Previous pass | Now (median of 3) | Min of 3 | Δ median |
|---|---|---|---|---|
| insert-char refresh, 0.5 MB | 197 ms | 191 ms | 189 ms | −3% |
| insert-char refresh, 2.5 MB | 1.18 s | 1.04 s | 0.99 s | −11% |
| insert-char refresh, 10 MB | 8.7 s | 5.79 s | 5.47 s | −33% |
| cursor-down refresh, 0.5 MB | 37 ms | 33 ms | 33 ms | −10% |
| cursor-down refresh, 2.5 MB | 276 ms | 248 ms | 232 ms | −10% nominal; inconclusive (runs 232–388 ms, very wide CIs, e.g. 167–611 ms in run 2) |

RSS via `scripts/bench/mem-cpu.py` (median/range of 4 runs).
Docs generated in `/tmp` by repeating the bench block
(heading/prose/list/table): `/tmp/perf-05.md` 524,400 B (0.50 MiB),
`/tmp/perf-25.md` 2,621,448 B (2.50 MiB).

| Stage (`mem-cpu.py`) | 0.5 MiB now | 0.5 MiB baseline (clean HEAD) | 2.5 MiB now | 2.5 MiB baseline (clean HEAD) |
|---|---|---|---|---|
| after start | 145 MiB (100–183) | 129 MiB | 764 MiB (701–850) | 396 MiB |
| after 60 Down | 156 MiB (153–198) | — | 706 MiB (663–911) | — |
| after 30 PgDn | 148 MiB (123–171) | — | 666 MiB (663–911) | 460 MiB after scrolling |
| after typing | 314 MiB (266–318) | 271 MiB | 663 MiB (662–853) — not post-typing, see caveats | — |

First frame, cwd = `$HOME` (2 batches × 3 runs of
`scripts/bench/first-frame.py`): 78 ms cold first run, then
12/10 ms and 9/9/10 ms warm — no regression vs the 9–10 ms above.

Methodology caveats:

- Other agents were editing/building in parallel throughout
  (9–11 sessions; load average 2.8 rising to 10.7 during criterion
  run 3, back to ~2–3.6 for RSS). Run 3 is visibly skewed high
  (e.g. insert 2.5 MB 1.29 s vs 0.99–1.04 s in runs 1–2), hence
  medians/mins over 3 runs rather than a single pass; treat the
  mins as the least-contended estimates.
- `--sample-size 10` with `--measurement-time 2` truncates the
  large benches: criterion warned it could not complete 10 samples
  in 2 s for 2.5/10 MB insert and cursor-down 2.5 MB, and extended
  the collection window accordingly. Cursor-down 2.5 MB is noisy
  in every run (multi-modal, overlapping CIs) — no conclusion
  drawn from it beyond "not obviously worse".
- `ps` RSS varies widely run-to-run under load (see ranges). The
  2.5 MiB typing-stage snapshot is not post-typing: CPU time still
  rose ~5 s during the 5 s idle window (queued Down/PgDn backlog
  still draining), so those keys had not been processed yet. The
  0.5 MiB idle delta was ~0.01–0.07 s (idle CPU still ~0).
- RSS is strongly doc-content-dependent: a single sensitivity run
  with a plain-prose 2.5 MiB doc gave 256 MiB after start / 240
  after Down / 237 after PgDn / 420 after typing, vs 764 MiB
  median for the structured bench-block doc. The baseline pass did
  not record its doc generation, so the RSS before/after delta is
  not strictly apples-to-apples.

Reading: the criterion gains concentrate at 10 MB (−33% insert)
and 2.5 MB (−11%), negligible at 0.5 MB — consistent with 2a
removing per-keystroke O(document) grapheme/line scans, while the
remaining full parse/layout still dominates (all sizes remain far
above the ≤16 ms budget). For RSS, 2b/2e show no measurable
reduction on the bench-block docs: 0.5 MiB is within variance of
baseline at start (145 vs 129 MiB) with the post-typing jump
persisting (314 vs 271 MiB), and the structured 2.5 MiB doc sits
well above the baseline claim — subject to the content caveat
above, this is no evidence of a regression either; it does show
the 32 MiB cache cap does not bound total RSS, which is dominated
by layout/document structures outside those caches. Phase 2c
(windowed layout) remains the RSS lever.

### 2d slice 0 — parse share (2026-12-13)

Shared measurement for `incremental-reparse.md` §1/§5 slice 0 and
`off-thread.md` §6 slice 0 ("run once, shared"). New legs in
`crates/application/tide-app/benches/perf_refresh.rs` decompose what
`insert_char_refresh` bundles (snapshot + edit → `parse_cached` →
layout → index build). Designs (full honesty notes in the bench
file): `parse_direct` = stateless pulldown parse, fresh revision per
iteration; `parse_cached_miss` = one long-lived `CachingParser` with
*incrementing* revision per iteration on the same source (every
iteration is a guaranteed miss, retention clone + eviction included,
mirroring the per-keystroke new revision — a fresh parser per
iteration would skip retention work and understate the miss);
`parse_cached_hit` = primed once untimed, identical
(source, revision) re-presented; `fingerprint_only` =
`SourceFingerprint::new` alone; `layout_only` = full
`layout_with_syntax` on a once-pre-parsed `Document` at `refresh`'s
insert-mode options (width 140, padding 1/1, reveal on, tab 4,
cursor 0; bypasses `LayoutCache` key hashing + retention clone, so
it slightly understates a `layout_cached` miss); and
`parse_cached_mid_edit` = `iter_batched` (setup untimed: fresh
cache primed at rev 0 + one-byte flip at 50 %; timed leg is only
`parse_cached(edited, rev 1)`, a guaranteed miss against the
pre-edit revision — the per-keystroke parse 2d would eliminate,
unchanged in cost by the flip, as expected for a whole-source
rescan). 10 MB legs omitted for the new benches (existing insert
bench covers 10 MB; legs scale ~linearly, ×5.2–5.3 from 0.5→2.5 MB).

Criterion `--sample-size 10 --warm-up-time 1 --measurement-time 2`;
medians of point estimates over 2 full-file runs (3 runs for the
slice-0 legs: run 3 was filtered to them). Machine was heavily
contended throughout (load averages 15.5 → 7.3, 9–11 users): slice-0
legs were stable to ~±10 % across runs (e.g. miss 0.5 MB
23.7–26.4 ms) but the bundled insert legs swung more (2.5 MB
223–321 ms), so treat insert medians as ±15–30 %.

| Bench (median) | 0.5 MB | 2.5 MB |
|---|---|---|
| `parse_direct` | 20.4 ms | 105.5 ms |
| `parse_cached_miss` | 24.5 ms | 130.7 ms |
| `parse_cached_hit` | 3.53 ms | 19.8 ms |
| `fingerprint_only` | 0.25 ms | 1.22 ms |
| `layout_only` (full doc) | 143.7 ms | 747.6 ms |
| `parse_cached_mid_edit` | 27.2 ms | 142.7 ms |
| `insert_char_refresh` (same session) | 45.2 ms (42.3–48.1) | 272 ms (223–321); 10 MB 1.64 s |
| `cursor_down_refresh` (same session) | 12.2 ms | 50.6 ms |

Parse-share arithmetic at 0.5 MB (explicit; legs are not strictly
additive — see caveats):

- **Against the same-session insert** (45.18 ms):
  `parse_cached_miss / insert = 24.54 / 45.18 = 54.3 %`
  (2.5 MB: `130.73 / 272.03 = 48.1 %`). `parse_direct` alone is
  `20.40 / 45.18 = 45 %`. `(miss + layout_only) / insert` =
  `168.26 / 45.18 = 373 %` — meaningless as a share: today's insert
  does **not** pay `layout_only`'s full-document layout (below).
- **Against the historic full-layout insert** (191 ms, re-measurement
  above): `miss / 191 = 12.8 %`, `layout_only / 191 = 75.2 %`,
  `(miss + layout_only) = 168.26 ms = 88.1 %` of 191 ms, leaving a
  22.7 ms residual (buffer snapshot/edit, `SourceIndex::build`,
  status, and the `layout_cached` key-hash + retention clone that
  `layout_only` excludes). This confirms the historic insert was
  layout-dominated and cross-checks the decomposition.

Decomposition details: the fingerprint is inside `parse_cached_miss`
(0.25 ms at 0.5 MB, ~1 % of the miss — not added separately in the
sums above); `miss − direct = 4.14 ms` is fingerprint + retention
clone/eviction, consistent with `hit − fingerprint ≈ 3.3 ms` of
whole-`Document` clone (`hit` 3.53 ms ≈ 0.25 + 3.27). Mid-edit parse
(27.2 ms) ≈ miss (24.5 ms) within contention noise, confirming a
one-byte edit costs a full reparse today.

**Gate verdict — PROVISIONAL PROCEED (re-run before committing).**
Per `incremental-reparse.md` §1/§6 the gate is the *post-2c* ratio:
proceed with 2d slices 2–4 if parse ≥ ~25 % of insert-refresh at
0.5 MB (park below ~15 %). Against the current insert denominator
parse is 54 % (miss) / 45 % (direct-only) — well above the proceed
line, and parse is now the largest single identified term in the
keystroke path (the non-parse remainder of today's 45 ms is
`HeightIndex::build` + window layout + snapshot/index). **However,
this measurement is formally provisional:** 2c slice 2 (App wiring)
was still in flight when run, so per instructions the gate must be
re-run once it lands before committing to 2d slices 2–4. Note the
evidence caveat: the tree at measurement time already contained a
windowed-layout activation in `view.rs::refresh` and the
same-session insert legs (45 ms at 0.5 MB vs 191 ms historic) are
consistent with that path being live for these sizes — i.e. the
denominator may already be partly post-2c. The parse legs
(24.5 ms miss / 20.4 ms direct at 0.5 MB) are denominator-independent
and will not move when 2c lands; only the ratio's denominator can.

Caveats: `--sample-size 10` truncates the slowest legs (criterion
extends collection; CIs in the raw logs); heavy parallel-agent
contention (load above) — prefer the mins/medians here over any
single run, and re-check insert legs in a quiet session. Bench App
has no image loader / find state, matching the existing insert
bench conditions; `resolve_images` therefore contributes ~nothing
here and is not in these numbers.

### Re-measurement (post-2c/2d) — 2026-12-13, ~04:12–04:15 EAT

Post-landing input for `off-thread.md` §8 Q1 (threshold) and the 2d
gate re-run requested above: since slice 0, 2c slices 2–4 (windowed
layout + plain) and 2d slices 2–4 (windowed parse +
`Document::splice_window` + App consumption in `refresh` via
`take_pending_edit`, `view.rs` windowed-attempt → whole-parse
fallback ladder) landed. Same bench file and settings as slice 0
(`--sample-size 10 --warm-up-time 1 --measurement-time 2`, plus
`--noplot`; `--quick` not used, to stay comparable with the slice-0
pass), isolated config. The insert leg drives `App::handle_event(Char)`
→ `refresh`, i.e. the live incremental path. Commands:

```bash
XDG_CONFIG_HOME=$(mktemp -d) mise exec -- cargo bench -p tide-app --bench perf_refresh -- \
  'insert_char_refresh/(0\.5MB|2\.5MB)|parse_direct/(0\.5MB|2\.5MB)|parse_cached_miss/(0\.5MB|2\.5MB)|parse_cached_hit/(0\.5MB|2\.5MB)|fingerprint_only/(0\.5MB|2\.5MB)|parse_cached_mid_edit/(0\.5MB|2\.5MB)' \
  --sample-size 10 --warm-up-time 1 --measurement-time 2 --noplot   # run twice, exit 0 both
XDG_CONFIG_HOME=$(mktemp -d) mise exec -- cargo bench -p tide-app --bench perf_refresh -- \
  'insert_char_refresh/10MB' --sample-size 10 --warm-up-time 1 --measurement-time 2 --noplot  # once, 11.7 s wall
```

Criterion point estimates, median (mean of the 2 runs' point
estimates); 10 MB is a single run. Run-to-run point estimates:
insert 0.5 MB 24.81/24.88 ms, 2.5 MB 141.00/132.36 ms.

| Bench (median of 2) | 0.5 MB | 2.5 MB |
|---|---|---|
| `insert_char_refresh` (same session) | **24.8 ms** | **137 ms**; 10 MB single run **671 ms** [662–679] |
| `parse_direct` | 20.0 ms | 108 ms |
| `parse_cached_miss` | 23.7 ms | 128 ms |
| `parse_cached_hit` | 3.29 ms | 22.0 ms (wide: runs 27.3 / 16.7) |
| `fingerprint_only` | 0.235 ms | 1.16 ms |
| `parse_cached_mid_edit` | 27.5 ms | 147 ms (wide in run 1) |

Deltas (old → new):

| Insert leg | Slice-0 same-session | Δ | Pre-2c historic (post-2a/2b/2e) | Δ |
|---|---|---|---|---|
| 0.5 MB | 45.2 ms → 24.8 ms | −45.0% | 191 ms → 24.8 ms | −87.0% |
| 2.5 MB | 272 ms → 137 ms | −49.8% | 1.04 s → 137 ms | −86.9% |
| 10 MB | 1.64 s → 671 ms | −59.1% | 5.79 s → 671 ms | −88.4% |

The standalone parse legs are unchanged within noise vs slice 0
(`parse_direct` −2.0% @0.5 MB / +2.6% @2.5 MB; `parse_cached_miss`
−3.6% / −2.4%) — a whole-document parse still costs what it cost;
the insert path mostly no longer pays it. `parse_cached_mid_edit`
is unchanged by construction (it calls `parse_cached` directly,
bypassing the App's windowed path) and must not be read as the
per-keystroke cost any more.

Parse-share estimate, now (legs are not strictly additive):

- **Counterfactual full-parse ratio** (what a fallback whole parse
  would cost against today's insert total): `miss / insert =
  23.65 / 24.84 = 95.2 %` @0.5 MB, `127.6 / 136.7 = 93.4 %` @2.5 MB
  (`direct / insert` = 80.5 % / 79.2 %). This is *not* the parse
  share of today's insert — it bounds the fallback/open cost.
- **Actual (windowed) parse inside insert**, by the remainder
  method: slice-0 non-parse remainder = `45.18 − 24.54 = 20.64 ms`
  @0.5 MB (`272.03 − 130.73 = 141.30 ms` @2.5 MB). Today's insert
  minus that remainder = **+4.2 ms @0.5 MB (≈17 % of 24.8 ms)** and
  **−4.6 ms @2.5 MB (≈0 %)** — i.e. windowed parse + splice ≈
  0–4 ms, and the remaining insert cost is the non-parse remainder
  (whole-document `HeightIndex` rebuild after every edit, snapshot
  copy/index, window layout). Cross-check: had the bench fallen
  back to whole parses, insert would still be ≈45/272 ms; observed
  24.8/137 ms ≈ the slice-0 remainder alone, consistent with the
  windowed path being taken routinely. The 2.5 MB remainder is
  itself uncertain (slice-0 insert range 223–321 ms under heavy
  contention), so read @2.5 MB as "≈0, bounded by noise", not a
  precise zero.

Q1 input (`off-thread.md` §6 slice-0 rule: smallest size with
median sync edit-refresh ≥20 ms): **0.5 MB (24.8 ms) is the
smallest measured size at/above 20 ms**; 0.1/1/5 MB were not
measured in this pass, so the threshold cannot be pinned below
0.5 MB from these legs. Linear interpolation between the legs
(~56 ms/MB slope) estimates ~53 ms @1 MB and ~276 ms @5 MB —
estimates only, recorded for the enable decision, which is not
made here.

Caveats: a concurrent workspace-verification worker shared this
machine and the cargo target dir during the runs (load averages
2.3–3.5, 5 users; no lock timeouts observed, bench binary was
already built). Absolute values may be inflated vs a quiet machine,
but the parse legs landing within ~3 % of slice 0 (itself measured
under heavier contention, load 15.5 → 7.3) argues cross-pass deltas
are not an artefact of contention alone, and insert moved −45 to
−59 % vs slice 0. `cursor_down_refresh` and `layout_only` legs not
run in this pass (full-document layout is no longer in the insert
path post-2c). No bench breakage: every requested leg ran, exit 0.

Verdict: insert is materially improved — roughly halved vs the
slice-0 same-session insert and ~7–9× below the pre-2c historic
numbers — but still above the ≤16 ms keystroke budget at every
size (24.8 ms @0.5 MB), now dominated by the non-parse remainder
rather than parse.

## CI bench (non-gating)

`.github/workflows/bench.yml` runs the harness on shared
`ubuntu-latest` runners: `workflow_dispatch`, push to `dev`, and
weekly (Mon 06:23 UTC; scheduled runs only fire once the file is on
the default branch). It deliberately does not run on every PR like
`ci.yml`: a release build plus pty timings are slow and noisy, and
the signal is non-gating anyway. The job builds release `tide-cli`,
generates a 1 MiB `.md` (no fixture), and runs `first-frame.py` with
cwd = repo, cwd = `$HOME`, and the 1 MiB doc, plus `mem-cpu.py`
against the doc — always with a fresh `XDG_CONFIG_HOME` under
`runner.temp` and `TERM=xterm-256color`. Bench steps carry
`continue-on-error: true`; the verdict step prints `PASS`/`WARN`
lines (and a step summary) and always exits 0, so the job conclusion
stays green unless the release build itself fails. Raw logs upload
as a 14-day artifact.

Thresholds are medians of the harness's 3 runs, set far above the
measurements above — regression tripwires, not the budget:

| Check | WARN above | Measured 2026-12-13 |
|---|---|---|
| First frame, repo cwd | 2000 ms | 28–33 ms warm (1500 ms cold first run) |
| First frame, `$HOME` cwd | 500 ms | 9–10 ms (pre-fix regression ≥ 4 s) |
| First frame, 1 MiB doc | 5000 ms | 412–433 ms (0.84 MB doc) |
| RSS after open, 1 MiB doc | 512 MiB | ~200 MiB inferred (0.5 MB → 129 MiB baseline); budget is 25 MiB, still unmet |

The 500 ms `$HOME` line keeps ~50× headroom over current timings
(tolerating runner variance) while sitting 8× below the original
regression. Caveats: runner `$HOME` is sparse (and the workspace
inside it is `target/`-ignored), so the `$HOME` run is a weaker
signal than a bloated real home directory; a `0 ms` harness line
means no output was seen and is reported as WARN, never PASS.
Promote the job to gating only once runner baselines are stable:
drop `continue-on-error` and exit 1 on WARN.

### Lazy-explorer S5 gate measurement — 2026-12-13

Gate criteria (quoted from `docs/architecture/lazy-explorer.md`; the doc
sets **no numeric ms/MiB threshold** for S5 — the gate is qualitative):

- §5/S5: "Gate: only if S6 benchmarks (or user report) show
  palette-results-arrive-too-late on large trees; the S4 chunked index
  already meets the plan's functional requirements."
- §3.2: "only worth doing if S4's first-batch latency shows up in
  benchmarks (decision gate in §5/S5)" and "First batch arrives no
  earlier than today's single application" (S4 one-shot + chunk).
- §6 variant C: "Marginal gain over B (first-batch latency, worker
  transient memory). Worthwhile only if benchmarks show the wait
  matters."

Method: S4's `tide_bootstrap::for_each_file_batch(root, cancel, 1024,
on_batch)` (one capped walk of ≤50,000 entries + cap+1 probe completes
before the first batch; `tide-cli` uses batch size 1024,
`INDEX_BATCH_SIZE`) was driven by a **temporary** probe example
(deleted after measurement; `git status --porcelain --
crates/application/tide-bootstrap/examples/s5_probe.rs` empty). The
probe timestamps crawl start → first `on_batch` invocation and →
return, counts batches/emitted, and prints `FileBatchStats`. No
permanent source was changed. Release build; `scripts/bench/` has no
harness for this (only first-frame/mem-cpu), and the bootstrap unit
tests for `for_each_file_batch` assert correctness, not timing.

```bash
XDG_CONFIG_HOME=$(mktemp -d) mise exec -- cargo build --release -p tide-bootstrap --example s5_probe
XDG_CONFIG_HOME=$(mktemp -d) ./target/release/examples/s5_probe "$HOME" 3   # ×2 sessions
XDG_CONFIG_HOME=$(mktemp -d) ./target/release/examples/s5_probe "$PWD" 3    # repo tree
/usr/bin/time -l ./target/release/examples/s5_probe "$HOME" 1               # ×2, plus empty-dir and repo baselines
```

Numbers (first-batch ms / total ms; total − first-batch is 1–2 ms on
`$HOME` — all latency is the pre-first-batch walk+sort, by
construction of the one-shot implementation):

| Tree | First-batch / total (ms) | Batches | Emitted | Truncated |
|---|---|---|---|---|
| `$HOME` (`/Users/faw7an`), cold first crawl | 1105.0 / 1107.2 | 41 | 41,533 | true (50k cap hit) |
| `$HOME`, warm (7 repeats across 2 sessions) | 268.8–324.8, median **~275** / +1–2 ms | 41 | 41,533 | true |
| Repo (`$PWD`), 3 repeats | 4.0, 3.2, 3.1 / same | 1 | 267 | false |

Peak RSS (`/usr/bin/time -l`, probe process, max RSS / peak memory
footprint): empty tree 7,356,416 B (7.02 MiB) / 2,048,504 B
(1.95 MiB); `$HOME` 34,045,952 B (32.47 MiB) / 28,131,856 B
(26.83 MiB), repeat 33,964,032 / 28,049,936 B; repo 7,897,088 B
(7.53 MiB) / 2,507,256 B (2.39 MiB). Crawl-attributable delta vs the
empty-tree probe ≈ **25.4 MiB RSS / 24.9 MiB footprint** — an upper
bound (includes first-touch code pages for the walker path; the probe
binary's baseline is not the editor's).

**Verdict: NO-GO (one-shot walk acceptable; do not build S5).**
Decisive numbers: warm first-batch latency on the canonical worst
case (`$HOME`, cap-truncated) is ~275 ms with the UI never blocked
(worker thread after first frame; root-file seed + "indexing…"
indicator cover the window by design, §3.4), and ~3 ms on a normal
project tree. Streaming could save at most that ~275 ms warm (total
crawl time is unchanged) and ~0 ms on normal trees. No doc threshold
is breached: the ≤30 ms first-frame and ≤16 ms keystroke budgets are
UI-thread budgets the worker cannot affect. The strongest pro-S5
evidence is the cold-cache first crawl (1.1 s) and the ~25 MiB probe
transient — but the transient is freed after the crawl, streaming
removes only the entries-vector half of the peak duplication
(`App.files` steady state is unchanged either way), and even
cold-cache the wait is background with an immediately searchable
seed. Revisit only on a user report of palette-too-late or if a
future numeric threshold is set. Caveat on top of the probe time:
real palette application adds the CLI pump/channel hop (results are
applied at loop pumps, ≤200 ms poll cadence while idle), so
user-visible first-batch apply is warm ~275 ms + up to ~200 ms.

Caveats: measured 2026-12-13 ~14:43 EAT under contention — load
averages 1.78→3.06 (1-min), 6 users, and a concurrent worker was
editing/building in the shared target dir during the probe build
(compiler reported `app.rs` modified during compilation; no lock
timeouts, build finished in 9.22 s). Treat warm timings as
±~20 %; the cold 1.1 s figure is the first-ever crawl in the probe
process (cold page cache + first-touch walker code), i.e. a
post-reboot upper bound, not the typical per-launch figure.
`$HOME` contents changed during the day, so emitted counts are a
snapshot, not a constant.

### 2f slice-2/3 bench + pty re-run — 2026-12-13

Deferred item from `off-thread.md` §6 slice 2 ("bench/pty re-run per
off-thread.md §6 slice 2"), run after slices 2+3 landed (threshold
512 KiB live at `view.rs` `OFF_THREAD_MIN_SOURCE_BYTES`, image gate
removed in slice 3, production opt-in in `tide-bootstrap` at
`lib.rs:276`; the `tide-app` capability default remains off). Two
things: (a) re-run the existing sync `insert_char_refresh` legs to
compare against the post-2c/2d recording above (24.8 ms @0.5 MB /
137 ms @2.5 MB / 671 ms @10 MB — those bench Apps are built without
offload, so they measure the sync path); (b) a new offloaded UI leg.

Commands (isolated config throughout; `mise exec -- cargo …`, blaze
not used):

```bash
XDG_CONFIG_HOME=$(mktemp -d) mise exec -- cargo bench -p tide-app --bench perf_refresh -- \
  'insert_char_refresh/(0\.5MB|2\.5MB|10MB)' \
  --sample-size 10 --warm-up-time 1 --measurement-time 2 --noplot   # ×3 runs, exit 0 each
XDG_CONFIG_HOME=$(mktemp -d) mise exec -- cargo bench -p tide-app --bench perf_refresh -- \
  'insert_char_refresh_offloaded_ui/(0\.5MB|2\.5MB|10MB)' \
  --sample-size 10 --warm-up-time 1 --measurement-time 2 --noplot   # ×2 runs, exit 0 each
mise exec -- cargo build --release -p tide-cli                     # 8,895,072 B, exit 0
XDG_CONFIG_HOME=$(mktemp -d) python3 scripts/bench/first-frame.py \
  "$PWD/target/release/tide" "$HOME"                               # ×2 invocations, see caveat 5
```

New bench leg `insert_char_refresh_offloaded_ui`
(`crates/application/tide-app/benches/perf_refresh.rs`,
`bench_insert_offloaded`): identical generated docs/setup/sizes to
`insert_char_refresh`, but the App is built with
`.with_render_offload(true)` (`pub` in `tide-app`, `app.rs:747` — the
same builder the production composition root uses) and each
iteration is `handle_event(Char)` only: the submit path returns
early, the depth-1 outbox supersedes, and nothing is drained/applied
in the loop (the `black_box` reads `cursor_byte()`, not
`buffer_text().len()`, so no second whole-document clone is timed).
This measures UI-thread keystroke cost; the adoption cost equals the
sync leg's render cost paid on the worker thread, and end-to-end
thread application is covered by the CLI pump integration test
(`tests_render_offload`/pump test), not this leg.

Sync legs, criterion point estimates per run (median/min of 3 vs the
post-2c/2d recording):

| Leg | Recorded (post-2c/2d) | Runs 1/2/3 | Median of 3 | Δ median | Min of 3 (Δ) |
|---|---|---|---|---|---|
| insert 0.5 MB | 24.8 ms | 34.7 / 29.47 / 29.44 ms | **29.5 ms** | +18.8 % | 29.44 ms (+18.7 %) |
| insert 2.5 MB | 137 ms | 292.8 / 157.3 / 157.0 ms | **157 ms** | +14.8 % | 157.0 ms (+14.6 %) |
| insert 10 MB | 671 ms | 746.3 / 700.7 / 736.7 ms | **737 ms** | +9.8 % | 700.7 ms (+4.4 %) |

Runs 2–3 agree to ~0.1 % (0.5/2.5 MB) and ~5 % (10 MB); run 1 is
skewed high across the board — worst at 2.5 MB (292.8 ms, ~1.9×
runs 2–3) — coinciding with a load spike (below). Even the min of 3
sits +4–19 % above the recorded values, so this contended pass
neither confirms "no regression since the Task 5/6 edits" nor
attributes a regression to them: there is no order-of-magnitude
change, and resolving the residual +10–19 % needs a quiet-machine
re-run. Criterion also warned it could not complete 10 samples in
2 s for the 10 MB leg (and 2.5 MB in run 1) and extended collection,
as in prior passes.

Offloaded UI leg (`insert_char_refresh_offloaded_ui`), criterion
point estimates (mean of 2 runs; CIs ≤ ~±3 %):

| Leg | Run 1 | Run 2 | Mean | vs sync (this session, median) | vs recorded sync |
|---|---|---|---|---|---|
| 0.5 MB | 187.9 µs | 177.7 µs | **0.183 ms** | 161× faster | 136× |
| 2.5 MB | 1.395 ms | 1.388 ms | **1.392 ms** | 113× faster | 98× |
| 10 MB | 7.250 ms | 7.689 ms | **7.470 ms** | 99× faster | 90× |

Sanity: decisively ≪ the sync leg at every size, so the leg is
really submitting, not synchronously rendering (no lag-budget
forces: `submit_render` refreshes `submitted_at` every iteration,
iterations are µs–ms ≪ the 150 ms budget, and CIs stayed tight). The
residual UI cost scales ~linearly (~0.75 ms/MB) — consistent with
the synchronous prologue in `refresh` that still runs before submit
(buffer snapshot into `Arc<str>`, cursor/anchor snap, status). All
three sizes are under the ≤16 ms keystroke budget on the UI thread.

First frame, cwd = `$HOME`, release binary, isolated
`XDG_CONFIG_HOME` per invocation (script runs 3 launches each):
invocation 1: 767 / 9 / 26 ms (median 26 ms); invocation 2:
13 / 29 / 31 ms (median 29 ms). All-6 median 27.5 ms; warm
(excluding invocation 1's first-launch 767 ms cold outlier) median
26 ms, range 9–31 ms. Prior warm `$HOME` recording was 9–10 ms;
this pass ran under load (below), so read the warm range as
load-inflated, not a clean regression signal. Either way it is far
below the 500 ms CI WARN line and the ≥4 s pre-fix regression.

Caveats:

1. **In-process bench ≠ thread hop.** The offloaded leg runs the
   submit path in-process with no worker thread, channel, or pump:
   it prices only the UI-thread keystroke (edit + snapshot + snap +
   submit superseding). End-to-end latency to the adopted frame
   adds the worker's render (≈ the sync leg's render cost) plus the
   pump/channel hop, and is covered by the CLI pump integration
   test (`tests_render_offload`/pump test), not by this leg.
2. **Concurrent verification worker.** Another worker ran the full
   verification gate in the shared cargo target dir throughout
   (7 users; 1-min load 2.80 at start, spiking to 7.54 during sync
   run 1 — a `tide-cli` test binary was observed at 99 % CPU — and
   4.2–5.8 during runs 2–3/offloaded/first-frame, vs 2.3–3.5 for the
   post-2c/2d recording). Absolute values may be inflated vs a
   quiet machine; cross-pass deltas above carry that uncertainty.
   No command failed on a lock timeout (the
   `cargo test -p tide-app --benches` verification waited ~1 min on
   target contention, then passed, exit 0).
3. **Bench opt-in vs production path.** The bench enables offload by
   calling `.with_render_offload(true)` directly on the bench App;
   production Apps get it from `tide-bootstrap` (`lib.rs:276`) and
   go through the real worker/pump. The `tide-app` default remains
   off, which is what the sync legs measure.
4. **Text-only docs.** The bench documents are generated text (no
   images, no image loader wired). Since slice 3 removed the image
   gate, image-bearing docs in Auto (and HalfBlock/Card) mode now
   offload too (slice-3 tests in `tests_render_offload.rs`); the
   worker-side image resolution cost is not in these numbers.
5. **First-frame relative-path pitfall (found, not fixed — script
   unchanged).** The literal command
   `python3 scripts/bench/first-frame.py target/release/tide "$HOME"`
   prints plausible-looking `first-output 1–10 ms, bytes 355–442,
   total 0.00s` lines (×2 invocations run: 10/2/1 ms and 3/2/2 ms)
   but those numbers are bogus: the script's child `chdir`s to
   `$HOME` before `execv("target/release/tide", …)`, so exec fails
   with `FileNotFoundError: [Errno 2] No such file or directory`
   (verified with a throwaway pty probe; the traceback itself is
   the >200 bytes that trips "first output"). Those runs were
   discarded; the numbers above use the absolute binary path
   (`~3.3 KB` frames, ~1.05 s totals as the script intends).

### Perf-audit suspects + first-frame script fix — 2026-12-13

Audit of the three sync-insert suspects added since the
post-2c/2d recording (24.8 / 137 / 671 ms), with a throwaway
probe (deleted after use; `git status` clean for it) pricing
one `sanitized_document` scan, the badge queue scan, and
`layout_window` on the bench docs (release, this machine,
load ~6):

| Probe (per call) | 0.5 MB | 2.5 MB | 10 MB |
|---|---|---|---|
| one sanitize scan (blocks × grapheme_sources/inlines) | 0.94 ms | 3.6 ms | 15.8 ms |
| badge queue scan (all blocks/inlines, kind check) | 0.06 ms | 0.96 ms | 4.3 ms |
| `layout_window`, 1 unit, before | 3.14 ms | 19.5 ms | 122 ms |
| `layout_window`, 1 unit, after | 2.42 ms | 15.7 ms | 74 ms |

Findings, per suspect:

- **`sanitized_document` — implicated, main term.** On the
  windowed sync path a keystroke paid the scan in
  `HeightIndex::build`, again in the hull `layout_window`,
  and again in *each* per-unit refine `layout_window`
  (cursor unit, usually also the previous cursor unit):
  ~3–4 whole-document scans per keystroke, i.e. ~2.8–3.8 ms
  @0.5 MB / ~11–15 ms @2.5 MB / ~47–63 ms @10 MB — most of
  the +19 %/+15 %/+10 % delta vs post-2c/2d. (Cache hits in
  `LayoutCache` already skip it: the key check precedes
  `layout_with_syntax`.)
- **Badge queue scan — implicated, smaller.** `queue_visible_badges`
  visited every block/inline (and URL-parsed every badge)
  each refresh, though only `[visible ± 2 screens]` badges
  can enqueue: 0.06 / 0.96 / 4.3 ms per keystroke on the
  (badgeless) bench docs.
- **A2 align padding / `<picture>` resolution — not
  implicated on these docs.** Align padding is per emitted
  line in rendered (windowed) blocks only;
  `resolve_pictures` early-returns a borrowed block when no
  `Picture` inline is present (bench docs: none) and runs
  per inlined block otherwise. No change.

Fixes:

- `HeightIndex` memoizes the build-time alignment verdict
  (aligned, or the snapped clone) keyed on revision + source
  length + block count + the exact block allocation scanned;
  `layout_window` reuses it for that allocation and falls
  back to the scan for anything else (hand-built, cloned,
  spliced, alien documents). The guard is never skipped on
  trust in parser/splice origins — it is reused only for the
  allocation already scanned. Windowed keystrokes now pay
  one scan (in `build`); probe above shows the per-window
  saving. New tests pin both directions (misaligned doc
  snaps through the memoized window and matches full layout;
  an alien clone with misaligned ranges falls back and still
  snaps; the existing bug-2 regression is unchanged). The
  memo fields are excluded from `HeightIndex` equality.
- `queue_visible_badges` now binary-searches the
  document-ordered block ranges and visits only blocks that
  can intersect the visible±2 range on non-first scans (the
  first scan after an open still walks the whole document —
  once per open — to set the hint flag, and its `doc_has_dynamic`
  there is unchanged; later scans' value of that flag is
  unobservable because the hint is already cleared). Enqueue
  set is unchanged (out-of-range inlines were already skipped).
- Residual, pre-existing and *not* the regression:
  `layout_window` still computes whole-document table column
  widths per call (the post-fix 1-unit numbers above are
  mostly that, plus `effective_units`), and the
  sub-threshold path still builds+discards a `HeightIndex`.
  Both predate the suspect window; left for a separate pass.

Bench re-run after the fixes (×2, same command/settings as
the 2f pass; load 11.3 then 7.7 1-min — vs 4.2–7.5 during the
2f recording and 2.3–3.5 for post-2c/2d, so contention is
roughly double the earlier recording):

| Leg | Post-2c/2d | 2f recording | This pass run 1 | Run 2 | Median of 2 |
|---|---|---|---|---|---|
| insert 0.5 MB | 24.8 ms | 29.5 ms | 32.0 ms | 28.4 ms | 30.2 ms |
| insert 2.5 MB | 137 ms | 157 ms | 167.7 ms | 163.0 ms | 165 ms |
| insert 10 MB | 671 ms | 737 ms | 954.6 ms | 821.5 ms | 888 ms |

Read: **inconclusive at bench level** — run-to-run spread
tracks the load spike, and the pass neither confirms a
recovery to 24.8/137/671 nor a further regression. The
same-process probe (identical binary/load before vs after,
above) is the controlled evidence that the implicated
scans are gone from the window path: ~1 scan saved per
`layout_window` call (× hull + refine windows) plus the
bounded badge scan. A quiet-machine re-run is still needed
to close the original +10–19 % question numerically.

First-frame script: `scripts/bench/first-frame.py` now
`abspath`s the binary argument before the child `chdir`s.
Verified from the repo root with the release binary (not
rebuilt — unchanged by this pass): relative path
`target/release/tide` → 90/11/33 ms, **3264 B** frames,
~1.05 s totals (was bogus 355 B / 0.00 s from the failed
exec traceback); absolute path → 10/19/27 ms, 3264 B,
~1.05 s. Interface and output format unchanged.
