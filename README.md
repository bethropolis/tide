# Tide

A lightweight, Markdown-first terminal workspace for writing, organising, and working alongside
AI agents.

## Decisions
- Rust 2024 / Rust 1.100.1
- Hybrid Markdown editing, GFM dialect
- crop behind `tide-buffer-api`
- pulldown-cmark behind `tide-markdown-api`
- Syntect behind `tide-syntax-api`
- Ratatui presentation, Crossterm terminal I/O
- Multiple project roots
- Runtime-independent plugin contracts; runtime deferred

This is an architecture scaffold, not a finished editor. Start with the open-Markdown → buffer →
parse → semantic document → layout → render → edit → save vertical slice.

See `AGENTS.md` and `docs/architecture/`.
