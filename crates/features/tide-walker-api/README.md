# tide-walker-api

Tide-owned directory-traversal contract: a `Walker` yields `WalkEntry`
values for everything under a root directory, configured by
`WalkOptions`/`WalkSort`, with the Tide-owned `WalkError`. Provider
implementations (such as `tide-walker-ignore` on top of the `ignore`
crate) stay behind this contract.

`WalkEntry::kind` is a `FileKind` (re-exported from `tide-vfs-api`, so
walker and VFS entries agree); `is_file()` is strict — symlinks (even
to files) are not files. `WalkError` has a `NotFound` variant and a
total `path() -> &Path` accessor. `WalkOptions` builders
(`with_max_depth`/`with_max_entries`) take plain `usize` values.
