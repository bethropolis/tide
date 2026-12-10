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
//!
//! The [`icons`] module maps paths to Nerd Font file/folder glyphs
//! (Devicons + Font Awesome 4.7); `folder_icon`/`file_icon` are
//! re-exported at the crate root.

#![forbid(unsafe_code)]

pub mod icons;

pub use icons::{file_icon, folder_icon};

use std::collections::{BTreeMap, HashSet};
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

impl ExplorerNode {
    /// Whether this node has no children (in this tree).
    #[must_use]
    pub fn is_leaf(&self) -> bool {
        self.children.is_empty()
    }
}

/// Expand/collapse state for an [`ExplorerTree`], keyed by node path.
///
/// Directories are collapsed unless present in this set; files are
/// always leaves. The tree root itself is not a node, so its children
/// are always visible regardless of this state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExpansionState {
    expanded: HashSet<PathBuf>,
}

impl ExpansionState {
    /// Creates an empty state (every directory collapsed).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks `path` expanded. Returns `true` if it was newly added.
    pub fn expand(&mut self, path: impl Into<PathBuf>) -> bool {
        self.expanded.insert(path.into())
    }

    /// Marks `path` collapsed. Returns `true` if it was expanded.
    pub fn collapse(&mut self, path: &Path) -> bool {
        self.expanded.remove(path)
    }

    /// Toggles `path`; returns the new expanded state.
    pub fn toggle(&mut self, path: impl Into<PathBuf>) -> bool {
        let path: PathBuf = path.into();
        if self.expanded.remove(&path) {
            false
        } else {
            self.expanded.insert(path);
            true
        }
    }

    /// Whether `path` is currently expanded.
    #[must_use]
    pub fn is_expanded(&self, path: &Path) -> bool {
        self.expanded.contains(path)
    }

    /// Collapses every directory.
    pub fn collapse_all(&mut self) {
        self.expanded.clear();
    }

    /// Expands every directory in `tree`.
    pub fn expand_all(&mut self, tree: &ExplorerTree) {
        fn walk(nodes: &[ExplorerNode], out: &mut HashSet<PathBuf>) {
            for node in nodes {
                if node.is_dir {
                    out.insert(node.path.clone());
                }
                walk(&node.children, out);
            }
        }
        walk(tree.roots(), &mut self.expanded);
    }

    /// Expands every ancestor of `path` (not `path` itself) that is a
    /// directory node in `tree`, so that flattening `tree` with this
    /// state reveals `path`.
    ///
    /// Taking the tree (rather than walking `path`'s parents to the
    /// filesystem root) keeps the invariant that the state only ever
    /// names directories of the tree it will be used with: the tree
    /// root and ancestors above it are never inserted.
    pub fn expand_to_path(&mut self, tree: &ExplorerTree, path: &Path) {
        let mut current = path.parent();
        while let Some(ancestor) = current {
            if tree.find(ancestor).is_some_and(|node| node.is_dir) {
                self.expanded.insert(ancestor.to_path_buf());
            }
            current = ancestor.parent();
        }
    }

    /// Drops every expanded path that is not a directory node in
    /// `tree` (stale entries left over from a previous tree, paths
    /// to files, paths outside the tree). Returns how many entries
    /// were removed. Call after rebuilding a tree to keep the state
    /// scoped to it.
    pub fn prune_to_tree(&mut self, tree: &ExplorerTree) -> usize {
        let before = self.expanded.len();
        self.expanded
            .retain(|path| tree.find(path).is_some_and(|n| n.is_dir));
        before - self.expanded.len()
    }

    /// Number of expanded directories.
    #[must_use]
    pub fn len(&self) -> usize {
        self.expanded.len()
    }

    /// Whether no directory is expanded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.expanded.is_empty()
    }

    /// Expanded directory paths, sorted for determinism.
    ///
    /// Returns an owned snapshot rather than the internal set, so
    /// callers cannot depend on (or mutate) the representation.
    #[must_use]
    pub fn expanded_paths(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = self.expanded.iter().cloned().collect();
        paths.sort();
        paths
    }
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

impl From<&ExplorerNode> for ExplorerFlatEntry {
    fn from(node: &ExplorerNode) -> Self {
        Self {
            name: node.name.clone(),
            path: node.path.clone(),
            depth: node.depth,
            is_dir: node.is_dir,
        }
    }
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
        // Invariant: a node with children is a directory, even if an
        // explicit entry labelled it a file (synthetic/weird inputs).
        for rel in &rel_paths {
            let mut prefix = PathBuf::new();
            let components: Vec<Component<'_>> = rel.components().collect();
            for component in components.iter().take(components.len().saturating_sub(1)) {
                prefix.push(component.as_os_str());
                if let Some(is_dir) = kinds.get_mut(&root.join(&prefix)) {
                    *is_dir = true;
                }
            }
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
                .map(|e| (e.path.clone(), e.is_dir()))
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
                out.push(ExplorerFlatEntry::from(node));
                walk(&node.children, out);
            }
        }
        let mut out = Vec::new();
        walk(&self.roots, &mut out);
        out
    }

    /// Finds the node at `path`, if present in this tree.
    #[must_use]
    pub fn find(&self, path: &Path) -> Option<&ExplorerNode> {
        // Descend component by component instead of scanning every
        // node: cost is O(depth * siblings), not O(tree).
        let rel = path.strip_prefix(&self.root).ok()?;
        let mut nodes: &[ExplorerNode] = &self.roots;
        let mut current = self.root.clone();
        let mut found: Option<&ExplorerNode> = None;
        for component in rel.components() {
            current.push(component.as_os_str());
            let node = nodes.iter().find(|node| node.path == current)?;
            found = Some(node);
            nodes = &node.children;
        }
        found
    }

    /// Returns a tree containing only nodes for which `keep` returns
    /// `true`, plus the ancestors of retained nodes (so a retained
    /// node's path from the root stays intact). A matching directory
    /// does not by itself retain its non-matching children.
    ///
    /// Order and sorting of the source tree are preserved.
    #[must_use]
    pub fn filter(&self, keep: impl Fn(&ExplorerNode) -> bool) -> Self {
        fn filter_nodes(
            nodes: &[ExplorerNode],
            keep: &dyn Fn(&ExplorerNode) -> bool,
        ) -> Vec<ExplorerNode> {
            let mut out = Vec::new();
            for node in nodes {
                let children = filter_nodes(&node.children, keep);
                if keep(node) || !children.is_empty() {
                    out.push(ExplorerNode {
                        name: node.name.clone(),
                        path: node.path.clone(),
                        depth: node.depth,
                        is_dir: node.is_dir,
                        children,
                    });
                }
            }
            out
        }
        Self {
            root: self.root.clone(),
            roots: filter_nodes(&self.roots, &keep),
        }
    }

    /// Filters to nodes whose name contains `needle`
    /// (case-insensitive), retaining ancestors of matches. An empty
    /// `needle` returns an unfiltered clone.
    #[must_use]
    pub fn filter_by_name(&self, needle: &str) -> Self {
        if needle.is_empty() {
            return self.clone();
        }
        let needle = needle.to_lowercase();
        self.filter(|node| node.name.to_lowercase().contains(&needle))
    }

    /// Pre-order flattening honouring `expansion`: children of
    /// collapsed directories are omitted. Top-level nodes are always
    /// visible.
    #[must_use]
    pub fn flatten_visible(&self, expansion: &ExpansionState) -> Vec<ExplorerFlatEntry> {
        fn walk(
            nodes: &[ExplorerNode],
            expansion: &ExpansionState,
            out: &mut Vec<ExplorerFlatEntry>,
        ) {
            for node in nodes {
                out.push(ExplorerFlatEntry::from(node));
                if node.is_dir && expansion.is_expanded(&node.path) {
                    walk(&node.children, expansion, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.roots, expansion, &mut out);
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
    // Lowercase each name once (cached key) instead of allocating on
    // every comparison. Directories first (`!is_dir` sorts false
    // before true), then case-insensitive name, then full path.
    nodes.sort_by_cached_key(|n| (!n.is_dir, n.name.to_lowercase(), n.path.clone()));
    for node in nodes {
        sort_nodes(&mut node.children);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use tide_walker_api::FileKind;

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
                    kind: FileKind::File,
                },
                WalkEntry {
                    path: root.join("apple.txt"),
                    depth: 1,
                    kind: FileKind::File,
                },
                WalkEntry {
                    path: root.join("Cherry"),
                    depth: 1,
                    kind: FileKind::Directory,
                },
            ],
        );
        let names: Vec<&str> = tree.roots().iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, vec!["Cherry", "apple.txt", "Banana.txt"]);
        assert_eq!(tree.root(), root.as_path());
    }

    fn sample_tree() -> (PathBuf, ExplorerTree) {
        let root = p("/root");
        let tree = ExplorerTree::build(
            root.clone(),
            [
                (root.join("src/main.rs"), false),
                (root.join("src/lib.rs"), false),
                (root.join("docs/guide.md"), false),
                (root.join("README.md"), false),
            ],
        );
        (root, tree)
    }

    #[test]
    fn find_locates_nested_node_and_leaf() {
        let (root, tree) = sample_tree();
        let main = tree.find(&root.join("src/main.rs")).expect("find main");
        assert_eq!(main.depth, 2);
        assert!(main.is_leaf());
        assert!(tree.find(&root.join("src")).expect("find src").is_dir);
        assert!(tree.find(&root.join("nope")).is_none());
    }

    #[test]
    fn filter_by_name_retains_ancestors_only() {
        let (root, tree) = sample_tree();
        let filtered = tree.filter_by_name("MAIN");
        // src retained as ancestor, lib.rs and docs dropped.
        assert_eq!(filtered.node_count(), 2);
        assert_eq!(filtered.roots()[0].name, "src");
        assert_eq!(filtered.roots()[0].children[0].name, "main.rs");
        assert!(filtered.find(&root.join("src/lib.rs")).is_none());
        // Empty needle is identity.
        assert_eq!(tree.filter_by_name(""), tree);
        // Predicate filter: files only (dirs retained as ancestors).
        let files = tree.filter(|n| !n.is_dir);
        assert_eq!(files.node_count(), tree.node_count());
        assert!(files.flatten().iter().all(|e| !e.is_dir || e.depth < 3));
    }

    #[test]
    fn expansion_state_controls_visible_flat_entries() {
        let (root, tree) = sample_tree();
        let mut state = ExpansionState::new();
        assert!(state.is_empty());
        // All collapsed: only top level visible.
        let flat = tree.flatten_visible(&state);
        let visible: Vec<&str> = flat.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(visible, vec!["docs", "src", "README.md"]);

        assert!(state.expand(root.join("src")));
        assert!(!state.expand(root.join("src")), "second expand is a no-op");
        let flat = tree.flatten_visible(&state);
        let visible: Vec<&str> = flat.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            visible,
            vec!["docs", "src", "lib.rs", "main.rs", "README.md"]
        );

        assert!(!state.toggle(root.join("src")));
        assert!(!state.is_expanded(&root.join("src")));

        state.expand_to_path(&tree, &root.join("docs/guide.md"));
        assert!(state.is_expanded(&root.join("docs")));
        let visible = tree.flatten_visible(&state);
        assert!(visible.iter().any(|e| e.path == root.join("docs/guide.md")));

        state.expand_all(&tree);
        assert_eq!(
            tree.flatten_visible(&state).len(),
            tree.node_count(),
            "expand_all must reveal every node"
        );
        state.collapse_all();
        assert!(state.is_empty());
        assert!(!state.collapse(&root.join("src")));
    }

    #[test]
    fn empty_tree() {
        let tree = ExplorerTree::new("/nowhere");
        assert!(tree.is_empty());
        assert_eq!(tree.node_count(), 0);
        assert!(tree.flatten().is_empty());
    }

    fn deep_tree() -> (PathBuf, ExplorerTree) {
        let root = p("/root");
        let tree = ExplorerTree::build(
            root.clone(),
            [
                (root.join("a/b/c/deep.txt"), false),
                (root.join("a/b/mid.txt"), false),
                (root.join("a/top.txt"), false),
                (root.join("other.txt"), false),
            ],
        );
        (root, tree)
    }

    fn visible_names(tree: &ExplorerTree, state: &ExpansionState) -> Vec<String> {
        tree.flatten_visible(state)
            .iter()
            .map(|e| e.path.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn deep_expand_to_path_reveals_only_that_branch() {
        let (root, tree) = deep_tree();
        let deep = root.join("a/b/c/deep.txt");
        let mut state = ExpansionState::new();

        state.expand_to_path(&tree, &deep);
        // Every ancestor directory is expanded, but the file itself and
        // unrelated branches are not.
        assert!(state.is_expanded(&root.join("a")));
        assert!(state.is_expanded(&root.join("a/b")));
        assert!(state.is_expanded(&root.join("a/b/c")));
        assert!(!state.is_expanded(&deep));
        assert!(!state.is_expanded(&root.join("other.txt")));

        let visible = visible_names(&tree, &state);
        assert!(
            visible.contains(&deep.to_string_lossy().into_owned()),
            "deep file must be visible: {visible:?}"
        );
        // Ancestors are visible; nothing outside the a/ branch appears
        // below the top level.
        assert!(visible.contains(&root.join("a/b/mid.txt").to_string_lossy().into_owned()));
        assert!(visible.contains(&root.join("other.txt").to_string_lossy().into_owned()));
        let at_depth_deeper_than_1 = |path: &str| {
            PathBuf::from(path)
                .strip_prefix(&root)
                .expect("under root")
                .components()
                .count()
                > 1
        };
        assert!(
            visible.iter().all(|v| !at_depth_deeper_than_1(v)
                || v.starts_with(&root.join("a").to_string_lossy().into_owned())),
            "{visible:?}"
        );
    }

    #[test]
    fn deep_flatten_visible_respects_collapsed_subtree() {
        let (root, tree) = deep_tree();
        let mut state = ExpansionState::new();

        // Expanding only the first level reveals a/'s direct children,
        // but the collapsed a/b subtree stays hidden.
        state.expand(root.join("a"));
        let visible = visible_names(&tree, &state);
        assert!(visible.contains(&root.join("a/b").to_string_lossy().into_owned()));
        assert!(visible.contains(&root.join("a/top.txt").to_string_lossy().into_owned()));
        assert!(!visible.contains(&root.join("a/b/c/deep.txt").to_string_lossy().into_owned()));
        assert!(!visible.contains(&root.join("a/b/mid.txt").to_string_lossy().into_owned()));

        // Opening a/b but not a/b/c reveals mid.txt, still not deep.txt.
        state.expand(root.join("a/b"));
        let visible = visible_names(&tree, &state);
        assert!(visible.contains(&root.join("a/b/mid.txt").to_string_lossy().into_owned()));
        assert!(!visible.contains(&root.join("a/b/c/deep.txt").to_string_lossy().into_owned()));

        // Collapsing a/b again hides its whole subtree even though a
        // remains expanded.
        assert!(state.collapse(&root.join("a/b")));
        let visible = visible_names(&tree, &state);
        assert!(!visible.contains(&root.join("a/b/mid.txt").to_string_lossy().into_owned()));

        // expand_all then collapse_all round-trips on the deep tree.
        state.expand_all(&tree);
        assert_eq!(tree.flatten_visible(&state).len(), tree.node_count());
        state.collapse_all();
        assert!(state.is_empty());
        let visible = visible_names(&tree, &state);
        assert_eq!(visible.len(), tree.roots().len(), "{visible:?}");
    }

    #[test]
    fn expand_to_path_never_inserts_root_or_above_and_prune_scopes_state() {
        let (root, tree) = sample_tree();
        let mut state = ExpansionState::new();
        state.expand_to_path(&tree, &root.join("src/main.rs"));
        // Only `src` (a tree dir below the root) is inserted: not the
        // root, not "/" or any ancestor above the tree.
        assert_eq!(state.expanded_paths(), vec![root.join("src")]);
        assert!(!state.is_expanded(&root));
        assert!(!state.is_expanded(Path::new("/")));

        // Stale/file/outside entries are pruned, valid ones kept.
        state.expand(root.join("README.md"));
        state.expand(p("/elsewhere"));
        state.expand(root.join("docs"));
        assert_eq!(state.prune_to_tree(&tree), 2);
        assert_eq!(
            state.expanded_paths(),
            vec![root.join("docs"), root.join("src")]
        );
        // Pruning again is a no-op.
        assert_eq!(state.prune_to_tree(&tree), 0);
    }

    #[test]
    fn explicit_file_with_children_is_promoted_to_directory() {
        let root = p("/root");
        let tree = ExplorerTree::build(
            root.clone(),
            [(root.join("a"), false), (root.join("a/b.txt"), false)],
        );
        let a = tree.find(&root.join("a")).expect("a node");
        assert!(a.is_dir, "a node with children must be a directory");
        assert_eq!(a.children.len(), 1);
    }

    #[test]
    fn deep_find_filter_and_missing_paths() {
        let (root, tree) = deep_tree();
        let deep = root.join("a/b/c/deep.txt");

        // find() reaches implicit deep directories and files.
        let node = tree.find(&deep).expect("find deep file");
        assert_eq!(node.depth, 4);
        assert!(node.is_leaf());
        let dir = tree.find(&root.join("a/b/c")).expect("find deep dir");
        assert!(dir.is_dir);
        assert_eq!(dir.children.len(), 1);
        // The root itself is not a node, and paths outside the tree miss.
        assert!(tree.find(&root).is_none());
        assert!(tree.find(&p("/elsewhere/deep.txt")).is_none());
        assert!(tree.find(&root.join("a/b/c/deep.txt/extra")).is_none());
        assert!(tree.find(&root.join("a/missing.txt")).is_none());

        // Filtering to the deep file retains the whole ancestor chain
        // (and nothing else).
        let filtered = tree.filter_by_name("deep");
        assert_eq!(filtered.node_count(), 4, "{filtered:?}");
        assert!(filtered.find(&deep).is_some());
        assert!(filtered.find(&root.join("a/top.txt")).is_none());
        assert!(filtered.find(&root.join("a/b/mid.txt")).is_none());
        assert!(filtered.find(&root.join("other.txt")).is_none());
        // Ancestor depths are preserved in the filtered tree.
        assert_eq!(filtered.find(&root.join("a/b")).expect("a/b").depth, 2);
    }
}
