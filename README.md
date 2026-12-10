# Tide

A lightweight, Markdown-first terminal workspace for writing, organising, and working alongside
AI agents.

Tide's defining experience is **hybrid Markdown editing**: Markdown renders beautifully by
default, the underlying source stays directly editable, and syntax is revealed contextually
around the cursor. The text buffer is always the canonical source; parsing, layout, and
rendering are revision-tagged derived views, so editing never lossily rewrites your document.

## Running

```bash
cargo run -p tide-cli -- path/to/note.md   # or: cargo build -p tide-cli, then ./target/debug/tide <file>
cargo test --workspace                    # all tests
cargo clippy --workspace --all-targets -- -D warnings
bash scripts/check-dependency-boundaries.sh
```

Requires Rust 1.100.0 (pinned in `rust-toolchain.toml`), edition 2024.

## Controls (conventional, non-modal)

| Key | Action |
|---|---|
| Typing, Enter, Tab | Insert text |
| Arrow keys, Home/End, PgUp/PgDn | Move cursor (grapheme- and visual-line-aware) |
| Backspace / Delete | Delete grapheme before / after cursor |
| Ctrl+S | Save |
| Ctrl+Q or Esc | Quit |
| Ctrl+Z / Ctrl+Y (or Ctrl+Shift+Z) | Undo / redo |
| Shift+arrows/Home/End/PgUp/PgDn, Ctrl+A | Extend selection / select all |
| Typing, Backspace, Delete (with a selection) | Replace / delete the selection |
| Ctrl+C / Ctrl+X / Ctrl+V | Copy / cut / paste selection (system clipboard when available, else internal buffer) |

## Architecture decisions

- Rust 2024 / Rust 1.100.0, 37-crate Cargo workspace (see `docs/architecture/project-architecture.md`)
- Hybrid Markdown editing, GFM dialect (`pulldown-cmark` behind `tide-markdown-api`)
- `crop` rope behind `tide-buffer-api`; undo/redo with transactions in `tide-history`
- Ratatui presentation, Crossterm terminal I/O; providers wired only in `tide-bootstrap`
- Syntect syntax highlighting, `ignore` file walking, `nucleo` fuzzy search,
  `notify` watching, `arboard` clipboard — each behind a Tide-owned API crate
- Multiple project roots (`tide-workspace`/`tide-session`), TOML configuration
  (`tide-config-model`/`tide-config-toml`)
- Plugin API/host are runtime-independent contracts (capability-enforced);
  no scripting runtime, no LSP, no async runtime in the initial scope
- CLI parsing via `usage-rs`

## Status

Working vertical slice: open a Markdown file → buffer → GFM parse → semantic document →
width-aware layout → Ratatui render → edit (with contextual source reveal) → save.
Provider crates for search, syntax, VFS/walking/explorer, watching, clipboard, and
configuration are implemented and tested behind their APIs; wiring them into the
interactive UI (explorer panel, fuzzy palette, live watch/clipboard/config) is next.
The legacy Go editor is frozen at v1.4.0 on the `v1` branch.

See `AGENTS.md` and `docs/architecture/`.
