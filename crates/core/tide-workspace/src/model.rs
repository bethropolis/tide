//! Multi-root workspace model: an insertion-ordered, de-duplicated
//! list of root paths. No filesystem access: equality/dedup use [`Path`]
//! equality, which is lexical (component-based), so `/a/b` and `/a/b/`
//! are the same root, but symlinks or `..` segments are *not* resolved.

use std::path::{Path, PathBuf};

use tide_types::paths::dedup_paths;

use crate::snapshot::WorkspaceSnapshot;

/// A multi-root workspace: an ordered set of root paths.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Workspace {
    roots: Vec<PathBuf>,
    /// Per-workspace dynamic-badge policy override (`badges_mode` in
    /// `workspace.toml`, plan §4): `Some("strict")` / `Some("off")`
    /// overrides the `[badges] mode` config default; `None` means no
    /// override. Stored raw (trimmed/lowercased on set); consumers
    /// treat any other value as unset. This crate stays policy-free:
    /// it only persists the remembered choice.
    badges_mode: Option<String>,
}

impl Workspace {
    /// Creates an empty workspace.
    #[must_use]
    pub fn new() -> Self {
        Self {
            roots: Vec::new(),
            badges_mode: None,
        }
    }

    /// Per-workspace badges-mode override, if set (see the field docs).
    #[must_use]
    pub fn badges_mode(&self) -> Option<&str> {
        self.badges_mode.as_deref()
    }

    /// Sets (or clears, with `None`) the per-workspace badges-mode
    /// override. Values are trimmed and lowercased; an empty value
    /// clears the override.
    pub fn set_badges_mode(&mut self, mode: Option<&str>) {
        self.badges_mode = mode
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(|m| m.to_ascii_lowercase());
    }

    /// Creates a workspace from `paths`, de-duplicated in first-seen order
    /// (shared `dedup_paths` sanitisation).
    #[must_use]
    pub fn with_roots(paths: impl IntoIterator<Item = impl Into<PathBuf>>) -> Self {
        Self {
            roots: dedup_paths(paths.into_iter().map(Into::into)),
            badges_mode: None,
        }
    }

    /// Adds `path` as a root. Returns `true` if it was added.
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

    /// Removes every root for which `exists` returns `false` and returns
    /// the number pruned. Remaining roots keep their relative order.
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

    /// Moves an existing root to the front, or inserts a new root at the
    /// front. Returns `true` if the root was newly added.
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

    /// `path` relative to its longest matching root, if it lies under one.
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
            badges_mode: self.badges_mode.clone(),
        }
    }

    /// Rebuilds a workspace from `snapshot`, de-duplicated in first-seen
    /// order (see [`with_roots`](Self::with_roots)).
    #[must_use]
    pub fn restore(snapshot: WorkspaceSnapshot) -> Self {
        let mut workspace = Self::with_roots(snapshot.roots);
        workspace.set_badges_mode(snapshot.badges_mode.as_deref());
        workspace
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
    fn badges_mode_round_trips_through_snapshot() {
        let mut ws = Workspace::with_roots(["/a"]);
        assert_eq!(ws.badges_mode(), None);
        ws.set_badges_mode(Some(" OFF "));
        assert_eq!(ws.badges_mode(), Some("off"));
        let restored = Workspace::restore(ws.snapshot());
        assert_eq!(restored.badges_mode(), Some("off"));
        assert_eq!(restored.roots(), ws.roots());
        // Empty clears; snapshot without the field restores as None.
        ws.set_badges_mode(Some("  "));
        assert_eq!(ws.badges_mode(), None);
        ws.set_badges_mode(Some("strict"));
        ws.set_badges_mode(None);
        assert_eq!(ws.badges_mode(), None);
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
