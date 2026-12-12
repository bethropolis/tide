# Phase 0 Baseline Refresh — 2026-12-12

Audit follow-up to `baseline-audit.md` (measured at `c1e20d2`, 2026-12-11)
per guide §12 Phase 0 tasks 5/7 and `phase0-contracts.md` §§9–10: a fresh,
measured baseline on current `dev`, plus a contract-status reconciliation
against what has actually landed. This slice changes no code, no crate
manifest, and no shared contract; it records measurements and proposes
integrator-owned doc/script updates (listed under "Proposals").

## 1. Checkout identity (this measurement)

| Item | Value |
|---|---|
| Branch / HEAD | `dev` @ `886a0cf` ("fix(integration): clippy collapsible-if in summary indicator insertion"); measured in worktree `.worktrees/phase0-baseline-refresh` on `agent/phase0-baseline-refresh`, tree clean before and after (only ignored `target/` written) |
| Toolchain | rustc/cargo 1.100.0 (unchanged from audit), edition 2024 |
| Host | Linux 7.3.6-15-omarchy x86_64, 4 cores; cargo routed through the `mbx` content cache, so wall times are warm-cache indicative. Binary/package sizes are deterministic and reproduced exactly by three other slices on this revision (see §3) |
| Workspace | 37 members (`cargo metadata --locked`: `workspace_members: 37`; resolve nodes, all edges: 226). Same count as the audit |

## 2. Verification gate on `dev` @ `886a0cf` (guide §13.1, run 2026-12-12)

| Command | Result |
|---|---|
| `cargo fmt --all -- --check` | pass |
| `cargo check --workspace --locked` | pass (exit 0) |
| `cargo test --workspace --locked` | **671 passed, 0 failed, 0 ignored** (74 `test result` suites incl. doc-tests; first run 2m14s wall, warm) |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass (exit 0) |
| `bash scripts/check-dependency-boundaries.sh` | pass ("Dependency boundaries passed.") |

`--locked` was added to every cargo invocation so measurement cannot
rewrite `Cargo.lock`; `git status` stayed clean throughout.

### Before/after vs the original audit (`c1e20d2`)

| Item | `c1e20d2` (baseline-audit §9/§1) | `886a0cf` (this refresh) |
|---|---|---|
| Tests | 582 passed, 0 failed | **671 passed, 0 failed** (+89; Phase 1–3 merges landed between the revisions) |
| fmt / clippy / boundaries | pass / pass / pass | pass / pass / pass |
| Workspace crates | 37 | 37 |
| Toolchain | 1.100.0 | 1.100.0 |
| `tide` release binary, default profile | not recorded | **8,620,736 B** (`cargo build --release -p tide-cli --locked`, 59s cargo time warm; `--help` exit 0) |
| `[profile.release]` | NOT PRESENT | still NOT PRESENT (no `profile` key in root `Cargo.toml`) |

## 3. Dependency baseline ("before" for contracts §10 experiments)

One stated method for all counts: `cargo tree --edges normal --prefix none
--locked | sort -u | wc -l` (unique package lines, normal edges only).
Other slices quote different totals because they count differently
(all-edges or unresolved-line variants); the method above is the
integrator-comparable series going forward.

| Measurement | Value on `dev` @ `886a0cf` |
|---|---|
| Workspace, normal-edge unique packages | **221** |
| `tide-cli` subtree, same method | **221** (matches the release-profile slice's recording on this revision) |
| `cargo tree -i nucleo` (normal) | `nucleo 0.5.0 → tide-search-nucleo → tide-bootstrap → tide-cli` — sole consumer confirmed |
| `cargo tree -i rayon` / `-i parking_lot` | present (via `nucleo`); §10.1 experiment pending on branch `agent/phase0-nucleo-matcher` (branch-reported: crate subtree 19 → 5) |
| `cargo tree -i image` (normal) | `image 0.25.10 → arboard 3.7.0 → tide-clipboard-arboard → tide-bootstrap → tide-cli` — sole path confirmed; §10.2 pending on `agent/phase0-arboard` |
| `cargo tree -i getopts`, `-i pulldown-cmark-escape` | both present via `pulldown-cmark 0.13.6` defaults; §10.4 pending on `agent/phase0-pulldown-features` |
| §10.3 release profile | no `[profile.release]` on dev; measurement doc in progress in worktree `.worktrees/phase0-release-profile` at measurement time (not re-measured here) |

Cross-check: the default-profile release size **8,620,736 B** reproduces
byte-exactly the "before" figures recorded independently by the arboard,
pulldown-cmark, and release-profile slices on this same revision — the
four measurements are mutually consistent.

## 4. Contract status reconciliation (`phase0-contracts.md` §§1–11 vs `dev`)

The contracts doc header still reads **PROPOSED** and its Acceptance
section says owner acceptance of §§1–11 closes Phase 0. Measured reality
on `dev` @ `886a0cf` is further along for §§1–8 and behind for §§9–10:

| § | Contract | Status on `dev` | Evidence |
|---|---|---|---|
| 1 | Mode/focus types, start mode, Esc-never-quit, Tab semantics | **LANDED** (Phase 1 merge) | `EditorMode`/`PaneFocus` in `tide-app/src/types.rs`; start mode `app.rs:135-137` (bound → Normal, unnamed → Insert, per owner decision; test `tests.rs:2386`); Insert+Esc → Normal (`input.rs:257`), Normal+Esc clears selection (`input.rs:310`) |
| 1 (open Q) | Explorer-focused printable keys | **RESOLVED in code, unresolved in doc** | Proposal adopted verbatim: non-navigation printables ignored with status hint "Explorer focused: printable keys ignored" (`tide-app/src/explorer.rs:319`); paste likewise ignored (`input.rs:181`); `hjkl` navigate. The doc's "open question" wording is stale |
| 2 | `reveal_active_block`, cursor-shape API | **LANDED** | `reveal_active_block` consumed in `tide-layout`/`tide-app/src/view.rs`; `TerminalCursorShape`/`set_cursor_shape` in `tide-terminal-api` |
| 3 | `QuoteKind`, table identity/row | **LANDED** | `tide-document/src/block.rs`, `tide-markdown-api` (integration commit `83f4718`). Block-image/details full shapes deferred to their phases by the contract itself |
| 4 | `Span.styles`/`destination`, structured sidebar rows | **LANDED**; `ImageSlot` **NOT PRESENT** (Phase 4 sketch, as contracted) | `tide-render-model/src/model.rs:26,31`; `SidebarRow` in `overlay.rs`; no `struct ImageSlot` anywhere in `crates/` |
| 5 | Buffer-inspection accessors | **LANDED** | `line_count`/`slice_around`/`line_col_at`/`grapheme_before`… in `tide-buffer-api/src/buffer.rs` (commit `f273529`), default impls + crop overrides |
| 6 | `TerminalCapabilities` shape | **LANDED** (detection is Phase 4, as contracted) | `tide-terminal-api/src/lib.rs:51` |
| 7 | §5.1 tokens, strikethrough/underline style, contrast tests | **LANDED** | `tide-theme` (commit `38ef586`); WCAG contrast test over tokens in `theme.rs` tests |
| 8 | Explorer scroll offset / width override / hover fields | **PARTIAL** | Shared width formula landed (`sidebar_width()` in render-model `overlay.rs:138`, delegated from app `explorer.rs:91`), but no app-owned `explorer_scroll_offset`, `sidebar_width: Option<u16>` override, or `explorer_hover` field exists in `tide-app` (only palette `scroll_offset`); hover moves are still ignored (`mouse.rs:41`). Phase 5 work; the "fields land Phase 0" half of §8 did not happen |
| 9 | Grapheme-width single definition | **NOT LANDED on dev** | Divergence still present: `tide-text` uses `max()` over scalars (`width.rs` `grapheme_display_width`); `tide-layout/src/spans.rs:186` and `tide-hit-test/src/lib.rs:31` each carry a verbatim `sum()` copy. Pending on branch `agent/phase0-grapheme-width` (terminal-behaviour battery in `tide-text` tests, winner = `unicode-width` string width per cluster) |
| 10 | Dependency decisions (§§10.1–10.4) | **NOT LANDED on dev** | Root manifest still: `nucleo = "0.5"`, `arboard = "3"` unconstrained, `pulldown_cmark` with default features, no `[profile.release]`. Four experiment branches exist (see §3); integrator review + root-manifest landing outstanding |
| 11 | Watcher contract | **DEFERRED by design** (Phases 5–6) | Not re-audited in this slice |

### Baseline-audit §10 discrepancy register, updated

1. Esc quits — **closed** by Phase 1 (see §1 above).
2. Workspace persistence wired — unchanged (not re-verified here).
3. Config layering wired — unchanged (not re-verified here).
4. Width divergence — **still open on dev** (§9 above); this is now the
   largest remaining Phase 0 tail item together with §10.
5. Inline HTML dropped — **closed** at token/model level by Phase 3
   merges on dev (`2181b9b` safe inline HTML subset); pixel rendering is
   Phase 4.
6. Image style absent — **closed at token level** (`IMAGE` token,
   commit `38ef586`); rendering remains Phase 4.
7. Session cursor = byte offset — NOT RE-VERIFIED in this slice.
8. Explorer selection-following window — unchanged; independent offset
   still absent (§8 above).

## 5. Proposals for the integrator (none applied in this slice)

1. **Update `phase0-contracts.md` header/Acceptance**: replace blanket
   PROPOSED with LANDED (§§1–7, §4-minus-`ImageSlot`), PARTIAL (§8),
   PENDING-BRANCH (§§9–10), DEFERRED (§11); strike the §1 explorer-
   printables open question as resolved-by-implementation with the
   `explorer.rs:319` citation. This is a shared-contract doc change —
   integrator-owned, proposed here only.
2. **Boundary script gaps** (`scripts/check-dependency-boundaries.sh` is
   integrator-owned; measured today, script itself passes): add
   `check_absent 'unicode_width::' 'tide-text'` — verified today that
   `tide-text/src/width.rs` is the only `unicode_width::` user in
   `crates/`, so the check passes immediately and locks the guide §3.2
   single-fix-point rule in. Add `nucleo_matcher::` (flagged by the
   `agent/phase0-nucleo-matcher` slice) and an `image::` check when the
   §10.2 arboard trim and/or the `tide-image` platform crate land, so
   the `image` provider cannot re-enter through a non-adapter crate.
3. **Adopt §3's counting method** (normal-edge unique lines, `--locked`)
   as the series for judging the four §10 experiments, so before/after
   numbers are comparable across slices.

## 6. Limitations

- Single host, `mbx`-cached builds: wall times indicative only; package
  counts and binary sizes deterministic and cross-checked (§3).
- This slice intentionally does not re-verify audit items 2, 3, 7 above
  or re-measure the four §10 experiments' "after" numbers; those live
  in their own branches/slices.
- Status table is a snapshot at `886a0cf` on 2026-12-12; parallel
  Phase 4 work on other branches (`integration/phase4`, `agent/p4-*`)
  will move §§4/6 further and is out of scope here.
