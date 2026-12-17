# Parallel work packages (Tasks 2–5 split for concurrent executors)

Source plans: `performance.md` (T2), `empty-state-and-copy-on-select.md` (T3), `svg-support.md` (T4), `badges-and-html-headers.md` (T5).
Goal: up to ~20 independent packages, each in its own git worktree + branch, merged into `integration/par1` by one integrator.

## 0. Hard limits (this machine, measured 2026-12-13)
8 cores · 8 GiB RAM · 12 GiB free disk · existing `target/` = 5.9 GB.
- **Max 4 packages building at once** (≈1.5–2 GB RAM per rustc-heavy run). The other packages wait in the queue; "20 in parallel" = 20 packages, pool of 4 workers.
- **One shared target dir** for all worktrees: `export CARGO_TARGET_DIR=/Users/faw7an/Documents/cs-projects/tide/target` (third-party deps compiled once; cargo's build lock serialises compiles, which is acceptable). Never create per-worktree `target/` (disk).
- Workers use **scoped commands only**: `cargo check -p <crate>` / `cargo test -p <crate>`. Full-workspace `fmt/clippy/test` runs only in the integrator step.
- Benchmarks (P01) run alone, never alongside builds.

## 1. Preconditions (serial, before any worker starts)
1. Review + **commit** the executor's uncommitted fix pass (bridge.md §6 questions). User must authorise the commit (Claude never commits unasked).
2. `git switch -c integration/par1` from that commit.
3. **Package S0 (contracts)**, done by ONE agent, merged first: the shared seams every package codes against, so later packages never touch the same lines:
   - `tide-render-model`: `Span` optional `fg/bg/bold` (explicit RGB); `Block.align`.
   - `tide-image` + `tide-app/types.rs`: new `ImageSource`/`ImageLoader` signature (path | data-URI bytes), `DecodedPixels` keeps alpha.
   - `tide-layout::LayoutOptions`: `badges: Option<&dyn BadgeResolver>` (trait lives in `tide-render-model`), `viewport window` hook (unused yet).
   - `tide-config-model`/`-toml`: ALL new keys at once with defaults: `editor.copy_on_select`, `editor.svg_background`, `editor.max_markdown_bytes`, `[badges] mode/endpoint/allow_hosts/cache_ttl_secs/timeout_secs`.
   - `tide-app`: empty module files created and declared in `lib.rs` (`help.rs`, `empty_state.rs`, `new_file.rs`, `badges.rs`, `copy_select.rs`, `tests_*.rs` stubs) so packages add code inside their own file and never edit `lib.rs`.
   - Gate: `cargo check --workspace`, `bash scripts/check-dependency-boundaries.sh`.

## 2. Rules for every package (also in bridge.md)
- Own ONLY the files listed under *Owns*. Anything else = stop and report; do not edit.
- **Hot files (never edit in a leaf package)**: `tide-app/src/{input,mouse,view,app,edit}.rs`, `tide-layout/src/lib.rs`, root `Cargo.toml`/`Cargo.lock`, `tide-bootstrap/src/lib.rs`, READMEs. Those edits happen only in Wave 3 integration packages, serially.
- New tests go in the package's own file(s) (`tests_<pkg>.rs` or crate-local), never `tide-app/src/tests.rs`.
- New dependency = listed here (approved) or STOP and ask. Approved: `resvg` (+ its sub-crates, feature `svg`), `serde_json`, `dhat`, `criterion` (dev). Root-manifest edit for these is done once in S0 so workers never touch it.
- Branch `pkg/<id>-<slug>` in worktree `../tide-wt/<id>`; commit freely on the branch (local only); never push; no Co-Authored-By / "Generated with" trailers.
- Done = scoped `cargo fmt -p`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo test -p <crate>` green + a 5-line `PKG-REPORT.md` in the worktree root (files touched, tests added, anything deferred).

## 3. Packages

### Wave 1 — leaf crates / new files only (all independent; start 4 at a time)
| ID | Package | Owns | Depends | Source plan |
|---|---|---|---|---|
| P01 | Perf harness: `dhat`/`criterion` benches, `docs/perf-budget.md`, `TIDE_TRACE_STARTUP` timing hook (own file `tide-cli/src/trace.rs`) | `scripts/bench/**`, `crates/*/benches/**`, `docs/perf-budget.md`, `tide-cli/src/trace.rs` | S0 | performance Ph0 |
| P02 | `tide-badge` pure crate: shields URL grammar, colour table/hex, contrast, styles, segments, logo map | `crates/markdown/tide-badge/**` (new) | S0 | badges §2 |
| P03 | SVG rasteriser: `tide-image` `svg` feature, resvg render, `.svgz`, embedded data-URI rasters, security limits | `crates/platform/tide-image/src/svg.rs`(+tests) | S0 | svg §1–4 |
| P04 | `data:` URI decoder (hand-written base64, size caps) | `crates/platform/tide-image/src/datauri.rs` | S0 | svg |
| P05 | Alpha-aware pixel renderer + `image_backdrop` theme colour (fixes B21) | `tide-render-ratatui/src/draw.rs` image part only → new `pixels.rs`; `tide-theme` colour | S0 | svg §5 |
| P06 | Lazy per-directory explorer (tree model + vfs listing API) | `tide-explorer/**`, `tide-vfs-api/**`, `tide-vfs-*/**` | S0 | performance Ph1 |
| P07 | Async/background palette file index + cap + watcher-invalidate | `tide-walker-*/**`, `tide-search*/**` | S0 | performance Ph1 |
| P08 | HTML partial-rendering tokenizer (tolerant parser → neutral tree) | `tide-markdown-pulldown/src/html.rs` | S0 | badges §3 |
| P09 | Badge fetcher: `tide-badge-api` trait + `tide-badge-curl` (argv builder, `--max-redirs 0`, serde_json, 64 KiB cap, sanitiser) | `crates/features/tide-badge-api/**`, `…/tide-badge-curl/**` (new) | S0 | badges §4 |
| P10 | Badge disk cache (`badges.toml`, atomic write, TTL, SWR, caps) | `crates/core/tide-badge-cache/**` (new) | S0 | badges §4 |
| P11 | Copy-on-select logic (selection→text→clipboard trait call, chars-not-bytes status, empty-selection guard) as a pure function module | `tide-app/src/copy_select.rs` | S0 | T3 |
| P12 | Help overlay content + rendering model (Ctrl+G/F1/?; per-state hint lists) | `tide-app/src/help.rs`, `tide-render-ratatui/src/help.rs` | S0 | T3 |
| P13 | Empty-state view model + renderer (hints from Opus advice; hide after first edit) | `tide-app/src/empty_state.rs`, `tide-render-ratatui/src/empty.rs` | S0 | T3 |
| P14 | New-file / Save-As prompt state machine (`untitled.md`, `.md` auto-ext, path validation, overwrite guard) | `tide-app/src/new_file.rs` | S0 | T3 |
| P15 | No-bundled-samples guard script + CI step text (script only; CI file edit in P20) | `scripts/check-no-bundled-samples.sh` | — | T3 |

### Wave 2 — crate-internal changes in shared crates (each owns one crate; may run beside Wave 1 if worker slots free)
| ID | Package | Owns | Depends |
|---|---|---|---|
| P16 | Cheap perf fixes 2a/2e/2b (rope-direct parse, drop duplicate caches, layout cache sizing) | `tide-markdown-pulldown/src/lib.rs`, `tide-markdown-api/src/cache.rs`, `tide-layout/src/cache.rs` | S0, P01 |
| P17 | Windowed layout design spike → `docs/architecture/windowed-layout.md` + prototype behind the S0 hook in a new `tide-layout/src/window.rs` | those two files | S0, P01 |
| P18 | Render-model/layout: carry explicit span colours + `align`, `InlineKind::Badge` layout using `BadgeResolver` | `tide-layout/src/badge.rs`, `tide-layout/src/align.rs`, `tide-render-ratatui/src/spans.rs` | S0, P02 |
| P19 | HTML→document mapping (consumes P08 tree: `<p align>`, `<img>`, `<a>`, `<picture>`, tables/lists, placeholders) | `tide-markdown-pulldown/src/html_map.rs`, `tide-document` additions in new file | S0, P08 |

### Wave 3 — integration into hot files (SERIAL, one agent at a time, in this order)
| ID | Package | Touches (hot) | Merges |
|---|---|---|---|
| I1 | Wire perf: lazy explorer + background palette + clipboard-lazy init + `max_markdown_bytes` cutoff | `tide-app/{app,explorer,palette,view}.rs`, `tide-bootstrap`, `tide-cli/main.rs` | P01,P06,P07,P16 |
| I2 | Wire images: SVG/`data:` loader, alpha renderer, `FileKind::Image` preview + `p` toggle, `editor.svg_background` | `tide-app/{view,types,input}.rs`, `tide-bootstrap`, `tide-image` | P03,P04,P05 |
| I3 | Wire T3: copy-on-select (mouse Up), `Ctrl+N`/Save-As, help overlay + empty state in `view`/`input` | `tide-app/{input,mouse,edit,view}.rs` | P11,P12,P13,P14,P15 |
| I4 | Wire badges + HTML: resolver in `tide-app/badges.rs`, worker thread + cache, per-workspace mode (`workspace.toml`), `b` toggle, status hint | `tide-app/{app,view,input}.rs`, `tide-workspace`, `tide-bootstrap` | P02,P09,P10,P18,P19 |
| I5 | Windowed layout 2c/2d/2f/2g integration (if P17 spike approved) | `tide-layout/src/lib.rs`, `tide-app/view.rs` | P17,I1 |
| P20 | Docs + CI: READMEs, keymap, privacy section, dependency-rules entries, `ci.yml` step for P15, final `check-workspace.sh` | docs, README, `.github/workflows/ci.yml` | all |

Each I-package ends with the FULL gate: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `bash scripts/check-dependency-boundaries.sh`, plus first-frame bench vs. budget (alone on the machine).

## 4. Execution order
1. Preconditions (§1) — user commits fix pass; S0 agent merges.
2. Queue Wave 1 + 2 (P01–P19) through a pool of **4 workers**; each worker: create worktree → implement → scoped gates → `PKG-REPORT.md` → stop. Suggested first four: P02, P03, P06, P11 (largest, most independent).
3. Integrator merges finished `pkg/*` branches into `integration/par1` (`git merge --no-ff`, conflicts should be zero because owned files are disjoint; any conflict = bug in this plan → report).
4. Wave 3 serial I1→I5, then P20.
5. User reviews `integration/par1` → merges to `dev`.

## 5. Worktree commands (integrator or worker)
```bash
git worktree add ../tide-wt/P02 -b pkg/P02-tide-badge integration/par1
cd ../tide-wt/P02 && export CARGO_TARGET_DIR=/Users/faw7an/Documents/cs-projects/tide/target
mise exec -- cargo test -p tide-badge
# integrator, later:
git switch integration/par1 && git merge --no-ff pkg/P02-tide-badge
git worktree remove ../tide-wt/P02
```
