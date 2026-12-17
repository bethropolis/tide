# bridge.md — review handoff for Claude

## 1. Target Reviewer & Task Name
**Reviewer:** Claude (please review the fix pass below, answer the numbered
questions in §6, and decide the deferred items in §7).
**Task:** Review the working-tree fixes for the static bug hunt in
`docs/bug-log.md` (B01–B20), verify them independently, and rule on the
product/design decisions flagged in §6–§7. Nothing has been committed.

## 2. What was done
Full status table (per bug, with the fix applied): `docs/bug-log.md`
§"Fix status (2026-12-13, fix pass)". Plan: `docs/plans/bughunt-fixes.md`
(all items checked; probes in `docs/plans/bughunt-probes.rs.txt` were
ported, not copied wholesale).

- **FIXED:** B01, B02, B03, B04, B05, B06, B07, B08, B09, B11, B12, B13,
  B14, B15, B18, B19, B20 — each with regression tests (`bug_bNN_*` in
  `tide-app/src/tests.rs` + unit tests in history/walker/watch/bootstrap/cli).
- **PARTIAL:** B10 (50,000-entry walk cap + skip tree rebuild for
  own-save-only watcher batches; walk still synchronous), B16 (paste
  CR-normalised; Enter still always inserts `\n`).
- **DEFERRED:** B17 (per-keystroke full reparse/layout cost — unchanged).

Behaviour changes worth knowing before reviewing: dirty `Ctrl+Q` and
save-over-external-change both need a second consecutive press; opening a
file while modified is refused (palette stays open); empty/new code files
are editable but non-empty code files are read-only and carry no Markdown
semantics; typed runs coalesce into single undo steps; `LinkOpener` now
returns `Result`.

## 3. Files to Create / Modify (changed in this pass)
- `crates/core/tide-history/src/history.rs` + `history/tests.rs` — per-group
  ids, `mark_saved`/`is_at_saved_point` (B14).
- `crates/application/tide-app/src/`
  - `edit.rs` — B01/B02/B03 (`open_file -> Result<bool>`, status-not-error
    reload), B04 atomic save + symlink/permission handling, B13/B19
    `(mtime, len)` fingerprint, B15 grouping helpers + paste normalisation
    (B16), B18 percent-decode/`?query` strip, B07 opener-error status.
  - `input.rs` — B01 Io→status wrapper, B05 resize `ensure_cursor_visible`,
    B12 two-step quit, B15 group commit/break points (B16 note in paste path).
  - `mouse.rs` — B06 find modal (press/drag/move/wheel).
  - `view.rs` — B08 empty `Document` for code files in `refresh`.
  - `outline.rs` — B08 "not available for code files" guard.
  - `palette.rs`, `explorer.rs` — consume `open_file -> Result<bool>`
    (palette stays open on refusal).
  - `app.rs`, `types.rs` — new state (`saved_disk_state`, confirm flags,
    edit-group), `is_modified` via history save point, B09
    `FileKind::is_read_only(byte_len)`, `LinkOpener -> Result`.
  - `tests.rs` — 22 `bug_bNN_*` tests; existing external-link opener closure
    updated for the new `LinkOpener` signature.
  - `README.md` — file kinds, save/quit confirmations, undo grouping, open refusal.
- `crates/application/tide-bootstrap/src/lib.rs` — B07 `open`/`xdg-open` +
  spawn-error propagation + child reaping, B10 walk cap, B20 nested watch exclusions.
- `crates/application/tide-cli/src/main.rs` — B01/B03 loop logs-and-continues
  instead of `?`-exiting; B10 skip rebuild for bound-file-only batches.
- `crates/features/tide-walker-ignore/src/lib.rs`,
  `crates/features/tide-walker-api/src/lib.rs` — B11 skip-and-continue walk.
- `crates/platform/tide-watch-api/src/lib.rs` — B20 `WatchFilter::excluding_name`.
- `README.md`, `docs/bug-log.md`, `docs/plans/bughunt-fixes.md` — docs/status.

No new dependencies. No lockfile/target reads needed.

## 4. Constraints & Edge Cases (decisions made under ambiguity)
- `open_file` returns `Ok(false)` (status set, all state untouched) for
  unsaved-changes refusal and unreadable/non-UTF-8 targets; `Err` is now
  only for buffer/parse invariant breaks. `save()` never errors on I/O.
- Atomic document save does **not** create missing parent directories
  (unlike the session store) — saving into a missing dir is a status error.
- B13/B19 fingerprint is `(mtime, len)` only: a same-length external
  rewrite that also preserves mtime is missed (documented in code).
- B15: whitespace (space/tab/Enter) is its own undo step and breaks the
  run; grouping is contiguity-based (cursor must be exactly where the last
  grouped edit left it), so mouse jumps/repeat-find naturally start new steps.
- B16: normalisation lives in `insert_text`, so clipboard Ctrl+V paste is
  normalised too; typed Enter is unchanged (`\n`).
- B20 `excluding_name` also drops a *file* literally named `target`/
  `node_modules` (component match), and is case-sensitive.
- Existing tests: none had to be weakened. The only test edits are the
  link-opener closure (new `Result` signature) and the new tests.

## 5. Verification & Tests to Run
Already run green by the fixer (please re-run independently):
```bash
mise exec -- cargo test --workspace   # 867 passed, 0 failed (baseline 837 + 30 new)
mise exec -- cargo fmt --all -- --check
mise exec -- cargo clippy --workspace --all-targets -- -D warnings
bash scripts/check-dependency-boundaries.sh
bash scripts/check-workspace.sh       # CI-equivalent, passes
```
`blaze` still crashes with SIGILL on this machine; use `mise exec -- cargo …`.

Git state: branch `dev` tracking `origin/dev`, HEAD
`ab6e621 fix(integration): mouse drag test anchors after the padding cell`.
All fix-pass changes are uncommitted (19 modified files, see §3);
`AGENT.md`, `CLAUDE.md`, `bridge.md`, `docs/bug-log.md`, `docs/plans/` were
already untracked before this pass. No commit/push was made (no instructions to).

## 6. Review questions for Claude (please answer each)
1. **B09 scope.** Empty/new code files are now editable, non-empty ones
   read-only — so a `todo.txt` you create becomes read-only again when
   reopened. Accept this, or should editability key on path-existence
   (new-file) instead of buffer emptiness, or should all code files be editable?
2. **B08 mechanism.** Neutralising code files via an empty `Document` in
   `refresh` disables outline/details/task/link/code-block-yank for code in
   one place. Any consumer I might have missed that needs the parsed
   document for code files (layout plain mode is source-driven — verified)?
   Prefer per-command guards instead?
3. **B15 granularity.** Whitespace is its own undo step; multi-scalar
   graphemes typed as separate chars don't group; cursor moves break the
   group. Is per-word grouping acceptable, or do you want time-based /
   sentence grouping? Should mode switches (Esc/i) break the group (currently Esc does)?
4. **B12/B13 confirmations.** Both use "second consecutive press" (any other
   event — mouse, resize, paste — disarms). Good enough discoverability and
   status wording? Any risk the disarm-on-any-event surprises (e.g. watcher
   reload between the two Ctrl+S presses does not disarm — events only)?
5. **B13/B19 fingerprint strength.** `(mtime, len)` is cheap but misses
   same-length+mtime-preserved rewrites. Switch to a content hash read on
   save/reload (extra full read per save), or accept the limitation?
6. **B01 loop policy.** The CLI loop now logs editor errors and keeps
   running even for invariant (buffer/history/parse) breaks, where
   continuing on a desynced buffer could compound corruption. Keep
   log-and-continue, or restore quit-on-invariant-error (with session save)?
7. **B02 strictness.** The guard also blocks deliberately re-opening the
   same file to reload it while dirty, and the palette stays open on
   refusal (its status line renders under the overlay). Accept, or do you
   want a confirm-to-discard flow instead of refusal?
8. **B06 UX.** Find is closed (not recomputed) on external reload, and the
   mouse wheel is ignored while find is open. Accept, or recompute matches
   against the new text and/or let the wheel cycle matches?
9. **B07 API break + Windows.** `LinkOpener` changed from `Fn(&str)` to
   `Fn(&str) -> Result<(), String>` (only in-tree implementors updated) and
   non-unix still gets no opener. OK to break the type? Add a Windows
   opener (`cmd /C start`) now? Also: actually launch a link on macOS once
   to runtime-verify `open` (only the program choice is unit-tested).
10. **B10 remainder.** Is the 50,000-entry cap the right value, and is a
    silently truncated tree acceptable (no status/warning when capped)?
    Should the worker-thread walk (request-id, debounce, skip-on-own-save
    already done) be scheduled now per `event-model.md`, and depth capped too?
11. **B16 remainder.** Should Enter/`o`/`O` insert the file's dominant line
    ending (CRLF files currently gain `\n` lines), and should paste into a
    CRLF buffer preserve CRLF instead of normalising to LF?
12. **B18 scope.** Percent-decoding/`?query` stripping applied to link
    targets only, not block-image destinations (`resolve_image_path`).
    Apply there too? `..`/absolute escapes remain allowed — keep?
13. **B04 hard links.** Atomic rename breaks hard links (other names keep
    the old inode/content). Acceptable for a document editor, or special-case?
14. **B14 history API.** `mark_saved`/`is_at_saved_point` are new public API
    on `tide-history`; if the saved group is limit-evicted the buffer can
    never report clean until the next save. Acceptable semantics? Any other
    `History` consumers to migrate to save points?
15. **Commit slicing.** Land as one commit, or split per bug-group
    (data-loss set / small fixes / history+grouping / walker-watch)?
    Suggested messages, no trailers (per repo rules).

## 7. Deferred / needs a decision (not done in this pass)
- **B10 worker walk:** synchronous walk remains (capped + own-save skip only).
- **B16 CRLF Enter:** typed newlines ignore the file's dominant ending.
- **B17 perf:** per-keystroke full clone/parse/layout/snap unchanged; needs
  a perf budget or incremental parse decision before optimisation.
- **B07 runtime check:** real `open` launch on macOS not exercised.
- **Fuzz probes:** the invariant fuzzer in `docs/plans/bughunt-probes.rs.txt`
  was not ported (only the deterministic `bug_bNN_*` tests); add it if
  runtime (<15 s) is acceptable?

---

## Task 2 — performance (startup, memory, CPU): Phase 0 + Phase 1-lite done (uncommitted)
Plan: `docs/plans/performance.md` (decisions in its §4 are **answered by the user**: dev deps `dhat`/`criterion` approved; cheap fixes **and** windowed layout 2c; size cutoff approved; **lazy** per-directory explorer + background palette index).
Started 2026-12-13 on explicit user instruction ("proceed") despite the
fix pass still being uncommitted on this tree — user waived the gate.
Claude: please still review §6 above; Phase 0 measurements below were
taken on the fix-pass tree.

Done:
- **Phase 0:** `docs/architecture/perf-budget.md` (targets + measured
  numbers); `TIDE_TRACE_STARTUP=1` phase timings via `tracing`
  (`StartupPhases` in `tide-bootstrap`, marks in bootstrap + CLI:
  config/logging, terminal build/start, session restore, file read,
  app build/parse/layout, explorer listing, clipboard, first draw);
  `dhat` behind off-by-default `dhat-heap` feature on `tide-cli`;
  `criterion` bench `crates/application/tide-app/benches/perf_refresh.rs`
  (generated 0.5/2.5/10 MB docs); dependency reasons recorded in
  `docs/architecture/dependency-rules.md`; versions in workspace deps.
- **Phase 1-lite (deviation from the lazy-explorer design — please rule):**
  instead of per-directory lazy nodes, startup now lists only the root
  level synchronously (`rebuild_explorer_root_only`, depth 1, cap
  5,000/dir) and the CLI spawns a background thread after the first
  frame running the existing capped full walk, applying it once via
  `refresh_explorer_and_files` (watcher rebuilds skipped while in
  flight). First frame: `$HOME` ≥4 s → **9–10 ms**, `/` → **9–10 ms**,
  repo warm 28–33 ms (trace: root listing 2 ms). Palette offers only
  root files until the background walk lands; collapsed explorer is
  unchanged. Clipboard is now probed once (was twice).
- **Criterion (median):** insert-char refresh 0.5 MB 197 ms / 2.5 MB
  1.18 s / 10 MB 8.7 s; cursor-down 0.5 MB 37 ms / 2.5 MB ~276 ms.
  Per-keystroke cost is Phase 2 (unchanged by this pass).

Not done / next, in plan order: rule on Phase 1-lite vs true lazy
per-directory explorer (+ per-dir watcher invalidation, "…" loading
rows, palette streaming index) — Claude, please decide whether
1-lite is acceptable long-term or Phase 1 proper still required;
then Phase 2 (port fuzz probes first, then 2a, 2e, 2b, 2c design-doc
review gate, 2c, 2g), Phase 3, Phase 4. Tasks 3–4 remain queued
behind this (do not bundle them into this pass).
Always benchmark with an isolated `XDG_CONFIG_HOME=$(mktemp -d)` (no-arg launches restore the last session). Verification = the commands in §5 plus `python3 scripts/bench/first-frame.py $PWD/target/release/tide $HOME`. Workspace tests after this pass: 868 pass / 0 fail; fmt/clippy/boundaries clean.

### Parallel-worker round 1 (2026-12-13, user-directed; all uncommitted)
Done: 2e byte-capped caches (32 MiB budgets both caches, ≥1 MiB parse
retained alone, additive API) · 2g `editor.max_markdown_bytes`
(16 MiB default, 0 rejected in validation; over-limit Markdown opens
read-only plain with persistent status hint) · SVG foundation in
`tide-image` (`resvg` behind `svg` feature, caps, data: decoder,
alpha preserved, 35 tests feature-on) · 2c design doc
(`docs/architecture/windowed-layout.md`: units not blocks, exact
heights, `dirty.rs` is not incremental machinery — 2d premise wrong) ·
lazy-explorer design doc (`docs/architecture/lazy-explorer.md`:
1-lite insufficient, recommends hybrid B) · fuzz probes ported
verbatim (96k events, ~11–12 s debug, no invariant failures) ·
renderer alpha/B21 (▀/▄/Reset slot drawing, `image_backdrop` theme
token, `pixel_rgba`) · layout alpha sampler (verbatim quads, OOB
transparent) · CI bench job (`.github/workflows/bench.yml`,
non-gating) · Phase 3 event-loop (burst drain + watcher debounce,
main lane) · Task 3 §1.6 no-bundled-samples guard (main lane).
Running at time of writing: 2a (view/crop/text) · copy-on-select A
(config/mouse/edit) · lazy S1 (tide-explorer) · 2c slice 0
(byte-identical units refactor in tide-layout) · bootstrap SVG
enable (feature + size/first-frame measure).
Next round after those land: SVG app integration (ImageSource,
data: destinations, Preview + `p`, `svg_background`) · 2c slice 1 ·
lazy S2+ · Task 3 Ctrl+N/empty-state/help overlay — sequenced by
file ownership (`view.rs`/`edit.rs`/`input.rs`/`render-model`).

### Round 2 (user-directed parallel spin, all uncommitted)
Done since round 1: fuzz probes ported verbatim (96k events, ~11–12 s
debug, no invariant failures; `tests_fuzz.rs`) · Phase 2a windowed
grapheme snap + line-indexed `cursor_line_col` (no-clone regression
test; cursor-down 0.5 MB ~36 ms — remaining cost is parse/layout) ·
copy-on-select A (`editor.copy_on_select` default true, fires only on
body-drag release, `Copied N chars` grapheme status) · Task 3 §1.3
Ctrl+N/Save-As modal prompt (state+keys+confirm; **rendering is the
follow-up slice**) · 2c slice 0 byte-identical `LayoutUnit` refactor
+ characterization tests (120 layout tests) · lazy S1 node states in
`tide-explorer` (39 tests) · bootstrap SVG enable (binary 7.80 MiB,
+2.64 MiB vs 5.16 MiB baseline, within ≤+3 MiB target; warm
first-frame 8–9 ms) · `editor.svg_background` end-to-end (config
validation, SVG-path baking in tide-image, bootstrap capture;
raster unaffected). Running: 2c slice 1 (layout/render-model/
hit-test core, app wiring deferred) · lazy S2 (app wiring).
Next round: SVG app integration (ImageSource + data: + Preview/`p`)
· lazy S3 (bootstrap/cli worker pump + watcher invalidation) ·
Task 3 prompt rendering + empty state + help overlay (Ctrl+G/F1/?)
— all sequenced on `view.rs`/`render-model` ownership freeing up.

## Queued (not started): Task 3 — empty state + highlight-to-copy
Plan: `docs/plans/empty-state-and-copy-on-select.md` (user decisions in its §4; §5 advisor result must be filled before the empty-state hint list is coded). Do not start on a dirty tree; sequence after the fix pass is committed. Never bundle `samples/` or fixtures into the binary/installer (add the guard script first). Same verification commands as §5.

## Queued (not started): Task 4 — SVG support (all scope approved)
Plan: `docs/plans/svg-support.md` (decisions §7 answered: `resvg` approved behind cargo feature `svg`; theme-background transparency via terminal-default bg + `image_backdrop`; `.svgz`, `data:` images, embedded rasters, opened-image Preview with `p` toggle, B21 transparent PNG fix — all in scope now). Touches `tide-image`, `tide-app` (`ImageLoader`/`ImageSource`, `FileKind::Image`), renderer, theme, config. Do not start on a dirty tree; sequence after Task 3 (shared `input.rs`/`view.rs`). Never read non-`data:` hrefs from SVGs. Add the dependency note to `docs/architecture/dependency-rules.md` and run the boundary script.

## Queued (not started): Task 5 — shields.io badges + README HTML headers
Plan: `docs/plans/badges-and-html-headers.md` (decisions §7 answered: native renderer using shields.io; dynamic fetch via `curl` subprocess, **VS Code-style `strict` mode default ON** (https + allow-listed hosts, `--max-redirs 0`, per-workspace remembered mode, visible indicator, lazy by viewport, cached/stable pills); Nerd Font caps/logos with `file_icons`; HTML **partial rendering**; Phase C providers included; `serde` + `serde_json` for the JSON). New workspace dep to add: `serde_json = "1"` (record reason in dependency-rules). Depends on Task 4 (local SVG logos) and the fix-pass commit; sequence after Tasks 3 and 4. Remote labels/messages must be sanitised (strip control chars/ANSI) before display or caching.

---
## Task 0 — PARALLEL ORCHESTRATION (supersedes the "Queued" ordering above; read first)
**Target agent:** OpenCode (orchestrator; spawns/assigns up to **4 concurrent** worker sessions, never more — 8 cores / 8 GiB RAM / 12 GiB disk).
**Plan:** `docs/plans/parallel-work-packages.md` (packages S0, P01–P20, I1–I5; each lists *Owns* files, dependencies and gates).

### Steps
1. STOP if `git status` is dirty. Preconditions (§1 of the plan) are done by the user: fix pass reviewed+committed; branch `integration/par1` created. Do not commit the fix pass yourself.
2. Run **S0 (contracts)** alone first; merge it into `integration/par1`; gate `cargo check --workspace` + boundary script.
3. Create one worktree + branch per package (`git worktree add ../tide-wt/<ID> -b pkg/<ID>-<slug> integration/par1`). Start Wave 1/2 packages from a queue, **max 4 running**. Suggested first four: P02, P03, P06, P11.
4. Every worker: `export CARGO_TARGET_DIR=/Users/faw7an/Documents/cs-projects/tide/target`; edit ONLY the package's *Owns* paths; scoped commands only (`mise exec -- cargo test -p <crate>`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`); write `PKG-REPORT.md`; commit on its branch; never push; no trailers.
5. Hot files (`tide-app/src/{input,mouse,view,app,edit}.rs`, `tide-layout/src/lib.rs`, root `Cargo.toml`, `tide-bootstrap`, READMEs) are edited ONLY by Wave-3 packages I1→I5, then P20, strictly serial.
6. Merge finished branches into `integration/par1` with `git merge --no-ff`; a merge conflict means an ownership violation — stop and report, do not resolve by guessing.
7. Benchmarks (P01 harness, I-package gates) run with nothing else building.

### Constraints
Approved new deps only: `resvg` (+sub-crates, feature `svg`), `serde_json`, `dhat`, `criterion` (dev); all added once in S0. Anything else: stop and ask. Keep `unsafe_code = "forbid"`, no async runtime, `Err` from `handle_event` must never quit the editor. Details/decisions: the four source plans linked in the parallel plan.

### Verification (integrator, after Wave 3 and P20)
```bash
mise exec -- cargo fmt --all -- --check
mise exec -- cargo clippy --workspace --all-targets -- -D warnings
mise exec -- cargo test --workspace
bash scripts/check-dependency-boundaries.sh
```
Report pass/fail per package in `bridge.md` §Status; blocked/failed packages are listed, not hidden.

---

## Round 3 status (2026-12-13, docs-only record; all uncommitted)

Supersedes the "not done / next" and "Running" notes in Task 2 and the
round 1/2 entries above where they conflict. The B01–B20 fix-pass status
in §2/§7 and `docs/bug-log.md` is unchanged (B17 remains deferred into
the perf plan).

Done since round 2:
- **2c windowed layout slices 0–4:** slice 4 = plain/code windowing with
  the exact estimator oracle.
- **2d incremental reparse slices 0–4:** windowed parse +
  `Document::splice_window` + App consumption in `refresh`. Slice 5
  deferred (remaining splice-in-App work, trigger relaxations, fuller
  fuzz).
- **Lazy explorer S1–S4 + S6 done**, including the S6 shim retirement.
  S5 (streaming walker) still measurement-gated — not done.
- **2f slice 1 inert plumbing done** (off-thread parse/layout behind an
  infinite threshold; behaviour-identical).
- Post-2c/2d re-measurement appended to
  `docs/architecture/perf-budget.md` (§"Re-measurement (post-2c/2d)"):
  insert-char refresh vs the slice-0 same-session baseline is
  **−45% @0.5 MB** (45.2 → 24.8 ms), **−50% @2.5 MB** (272 → 137 ms),
  **−59% @10 MB** (1.64 s → 671 ms). Actual parse share inside today's
  insert is now ~17% @0.5 MB (remainder method); the non-parse
  remainder dominates (whole-document `HeightIndex` rebuild, snapshot
  copy/index, window layout). Still above the ≤16 ms keystroke budget.

Verification (full workspace, 2026-12-13, via `mise exec -- cargo …`;
re-run before relying on it):
```bash
mise exec -- cargo fmt --all -- --check          # pass
mise exec -- cargo test --workspace              # 1233 passed, 0 failed
mise exec -- cargo clippy --workspace --all-targets -- -D warnings  # pass
bash scripts/check-dependency-boundaries.sh      # pass
bash scripts/check-no-bundled-samples.sh         # pass
bash scripts/check-workspace.sh                  # pass (CI-equivalent)
```

2f decision + in-progress slice: the user ruled `off-thread.md` §8 Q1
(threshold) = **512 KiB (`512 * 1024`)** on 2026-12-13, on the
perf-budget numbers above (24.8 ms @0.5 MB). **2f slice 2 (enable above
threshold) is now IN PROGRESS** by a parallel worker — enablement in
flight, not done and not verified here. Recorded in `off-thread.md`
(status note, 2026-12-13) and `docs/plans/performance.md` (2f left
partial `[~]`, not checked).

Still open / gated (unchanged):
- Claude review of §6 Q1–Q15 above — requested, never arrived.
- 2f slice 3 (image offload) — gated on slice-0 image data.
- Lazy-explorer S5 (streaming walker) — measurement-gated.
- B17 (per-keystroke cost) — deferred into the perf plan (2c/2d/2f).
- 2d slice 5 — deferred, see above.

Next steps for whoever picks up:
1. Verify 2f slice 2 when it lands (`cargo test -p tide-app` render
   offload tests, full workspace suite, bench/pty re-run per
   `off-thread.md` §6 slice 2), then decide slice 3 (images).
2. Run the S5 gate measurement before building the streaming walker.
3. Chase the Claude Q1–Q15 review (§6) — especially Q15 (commit
   slicing), now superseded in scale by everything above.

### Git & Remote State (updated 2026-12-13; supersedes §5's paragraph)
- Branch: `dev`, tracking `origin/dev`. HEAD:
  `ab6e621 fix(integration): mouse drag test anchors after the padding cell`.
- Nothing is committed: at time of recording, 111 `git status`
  porcelain entries (76 modified, 35 untracked) — the whole fix pass
  plus Tasks 2–5 work. No commit or push has been made.
- Next step: **do not commit or push unless explicitly instructed.**
  When the user instructs a commit, confirm slicing first (bridge §6
  Q15 is still unanswered) and use exact `git add` / `git commit` /
  `git push -u origin dev` commands; no `Co-Authored-By` / "Generated
  with" trailers.

---
## Task 6 — single-click open + `Ctrl+R` edit-mode toggle (small; run alone, BEFORE the parallel work or as slot I3)
Plan: `docs/plans/click-and-edit-mode.md`. Do step 1 (repro test) first and report what causes the raw-markdown view before changing behaviour. Touches hot files `mouse.rs`, `input.rs`, `view.rs`; do not run concurrently with other tasks editing them. Verify with the commands in §5 of the plan.

---

## Addendum (2026-12-13, after Round 3; Round 3 text above unchanged)

Supersedes Round 3's "2f decision + in-progress slice" and "Next steps"
notes where they conflict. All still uncommitted.

### 2f slice 2 — done (enable above threshold)

- Threshold live: `OFF_THREAD_MIN_SOURCE_BYTES = 512 * 1024` at
  `crates/application/tide-app/src/view.rs:41` (user Q1 ruling
  2026-12-13; doc comment at lines 36–40).
- Production opt-in: `.with_render_offload(true)` in `tide-bootstrap`
  `build_app_with_config` at
  `crates/application/tide-bootstrap/src/lib.rs:278`; capability
  default remains `false` in `App::new` (`app.rs:544`).
- `refresh` submits via `submit_render` on eligible edits (depth-1
  supersede, `view.rs:1296`); force-sync sites wired (builders,
  `open_file`, `handle_external_change`, resize,
  `require_current_model` readers incl. mouse hit-test and the
  visual-move/Home/End/`after_cursor_move` funnel); 150 ms lag
  budget live (`RENDER_LAG_BUDGET`, `view.rs:49`). CLI pump spawns
  the worker on first request (new pump test, Card mode,
  `tide-cli/src/main.rs:1809`). `tests_render_offload.rs` now
  18 tests (grep-counted `#[test]`s).
- Implementer-reported: `tide-app` 320 passed with only the
  3 intentional `tests_click_edit` repro failures outstanding
  (not re-run here — cargo locked by a parallel worker).

> **LOAD-BEARING CAVEAT — image gate makes production enable
> dormant:** the §3.5 gate (`view.rs:1272`: loader wired ∧ mode
> ≠ Card ⇒ no offload) means the production opt-in is **inert for
> Auto/HalfBlock documents** — bootstrap always wires an image
> loader (`lib.rs:207`) and the default `image_mode` is `auto`
> (`tide-config-model`, asserted at `lib.rs:576`). Only Card-mode
> configs offload until slice 3 (image offload / gate removal).

- **Pending:** the off-thread §6 slice-2 bench/pty re-run was NOT
  done by the implementer (deferred; a later final-verification
  pass owns it). No numbers claimed. `docs/plans/performance.md`
  2f flipped `[~]`→`[x]` for slices 1–2 (slice 3 still open/gated);
  `docs/architecture/off-thread.md` has the dated status note.

### Task 6 step 1 — done; behaviour slice in flight

- Step 1 (repro tests, `tests_click_edit.rs`) landed: 3 intentional
  repro failures in tree (single-click open, dir-launch raw view,
  `Ctrl+R` toggle); 2 pinning tests pass. Root cause of the
  raw-markdown report: dir-launch (path `None` → unnamed buffer
  starts Insert) + `open_file` forcing Normal only for read-only
  kinds, so a Markdown open keeps Insert and
  `reveal_active_block` renders raw source
  (`tests_click_edit.rs:192–230`).
- User rulings: **force-Normal-on-open**; **`Ctrl+R` global,
  including explorer focus**. Behaviour slice in flight by another
  worker (may also edit `tide-app/README.md` keymap lines).

### Task 5 foundations + Span colours — landed; integration ahead

- Foundations: `tide-badge` / `tide-badge-api` / `tide-badge-curl`
  crates (`crates/markdown/…`), `serde_json = "1"` workspace dep
  (`Cargo.toml:71`) with reason in
  `docs/architecture/dependency-rules.md:42–49`; 38 tests total
  across the three crates (grep-counted `#[test]`: 28 + 1 + 9).
- Span colours landed additively (`Span::fg`/`bg` + `with_colours`
  in `tide-render-model/src/model.rs:546–557,603`, consumed by
  layout/renderer). Still ahead: `InlineKind::Badge` integration,
  A2, and Phase B app wiring.

### S5 gate — NO-GO recorded

- Lazy-explorer S5 streaming walker: **NO-GO** (one-shot walk
  acceptable; do not build S5) — `docs/architecture/perf-budget.md`
  §"Lazy-explorer S5 gate measurement — 2026-12-13" (line 359;
  verdict at line 412). Supersedes Round 3's "run the S5 gate
  measurement" next step.

### Git & Remote State (updated 2026-12-13; supersedes Round 3's)

- Branch `dev`, tracking `origin/dev`; HEAD unchanged:
  `ab6e621 fix(integration): mouse drag test anchors after the padding cell`.
- Re-verified read-only at recording time: **115** `git status`
  porcelain entries (76 modified, 39 untracked). Nothing committed
  or pushed. Next step unchanged: do not commit/push unless
  explicitly instructed; no trailers.

---

## Addendum 2 (2026-12-13, Task 5 completion + fuzz fixes; text above unchanged)

Supersedes the previous addendum's "Task 5 foundations + Span colours —
landed; integration ahead" section and Round 3's Task 5 "Queued" entry
where they conflict. Docs-only record: every symbol/line below was
grep/read-verified at recording time; no cargo was run in this pass
(a parallel worker is editing `tide-app`/bootstrap), so test-pass
claims are implementer-reported, not re-run here. All still uncommitted.

### Task 5 — Phases A1 + A2 + C-parser + B + D all landed

- **A1 `InlineKind::Badge` integration:** variant in
  `tide-document/src/block.rs:103-111` (parse-local; `InlineSpan::label`
  holds the badge URL itself as the opaque resolver key,
  `block.rs:200-207`; wrapping link goes in `destination`). Resolver +
  epoch wired at **both** `refresh` sites in `tide-app/src/view.rs`:
  offload branch (`badge_resolver`/`badge_epoch` at `:864-865`) and
  synchronous branch (`:1008-1009`); app side is `badges.rs`
  `BadgeState::resolver` (`:254`) / `impl BadgeResolver` (`:415`),
  layout trait in `tide-layout/src/badge.rs:39`.
- **A2 HTML partial rendering:** tokenizer/structurer in
  `tide-markdown-pulldown/src/html.rs:1-55` (degradation rules in the
  module doc); `BlockAlign` (`block.rs:139-147`, `parse_block_align`
  `html.rs:737-741`); `InlineKind::Picture` (`block.rs:112-128`,
  emitted `html.rs:999,1044`, inline path `inline.rs:436-516`); scheme
  plumbing via `tide-layout` `ColorScheme` (`lib.rs:103`,
  `picture_destination` `badge.rs:121-125`) with the app hard-coding
  Dark — `color_scheme_for_layout()` `view.rs:51-59`, TODO Phase B
  theme→scheme signal (see deferred list below).
- **Phase C (pure parser):** `parse_github_workflow_svg` in
  `tide-badge/src/lib.rs:1196` (extracts a `BadgeSpec` from already-
  fetched SVG text; fetch routing landed in Phase B, below).
- **Phase B (network):** config `[badges]` with `strict` default
  (`DEFAULT_BADGES_MODE` `tide-config-model/src/lib.rs:143-153`);
  per-workspace `badges_mode` (`tide-workspace/src/model.rs:37-45`,
  snapshot `snapshot.rs:17`) + help-overlay `b` toggle
  (`tide-app/src/help.rs:189`, `toggle_badges_mode` `badges.rs:800-816`);
  bootstrap `BadgeService` worker (`tide-bootstrap/src/lib.rs:927`,
  `fetch` dispatching `BadgeFetchKind::Json`/`Svg` at `:944-972`,
  `badge_worker_loop` `:1013`); disk cache with TTL +
  stale-while-revalidate (`badges_fresh` `badges.rs:276-282`, SWR doc
  `tide-config-model/src/lib.rs:409-412`, disk-cache seeding
  `tide-bootstrap/src/lib.rs:194-195`); CLI pump
  `pump_badge_requests` (`tide-cli/src/main.rs:732`); privacy text in
  `README.md:81-85,114-129`.
- **Phase D (fuzz extension):** additive HTML/badge corpus in
  `tide-app/src/tests_fuzz.rs:257-281` (runner/alphabet/seeds of the
  original corpus untouched; `HTML_FUZZ_SEEDS = 16`, `HTML_FUZZ_EVENTS
  = 400`); four new documents (podbox `:283`, degradation zoo `:296`,
  markdown badges `:317`, mixed CRLF `:344`) = 16×400×4 = **25,600
  events**.

### Three fuzz-found defects — fixed

1. **Nested-container overlap/order** (`html.rs`): the whole-element-
   start rule is now guarded by `container_start_available`
   (`html.rs:825-840`, applied at `:868` para / `:885` list-item;
   refined rule documented `:51-55`) — a resumed container block no
   longer inherits a start that overlaps an already-emitted block.
   Plus **indented-`HtmlBlock` range double-count** (`emit.rs`):
   `text_base` backs the base up over leading indent bytes
   (`emit.rs:515-528`), so an indented leaf's ranges no longer shift
   into the next block.
2. **CRLF→LF normalisation offset shift** (`html.rs`): `OffsetMap`
   (`html.rs:67-120`, `align_offsets` `:122-150`) maps normalised
   offsets back to true source offsets; wired via `blocks_from_html`
   (`html.rs:159-170`) with the source slice handed over at
   `emit.rs:529-546` (conversion sites listed in code). The layout
   `sanitized_document` snap guard (`tide-layout/src/lib.rs:320-349`)
   is **retained as defense-in-depth** — it guarantees alignment
   only; exactness now comes from the parser fix.

Verification status (implementer-reported; not re-run in this docs
pass): all 10 fuzz tests pass — 6 pre-existing (`tests_fuzz.rs:207-255`)
+ 4 Phase D (`:568-597`), including both former repros
`fuzz_html_podbox_header` (`:569`) and `fuzz_mixed_html_crlf_unicode`
(`:590`); the file carries 11 `#[test]`s grep-counted (the 10 fuzz
tests plus `event_constructors_smoke` at `:69`). Pulldown crate:
**98 tests** grep-counted (`lib.rs` 70 + `window.rs` 20 + `html.rs` 6
+ `inline.rs` 2), implementer-reported passing.

### 2f slice 3 (image offload) — IN FLIGHT, not verified

A parallel worker has slice 3 (image offload) in flight at time of
writing — recorded here as in-progress/not verified, **not** done.
Corroborating read-only evidence: the slices 1–2 image gate is still
in tree (`should_offload` `view.rs:1270-1302`: loader wired ∧ mode
≠ Card ⇒ no offload). Expected effect when it lands and is verified:
removes the Auto/HalfBlock dormancy caveat recorded in the previous
addendum, so the production offload opt-in is no longer inert for
image-bearing documents.

### Remaining open after slice 3

- **Final full-workspace verification re-run (required):** the last
  full gate (1233 tests, Round 3 verification block) predates
  Task 5 and slice 3 — those numbers are stale and must not be
  relied on. Until a full `fmt + test --workspace + clippy +
  boundaries + check-workspace` re-run lands, cite per-lane counts
  only.
- **2f slice-2/3 bench + pty re-run + perf-budget record:** still
  pending (slice 2's deferral was recorded in the previous
  addendum; slice 3 will need its own re-run before any numbers
  are claimed).
- **Claude §6 Q1–Q15 review:** still never arrived (§6 above).
- **Deferred decisions (unchanged, restated for the next reader):**
  badgen dynamic URL form — unspecified in the plan; `parse_badge_url`
  returns `None` for non-`/badge/` badgen paths
  (`tide-badge/src/lib.rs:788-790`, pinned `:1582-1583`);
  custom-endpoint badge parse recognition deferred
  (`tide-config-model/src/lib.rs:397-401`); scheme-from-theme
  (hard-Dark today, `view.rs:51-59`); 2d slice 5 (Round 3 above).
  Lazy S5 NO-GO is already recorded in the previous addendum —
  referenced here, not duplicated.

### Git & Remote State (updated 2026-12-13; supersedes previous addendum's)

- Branch `dev`, tracking `origin/dev`; HEAD unchanged:
  `ab6e621 fix(integration): mouse drag test anchors after the padding cell`.
- Re-verified read-only at recording time: **130** `git status`
  porcelain entries (85 modified, 45 untracked). Nothing committed
  or pushed. Do-not-commit-unless-instructed stands; no trailers.

---

## Addendum 3 (2026-12-13, bridge bug-fix round + final certification)

Supersedes Addendum 2's "2f slice 3 — IN FLIGHT" section, its
stale-verification warning, and its deferred list where they
conflict; Round 3 / earlier text above otherwise unchanged.
Docs-only record: every symbol/line below was grep/read-verified
at recording time; no cargo was run in this pass. Test-pass claims
are marked gate-verified vs implementer/probe-reported. All still
uncommitted.

### Bridge bug-fix round

- **B16 fixed:** dominant line ending cached on the app
  (`line_ending` field `tide-app/src/app.rs:174`, seeded at
  construction `app.rs:460,485`, recomputed only in
  `replace_buffer_contents` on open/reload `edit.rs:156`);
  `dominant_line_ending` at `edit.rs:1554` (CRLF strictly
  outnumbering lone LF ⇒ `"\r\n"`, else `"\n"`). Enter inserts it
  (`input.rs:735-740`), as do `o`/`O` (`input.rs:628-629`,
  `:647-648`). Paste normalises toward it both directions
  (`edit.rs:784-809`): LF buffer keeps CRLF→LF from the fix pass;
  CRLF buffer collapses lone LF/CR then expands to CRLF. A CRLF
  Enter keeps its own undo step (`edit.rs:814-816`). **Limitation
  (documented in code, `edit.rs:145-148`):** dominance recomputes
  only at open/reload — a mid-session flip needs a reopen.
  15 tests grep-counted (`#[test]`) in `tests_line_endings.rs`.
- **B18 completed:** `resolve_image_source` (`images.rs:388`, moved
  there in the 2f slice-3 work) now shares the link normalisation:
  `#fragment` strip (`images.rs:400-402`) → `?query` strip (`:405`)
  → `percent_decode` (`:409`; shared fn `edit.rs:1577`). The
  `data:` pre-check (`images.rs:389-399`) and the remote `://`
  rejection on the pre-decode path part (`:406`) run before decode,
  so `data:`/remote/badge destinations are unaffected. Tests in
  `tests_line_endings.rs` (e.g. `:239`, `:313`).
- **Custom-endpoint badge recognition:** `PulldownParser.endpoint_host`
  (`tide-markdown-pulldown/src/lib.rs:38`) + `with_endpoint_host`
  (`:67`), threaded to the inline/html/emit recognition sites
  (`inline.rs:100-121`, `html.rs:558-565`, `emit.rs:408,432`).
  `ParserCapabilities.badge_endpoint_host` added additively in
  `tide-markdown-api` (`parser.rs:40`, builder `:62`) and folded
  into the parse-cache fingerprint (`parser.rs:16-20`). Bootstrap
  wires the config endpoint at both sites via
  `pulldown_parser_for_badges` (`tide-bootstrap/src/lib.rs:952-956`,
  used for the app parser at `:212` and by
  `render_service_with_badges_config` at `:977-984`). The CLI pump
  spawn now uses `render_service_with_badges_config`
  (`tide-cli/src/main.rs:618`), pinned by the discrimination-verified
  pump test (`render_pump_spawns_worker_on_first_request_and_applies`,
  `main.rs:1935`; custom-endpoint pill asserted at `:1995-2013`) —
  sync and worker frames are now consistent under custom endpoints.
- **Scheme-from-theme:** `Theme::by_name` (`tide-theme/src/theme.rs:283`)
  and `Theme::is_light()` (`theme.rs:319` — WCAG contrast-midpoint
  luminance of the `image_backdrop` bg→fg fallback, `:320-327`).
  `App.color_scheme` is derived via `color_scheme_for_theme_name`
  (`app.rs:62-67`, seeded `app.rs:446`, re-derived in `with_config`
  `app.rs:833`; field `app.rs:186`, consumed `view.rs:56-58`) and
  the hard-Dark TODO is gone (grep: no remaining hard-Dark TODO in
  source). Unknown/custom theme names → Dark (`app.rs:56-66`;
  no custom theme-file loading exists, `theme.rs:280-281`). No
  runtime theme switching exists. **Deviation:** `tide-app`'s
  `Cargo.toml:31` gained the `tide_theme` workspace dependency.

### Perf audit + first-frame script

- **Perf audit** (`docs/architecture/perf-budget.md:575`
  subsection; implementer/probe-reported): `sanitized_document`
  was paid 3–4 full scans per keystroke (probe: 0.94 / 3.6 /
  15.8 ms per scan @0.5/2.5/10 MB, `:586`, `:593-602`). Fix =
  `HeightIndex::alignment_verdict` memo (`height.rs:459`) keyed on
  revision + source len + block count + exact block allocation
  (`:464-469`); alien/cloned docs fall back to the full scan
  (`Unchecked`, `:471`) — snap-guard integrity preserved. Verified
  actual: **2** new memo tests (`alignment_memo_snaps_misaligned_doc_through_window`
  `height.rs:2437`, `alignment_memo_alien_clone_falls_back_to_scan`
  `:2490`) plus the unchanged existing bug-2 regression
  (`perf-budget.md:626-629`) — correcting the brief's "3 new".
  Badge queue scan bounded to viewport±2 blocks (`badges.rs:839-853`,
  `scan_blocks` `:900-917`); the first scan per open still walks
  the whole document for the hint flag (documented `:845-847`).
  Bench re-run **INCONCLUSIVE** under load 7.7–11.3 (medians
  30.2/165/888 ms vs 24.8/137/671 post-2c/2d — neither recovery
  nor regression confirmed, `perf-budget.md:646-665`); the
  same-process probe is the controlled evidence (`layout_window`
  1-unit 3.14→2.42 ms @0.5 MB, 122→74 ms @10 MB, `:588-589`).
  **Quiet-machine sync-leg re-run STILL RECOMMENDED** before
  claiming the regression closed (`:664-665`).
- **`first-frame.py`:** binary `abspath` before the child `chdir`
  (`scripts/bench/first-frame.py:35`, rationale `:31-34`; child
  `chdir` at `:6`); verified relative + absolute, 3264 B real
  frames (`perf-budget.md:667-674`).

### FINAL CERTIFICATION GATE (gate-verified, not implementer-reported)

Supersedes Addendum 2's stale-verification warning and the Round 3
numbers. Verified in the 2026-12-13 certification pass (not re-run
in this docs-only recording):

```bash
mise exec -- cargo fmt --all -- --check          # pass
mise exec -- cargo test --workspace              # 1445 passed / 0 failed / 0 ignored (82 suites)
mise exec -- cargo clippy --workspace --all-targets -- -D warnings  # clean
bash scripts/check-dependency-boundaries.sh      # pass
bash scripts/check-no-bundled-samples.sh         # pass
bash scripts/check-workspace.sh                  # pass (internal total cross-checks 1445 exactly)
```

**2f slice 3 DID land** and is inside the 1445 gate (supersedes
Addendum 2's "in flight" line; corroborated in tree by the slice-3
shared-resolver note at `tide-bootstrap/src/lib.rs:960-964`).

### Remaining open (unchanged decisions)

- Claude §6 Q1–Q15 review — still never arrived.
- badgen dynamic URL form unspecified (returns `None`, pinned;
  `tide-badge/src/lib.rs:788-790`).
- 2d slice 5 deferred. B13 fingerprint strength / B01 loop policy /
  B07 runtime open-launch / commit slicing Q15 await rulings.
- Quiet-machine sync-leg bench re-run recommended (above).
- Lazy S5 NO-GO stands (recorded in the previous addendum).

### Git & Remote State (updated 2026-12-13; supersedes previous addendum's)

- Branch `dev`, tracking `origin/dev`; HEAD unchanged:
  `ab6e621 fix(integration): mouse drag test anchors after the padding cell`.
- Re-verified read-only at recording time: **133** `git status`
  porcelain entries (85 modified, 48 untracked). Nothing committed
  or pushed. Do-not-commit-unless-instructed stands; no trailers.
