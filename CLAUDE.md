# CLAUDE.md — Tide

Markdown-first terminal workspace in Rust (edition 2024, toolchain pinned in
`rust-toolchain.toml`, currently 1.100.0). 38-crate Cargo workspace. The text
buffer is the source of truth; parse → document → layout → render are
revision-tagged derived views. See `README.md` for user-facing behaviour and
`AGENT.md` for the executor-agent rules.

## Commands

```bash
cargo run -p tide-cli -- samples/welcome.md      # run (dir arg roots the explorer)
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
bash scripts/check-dependency-boundaries.sh      # layering rules, must pass
bash scripts/check-workspace.sh                  # fmt + check + test + clippy (what CI runs)
```

CI (`.github/workflows/ci.yml`): fmt, check, test, clippy `-D warnings`, boundary script.

Tooling on this machine: Rust 1.100.0 via `mise` (run `mise exec -- cargo …` if
cargo isn't on PATH). `blaze` (ix.dev/blaze) is installed in `~/.blaze/bin` but
crashes with SIGILL on macOS 27.2.1 arm64 (2026-12-12), so use plain `cargo`
until that is resolved.

## Layout (`crates/<layer>/<crate>`)

| Layer | Crates |
|---|---|
| application | `tide-cli` (main loop, watcher, config layering), `tide-bootstrap` (composition root — the ONLY place providers are chosen), `tide-app` (all editor state + input handling) |
| core | `tide-types` (ByteOffset/Revision/SourceRange), `tide-text` (graphemes, width), `tide-buffer-api` + `tide-buffer-crop`, `tide-history` (undo/redo), `tide-document` (semantic blocks), `tide-session`, `tide-workspace` |
| markdown | `tide-markdown-api` + `-pulldown`, `tide-layout` (width-aware layout, 4k-line `lib.rs`), `tide-hit-test` (cell↔source), `tide-render-model`, `tide-theme`, `tide-render-ratatui` |
| features | explorer, vfs, walker (`ignore`), search (`nucleo`), syntax (`syntect`) — each `-api` + impl |
| platform | terminal (`crossterm`), watch (`notify`), clipboard (`arboard`), `tide-image` |
| extensibility | config model/toml, plugin api/host (contracts only — **no plugin code executes**) |

`tide-app` modules (each is one `impl App` block): `app` (struct/builders),
`input` (key dispatch), `mouse`, `edit` (insert/delete/save/open/reload),
`view` (`refresh` = parse+layout, status, overlays), `explorer`, `palette`,
`outline`, `find`, `session`, `workspace`, `types`.

## Invariants — do not break

- **Coordinates never mix**: source = UTF-8 byte offsets; cursor moves by
  grapheme; screen = terminal cells. Cursor/anchor must be snapped with
  `snap_to_grapheme_boundary` after any text change (`refresh` does this).
- Buffer edits go through `History` (`insert/delete/replace`) so undo works.
  `open_file` / `handle_external_change` bypass history deliberately and then
  `History::new()`.
- **Dependency rules** (`docs/architecture/dependency-rules.md`): domain crates
  never depend on provider crates; provider types never in public domain APIs;
  provider selection only in `tide-bootstrap`; new deps need a documented
  reason and are versioned in the root `[workspace.dependencies]`.
- `unsafe_code = "forbid"` workspace-wide. Never `panic = "abort"` (terminal
  restore relies on unwinding + the panic hook).
- No async runtime; threads + channels only (`docs/architecture/event-model.md`).
- Any `Err` from `App::handle_event` currently terminates the editor
  (`tide-cli/src/main.rs`, "editor error") — new fallible paths must set
  `self.status` instead of returning `Err` for recoverable failures.
- File kind: only Markdown extensions get rich rendering + editing; every other
  path is read-only plain source (`FileKind` in `tide-app/src/types.rs`).
- Modal overlays (palette / outline / find) are mutually exclusive and claim
  keys first; mouse handling for them lives in `mouse.rs`.

## Conventions

- Doc comments are thorough and explain *why*; keep them accurate when
  changing behaviour (tests in `tide-app/src/tests.rs`, 4.7k lines, assert
  behaviour documented in READMEs — update README/keymap together).
- Per-crate `README.md` is the contract for that crate; the authoritative
  keymap is `crates/application/tide-app/README.md`.
- Tests: unit tests inline; app-level tests in `tide-app/src/tests.rs`;
  vertical slice in `tide-bootstrap/tests/vertical_slice.rs`.

## Known issues

See `docs/bug-log.md` (static bug hunt, 2026-12-12). Read it before touching
`edit.rs`, `mouse.rs`, `input.rs` (Resize), or `tide-cli/src/main.rs` (loop).

## Workflow preferences (from user's global config)

- Plan first; don't implement unless asked. Never commit/push unless told to.
- No `Co-Authored-By` / "Generated with" trailers in commits or PRs.
- Ask before adding dependencies. Don't read `target`, lockfiles, `node_modules`.
- Executor handoffs go in `bridge.md` at the repo root.
