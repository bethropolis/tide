//! tide-workspace: multi-root workspace model.
//!
//! A pure value type holding an insertion-ordered, de-duplicated list of
//! root paths. No filesystem access: equality/dedup use [`Path`]
//! equality, which is lexical (component-based), so `/a/b` and `/a/b/`
//! are the same root, but symlinks or `..` segments are *not* resolved.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

pub mod store;
pub use store::{
    WORKSPACE_FILE_NAME, WorkspaceStoreError, WorkspaceTomlError, default_workspace_path,
    load_restored_workspace, load_workspace_snapshot, resolve_config_dir, save_workspace_snapshot,
    workspace_path_with_config_dir, workspace_snapshot_from_toml_str,
    workspace_snapshot_to_toml_string,
};

/// A serialisation-ready snapshot of a [`Workspace`]'s roots.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct WorkspaceSnapshot {
    /// Roots in insertion order.
    #[serde(default)]
    pub roots: Vec<PathBuf>,
}

impl WorkspaceSnapshot {
    /// Returns a copy of this snapshot with roots failing `exists`
    /// removed, plus the number of roots pruned.
    ///
    /// The snapshot is first de-duplicated exactly as
    /// [`Workspace::restore`] de-duplicates it, then pruned with the
    /// same rules as [`Workspace::prune_missing`]. Snapshots produced
    /// by [`Workspace::snapshot`] are already de-duplicated, so for
    /// them this is purely the filtering step. The returned count is
    /// the number of de-duplicated roots removed by the filtering
    /// step. `self` is unchanged.
    #[must_use]
    pub fn pruned(&self, exists: impl Fn(&Path) -> bool) -> (Self, usize) {
        let mut workspace = Workspace::restore(self.clone());
        let pruned = workspace.prune_missing(exists);
        (workspace.snapshot(), pruned)
    }
}

/// A multi-root workspace: an ordered set of root paths.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Workspace {
    roots: Vec<PathBuf>,
}

impl Workspace {
    /// Creates an empty workspace.
    #[must_use]
    pub fn new() -> Self {
        Self { roots: Vec::new() }
    }

    /// Creates a workspace from `paths`, de-duplicated in first-seen order.
    #[must_use]
    pub fn with_roots(paths: impl IntoIterator<Item = impl Into<PathBuf>>) -> Self {
        let mut workspace = Self::new();
        for path in paths {
            workspace.add_root(path);
        }
        workspace
    }

    /// Adds `path` as a root. Returns `true` if it was added, `false` if
    /// an equal path was already a root.
    pub fn add_root(&mut self, path: impl Into<PathBuf>) -> bool {
        let path = path.into();
        if self.roots.contains(&path) {
            false
        } else {
            self.roots.push(path);
            true
        }
    }

    /// Removes `path` if present. Returns `true` if a root was removed.
    pub fn remove_root(&mut self, path: &Path) -> bool {
        let Some(index) = self.roots.iter().position(|root| root == path) else {
            return false;
        };
        self.roots.remove(index);
        true
    }

    /// All roots, in insertion order.
    #[must_use]
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// The first (primary) root, if any.
    #[must_use]
    pub fn primary_root(&self) -> Option<&Path> {
        self.roots.first().map(PathBuf::as_path)
    }

    /// Whether `path` is a root of this workspace.
    #[must_use]
    pub fn contains(&self, path: &Path) -> bool {
        self.roots.iter().any(|root| root == path)
    }

    /// Number of roots.
    #[must_use]
    pub fn len(&self) -> usize {
        self.roots.len()
    }

    /// Whether there are no roots.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// Removes every root for which `exists` returns `false`
    /// (e.g. a directory that no longer exists on disk) and returns
    /// the number of roots pruned.
    ///
    /// Remaining roots keep their relative order, so the primary
    /// root becomes the first surviving root (or none, if all were
    /// pruned). Pruning when every root exists is a no-op returning
    /// `0`. This method does no filesystem access itself — the
    /// predicate (typically `|p| p.exists()`) stays the caller's.
    pub fn prune_missing(&mut self, exists: impl Fn(&Path) -> bool) -> usize {
        let before = self.roots.len();
        self.roots.retain(|root| exists(root));
        before - self.roots.len()
    }

    /// Removes all roots.
    pub fn clear(&mut self) {
        self.roots.clear();
    }

    /// Index of `path` in insertion order, if it is a root.
    #[must_use]
    pub fn index_of(&self, path: &Path) -> Option<usize> {
        self.roots.iter().position(|root| root == path)
    }

    /// Moves an existing root to the front (making it primary), or
    /// inserts a new root at the front. Returns `true` if the root
    /// was newly added.
    pub fn move_to_front(&mut self, path: impl Into<PathBuf>) -> bool {
        let path = path.into();
        match self.index_of(&path) {
            Some(0) => false,
            Some(index) => {
                let root = self.roots.remove(index);
                self.roots.insert(0, root);
                false
            }
            None => {
                self.roots.insert(0, path);
                true
            }
        }
    }

    /// The longest root that lexically contains `path` (component-wise
    /// prefix match via [`Path::starts_with`]), if any.
    ///
    /// With nested roots (`/a` and `/a/b`), a path under `/a/b`
    /// resolves to `/a/b`. No filesystem access: symlinks and `..`
    /// segments are not resolved.
    #[must_use]
    pub fn root_for_path(&self, path: &Path) -> Option<&Path> {
        self.roots
            .iter()
            .filter(|root| path.starts_with(root))
            .max_by_key(|root| root.components().count())
            .map(PathBuf::as_path)
    }

    /// Whether `path` lies under (or equals) any root.
    #[must_use]
    pub fn contains_path(&self, path: &Path) -> bool {
        self.root_for_path(path).is_some()
    }

    /// `path` relative to its longest matching root, if it lies
    /// under one. An empty result means `path` is the root itself.
    #[must_use]
    pub fn relative_to_root(&self, path: &Path) -> Option<PathBuf> {
        let root = self.root_for_path(path)?;
        path.strip_prefix(root).ok().map(Path::to_path_buf)
    }

    /// Captures a serialisation-ready snapshot of this workspace.
    #[must_use]
    pub fn snapshot(&self) -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            roots: self.roots.clone(),
        }
    }

    /// Rebuilds a workspace from `snapshot`, de-duplicated in
    /// first-seen order (see [`with_roots`](Self::with_roots)).
    #[must_use]
    pub fn restore(snapshot: WorkspaceSnapshot) -> Self {
        Self::with_roots(snapshot.roots)
    }
}

impl FromIterator<PathBuf> for Workspace {
    fn from_iter<T: IntoIterator<Item = PathBuf>>(iter: T) -> Self {
        Self::with_roots(iter)
    }
}

impl Extend<PathBuf> for Workspace {
    fn extend<T: IntoIterator<Item = PathBuf>>(&mut self, iter: T) {
        for path in iter {
            self.add_root(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_dedupes_and_preserves_order() {
        let mut ws = Workspace::new();
        assert!(ws.is_empty());
        assert!(ws.add_root("/work/a"));
        assert!(ws.add_root("/work/b"));
        // Exact duplicate and trailing-slash duplicate are both rejected
        // (Path equality is component-based).
        assert!(!ws.add_root("/work/a"));
        assert!(!ws.add_root("/work/b/"));
        assert_eq!(ws.len(), 2);
        assert_eq!(
            ws.roots(),
            [PathBuf::from("/work/a"), PathBuf::from("/work/b")].as_slice()
        );
        assert_eq!(ws.primary_root(), Some(Path::new("/work/a")));
        assert!(ws.contains(Path::new("/work/b")));
        assert!(!ws.contains(Path::new("/work/c")));
    }

    #[test]
    fn with_roots_dedupes() {
        let ws = Workspace::with_roots(["/x", "/y", "/x", "/z"]);
        assert_eq!(ws.len(), 3);
        assert_eq!(ws.roots()[2], PathBuf::from("/z"));

        let collected: Workspace = [PathBuf::from("/x"), PathBuf::from("/x")]
            .into_iter()
            .collect();
        assert_eq!(collected.len(), 1);
    }

    #[test]
    fn removal() {
        let mut ws = Workspace::with_roots(["/a", "/b", "/c"]);
        assert!(ws.remove_root(Path::new("/b")));
        assert!(!ws.remove_root(Path::new("/b")));
        assert!(!ws.remove_root(Path::new("/missing")));
        assert_eq!(
            ws.roots(),
            [PathBuf::from("/a"), PathBuf::from("/c")].as_slice()
        );
        assert_eq!(ws.primary_root(), Some(Path::new("/a")));

        assert!(ws.remove_root(Path::new("/a")));
        assert_eq!(ws.primary_root(), Some(Path::new("/c")));

        ws.clear();
        assert!(ws.is_empty());
        assert_eq!(ws.primary_root(), None);
    }

    #[test]
    fn extend_dedupes() {
        let mut ws = Workspace::with_roots(["/a"]);
        ws.extend([PathBuf::from("/a"), PathBuf::from("/b")]);
        assert_eq!(ws.len(), 2);
    }

    #[test]
    fn root_for_path_picks_longest_prefix() {
        let ws = Workspace::with_roots(["/work", "/work/nested", "/other"]);
        assert_eq!(
            ws.root_for_path(Path::new("/work/nested/src/main.rs")),
            Some(Path::new("/work/nested"))
        );
        assert_eq!(
            ws.root_for_path(Path::new("/work/README.md")),
            Some(Path::new("/work"))
        );
        assert_eq!(
            ws.root_for_path(Path::new("/work")),
            Some(Path::new("/work"))
        );
        assert_eq!(
            ws.root_for_path(Path::new("/work2/file")),
            None,
            "prefix matching is component-wise, not string-wise"
        );
        assert!(ws.contains_path(Path::new("/other/x.md")));
        assert!(!ws.contains_path(Path::new("/elsewhere/x.md")));
    }

    #[test]
    fn relative_to_root() {
        let ws = Workspace::with_roots(["/work", "/work/nested"]);
        assert_eq!(
            ws.relative_to_root(Path::new("/work/nested/a/b.md")),
            Some(PathBuf::from("a/b.md"))
        );
        assert_eq!(
            ws.relative_to_root(Path::new("/work/top.md")),
            Some(PathBuf::from("top.md"))
        );
        assert_eq!(
            ws.relative_to_root(Path::new("/work")),
            Some(PathBuf::new()),
            "the root itself relativises to an empty path"
        );
        assert_eq!(ws.relative_to_root(Path::new("/nope/x")), None);
    }

    #[test]
    fn move_to_front_and_index() {
        let mut ws = Workspace::with_roots(["/a", "/b", "/c"]);
        assert_eq!(ws.index_of(Path::new("/b")), Some(1));
        assert!(!ws.move_to_front("/b"), "existing root is not newly added");
        assert_eq!(ws.primary_root(), Some(Path::new("/b")));
        assert_eq!(ws.index_of(Path::new("/a")), Some(1));
        assert!(!ws.move_to_front("/b"), "already primary");
        assert!(ws.move_to_front("/new"), "new root inserted at front");
        assert_eq!(ws.roots()[0], PathBuf::from("/new"));
        assert_eq!(ws.len(), 4);
        assert_eq!(ws.index_of(Path::new("/missing")), None);
    }

    #[test]
    fn prune_missing_removes_missing_roots_in_order() {
        let mut ws = Workspace::with_roots(["/a", "/b", "/c"]);

        assert_eq!(ws.prune_missing(|p| p != Path::new("/b")), 1);
        assert_eq!(
            ws.roots(),
            [PathBuf::from("/a"), PathBuf::from("/c")].as_slice()
        );
        assert_eq!(ws.primary_root(), Some(Path::new("/a")));

        // Pruning the primary root promotes the first survivor.
        assert_eq!(ws.prune_missing(|p| p != Path::new("/a")), 1);
        assert_eq!(ws.primary_root(), Some(Path::new("/c")));
    }

    #[test]
    fn prune_missing_noop_when_all_exist_and_all_pruned() {
        let mut ws = Workspace::with_roots(["/a", "/b"]);
        let before = ws.clone();
        assert_eq!(ws.prune_missing(|_| true), 0);
        assert_eq!(ws, before);

        assert_eq!(ws.prune_missing(|_| false), 2);
        assert!(ws.is_empty());
        assert_eq!(ws.primary_root(), None);
        assert_eq!(Workspace::restore(ws.snapshot()), ws);
    }

    #[test]
    fn snapshot_pruned_matches_live_prune_and_round_trips() {
        let ws = Workspace::with_roots(["/a", "/b", "/c"]);
        let snapshot = ws.snapshot();

        let (pruned, count) = snapshot.pruned(|p| p != Path::new("/b"));

        assert_eq!(count, 1);
        assert_eq!(pruned.roots, [PathBuf::from("/a"), PathBuf::from("/c")]);
        assert_eq!(snapshot.roots.len(), 3, "pruned is pure");

        let mut live = ws;
        assert_eq!(live.prune_missing(|p| p != Path::new("/b")), count);
        assert_eq!(live.snapshot(), pruned);
        assert_eq!(Workspace::restore(pruned), live);
    }

    #[test]
    fn snapshot_restore_dedupes() {
        let ws = Workspace::with_roots(["/a", "/b"]);
        let snapshot = ws.snapshot();
        assert_eq!(snapshot.roots, ws.roots());
        assert_eq!(Workspace::restore(snapshot), ws);

        let restored = Workspace::restore(WorkspaceSnapshot {
            roots: vec![
                PathBuf::from("/x"),
                PathBuf::from("/x"),
                PathBuf::from("/y/"),
            ],
        });
        assert_eq!(
            restored.roots(),
            [PathBuf::from("/x"), PathBuf::from("/y")].as_slice(),
            "trailing-slash duplicate collapses via Path equality"
        );
    }

    #[test]
    fn sibling_prefix_name_is_not_contained() {
        let ws = Workspace::with_roots(["/work", "/work/nested"]);
        // Component-wise matching: a sibling whose name merely
        // shares a string prefix with a root is outside it.
        assert!(!ws.contains_path(Path::new("/work2/file")));
        assert!(!ws.contains_path(Path::new("/work-other/file")));
        assert!(!ws.contains_path(Path::new("/wor")));
        assert_eq!(ws.root_for_path(Path::new("/work2/file")), None);
        assert_eq!(ws.relative_to_root(Path::new("/work2/file")), None);
        assert_eq!(ws.relative_to_root(Path::new("/work-other")), None);
        // The roots themselves (and their exact nested root) contain.
        assert!(ws.contains_path(Path::new("/work")));
        assert!(ws.contains_path(Path::new("/work/nested")));
        assert_eq!(
            ws.relative_to_root(Path::new("/work/nested")),
            Some(PathBuf::new()),
            "the longest matching root itself relativises to empty"
        );
    }

    #[test]
    fn root_for_path_longest_prefix_regardless_of_insertion_order() {
        // Nested root inserted first must still win over its parent.
        let ws = Workspace::with_roots(["/work/nested", "/work", "/other"]);
        assert_eq!(
            ws.root_for_path(Path::new("/work/nested/src/main.rs")),
            Some(Path::new("/work/nested"))
        );
        assert_eq!(
            ws.relative_to_root(Path::new("/work/nested/src/main.rs")),
            Some(PathBuf::from("src/main.rs"))
        );

        // Three levels deep, shuffled: the deepest matching root wins.
        let ws = Workspace::with_roots(["/a/b/c", "/a", "/a/b"]);
        assert_eq!(
            ws.root_for_path(Path::new("/a/b/c/d/e.md")),
            Some(Path::new("/a/b/c"))
        );
        assert_eq!(
            ws.relative_to_root(Path::new("/a/b/d.md")),
            Some(PathBuf::from("d.md")),
            "falls back to /a/b when /a/b/c does not match"
        );
    }

    #[test]
    fn empty_workspace_and_relative_roots_are_lexical() {
        let empty = Workspace::new();
        assert_eq!(empty.root_for_path(Path::new("/anything")), None);
        assert!(!empty.contains_path(Path::new("/anything")));
        assert_eq!(empty.relative_to_root(Path::new("/anything")), None);

        // Relative roots match relatively only: no absolutising.
        let ws = Workspace::with_roots(["work"]);
        assert_eq!(
            ws.relative_to_root(Path::new("work/a.md")),
            Some(PathBuf::from("a.md"))
        );
        assert_eq!(ws.relative_to_root(Path::new("work")), Some(PathBuf::new()));
        assert_eq!(ws.relative_to_root(Path::new("/work/a.md")), None);
        assert_eq!(ws.relative_to_root(Path::new("other/a.md")), None);
        assert!(!ws.contains_path(Path::new("/work/a.md")));

        // The filesystem root contains every absolute path.
        let rooted = Workspace::with_roots(["/"]);
        assert!(rooted.contains_path(Path::new("/anything/x.md")));
        assert_eq!(
            rooted.relative_to_root(Path::new("/anything/x.md")),
            Some(PathBuf::from("anything/x.md"))
        );
    }
}
