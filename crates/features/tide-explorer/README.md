# tide-explorer

Pure file-tree model built from walker/VFS listings: no TUI types and no
provider types. Input is paths (typically from `tide-walker-api` or
`tide-vfs-api`); output is a nested, directories-first sorted tree of
`ExplorerNode`s under an `ExplorerTree` root. `ExpansionState` tracks
which directories are collapsed or expanded: `expand_to_path(tree,
path)` expands a path's ancestor directories in the tree (never the
root or above), `prune_to_tree(tree)` drops stale/non-directory
entries (returns the count removed), and `expanded_paths()` returns
an owned sorted `Vec<PathBuf>` snapshot. `flatten_visible` keeps its
`(&ExpansionState) -> Vec<ExplorerFlatEntry>` signature.
