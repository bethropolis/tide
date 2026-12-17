# bridge.md — Visual refresh handoff

> **Dark-only update (2026-12-14, §7 below) supersedes every Phase 2 /
> light-theme / dark–light-parity instruction in §§1–5.** Do not
> implement a light palette, do not expect `Theme::light()`, and do
> not run a light render check. §§1–5 are kept as the original
> handoff history; §7 is the current state.

## 1. Target Agent & Task Name
**Executor:** OpenCode (or Codex). **Task:** implement "Soft Ink / Purple" visual refresh, Phases 1–4, 6, 7. Phase 5 (painted editor background) is CUT — do not implement.

## 2. Plan Reference
Full plan, architecture map, phases, acceptance criteria: `docs/plans/visual-refresh.md`. Follow its phase order; one commit-ready change set per phase, stop and report after each. Do not commit or push unless told.

Steps:
1. Phase 1 dark palette -> `crates/markdown/tide-theme/src/theme.rs`.
2. Phase 2 light palette -> same file. **CANCELLED 2026-12-14 (dark-only, §7).**
3. Phase 3 new style names -> `style_name.rs` + `theme.rs`.
4. Phase 4 render polish -> `crates/markdown/tide-render-ratatui/src/{draw,palette,outline,help,style}.rs`.
5. Phase 6 layout niceties (bullets per depth, code lang label, line numbers) -> `crates/markdown/tide-layout/src/lib.rs` ONLY if gaps found; sourceless spans only.
6. Phase 7 docs -> `crates/markdown/tide-theme/README.md`, `README.md`.

## 2b. Parallel subagent execution (REQUIRED — use as many as safely possible)
Follow `docs/plans/visual-refresh.md` §F. Summary:
- Wave 1 in parallel: A=`theme.rs` palettes (P1+P2, sole owner of theme.rs), B=`style_name.rs` new names, C=`render-ratatui/{palette,outline,help}.rs`, D=read-only `tide-layout` audit for P6, E=docs draft.
- Integrate sequentially: B -> A (wire names, bump `entries` array, parity tests) -> C.
- Wave 2 in parallel: F=`render-ratatui/draw.rs` (sidebar, status, find/newfile), G=`tide-layout` P6 edits (only if D found gaps), H=verification + dark/light render check.
- One owner per file at a time; no agent runs fmt/refactors outside its files; each runs `cargo test -p <its crates>`; the integrator runs the full gate. Do not commit or push.

## 3. Files to Create / Modify
- Modify: `tide-theme/src/{theme,style_name}.rs`; `tide-render-ratatui/src/{draw,palette,outline,help}.rs`; the two READMEs.
- Create: nothing new except tests inline.

## 4. Constraints & Edge Cases
- `tide-layout` may be edited ONLY for Phase 6 (new spans must be sourceless: empty `grapheme_sources`; if fenced-block line numbers need height/windowing changes, STOP and report). Do NOT edit `tide-hit-test`, `tide-app` key/mouse code, config crates, or Cargo manifests. No new dependencies.
- DECISION: no global background painting; Tide keeps the terminal bg. Surface fills only for sidebar/status/overlays.
- DECISION (contrast): use brief's muted `#6C7086`; relax 4.5:1 floor ONLY for muted/decorative tokens (muted, comment, line_number, explorer_guide, rule, borders). Body text/headings/links/status/selection keep 4.5:1. Put this in its own commit so it can be reverted alone.
- Renderer paints no background today; `image_backdrop` approximates terminal bg and drives `Theme::is_light()` + contrast tests. Keep it the brief's base colour per theme.
- `build()` uses `entries: [(&str, Style); 87]` (91 styles total incl. the syntax tail) — bump the array length when adding names. Single built-in theme: the exact-vocabulary test replaces the former dark/light parity test.
- Text tokens keep >= 4.5:1 vs `image_backdrop` except the relaxed muted/decorative set above.
- Status line stays one row. Overlay geometry tests (palette/outline 40x10) and degenerate-size tests must pass unchanged. All widths via existing cell-width helpers; no 1 char = 1 cell assumptions.
- All colours via semantic style names, never hard-coded in `draw.rs`.
- Dependency rules + `unsafe_code = forbid` unchanged. Read `docs/bug-log.md` before touching `edit.rs`/`mouse.rs`/`input.rs` (not expected here).

## 5. Verification & Tests to Run (after every phase)
```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
bash scripts/check-dependency-boundaries.sh
cargo run -p tide-cli -- samples/kitchen-sink.md   # eyeball dark (dark-only; there is no light theme to check)
```
Baseline: 1416 tests pass, 0 fail.

## 6. Git & Remote State
- Branch: `dev`, tracking `origin/dev` (remote `https://github.com/bethropolis/tide.git`).
- Rollback point: local tag `pre-visual-refresh` -> commit `0a5b301` "feat: badges, svg images, windowed layout, lazy explorer, and bug-log B01-B20 fixes".
- **Push succeeded 2026-12-16:** `git push -u origin dev` → `70eafbd..909a263 dev -> dev`. Latest commit: `909a263` "fix(scripts): make install.sh work on BSD/macOS and Windows shells" (2 files: `scripts/install.sh`, README Installing hunks only). `dev` is in sync with `origin/dev` (HEAD == `origin/dev` == `909a2639850de74444a9279f9de064dedc0ead11`, 0 ahead / 0 behind).
- Working tree after push: nothing staged. Uncommitted pre-existing WIP (NOT in `909a263`; do not assume a clean tree): modified `README.md` (keymap hunks only), `crates/application/tide-app/src/{explorer,input,mouse,tests,view}.rs`, `crates/markdown/tide-render-ratatui/src/{draw,help,outline,palette}.rs`, `samples/welcome.md`.
- Untracked, intentionally excluded: `AGENT.md`, `CLAUDE.md`, `bridge.md`, `docs/bug-log.md`, `docs/plans/`.
- Next steps for the executor: `git checkout dev && git pull --ff-only origin dev` (expect `909a263`), then `git status --short` — the WIP above is local user work; do not stage/commit/push it unless explicitly instructed. The fixed installer is also deployed locally at `~/.local/bin/tide` (outside the repo).
- Previous review handoff preserved at `docs/plans/bridge-bughunt-review.md`.
- Revert a bad phase: `git reset --hard pre-visual-refresh` (discards uncommitted work) or `git revert <phase-commit>`.

## 7. Decision update (2026-12-14)
Dark mode ONLY (user decision). Phase 2 light palette is cancelled; the light-theme removal in `theme.rs`/`tide-bootstrap`/`tide-app` is accepted. Do not re-add a light theme. Status: Phases 1, 3, 4, 6, 7 implemented, committed, and pushed 2026-12-15 as `70eafbd` on `dev` (see §6); gates green (full workspace test/clippy/fmt/boundaries). Keymap consolidation also landed in the same commit (`Ctrl+C` quit-or-copy; `Ctrl+Q`/`Ctrl+R`/aliases dropped — see `tide-app/README.md`). Remaining: user eyeball check in a real terminal; optional deferred items in `docs/plans/visual-refresh.md` §G.

## 8. Current benchmarks (2026-12-16, hyperfine) — Codex: advise on improvements

Task for Codex: review the numbers and the traversal/startup analysis below and **advise** (prioritized, with trade-offs) where Tide's remaining perf costs are and what to change. Advice only unless the user approves implementation.

### 8.1 Method (reproducible)

- Binary: fresh `cargo build --release -p tide-cli` (61 s; `target/` had been GC'd by mbx) from the **dirty working tree** at `909a263` + uncommitted tide-app/render WIP (§6) — results do **not** correspond to a clean `909a263`. Binary reports `tide 0.1.0`.
- Tool: hyperfine 2.0.0 (note v2 flags: `-n/--command-name`, units via `--metrics time_wall_clock:ms`; `--time-unit`/`--named` removed). Isolated `XDG_CONFIG_HOME=$(mktemp -d)` for all pty benchmarks. JSON exports: `/private/var/folders/wr/11z9rgx12cb1nc486bpmqwmw0000gn/T/opencode/tide-bench/{cli,first-frame,mem-cpu}.json` (temp dir, may be cleaned by the OS).
- `tide --version/--help`: `hyperfine --warmup 5 --runs 20 --metrics time_wall_clock:ms -n version '<bin> --version' -n help '<bin> --help>'`.
- First frame: `hyperfine --warmup 1 --runs 3 --show-output -n '<scenario>' 'python3 scripts/bench/first-frame.py <abs tide> <cwd> [file]'` for cwd=repo, cwd=`$HOME`, and `samples/welcome.md`. The script forks a pty (140×40, `TERM=xterm-256color`), records time until >200 bytes of output (its "first-output" metric), waits a fixed ~4 s, and self-verifies with 3 internal launches per hyperfine run. Warmup launches excluded below (n=9 measured launches/scenario).
- Scripted input/RSS: `hyperfine --runs 2 --show-output 'python3 scripts/bench/mem-cpu.py <abs tide> <repo> <abs welcome.md>'` (60×Down, 30×PgDn, type "hello world", 5 s idle CPU window; RSS via `ps`).

### 8.2 Results

| Benchmark | Result |
|---|---|
| `tide --version` (20 runs) | mean 4.7 ms, σ 0.1 ms, 4.5–4.9 ms |
| `tide --help` (20 runs) | mean 4.7 ms, σ 0.2 ms, 4.4–5.2 ms |
| First frame, repo cwd | median 11 ms, mean 11.0 ms, range 9–13 ms (n=9) |
| First frame, `$HOME` cwd | median 12 ms, mean 12.2 ms, range 11–14 ms (n=9) |
| First frame, `welcome.md` | median 31 ms, mean 31.4 ms, range 30–36 ms (n=9) |
| RSS `welcome.md` after start / after typing (2 runs) | 27.5 / 27.3 MiB after start; 15.7 / 13.8 MiB after typing. After-60×Down sample varied widely (27.7 vs 13.2 MiB) — RSS is approximate at n=2 on macOS |
| Idle CPU (5 s window, 2 runs) | +0.00 s / +0.01 s — effectively zero |

Ignore these hyperfine wall times as performance metrics: 12.1 s (first-frame) and 17.2 s (mem-cpu) per invocation are the harnesses' fixed sleep/drain loops (their tiny σ just confirms harness stability). Likewise hyperfine's "Memory 10.7 MiB" is the Python harness's own peak RSS, not Tide's (Tide is a grandchild via the pty) — use the `mem-cpu.py` RSS lines for Tide.

### 8.3 Why (interpretation)

- **CLI 4.7 ms** is exec + dyld + arg-parse (+ `--help` text render) only; it does not enter the TUI.
- **First frame is not traversal-bound here.** Startup explorer listing is synchronous but depth-1 only (direct children, hidden excluded, ignore files honored, cap 5,000+1 probe — `rebuild_explorer_root_only`/`root_only_walk_options` in tide-bootstrap; `tide-walker-ignore`). `$HOME`≈repo (12 vs 11 ms) and the historical ≥4 s full-tree `$HOME` walk regression (perf-budget.md) is absent. The `welcome.md` delta (~+20 ms over no-file) is file read + synchronous parse/layout + first draw at 140×40, at the same root listing (20,463 output bytes vs 5,968). Phase timings available via `TIDE_TRACE_STARTUP=1` (`explorer_root_listing` vs `app_build_parse_layout`, target `tide_startup`).
- **Automatic full traversal still happens — in the background.** After the first frame the CLI unconditionally spawns the palette index worker (`PaletteIndexState::ensure_started` → `tide_bootstrap::for_each_file_batch`): full recursive walk, depth unbounded, hidden excluded, ignore honored, symlinks not followed, 50,001-entry cap, one-shot `Vec<WalkEntry>` on the worker before batching. It never blocks the UI thread but competes for CPU/IO with editing/render work and inflates RSS (`App.files` retains every indexed path). Watcher rescans cancel + restart the crawl. Cost drivers: total entries (≤50k, dirs included), depth, per-dir ignore parsing, FS latency, and batch-insertion into `App.files`.
- **On-demand expansion** queues an async single-dir listing (`dir_lister`): root-anchored walk to the target's depth (so a deep target under huge intermediate dirs costs a wide walk), capped at 5,000 entries, loading row meanwhile.
- vs `docs/architecture/perf-budget.md`: small-file first frame ≤30 ms — repo/`$HOME` pass comfortably, `welcome.md` median 31 ms (max 36) sits on the boundary; idle CPU passes (0). RSS after-start 27.4 MiB is for `welcome.md` in the repo (doc + explorer + palette seed), not the ≤20 MiB *empty-buffer* budget, so not directly comparable.

### 8.4 Questions for Codex

1. Background palette crawl: keep eager-after-first-frame, defer until first `Ctrl+P`, throttle, or stream (the one-shot 50k `Vec` + generation/batch machinery)? What breaks (palette completeness, watcher patching) under each?
2. Startup: is anything in the pre-first-frame path (sync root listing, session restore, clipboard probe, initial parse/layout) worth moving/async-ing now that traversal is depth-1? Where is the next first-frame regression most likely to come from (e.g. 5,000-entry direct-children root, slow/network FS, 5 MB-class docs at the 512 KiB off-thread threshold)?
3. `welcome.md` 31 ms: is the >200-byte "first-output" metric representative, and is synchronous parse/layout the right call below the off-thread eligibility threshold?
4. RSS: is 27 MiB after-start for a small doc in a repo the expected shape (explorer tree retained + `App.files` duplicates paths — lazy-explorer L1), and how would you attribute it (dhat/`sample`) before optimizing?
5. Any cheap wins the benchmarks can't see (e.g. criterion legs in `crates/application/tide-app/benches/perf_refresh.rs` for per-keystroke cost, which hyperfine correctly does not measure)?
