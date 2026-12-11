# tide-workspace

Multi-root workspace model: a pure value type holding an
insertion-ordered, de-duplicated list of root paths. No filesystem
access in the model — dedup uses lexical `Path` equality, so symlinks
or `..` segments are *not* resolved. The `store` module persists a
snapshot as `workspace.toml` (`snapshot()` / `Workspace::restore`); the
running editor now loads and saves it like the session: `tide-bootstrap`
restores it non-fatally, prunes roots that no longer exist, and moves
the startup explorer root to the front as primary; `tide-app` holds it
(`workspace()` / `with_workspace` / `add_workspace_root` /
`save_workspace_to`, pruned on save) and the CLI saves it on clean exit.
Limitation: the explorer tree still builds from the single startup
root alone — this is multi-root persistence, not yet a multi-tree UI.

Writes (`save_workspace_snapshot`) are atomic-ish (temporary sibling
file in the same directory, renamed over the target; the parent
directory is created if needed), but there is no lock, so concurrent
saves are last-writer-wins. A symlinked target path is written
through to its target (the link is preserved) and an existing file's
Unix permissions are carried over to the replacement; other hard
links to the old file are not updated (the rename replaces the
directory entry, as with any atomic-write-by-rename).
