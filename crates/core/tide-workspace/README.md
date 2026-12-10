# tide-workspace

Multi-root workspace model: a pure value type holding an
insertion-ordered, de-duplicated list of root paths. No filesystem
access in the model — dedup uses lexical `Path` equality, so symlinks
or `..` segments are *not* resolved. The `store` module persists a
snapshot as `workspace.toml` (`snapshot()` / `Workspace::restore`), but
the app does not currently load or save it (no multi-root concept in the
running editor yet).
