# AGENT.md — instructions for coding agents (OpenCode / Codex / Claude)

Project: **Tide**, a Markdown-first terminal editor in Rust. Read `CLAUDE.md`
for architecture, invariants and commands; this file is the working contract.

## Ground rules

1. Read `bridge.md` (repo root) first if present — it is the task contract.
2. Never commit or push unless the task says so. No `Co-Authored-By` or
   "Generated with …" trailers.
3. Ask before adding any dependency; if approved, add it to the root
   `[workspace.dependencies]` and document the reason.
4. Respect crate layering. Run `bash scripts/check-dependency-boundaries.sh`.
5. Don't touch `Cargo.lock`, `target/`, `node_modules`, or `docs/architecture/*`
   unless the task requires it.
6. Keep READMEs and doc comments in sync with behaviour (tests assert them).

## Before finishing, all must pass

```bash
cargo fmt --all -- --check
cargo check --workspace
cargo test --workspace            # blaze test once blaze runs on this machine
cargo clippy --workspace --all-targets -- -D warnings
bash scripts/check-dependency-boundaries.sh
```

## Where things live

- Input / keymap: `crates/application/tide-app/src/input.rs`, README keymap in
  `crates/application/tide-app/README.md` and root `README.md` (keep both).
- Editing, save, open, reload: `tide-app/src/edit.rs`.
- Parse+layout pipeline: `tide-app/src/view.rs::refresh` → `tide-markdown-pulldown`
  → `tide-document` → `tide-layout` → `tide-render-model` → `tide-render-ratatui`.
- Mouse/hit-test: `tide-app/src/mouse.rs`, `tide-hit-test`.
- Main loop, watcher, session save: `tide-cli/src/main.rs`.
- Provider wiring: `tide-bootstrap/src/lib.rs` only.

## Rules of thumb

- Recoverable failures (I/O, bad file) → set `app.status`, return
  `Ok(Action::Redraw)`. Returning `Err` from `handle_event` quits the editor.
- After any buffer mutation outside `History`, reset history and call `refresh()`.
- Any new modal state must be cleared/validated wherever `open_file` or an
  external reload replaces the buffer (stale offsets).
- Add a regression test in `tide-app/src/tests.rs` for every bug fixed; name it
  after the bug-log ID (e.g. `bug_b01_open_error_does_not_quit`).

## Known bugs

`docs/bug-log.md` lists open findings with IDs, severity and suggested fixes.
Mark an entry **FIXED (commit/PR)** there when you resolve it.
