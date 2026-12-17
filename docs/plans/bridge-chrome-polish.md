# bridge.md — Chrome polish handoff

> **Done (2026-12-17):** implemented by Claude Code; fmt, clippy, tests and boundary checks pass. Not committed. Remaining: visual check in a real terminal. Nothing for an executor to do.

## 1. Target Agent & Task Name
**Executor:** OpenCode (or Codex). **Task:** full-width padded footer, narrower document margins, compact centred help.

## 2. Plan Reference
`docs/plans/chrome-polish.md`. Order: §1 footer, §2 margins, §3 help. Run tests after each.

## 3. Files to Modify
- `crates/markdown/tide-render-model/src/{lib,overlay}.rs` — `status_rows`, new `help_box`.
- `crates/markdown/tide-render-ratatui/src/{draw,help}.rs` — footer, divider, sidebar height, help box.
- `crates/application/tide-app/src/{view,help}.rs` — margins, `HELP_ROWS`, help paging.
- Tests listed in the plan.

## 4. Constraints & Edge Cases
- The working tree has large uncommitted WIP, including several of these files. Build on it; do not reset, checkout or stash.
- `palette_box` stays unchanged. No new dependencies. No colour literals in `draw.rs`.
- Renderer and app must use the same `help_box` inputs, or paging drifts.
- Widths are terminal cells, not chars.
- Degenerate terminal sizes must not panic or underflow.

## 5. Verification & Tests to Run
```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
bash scripts/check-dependency-boundaries.sh
cargo run -p tide-cli -- samples/welcome.md   # ~180x45: Ctrl+E for sidebar, F1 for help
```

## 6. Git & Remote State
- Branch `dev`, tracking `origin/dev`; latest commit `909a263` "fix(scripts): make install.sh work on BSD/macOS and Windows shells".
- Uncommitted WIP present (see `git status --short`). Do not commit or push unless told.

Previous handoff (visual refresh, plus the open §8 perf-advice request for Codex): `docs/plans/bridge-visual-refresh.md`.
