//! tide-workspace: multi-root workspace model.
//!
//! A pure value type holding an insertion-ordered, de-duplicated list of
//! root paths. No filesystem access: equality/dedup use [`Path`]
//! equality, which is lexical (component-based), so `/a/b` and `/a/b/`
//! are the same root, but symlinks or `..` segments are *not* resolved.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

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

    /// Removes all roots.
    pub fn clear(&mut self) {
        self.roots.clear();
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
}
