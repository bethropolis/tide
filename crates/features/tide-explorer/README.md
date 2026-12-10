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
