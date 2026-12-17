# bridge.md — Syntax coverage, tabs, scrollbar fix

> **Done (2026-12-17):** A, B, C implemented by Claude Code (see the implementation notes in the plan). Gates green: fmt, clippy, 1492 tests, boundaries. Not committed. Open item: C9, session restore of open tabs. Needs a visual check in a real terminal.

## 1. Target Agent & Task Name
**Executor:** OpenCode (or Codex). **Task:** A scrollbar fix, B syntax coverage, C multi-file tabs. Do them in that order, one commit-ready change set each; stop and report after each.

## 2. Plan Reference
`docs/plans/syntax-tabs-scrollbar.md` (checklists with exact files). Previous handoff (chrome polish, done): `docs/plans/bridge-chrome-polish.md`.

## 3. Files to Create / Modify
- A: `crates/markdown/tide-render-ratatui/src/draw.rs` (`draw_scrollbar` plus tests).
- B: `crates/features/tide-syntax-syntect/src/{lib,config}.rs`, its README, root `README.md`; the root `Cargo.toml` only if the user approves `two-face`.
- C: `crates/application/tide-app/src/{app,types,edit,input,mouse,view,explorer,palette,session}.rs`, `crates/markdown/tide-render-model/src/lib.rs` (tab row geometry), `tide-render-ratatui/src/draw.rs`, `tide-theme/src/{theme,style_name}.rs`, `tide-session`, `tide-app/README.md`, `README.md`, new tests.

## 4. Constraints & Edge Cases
- **Ask the user before adding any dependency** (B option 1 needs an explicit yes). Dependency rules: provider types stay out of public domain APIs; versions go in root `[workspace.dependencies]`.
- The working tree has large uncommitted WIP in many of these files. Build on it; do not reset, checkout or stash.
- Invariants: buffer edits go through `History`; `open_file` and `handle_external_change` deliberately bypass history, then `History::new()`. Cursor snapping after text changes. Any `Err` from `App::handle_event` kills the editor, so set `self.status` for recoverable failures.
- Read `docs/bug-log.md` before touching `edit.rs`, `mouse.rs`, `input.rs`.
- All colours via semantic theme style names. Widths are terminal cells.
- The tab strip changes shared row geometry; every row/hit-test caller must use the shared helpers.

## 5. Verification & Tests to Run
```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
bash scripts/check-dependency-boundaries.sh
cargo run -p tide-cli -- samples/welcome.md   # open two files, switch tabs, scroll to the end, check the thumb
```

## 6. Git & Remote State
- Branch: `dev`, tracking `origin/dev` (https://github.com/bethropolis/tide.git).
- Pushed commits (oldest first): `deeaa1c` feat: multi-file tabs, expanded syntax coverage, terminal graphics, scrollbar fix (includes sidebar-top alignment via `sidebar_rows()` and 2-row bottom scroll pad via `App::max_scroll()`); then `fix(app): align sidebar under tab bar and pad document bottom` (test expectation updates + this file).
- Uncommitted/staged files after push: none.
- Next steps: `git fetch origin && git status -sb` to confirm `dev` is level with `origin/dev`; continue work on `dev`. Run the Section 5 verification commands before any further push.
