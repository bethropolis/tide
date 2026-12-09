//! tide-explorer: pure file-tree model built from walker/VFS listings.
//!
//! No TUI types and no provider types: input is paths (typically from
//! `tide-walker-api` or `tide-vfs-api`) and output is a nested,
//! directories-first sorted tree of [`ExplorerNode`]s.
//!
//! Depth convention (shared with `tide-walker-api`): depth is the number
//! of path components relative to the tree root, so direct children of
//! the root are depth `1`. The root itself is represented by
//! [`ExplorerTree::root`], not by a node.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use tide_vfs_api::DirEntry;
use tide_walker_api::WalkEntry;

/// One node of an [`ExplorerTree`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplorerNode {
    /// Final component of `path`, lossily converted to `String`.
    pub name: String,
    /// Full path of this node (as supplied, or synthesised for implicit
    /// intermediate directories; see [`ExplorerTree::build`]).
    pub path: PathBuf,
    /// Depth relative to the tree root (direct children are `1`).
    pub depth: usize,
    /// Whether this node is a directory.
    pub is_dir: bool,
    /// Child nodes, sorted directories-first by name.
    pub children: Vec<ExplorerNode>,
}

/// A flattened [`ExplorerNode`] (pre-order), without children.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplorerFlatEntry {
    /// Final component of `path`, lossily converted to `String`.
    pub name: String,
    /// Full path of this entry.
    pub path: PathBuf,
    /// Depth relative to the tree root (direct children are `1`).
    pub depth: usize,
    /// Whether this entry is a directory.
    pub is_dir: bool,
}

/// A rooted file tree: the root path plus its top-level nodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplorerTree {
    root: PathBuf,
    roots: Vec<ExplorerNode>,
}

impl ExplorerTree {
    /// Creates an empty tree rooted at `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            roots: Vec::new(),
        }
    }

    /// Builds a tree from `(path, is_dir)` pairs under `root`.
    ///
    /// Entries equal to `root` itself or outside `root` are skipped.
    /// Duplicate paths are de-duplicated (the last occurrence wins).
    /// Intermediate directories implied by a path (for example `src` for
    /// `src/main.rs` when no `src` entry was supplied) are synthesised
    /// as directory nodes, unless an explicit entry says otherwise.
    /// The result is sorted directories-first, then by name
    /// (case-insensitive, with the full path as tie-breaker).
    #[must_use]
    pub fn build(
        root: impl Into<PathBuf>,
        entries: impl IntoIterator<Item = (PathBuf, bool)>,
    ) -> Self {
        let root = root.into();
        // Explicit entries first (last wins), then implicit ancestors.
        let mut kinds: BTreeMap<PathBuf, bool> = BTreeMap::new();
        let mut rel_paths: Vec<PathBuf> = Vec::new();
        for (path, is_dir) in entries {
            let Ok(rel) = path.strip_prefix(&root) else {
                continue;
            };
            if rel.as_os_str().is_empty() {
                continue;
            }
            if kinds.insert(path.clone(), is_dir).is_none() {
                rel_paths.push(rel.to_path_buf());
            }
        }
        // Synthesise implicit ancestor directories, without overwriting
        // explicit entries.
        let mut implicit: Vec<PathBuf> = Vec::new();
        for rel in &rel_paths {
            let mut prefix = PathBuf::new();
            let components: Vec<Component<'_>> = rel.components().collect();
            // All components except the last are ancestors.
            for component in components.iter().take(components.len().saturating_sub(1)) {
                prefix.push(component.as_os_str());
                let full = root.join(&prefix);
                if !kinds.contains_key(&full) {
                    implicit.push(full);
                }
            }
        }
        for path in implicit {
            kinds.entry(path).or_insert(true);
        }

        let mut tree = Self {
            root: root.clone(),
            roots: Vec::new(),
        };
        // Insert shallowest first so parents exist before children.
        let mut paths: Vec<&PathBuf> = kinds.keys().collect();
        paths.sort_by_key(|p| p.components().count());
        for path in paths {
            let is_dir = kinds[path];
            tree.insert(&root, path.clone(), is_dir);
        }
        sort_nodes(&mut tree.roots);
        tree
    }

    /// Builds a tree from [`WalkEntry`] values produced for `root`.
    #[must_use]
    pub fn from_walk_entries(root: impl Into<PathBuf>, entries: &[WalkEntry]) -> Self {
        Self::build(
            root,
            entries
                .iter()
                .map(|e| (e.path.clone(), e.is_dir))
                .collect::<Vec<_>>(),
        )
    }

    /// Builds a (single-level) tree from [`DirEntry`] values listed under
    /// `root` with `tide-vfs-api`.
    #[must_use]
    pub fn from_dir_entries(root: impl Into<PathBuf>, entries: &[DirEntry]) -> Self {
        Self::build(
            root,
            entries
                .iter()
                .map(|e| (e.path.clone(), e.is_dir()))
                .collect::<Vec<_>>(),
        )
    }

    fn insert(&mut self, root: &Path, path: PathBuf, is_dir: bool) {
        let Ok(rel) = path.strip_prefix(root) else {
            return;
        };
        let depth = rel.components().count();
        if depth == 0 {
            return;
        }
        let node = ExplorerNode {
            name: path.file_name().map_or_else(
                || path.to_string_lossy().into_owned(),
                |n| n.to_string_lossy().into_owned(),
            ),
            path: path.clone(),
            depth,
            is_dir,
            children: Vec::new(),
        };
        insert_into(&mut self.roots, root, &path, node);
    }

    /// The root path this tree was built for.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Top-level nodes (direct children of the root), directories-first.
    #[must_use]
    pub fn roots(&self) -> &[ExplorerNode] {
        &self.roots
    }

    /// Whether the tree has no nodes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// Total number of nodes in the tree, including nested ones.
    #[must_use]
    pub fn node_count(&self) -> usize {
        fn count(nodes: &[ExplorerNode]) -> usize {
            nodes.iter().map(|n| 1 + count(&n.children)).sum()
        }
        count(&self.roots)
    }

    /// Pre-order flattening of the tree (parents before children, in the
    /// same directories-first order as the tree itself).
    #[must_use]
    pub fn flatten(&self) -> Vec<ExplorerFlatEntry> {
        fn walk(nodes: &[ExplorerNode], out: &mut Vec<ExplorerFlatEntry>) {
            for node in nodes {
                out.push(ExplorerFlatEntry {
                    name: node.name.clone(),
                    path: node.path.clone(),
                    depth: node.depth,
                    is_dir: node.is_dir,
                });
                walk(&node.children, out);
            }
        }
        let mut out = Vec::new();
        walk(&self.roots, &mut out);
        out
    }
}

fn insert_into(nodes: &mut Vec<ExplorerNode>, root: &Path, path: &Path, node: ExplorerNode) {
    // Find the ancestor at depth 1 (relative to root) that is this node's
    // top-level ancestor; descend from there, creating nothing: parents
    // were inserted first because insertion is shallowest-first.
    let Ok(rel) = path.strip_prefix(root) else {
        return;
    };
    let mut components = rel.components();
    let Some(first) = components.next() else {
        return;
    };
    if components.next().is_none() {
        nodes.push(node);
        return;
    }
    let parent_path = root.join(first.as_os_str());
    if let Some(parent) = nodes.iter_mut().find(|n| n.path == parent_path) {
        // Recurse with the parent as the effective root.
        insert_into(&mut parent.children, &parent.path, path, node);
    }
    // If the parent is missing the node is dropped; this cannot happen
    // through `build`, which synthesises implicit ancestors and inserts
    // shallowest-first.
}

fn sort_nodes(nodes: &mut Vec<ExplorerNode>) {
    nodes.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.path.cmp(&b.path))
        })
    });
    for node in nodes {
        sort_nodes(&mut node.children);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn tree_shape_and_directories_first_sort() {
        let root = p("/root");
        let tree = ExplorerTree::build(
            root.clone(),
            [
                (root.join("zebra.txt"), false),
                (root.join("src/main.rs"), false),
                (root.join("apple.txt"), false),
                (root.join("src/lib.rs"), false),
                (root.join("docs/guide.md"), false),
                (root.join("src/nested/deep.txt"), false),
            ],
        );

        let names: Vec<&str> = tree.roots().iter().map(|n| n.name.as_str()).collect();
        // Directories first (docs, src), then files alphabetically.
        assert_eq!(names, vec!["docs", "src", "apple.txt", "zebra.txt"]);
        assert!(tree.roots()[0].is_dir);
        assert_eq!(tree.roots()[0].depth, 1);

        let src = &tree.roots()[1];
        assert_eq!(src.name, "src");
        assert!(src.is_dir);
        assert_eq!(src.path, root.join("src"));
        let child_names: Vec<&str> = src.children.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(child_names, vec!["nested", "lib.rs", "main.rs"]);
        assert_eq!(src.children[0].depth, 2);
        assert!(src.children[0].is_dir);
        // Implicit `src` and `nested` directories were synthesised.
        assert_eq!(src.children[0].children[0].name, "deep.txt");
        assert_eq!(src.children[0].children[0].depth, 3);

        // 6 entries + implicit `docs`, `src` and `src/nested` directories.
        assert_eq!(tree.node_count(), 9);
    }

    #[test]
    fn flatten_is_preorder_with_depths() {
        let root = p("/r");
        let tree = ExplorerTree::build(
            root.clone(),
            [
                (root.join("b.txt"), false),
                (root.join("a/x.txt"), false),
                (root.join("a.txt"), false),
            ],
        );
        let flat = tree.flatten();
        let got: Vec<(&str, usize, bool)> = flat
            .iter()
            .map(|e| (e.name.as_str(), e.depth, e.is_dir))
            .collect();
        assert_eq!(
            got,
            vec![
                ("a", 1, true),
                ("x.txt", 2, false),
                ("a.txt", 1, false),
                ("b.txt", 1, false),
            ]
        );
    }

    #[test]
    fn skips_root_and_outside_entries_and_dedupes() {
        let root = p("/root");
        let tree = ExplorerTree::build(
            root.clone(),
            [
                (root.clone(), true),
                (p("/elsewhere.txt"), false),
                (root.join("a.txt"), false),
                (root.join("a.txt"), false),
            ],
        );
        assert_eq!(tree.node_count(), 1);
        assert_eq!(tree.roots()[0].name, "a.txt");
        assert!(!tree.is_empty());
    }

    #[test]
    fn explicit_dir_entry_and_case_insensitive_sort() {
        let root = p("/root");
        let tree = ExplorerTree::from_walk_entries(
            root.clone(),
            &[
                WalkEntry {
                    path: root.join("Banana.txt"),
                    depth: 1,
                    is_dir: false,
                },
                WalkEntry {
                    path: root.join("apple.txt"),
                    depth: 1,
                    is_dir: false,
                },
                WalkEntry {
                    path: root.join("Cherry"),
                    depth: 1,
                    is_dir: true,
                },
            ],
        );
        let names: Vec<&str> = tree.roots().iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, vec!["Cherry", "apple.txt", "Banana.txt"]);
        assert_eq!(tree.root(), root.as_path());
    }

    #[test]
    fn empty_tree() {
        let tree = ExplorerTree::new("/nowhere");
        assert!(tree.is_empty());
        assert_eq!(tree.node_count(), 0);
        assert!(tree.flatten().is_empty());
    }
}
