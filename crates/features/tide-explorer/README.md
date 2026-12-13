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
`expand_ancestors(root, path)` is the lexical counterpart of
`expand_to_path`: it inserts every proper ancestor strictly under
`root` whether or not a (lazy) tree contains the node yet, never the
root or `path` itself.

## Lazy directory state

Every node carries `load_state: NodeLoadState`
(`Unloaded | Loading { request_id } | Loaded { truncation } |
Error { message }`; files carry inert `Loaded/Complete`).
`build`/`from_walk_entries` are full snapshots (directories
`Loaded/Complete`, so existing trees flatten exactly as before);
`from_dir_entries` and the single-level
`from_listing(root, entries, truncation)` mark directory children
`Unloaded`. `DirListing { entries: Vec<ListingEntry>, truncation }`
is the lister's output unit (`DirTruncation::Truncated { omitted }`,
`None` = count unknown), and `sort_listing_entries` sorts it with the
tree's directories-first key (sort before truncating).

Transitions are path-keyed on `ExplorerTree` (the root itself is
addressed by passing `root()`): `begin_loading(path, id)` starts a
listing from `Unloaded`/`Error`/`Loaded` and dedupes while `Loading`;
`invalidate(path, id)` supersedes an in-flight id (the stale result
is dropped); `invalidate_to_unloaded(path)` drops a directory back
to `Unloaded`, clearing its children, without starting a listing.
`apply_listing(path, id, &listing)` / `fail_listing(path, id, msg)`
succeed only when `id` matches the node's pending id — stale
completions return `false` and change nothing. `load_state(path)`,
`root_truncation()`, `root_loading_id()` and `loaded_dirs()` (root +
every `Loaded`/`Loading`/`Error` directory, pre-order) report state.
Below an `Unloaded` directory, `find` simply does not find children
yet.

`flatten_visible` emits synthetic rows (`ExplorerFlatEntry.kind`:
`Loading` / `Error { message }` / `Truncated { omitted }`, versus
`Node` for real nodes; `From<&ExplorerNode>` sets `Node`) under
expanded directories by state: `Loaded` children then a truncation
trailer, `Loading` stale children then a `Loading` row, `Error`
stale children then an `Error` row, expanded `Unloaded` a `Loading`
row only; collapsed directories show no synthetic row. A truncated
root adds a trailer after all roots (`path` = root, depth 1).
Synthetic rows share the parent path with `is_dir: false`, so
index-based selection keeps working; consumers match on `kind`
rather than parsing `name`. `flatten()` remains the
materialised-nodes view (real nodes only).

## Icons (`icons` module)

`icons::folder_icon(expanded: bool) -> char` and
`icons::file_icon(path: &Path) -> char` (also re-exported at the crate
root as `tide_explorer::folder_icon` / `tide_explorer::file_icon`) map
explorer entries to single-char Nerd Font glyphs. The app decides a
directory's expanded state (e.g. via `ExpansionState::is_expanded`) and
passes it to `folder_icon`; `file_icon` is by special filename first
(`Cargo.toml`/`Cargo.lock`, Docker/compose files, `.gitignore` &
friends, `LICENSE*`, `Makefile`/`GNUmakefile`, `README*`), then by
lowercased extension (case-insensitive), else a default file glyph.

Glyph sets/sources (transcribed constants, each doc-commented in
`src/icons.rs`): Devicons from the Nerd Fonts v3.5.1 patcher file
`i_dev.sh` (U+E700 range; `dev-c` is an alias of `dev-c_lang`, U+E771),
and the Font Awesome 4.7 legacy range present in all Nerd Fonts
(folders, generic file/text/code/image/pdf/archive/audio/video,
cog/lock/book/database). No dependencies beyond `std`.

**Requirement:** rendering these glyphs needs a Nerd Font in the
terminal; with any other font they appear as placeholder boxes.
