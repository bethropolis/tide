# tide-explorer

Pure file-tree model built from walker/VFS listings: no TUI types and no
provider types. Input is paths (typically from `tide-walker-api` or
`tide-vfs-api`); output is a nested, directories-first sorted tree of
`ExplorerNode`s under an `ExplorerTree` root. `ExpansionState` tracks
which directories are collapsed or expanded.
