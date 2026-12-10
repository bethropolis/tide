# tide-walker-ignore

`ignore`-crate-backed `Walker` (`IgnoreWalker`). It honours
`.gitignore` (and `.ignore` / `.git/info/exclude`) files found under the
walk root; unlike ripgrep's default, a `.git` directory is *not*
required for `.gitignore` rules to apply (`require_git(false)`). Parent
and global gitignore files are intentionally not consulted, so results
depend only on the tree under the root. Provider (`ignore`) types and
errors stay inside this crate. Entries carry `FileKind` in
`WalkEntry::kind` (a symlink is `Symlink`, not a file, unless links are
followed); a missing root yields `WalkError::NotFound`.
