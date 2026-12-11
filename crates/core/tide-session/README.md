# tide-session

Open-document / session state model: a pure value type (`Session`)
tracking the set of open paths in first-opened order, the
most-recently-used order, and the active path, plus per-document view
state (`DocumentViewState`). The `store` module persists it as
`session.toml` (`load_session` / `save_session`, `snapshot()` /
`Session::restore`) under the config directory.

Writes (`save_session`) are atomic-ish (temporary sibling file in the
same directory, renamed over the target), but there is no lock, so
concurrent saves are last-writer-wins. A symlinked target path is
written through to its target (the link is preserved) and an existing
file's Unix permissions are carried over to the replacement; other
hard links to the old file are not updated (the rename replaces the
directory entry, as with any atomic-write-by-rename).

## View-state coordinates and on-disk compatibility

`DocumentViewState::cursor_byte` / `anchor_byte` are
`tide_types::ByteOffset`s (select with `ByteOffset(n)`, `::from_usize(n)`,
or `n.into()`); `scroll_line` is a plain zero-based `usize` line index.
`selection_range()` returns the ordered `SourceRange` when an anchor is set.

`ByteOffset` is serde-transparent, so the TOML shape is unchanged from the
pre-typed format: `cursor_byte = 42` (a bare integer) in existing
`session.toml` files still loads, and new files write the same shape.
**No migration is needed for existing session files.** Missing
cursor/anchor/scroll fields default (`0` / `None` / `0`); a `path` is
required per view entry. Values are not clamped on load — the editor
snaps cursor/anchor to grapheme boundaries and clamps to the buffer
(`ByteOffset::clamped_to_len`) on restore.
