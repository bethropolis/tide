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

/// How the children of a directory node are known.
///
/// Files carry `Loaded { truncation: Complete }` as an inert value that
/// is never read for files; see [`ExplorerNode::load_state`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum NodeLoadState {
    /// Never listed (or invalidated before first load). No request in
    /// flight. `children` may still hold materialised entries for trees
    /// built from nested listings (see
    /// [`ExplorerTree::from_dir_entries`]); those are not shown by
    /// [`ExplorerTree::flatten_visible`] while expanded.
    #[default]
    Unloaded,
    /// A listing for this node is in flight with this request id.
    /// `children` may hold stale entries (keep-stale-while-revalidate).
    Loading {
        /// Id of the in-flight listing request. A completion whose id
        /// does not match this value is stale and dropped.
        request_id: u64,
    },
    /// `children` are the node's current listing.
    Loaded {
        /// Whether the listing is known to be incomplete.
        truncation: DirTruncation,
    },
    /// The last listing failed; `children` may hold stale entries.
    Error {
        /// Displayable failure message from the listing provider.
        message: String,
    },
}

impl NodeLoadState {
    /// A `Loaded` state with the given truncation knowledge.
    #[must_use]
    pub fn loaded(truncation: DirTruncation) -> Self {
        Self::Loaded { truncation }
    }
}

/// Whether a listing is known to be incomplete.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DirTruncation {
    /// Complete listing.
    #[default]
    Complete,
    /// Some entries were omitted. `omitted: None` means at least one
    /// entry was omitted but the count is unknown (cap+1 probe, used
    /// for synchronous root listings); `Some(n)` means exactly `n`
    /// entries were omitted (exact count, async listings).
    Truncated {
        /// Number of omitted entries, when known.
        omitted: Option<usize>,
    },
}

/// One entry of a single directory listing (the lister's output unit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingEntry {
    /// Full path of the entry.
    pub path: PathBuf,
    /// Whether this entry is a directory. Symlinks stay leaves:
    /// callers map this from the same `is_dir()` predicate the full
    /// walk uses.
    pub is_dir: bool,
}

/// A completed single-directory listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirListing {
    /// Direct children of the listed directory.
    pub entries: Vec<ListingEntry>,
    /// Whether the listing is known to be incomplete.
    pub truncation: DirTruncation,
}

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
    /// How `children` are known. For files this is inert
    /// (`Loaded { truncation: Complete }`) and never read.
    pub load_state: NodeLoadState,
    /// Child nodes, sorted directories-first by name.
    pub children: Vec<ExplorerNode>,
}

impl ExplorerNode {
    /// Whether this node has no materialised children (in this tree).
    /// An `Unloaded` directory is a leaf by this measure even though
    /// it may have entries on disk.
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

    /// Inserts every proper ancestor of `path` that lies strictly
    /// under `root` (excluding `root` itself and `path`), whether or
    /// not any tree currently contains those nodes.
    ///
    /// This is the lexical, resumable counterpart of
    /// [`expand_to_path`](ExpansionState::expand_to_path): in a lazy
    /// tree the ancestors below the loaded frontier do not exist as
    /// nodes yet, so the tree-checked variant cannot reveal `path`.
    /// Callers walk the chain shallow-to-deep, listing each ancestor
    /// as it materialises, and stop when it stops materialising.
    /// Paths outside `root`, `root` itself, and direct children of
    /// `root` insert nothing.
    pub fn expand_ancestors(&mut self, root: &Path, path: &Path) {
        let Ok(rel) = path.strip_prefix(root) else {
            return;
        };
        let components: Vec<Component<'_>> = rel.components().collect();
        let mut prefix = root.to_path_buf();
        for component in components.iter().take(components.len().saturating_sub(1)) {
            prefix.push(component.as_os_str());
            self.expanded.insert(prefix.clone());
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

/// What kind of row a flattened entry is.
///
/// `Node` rows are real tree nodes. The other variants are synthetic
/// rows emitted by [`ExplorerTree::flatten_visible`] for directories
/// whose listing is in flight, failed, or known to be incomplete;
/// they occupy a slot in the visible list so index-based selection
/// keeps working, and consumers must match on `kind` rather than
/// string-parsing `name`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ExplorerEntryKind {
    /// A real [`ExplorerNode`].
    #[default]
    Node,
    /// Child row under a `Loading` (or expanded `Unloaded`) directory;
    /// stale children, if any, precede it.
    Loading,
    /// Child row under an `Error` directory; carries the failure
    /// message. Stale children, if any, precede it.
    Error {
        /// Failure message (same text as the node's `Error` state).
        message: String,
    },
    /// Trailer row after a truncated directory's kept children (or
    /// after the root's children for a truncated root listing).
    Truncated {
        /// Number of omitted entries, when known.
        omitted: Option<usize>,
    },
}

/// A flattened [`ExplorerNode`] (pre-order), without children, or a
/// synthetic row (see [`ExplorerEntryKind`]).
///
/// `Default` yields a `Node`-kinded empty entry so literals written
/// before the `kind` field existed keep compiling with
/// `..Default::default()`; `From<&ExplorerNode>` sets `kind: Node`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExplorerFlatEntry {
    /// Final component of `path`, lossily converted to `String`.
    /// For synthetic rows this is the display placeholder
    /// (`"…"` / the error message / `"… N more"`); the structured
    /// meaning is in `kind`.
    pub name: String,
    /// Full path of this entry. For synthetic rows this is the
    /// parent directory's path (the tree root for a root truncation
    /// trailer).
    pub path: PathBuf,
    /// Depth relative to the tree root (direct children are `1`).
    /// Synthetic rows sit one below their parent directory.
    pub depth: usize,
    /// Whether this entry is a directory. Always `false` for
    /// synthetic rows.
    pub is_dir: bool,
    /// Whether this is a real node or a synthetic row.
    pub kind: ExplorerEntryKind,
}

impl From<&ExplorerNode> for ExplorerFlatEntry {
    fn from(node: &ExplorerNode) -> Self {
        Self {
            name: node.name.clone(),
            path: node.path.clone(),
            depth: node.depth,
            is_dir: node.is_dir,
            kind: ExplorerEntryKind::Node,
        }
    }
}

/// A rooted file tree: the root path plus its top-level nodes.
///
/// The root has no node of its own, so root-level listing state lives
/// here: `root_truncation` (whether the root listing is known to be
/// incomplete) and `root_loading` (the in-flight root re-list request
/// id, if any). Directory nodes carry their own
/// [`NodeLoadState`]; see [`ExplorerTree::begin_loading`],
/// [`ExplorerTree::apply_listing`] and [`ExplorerTree::fail_listing`]
/// for the lazy-listing state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplorerTree {
    root: PathBuf,
    roots: Vec<ExplorerNode>,
    root_truncation: DirTruncation,
    root_loading: Option<u64>,
}

impl ExplorerTree {
    /// Creates an empty tree rooted at `root` (complete, not loading).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            roots: Vec::new(),
            root_truncation: DirTruncation::Complete,
            root_loading: None,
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
    ///
    /// This is a full snapshot: every directory is
    /// `Loaded { truncation: Complete }` (its children are known),
    /// exactly as before lazy loading existed.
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
            root_truncation: DirTruncation::Complete,
            root_loading: None,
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
    ///
    /// A single-level listing knows nothing about directory children,
    /// so directory nodes are `Unloaded` (they were childless before
    /// lazy state existed, so behaviour is identical except that the
    /// state is now visible and an expanded directory displays a
    /// synthetic `Loading` row instead of looking empty). Files are
    /// inert-`Loaded`.
    #[must_use]
    pub fn from_dir_entries(root: impl Into<PathBuf>, entries: &[DirEntry]) -> Self {
        let mut tree = Self::build(
            root,
            entries
                .iter()
                .map(|e| (e.path.clone(), e.is_dir()))
                .collect::<Vec<_>>(),
        );
        mark_dirs_unloaded(&mut tree.roots);
        tree
    }

    /// Builds a single-level tree from one directory listing of
    /// `root`: directory children are `Unloaded`, files inert-`Loaded`.
    ///
    /// Only direct children of `root` are kept (entries equal to
    /// `root`, outside it, or deeper are skipped; duplicate paths keep
    /// the last occurrence). The result is sorted directories-first
    /// like [`build`](ExplorerTree::build), and `root_truncation` is
    /// set to `truncation` so [`flatten_visible`](ExplorerTree::flatten_visible)
    /// can emit a root `Truncated` trailer. Used for the root listing
    /// of a lazy tree.
    #[must_use]
    pub fn from_listing(
        root: impl Into<PathBuf>,
        entries: &[ListingEntry],
        truncation: DirTruncation,
    ) -> Self {
        let root = root.into();
        Self {
            roots: listing_nodes(&root, 0, entries),
            root,
            root_truncation: truncation,
            root_loading: None,
        }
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
            // `build` is a full snapshot: children are known.
            load_state: NodeLoadState::loaded(DirTruncation::Complete),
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

    /// Total number of materialised nodes in the tree, including
    /// nested ones. Synthetic rows (see
    /// [`flatten_visible`](ExplorerTree::flatten_visible)) are not
    /// nodes and never counted here.
    #[must_use]
    pub fn node_count(&self) -> usize {
        fn count(nodes: &[ExplorerNode]) -> usize {
            nodes.iter().map(|n| 1 + count(&n.children)).sum()
        }
        count(&self.roots)
    }

    /// Pre-order flattening of the tree (parents before children, in the
    /// same directories-first order as the tree itself).
    ///
    /// This is the "materialised nodes" view: every row is a real
    /// node (`kind: Node`), including stale children of `Loading` /
    /// `Error` directories. Synthetic rows appear only in
    /// [`flatten_visible`](ExplorerTree::flatten_visible).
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
    ///
    /// In a lazy tree, nodes below an `Unloaded` directory are simply
    /// not found: the directory node itself is present (and
    /// [`load_state`](ExplorerTree::load_state) reports `Unloaded`
    /// for it), but its children have not been listed yet.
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

    /// Finds the node at `path` mutably, if present in this tree.
    /// Mirrors [`find`](ExplorerTree::find); the root itself (`path`
    /// equal to [`root`](ExplorerTree::root)) has no node and yields
    /// `None`.
    #[must_use]
    pub fn find_mut(&mut self, path: &Path) -> Option<&mut ExplorerNode> {
        let rel = path.strip_prefix(&self.root).ok()?;
        let components: Vec<Component<'_>> = rel.components().collect();
        let mut nodes: &mut [ExplorerNode] = &mut self.roots;
        let mut current = self.root.clone();
        for (index, component) in components.iter().enumerate() {
            current.push(component.as_os_str());
            let position = nodes.iter().position(|node| node.path == current)?;
            if index + 1 == components.len() {
                return Some(&mut nodes[position]);
            }
            nodes = &mut nodes[position].children;
        }
        None
    }

    /// Load state of the node at `path`, if present.
    ///
    /// `None` if the node is absent (including below an `Unloaded`
    /// directory, whose children are not materialised yet), if `path`
    /// is the root (the root has no node state; see
    /// [`root_truncation`](ExplorerTree::root_truncation) and
    /// [`root_loading_id`](ExplorerTree::root_loading_id)), or if
    /// `path` is outside the tree.
    #[must_use]
    pub fn load_state(&self, path: &Path) -> Option<&NodeLoadState> {
        self.find(path).map(|node| &node.load_state)
    }

    /// Whether (and how) the root listing is known to be incomplete.
    #[must_use]
    pub fn root_truncation(&self) -> DirTruncation {
        self.root_truncation
    }

    /// Request id of an in-flight root re-list, if any.
    #[must_use]
    pub fn root_loading_id(&self) -> Option<u64> {
        self.root_loading
    }

    /// Marks the directory at `path` `Loading { request_id }` for a
    /// new user-driven listing, keeping any stale children.
    ///
    /// Succeeds from `Unloaded`, `Error` and `Loaded` (the last is
    /// the keep-stale-while-revalidate re-list case). Returns `false`
    /// with no change if the node is absent, is not a directory, or
    /// is already `Loading` under any id — deduplication lives here
    /// so callers cannot double-queue a listing. For `path` equal to
    /// the root, the same rule applies to `root_loading`: `false` if
    /// a root re-list is already in flight.
    pub fn begin_loading(&mut self, path: &Path, request_id: u64) -> bool {
        if path == self.root.as_path() {
            if self.root_loading.is_some() {
                return false;
            }
            self.root_loading = Some(request_id);
            return true;
        }
        let Some(node) = self.find_mut(path) else {
            return false;
        };
        if !node.is_dir || matches!(node.load_state, NodeLoadState::Loading { .. }) {
            return false;
        }
        node.load_state = NodeLoadState::Loading { request_id };
        true
    }

    /// Like [`begin_loading`](ExplorerTree::begin_loading) but
    /// supersedes an in-flight `Loading`: the stored id is replaced,
    /// so the older result will be stale-dropped by
    /// [`apply_listing`](ExplorerTree::apply_listing). Used by
    /// watcher invalidation, where fresh state must win over a
    /// listing that is already on its way.
    ///
    /// Succeeds from `Loaded`, `Error` and `Loading`. Returns `false`
    /// with no change for `Unloaded` nodes (nothing to invalidate; a
    /// future first load reads fresh state), absent nodes, and files.
    /// For the root it always supersedes (or starts) a re-list.
    pub fn invalidate(&mut self, path: &Path, request_id: u64) -> bool {
        if path == self.root.as_path() {
            self.root_loading = Some(request_id);
            return true;
        }
        let Some(node) = self.find_mut(path) else {
            return false;
        };
        if !node.is_dir || matches!(node.load_state, NodeLoadState::Unloaded) {
            return false;
        }
        node.load_state = NodeLoadState::Loading { request_id };
        true
    }

    /// Drops the directory at `path` back to `Unloaded`, clearing its
    /// materialised children.
    ///
    /// This is the non-requesting counterpart of
    /// [`invalidate`](ExplorerTree::invalidate): no listing is
    /// started, and afterwards `find` no longer reaches any former
    /// child. Any in-flight result for the directory becomes stale
    /// and is dropped by the id check in
    /// [`apply_listing`](ExplorerTree::apply_listing). Returns
    /// `false` for `Unloaded` nodes (already there), absent nodes,
    /// and files. For the root: clears all roots, resets the root
    /// truncation to `Complete` and cancels any root re-list.
    pub fn invalidate_to_unloaded(&mut self, path: &Path) -> bool {
        if path == self.root.as_path() {
            self.roots.clear();
            self.root_truncation = DirTruncation::Complete;
            self.root_loading = None;
            return true;
        }
        let Some(node) = self.find_mut(path) else {
            return false;
        };
        if !node.is_dir || matches!(node.load_state, NodeLoadState::Unloaded) {
            return false;
        }
        node.children.clear();
        node.load_state = NodeLoadState::Unloaded;
        true
    }

    /// Applies a completed listing to the directory at `path` iff
    /// `request_id` matches the node's current pending id.
    ///
    /// On a match the node's children are replaced with nodes built
    /// from `listing.entries` (directories `Unloaded`, files
    /// inert-`Loaded`, depth = parent depth + 1), sorted
    /// directories-first, and the node becomes
    /// `Loaded { truncation: listing.truncation }`. On a mismatch —
    /// a stale result superseded by [`invalidate`](ExplorerTree::invalidate),
    /// a node removed by a parent re-list, or a listing that was
    /// never requested — returns `false` and changes nothing.
    ///
    /// For the root (`path` equal to [`root`](ExplorerTree::root)) the
    /// same id check runs against `root_loading`; a match replaces
    /// `roots` and sets `root_truncation`.
    pub fn apply_listing(&mut self, path: &Path, request_id: u64, listing: &DirListing) -> bool {
        if path == self.root.as_path() {
            if self.root_loading != Some(request_id) {
                return false;
            }
            let root = self.root.clone();
            self.roots = listing_nodes(&root, 0, &listing.entries);
            self.root_truncation = listing.truncation;
            self.root_loading = None;
            return true;
        }
        let Some(node) = self.find_mut(path) else {
            return false;
        };
        if !node.is_dir
            || !matches!(
                &node.load_state,
                NodeLoadState::Loading {
                    request_id: pending
                } if *pending == request_id
            )
        {
            return false;
        }
        let parent_path = node.path.clone();
        let parent_depth = node.depth;
        node.children = listing_nodes(&parent_path, parent_depth, &listing.entries);
        node.load_state = NodeLoadState::loaded(listing.truncation);
        true
    }

    /// Marks the directory at `path` `Error { message }` iff
    /// `request_id` matches the node's current pending id; stale
    /// children are kept visible under the error row. A mismatched
    /// id returns `false` and changes nothing (same stale-drop rule
    /// as [`apply_listing`](ExplorerTree::apply_listing)).
    ///
    /// For the root there is no node state to hold an error in: a
    /// matching id simply clears `root_loading`, keeping the stale
    /// roots and `root_truncation` (see the design doc's Q13).
    pub fn fail_listing(&mut self, path: &Path, request_id: u64, message: String) -> bool {
        if path == self.root.as_path() {
            if self.root_loading != Some(request_id) {
                return false;
            }
            self.root_loading = None;
            return true;
        }
        let Some(node) = self.find_mut(path) else {
            return false;
        };
        if !node.is_dir
            || !matches!(
                &node.load_state,
                NodeLoadState::Loading {
                    request_id: pending
                } if *pending == request_id
            )
        {
            return false;
        }
        node.load_state = NodeLoadState::Error { message };
        true
    }

    /// Directories that have been listed at least once or are in
    /// flight: every directory node in `Loaded` / `Loading` / `Error`,
    /// plus the root itself (listed by construction, included
    /// unconditionally). `Unloaded` directories and files are
    /// excluded.
    ///
    /// Order: the root first, then directory nodes in pre-order — the
    /// tree's own traversal order. Used by rescan invalidation.
    #[must_use]
    pub fn loaded_dirs(&self) -> Vec<PathBuf> {
        fn walk(nodes: &[ExplorerNode], out: &mut Vec<PathBuf>) {
            for node in nodes {
                if node.is_dir && !matches!(node.load_state, NodeLoadState::Unloaded) {
                    out.push(node.path.clone());
                }
                walk(&node.children, out);
            }
        }
        let mut out = vec![self.root.clone()];
        walk(&self.roots, &mut out);
        out
    }

    /// Directory paths that are expanded in `expansion` but whose
    /// listing is `Unloaded` — stranded expanded subtrees.
    ///
    /// A parent re-list recreates its directory children as fresh
    /// `Unloaded` nodes, so a descendant that was expanded (and
    /// possibly loaded) before the splice loses its children while
    /// remaining in the expansion set; without a new request it
    /// would render as a synthetic `Loading…` row forever. Callers
    /// (the app layer) sweep these paths back through their listing
    /// request path after every accepted listing: requesting the
    /// topmost stranded directory loads it, and the landing of that
    /// listing strands (at most) the next level down, which the next
    /// sweep then requests — the cascade terminates at the leaves.
    ///
    /// The whole tree is walked regardless of ancestor expansion: a
    /// stranded dir under a collapsed ancestor is re-listed so it is
    /// ready if the ancestor is re-expanded. Order is pre-order.
    #[must_use]
    pub fn expanded_unloaded_dirs(&self, expansion: &ExpansionState) -> Vec<PathBuf> {
        fn walk(nodes: &[ExplorerNode], expansion: &ExpansionState, out: &mut Vec<PathBuf>) {
            for node in nodes {
                if node.is_dir {
                    if expansion.is_expanded(&node.path)
                        && matches!(node.load_state, NodeLoadState::Unloaded)
                    {
                        out.push(node.path.clone());
                    }
                    walk(&node.children, expansion, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.roots, expansion, &mut out);
        out
    }

    /// Returns a tree containing only nodes for which `keep` returns
    /// `true`, plus the ancestors of retained nodes (so a retained
    /// node's path from the root stays intact). A matching directory
    /// does not by itself retain its non-matching children.
    ///
    /// Order and sorting of the source tree are preserved. Each
    /// retained node clones its `load_state`, and the root listing
    /// state (`root_truncation` / `root_loading`) is copied: a
    /// filtered tree is a view, so `Loading`/`Error` survive
    /// structurally.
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
                        // A filtered tree is a view: listing state
                        // survives structurally with its node.
                        load_state: node.load_state.clone(),
                        children,
                    });
                }
            }
            out
        }
        Self {
            root: self.root.clone(),
            roots: filter_nodes(&self.roots, &keep),
            root_truncation: self.root_truncation,
            root_loading: self.root_loading,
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
    ///
    /// For an expanded directory, by load state: `Loaded` shows its
    /// children then a `Truncated` trailer iff truncated; `Loading`
    /// shows any stale children then a `Loading` row (no truncation
    /// row while re-listing); `Error` shows any stale children then
    /// an `Error` row; `Unloaded` shows a `Loading` row and no
    /// children (defensive: expanding without requesting displays as
    /// loading rather than as an empty directory). Collapsed
    /// directories show only their node row, regardless of state.
    /// After all roots, a root `Truncated` trailer (path = root,
    /// depth 1) appears iff `root_truncation` is truncated.
    ///
    /// Synthetic rows carry `is_dir: false` and the parent path; the
    /// structured meaning is in [`ExplorerFlatEntry::kind`]. Trees
    /// built by [`build`](ExplorerTree::build) /
    /// [`from_walk_entries`](ExplorerTree::from_walk_entries) are
    /// fully `Loaded`/`Complete`, so for them this emits exactly the
    /// real nodes, as before lazy state existed.
    #[must_use]
    pub fn flatten_visible(&self, expansion: &ExpansionState) -> Vec<ExplorerFlatEntry> {
        fn walk(
            nodes: &[ExplorerNode],
            expansion: &ExpansionState,
            out: &mut Vec<ExplorerFlatEntry>,
        ) {
            for node in nodes {
                out.push(ExplorerFlatEntry::from(node));
                if !node.is_dir || !expansion.is_expanded(&node.path) {
                    continue;
                }
                match &node.load_state {
                    NodeLoadState::Loaded { truncation } => {
                        walk(&node.children, expansion, out);
                        if let DirTruncation::Truncated { omitted } = truncation {
                            out.push(synthetic_entry(
                                &node.path,
                                node.depth + 1,
                                ExplorerEntryKind::Truncated { omitted: *omitted },
                            ));
                        }
                    }
                    NodeLoadState::Loading { .. } => {
                        walk(&node.children, expansion, out);
                        out.push(synthetic_entry(
                            &node.path,
                            node.depth + 1,
                            ExplorerEntryKind::Loading,
                        ));
                    }
                    NodeLoadState::Error { message } => {
                        let message = message.clone();
                        walk(&node.children, expansion, out);
                        out.push(synthetic_entry(
                            &node.path,
                            node.depth + 1,
                            ExplorerEntryKind::Error { message },
                        ));
                    }
                    NodeLoadState::Unloaded => {
                        out.push(synthetic_entry(
                            &node.path,
                            node.depth + 1,
                            ExplorerEntryKind::Loading,
                        ));
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.roots, expansion, &mut out);
        if let DirTruncation::Truncated { omitted } = self.root_truncation {
            out.push(synthetic_entry(
                &self.root,
                1,
                ExplorerEntryKind::Truncated { omitted },
            ));
        }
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

/// Shared sibling sort key: directories first (`!is_dir` sorts false
/// before true), then case-insensitive name, then full path.
fn sibling_sort_key(is_dir: bool, name: &str, path: &Path) -> (bool, String, PathBuf) {
    (!is_dir, name.to_lowercase(), path.to_path_buf())
}

/// Sorts a single directory listing with the tree's sibling key
/// (directories-first, case-insensitive name, full path tie-break).
///
/// Listings should be sorted *before* truncation so a cap keeps the
/// first entries in display order rather than traversal order.
pub fn sort_listing_entries(entries: &mut [ListingEntry]) {
    // Lowercase each name once (cached key) instead of allocating on
    // every comparison.
    entries.sort_by_cached_key(|e| sibling_sort_key(e.is_dir, &node_name(&e.path), &e.path));
}

fn sort_nodes(nodes: &mut Vec<ExplorerNode>) {
    nodes.sort_by_cached_key(|n| sibling_sort_key(n.is_dir, &n.name, &n.path));
    for node in nodes {
        sort_nodes(&mut node.children);
    }
}

/// Final component of `path`, lossily converted (whole path if the
/// final component is not a normal name, as in `insert`).
fn node_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.to_string_lossy().into_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Rows for directories that a listing knows nothing about (single
/// level listings): mark every directory `Unloaded`. Files keep the
/// inert `Loaded` state `build` gave them.
fn mark_dirs_unloaded(nodes: &mut [ExplorerNode]) {
    for node in nodes {
        if node.is_dir {
            node.load_state = NodeLoadState::Unloaded;
        }
        mark_dirs_unloaded(&mut node.children);
    }
}

/// Builds child nodes for `parent` (at `parent_depth`) from a listing:
/// only direct children of `parent` are kept, duplicate paths keep
/// the last occurrence, directories are `Unloaded`, files
/// inert-`Loaded`, and the result is sorted directories-first.
fn listing_nodes(
    parent: &Path,
    parent_depth: usize,
    entries: &[ListingEntry],
) -> Vec<ExplorerNode> {
    let mut kinds: BTreeMap<PathBuf, bool> = BTreeMap::new();
    for entry in entries {
        if entry.path.parent() == Some(parent) {
            kinds.insert(entry.path.clone(), entry.is_dir);
        }
    }
    let mut nodes: Vec<ExplorerNode> = kinds
        .into_iter()
        .map(|(path, is_dir)| ExplorerNode {
            name: node_name(&path),
            depth: parent_depth + 1,
            is_dir,
            load_state: if is_dir {
                NodeLoadState::Unloaded
            } else {
                NodeLoadState::loaded(DirTruncation::Complete)
            },
            path,
            children: Vec::new(),
        })
        .collect();
    sort_nodes(&mut nodes);
    nodes
}

/// A synthetic flattened row under `parent_path` at `depth`. The
/// `name` is only a display placeholder (final wording is the
/// view's job); consumers match on `kind`.
fn synthetic_entry(parent_path: &Path, depth: usize, kind: ExplorerEntryKind) -> ExplorerFlatEntry {
    let name = match &kind {
        ExplorerEntryKind::Node => node_name(parent_path),
        ExplorerEntryKind::Loading => "…".to_owned(),
        ExplorerEntryKind::Error { message } => message.clone(),
        ExplorerEntryKind::Truncated { omitted } => match omitted {
            Some(n) => format!("… {n} more"),
            None => "… more entries not shown".to_owned(),
        },
    };
    ExplorerFlatEntry {
        name,
        path: parent_path.to_path_buf(),
        depth,
        is_dir: false,
        kind,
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

    // ---- Lazy loading state (S1) ----

    fn entry(path: PathBuf, is_dir: bool) -> ListingEntry {
        ListingEntry { path, is_dir }
    }

    /// Root-only lazy tree: `src/` and `docs/` unloaded, files inert.
    fn lazy_tree() -> (PathBuf, ExplorerTree) {
        let root = p("/root");
        let tree = ExplorerTree::from_listing(
            root.clone(),
            &[
                entry(root.join("README.md"), false),
                entry(root.join("src"), true),
                entry(root.join("docs"), true),
            ],
            DirTruncation::Complete,
        );
        (root, tree)
    }

    fn synthetic_rows(tree: &ExplorerTree, state: &ExpansionState) -> Vec<ExplorerFlatEntry> {
        tree.flatten_visible(state)
            .into_iter()
            .filter(|e| e.kind != ExplorerEntryKind::Node)
            .collect()
    }

    #[test]
    fn constructor_load_states() {
        let root = p("/root");
        // Full snapshots: every directory (and inertly every file)
        // is Loaded/Complete.
        let built = ExplorerTree::build(
            root.clone(),
            [
                (root.join("src/main.rs"), false),
                (root.join("README.md"), false),
            ],
        );
        assert_eq!(
            built.load_state(&root.join("src")),
            Some(&NodeLoadState::loaded(DirTruncation::Complete))
        );
        assert_eq!(
            built.load_state(&root.join("README.md")),
            Some(&NodeLoadState::loaded(DirTruncation::Complete))
        );

        // Single-level VFS listing: directories Unloaded, files inert.
        let by_dir = ExplorerTree::from_dir_entries(
            root.clone(),
            &[
                DirEntry {
                    path: root.join("src"),
                    name: "src".into(),
                    kind: tide_vfs_api::FileKind::Directory,
                },
                DirEntry {
                    path: root.join("README.md"),
                    name: "README.md".into(),
                    kind: tide_vfs_api::FileKind::File,
                },
            ],
        );
        assert_eq!(
            by_dir.load_state(&root.join("src")),
            Some(&NodeLoadState::Unloaded)
        );
        assert_eq!(
            by_dir.load_state(&root.join("README.md")),
            Some(&NodeLoadState::loaded(DirTruncation::Complete))
        );

        // from_listing: same, sorted dirs-first, root truncation kept.
        let (_, lazy) = lazy_tree();
        let names: Vec<&str> = lazy.roots().iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, vec!["docs", "src", "README.md"]);
        assert_eq!(
            lazy.load_state(&root.join("src")),
            Some(&NodeLoadState::Unloaded)
        );
        assert_eq!(lazy.root_truncation(), DirTruncation::Complete);
        assert_eq!(lazy.root_loading_id(), None);
        // Children below an Unloaded dir are simply not found.
        assert!(lazy.find(&root.join("src/main.rs")).is_none());
        assert_eq!(lazy.load_state(&root.join("src/main.rs")), None);
        // The root has no node state.
        assert_eq!(lazy.load_state(&root), None);
        assert_eq!(lazy.load_state(&p("/elsewhere")), None);
    }

    #[test]
    fn from_walk_entries_flattens_identically_with_node_kinds() {
        // Golden pin: a full-snapshot tree flattens exactly as it did
        // before lazy state existed, every row a real Node.
        let root = p("/root");
        let tree = ExplorerTree::from_walk_entries(
            root.clone(),
            &[
                WalkEntry {
                    path: root.join("src/main.rs"),
                    depth: 2,
                    kind: FileKind::File,
                },
                WalkEntry {
                    path: root.join("src"),
                    depth: 1,
                    kind: FileKind::Directory,
                },
                WalkEntry {
                    path: root.join("README.md"),
                    depth: 1,
                    kind: FileKind::File,
                },
            ],
        );
        let golden: Vec<(&str, usize, bool)> = vec![
            ("src", 1, true),
            ("main.rs", 2, false),
            ("README.md", 1, false),
        ];
        let flat = tree.flatten();
        let got: Vec<(&str, usize, bool)> = flat
            .iter()
            .map(|e| (e.name.as_str(), e.depth, e.is_dir))
            .collect();
        assert_eq!(got, golden);
        assert!(flat.iter().all(|e| e.kind == ExplorerEntryKind::Node));
        // Fully expanded visible list == materialised list (no
        // synthetic rows on a Loaded/Complete tree).
        let mut state = ExpansionState::new();
        state.expand_all(&tree);
        assert_eq!(tree.flatten_visible(&state), flat);
        assert!(synthetic_rows(&tree, &state).is_empty());
    }

    #[test]
    fn begin_loading_dedupes_and_keeps_stale_children() {
        let (root, mut tree) = lazy_tree();
        let src = root.join("src");
        assert!(tree.begin_loading(&src, 7));
        assert_eq!(
            tree.load_state(&src),
            Some(&NodeLoadState::Loading { request_id: 7 })
        );
        // Already Loading (any id): dedupe refuses a second request.
        assert!(!tree.begin_loading(&src, 8));
        assert_eq!(
            tree.load_state(&src),
            Some(&NodeLoadState::Loading { request_id: 7 })
        );
        // Absent and file paths refuse.
        assert!(!tree.begin_loading(&root.join("nope"), 9));
        assert!(!tree.begin_loading(&root.join("README.md"), 9));

        // From Loaded (keep-stale re-list) children are kept.
        let (_, mut built) = sample_tree();
        let src = root.join("src");
        assert!(built.begin_loading(&src, 3));
        assert_eq!(built.find(&src).expect("src").children.len(), 2);
        assert!(built.begin_loading(&root.join("docs"), 4));
    }

    #[test]
    fn invalidate_supersedes_and_unloaded_refuses() {
        let (root, mut tree) = lazy_tree();
        let src = root.join("src");
        // Unloaded: nothing to invalidate.
        assert!(!tree.invalidate(&src, 1));
        assert_eq!(tree.load_state(&src), Some(&NodeLoadState::Unloaded));
        assert!(!tree.invalidate(&root.join("README.md"), 1));
        assert!(!tree.invalidate(&root.join("nope"), 1));

        assert!(tree.begin_loading(&src, 1));
        assert!(tree.invalidate(&src, 2), "supersedes the in-flight id");
        assert_eq!(
            tree.load_state(&src),
            Some(&NodeLoadState::Loading { request_id: 2 })
        );

        // Loaded -> Loading through invalidate too.
        let (_, mut built) = sample_tree();
        assert!(built.invalidate(&root.join("src"), 5));
        assert_eq!(
            built.load_state(&root.join("src")),
            Some(&NodeLoadState::Loading { request_id: 5 })
        );
        // Error -> Loading (retry path shares begin/invalidate).
        assert!(built.fail_listing(&root.join("src"), 5, "boom".into()));
        assert!(built.begin_loading(&root.join("src"), 6));
    }

    #[test]
    fn invalidate_to_unloaded_drops_children_and_stales_in_flight() {
        let (root, mut tree) = sample_tree();
        let src = root.join("src");
        assert!(tree.invalidate_to_unloaded(&src));
        assert_eq!(tree.load_state(&src), Some(&NodeLoadState::Unloaded));
        assert!(tree.find(&src).expect("src").children.is_empty());
        assert!(tree.find(&src.join("main.rs")).is_none());
        // Already Unloaded / absent / file: no-op refusals.
        assert!(!tree.invalidate_to_unloaded(&src));
        assert!(!tree.invalidate_to_unloaded(&root.join("nope")));
        assert!(!tree.invalidate_to_unloaded(&root.join("README.md")));

        // A result for the pre-invalidation id is now stale.
        let (_, mut lazy) = lazy_tree();
        assert!(lazy.begin_loading(&src, 4));
        assert!(lazy.invalidate_to_unloaded(&src));
        let listing = DirListing {
            entries: vec![entry(src.join("main.rs"), false)],
            truncation: DirTruncation::Complete,
        };
        assert!(!lazy.apply_listing(&src, 4, &listing));
        assert_eq!(lazy.load_state(&src), Some(&NodeLoadState::Unloaded));
    }

    #[test]
    fn apply_listing_splices_sorted_children() {
        let (root, mut tree) = lazy_tree();
        let src = root.join("src");
        assert!(tree.begin_loading(&src, 11));
        let listing = DirListing {
            entries: vec![
                entry(src.join("zebra.rs"), false),
                entry(src.join("nested"), true),
                entry(src.join("apple.rs"), false),
                // Not a direct child: ignored.
                entry(src.join("nested/deep.rs"), false),
                entry(root.join("other.rs"), false),
            ],
            truncation: DirTruncation::Truncated { omitted: Some(2) },
        };
        assert!(tree.apply_listing(&src, 11, &listing));
        assert_eq!(
            tree.load_state(&src),
            Some(&NodeLoadState::loaded(DirTruncation::Truncated {
                omitted: Some(2)
            }))
        );
        let node = tree.find(&src).expect("src");
        let names: Vec<&str> = node.children.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, vec!["nested", "apple.rs", "zebra.rs"]);
        assert!(node.children.iter().all(|n| n.depth == 2));
        assert_eq!(
            node.children[0].load_state,
            NodeLoadState::Unloaded,
            "new directory children start Unloaded"
        );
        assert!(node.children[1].children.is_empty());
        // The applied id is consumed: replaying it is stale.
        assert!(!tree.apply_listing(&src, 11, &listing));
    }

    #[test]
    fn stale_listing_dropped_after_supersede() {
        let (root, mut tree) = lazy_tree();
        let src = root.join("src");
        assert!(tree.begin_loading(&src, 1));
        assert!(tree.invalidate(&src, 2));
        let listing = DirListing {
            entries: vec![entry(src.join("stale.rs"), false)],
            truncation: DirTruncation::Complete,
        };
        assert!(!tree.apply_listing(&src, 1, &listing), "old id dropped");
        assert!(!tree.fail_listing(&src, 1, "late failure".into()));
        assert_eq!(
            tree.load_state(&src),
            Some(&NodeLoadState::Loading { request_id: 2 })
        );
        assert!(tree.find(&src).expect("src").children.is_empty());
        // Never-requested and absent/file targets refuse too.
        assert!(!tree.apply_listing(&root.join("docs"), 2, &listing));
        assert!(!tree.apply_listing(&src.join("x"), 2, &listing));
        assert!(!tree.fail_listing(&root.join("README.md"), 2, "x".into()));
        // The current id still lands.
        assert!(tree.apply_listing(&src, 2, &listing));
        assert_eq!(tree.find(&src).expect("src").children.len(), 1);
    }

    #[test]
    fn fail_listing_keeps_stale_children_under_error_row() {
        let (root, mut tree) = sample_tree();
        let src = root.join("src");
        assert!(tree.begin_loading(&src, 3));
        assert!(tree.fail_listing(&src, 3, "permission denied".into()));
        assert_eq!(
            tree.load_state(&src),
            Some(&NodeLoadState::Error {
                message: "permission denied".into()
            })
        );
        assert_eq!(tree.find(&src).expect("src").children.len(), 2);

        let mut state = ExpansionState::new();
        state.expand(&src);
        let synth = synthetic_rows(&tree, &state);
        assert_eq!(synth.len(), 1);
        assert_eq!(
            synth[0].kind,
            ExplorerEntryKind::Error {
                message: "permission denied".into()
            }
        );
        assert_eq!(synth[0].path, src);
        assert_eq!(synth[0].depth, 2);
        assert!(!synth[0].is_dir);
        // Stale children precede the error row.
        let flat = tree.flatten_visible(&state);
        let names: Vec<&str> = flat.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "docs",
                "src",
                "lib.rs",
                "main.rs",
                "permission denied",
                "README.md"
            ]
        );
        // Collapsed: no synthetic row at all.
        state.collapse(&src);
        assert!(synthetic_rows(&tree, &state).is_empty());
    }

    #[test]
    fn loading_rows_with_and_without_stale_children() {
        let (root, mut tree) = lazy_tree();
        let src = root.join("src");
        let mut state = ExpansionState::new();
        state.expand(&src);

        // Expanded-but-never-requested (Unloaded): defensive Loading
        // row, no children.
        let synth = synthetic_rows(&tree, &state);
        assert_eq!(synth.len(), 1);
        assert_eq!(synth[0].kind, ExplorerEntryKind::Loading);
        assert_eq!(synth[0].name, "…");
        assert_eq!(synth[0].path, src);
        assert_eq!(synth[0].depth, 2);
        assert!(!synth[0].is_dir);

        // Loading without stale children: same single row.
        assert!(tree.begin_loading(&src, 1));
        let synth = synthetic_rows(&tree, &state);
        assert_eq!(synth.len(), 1);
        assert_eq!(synth[0].kind, ExplorerEntryKind::Loading);

        // Loading -> Loaded: synthetic row disappears, real children.
        let listing = DirListing {
            entries: vec![entry(src.join("main.rs"), false)],
            truncation: DirTruncation::Complete,
        };
        assert!(tree.apply_listing(&src, 1, &listing));
        assert!(synthetic_rows(&tree, &state).is_empty());
        assert!(
            tree.flatten_visible(&state)
                .iter()
                .any(|e| e.path == src.join("main.rs"))
        );

        // Re-list (Loading with stale children): child first, then
        // the Loading row.
        assert!(tree.begin_loading(&src, 2));
        let flat = tree.flatten_visible(&state);
        let main_at = flat.iter().position(|e| e.path == src.join("main.rs"));
        let synth_at = flat
            .iter()
            .position(|e| e.kind == ExplorerEntryKind::Loading);
        assert!(
            main_at.is_some_and(|m| synth_at.is_some_and(|s| m < s)),
            "{flat:?}"
        );

        // Loading -> Error: Loading row replaced by the Error row.
        assert!(tree.fail_listing(&src, 2, "nope".into()));
        let synth = synthetic_rows(&tree, &state);
        assert_eq!(synth.len(), 1);
        assert!(matches!(synth[0].kind, ExplorerEntryKind::Error { .. }));
    }

    #[test]
    fn unloaded_with_materialised_children_shows_loading_only() {
        // from_dir_entries with a (non-single-level) nested entry:
        // the child is materialised but its parent dir is Unloaded,
        // so expanded display hides it behind a Loading row while
        // flatten() still lists materialised nodes.
        let root = p("/root");
        let tree = ExplorerTree::from_dir_entries(
            root.clone(),
            &[DirEntry {
                path: root.join("src/main.rs"),
                name: "main.rs".into(),
                kind: tide_vfs_api::FileKind::File,
            }],
        );
        let src = root.join("src");
        assert_eq!(tree.load_state(&src), Some(&NodeLoadState::Unloaded));
        assert_eq!(tree.node_count(), 2, "materialised nodes still exist");
        let mut state = ExpansionState::new();
        state.expand(&src);
        let flat = tree.flatten_visible(&state);
        assert_eq!(flat.len(), 2, "dir row + Loading row only: {flat:?}");
        assert_eq!(flat[1].kind, ExplorerEntryKind::Loading);
        assert_eq!(tree.flatten().len(), 2);
        assert!(
            tree.flatten()
                .iter()
                .all(|e| e.kind == ExplorerEntryKind::Node)
        );
    }

    #[test]
    fn truncation_rows_dir_and_root_exact_and_unknown_counts() {
        let (root, mut tree) = lazy_tree();
        let src = root.join("src");
        assert!(tree.begin_loading(&src, 1));
        let listing = DirListing {
            entries: vec![
                entry(src.join("a.rs"), false),
                entry(src.join("b.rs"), false),
            ],
            truncation: DirTruncation::Truncated { omitted: Some(3) },
        };
        assert!(tree.apply_listing(&src, 1, &listing));
        let mut state = ExpansionState::new();
        state.expand(&src);
        let synth = synthetic_rows(&tree, &state);
        assert_eq!(synth.len(), 1, "exactly one trailer row: {synth:?}");
        assert_eq!(
            synth[0].kind,
            ExplorerEntryKind::Truncated { omitted: Some(3) }
        );
        assert_eq!(synth[0].name, "… 3 more");
        assert_eq!(synth[0].path, src);
        assert_eq!(synth[0].depth, 2);
        // Trailer comes after the kept children (before the next root).
        let flat = tree.flatten_visible(&state);
        let child_at = flat
            .iter()
            .position(|e| e.path == src.join("b.rs"))
            .expect("b.rs visible");
        let trailer_at = flat
            .iter()
            .position(|e| e.kind == ExplorerEntryKind::Truncated { omitted: Some(3) })
            .expect("trailer visible");
        assert!(child_at < trailer_at, "{flat:?}");
        // Collapsed truncated dir: no trailer.
        state.collapse(&src);
        assert!(synthetic_rows(&tree, &state).is_empty());

        // Unknown count (cap+1 probe): "more entries not shown".
        let (_, mut lazy) = lazy_tree();
        let all = ExplorerTree::from_listing(
            root.clone(),
            &[entry(root.join("a.rs"), false)],
            DirTruncation::Truncated { omitted: None },
        );
        let flat = all.flatten_visible(&ExpansionState::new());
        assert_eq!(flat.len(), 2);
        assert_eq!(flat[1].kind, ExplorerEntryKind::Truncated { omitted: None });
        assert_eq!(flat[1].name, "… more entries not shown");
        assert_eq!(flat[1].path, root);
        assert_eq!(flat[1].depth, 1);
        assert!(!flat[1].is_dir);

        // Re-listing suppresses the truncation trailer while Loading.
        assert!(lazy.begin_loading(&root, 9));
        assert!(lazy.apply_listing(
            &root,
            9,
            &DirListing {
                entries: vec![entry(root.join("src"), true)],
                truncation: DirTruncation::Truncated { omitted: Some(5) },
            }
        ));
        assert_eq!(
            lazy.root_truncation(),
            DirTruncation::Truncated { omitted: Some(5) }
        );
        let flat = lazy.flatten_visible(&ExpansionState::new());
        assert_eq!(
            flat.last().map(|e| e.kind.clone()),
            Some(ExplorerEntryKind::Truncated { omitted: Some(5) })
        );
    }

    #[test]
    fn root_listing_state_machine() {
        let (root, mut tree) = lazy_tree();
        assert!(tree.begin_loading(&root, 1));
        assert_eq!(tree.root_loading_id(), Some(1));
        // Dedupe while in flight; invalidate supersedes.
        assert!(!tree.begin_loading(&root, 2));
        assert!(tree.invalidate(&root, 2));
        assert_eq!(tree.root_loading_id(), Some(2));
        let listing = DirListing {
            entries: vec![entry(root.join("fresh.rs"), false)],
            truncation: DirTruncation::Complete,
        };
        assert!(!tree.apply_listing(&root, 1, &listing), "stale root id");
        assert!(tree.apply_listing(&root, 2, &listing));
        assert_eq!(tree.root_loading_id(), None);
        assert_eq!(tree.roots().len(), 1);
        assert_eq!(tree.roots()[0].name, "fresh.rs");

        // fail_listing on the root clears the pending id, keeps roots.
        assert!(tree.begin_loading(&root, 3));
        assert!(!tree.fail_listing(&root, 99, "x".into()));
        assert!(tree.fail_listing(&root, 3, "x".into()));
        assert_eq!(tree.root_loading_id(), None);
        assert_eq!(tree.roots().len(), 1);
    }

    #[test]
    fn loaded_dirs_lists_root_and_every_non_unloaded_dir() {
        let (root, mut tree) = lazy_tree();
        // Initially: root only (both dirs Unloaded).
        assert_eq!(tree.loaded_dirs(), vec![root.clone()]);
        let src = root.join("src");
        assert!(tree.begin_loading(&src, 1));
        let listing = DirListing {
            entries: vec![
                entry(src.join("nested"), true),
                entry(src.join("a.rs"), false),
            ],
            truncation: DirTruncation::Complete,
        };
        assert!(tree.apply_listing(&src, 1, &listing));
        // src now Loaded; its new `nested` child is Unloaded (excluded),
        // docs still Unloaded (excluded), file excluded.
        assert_eq!(tree.loaded_dirs(), vec![root.clone(), src.clone()]);
        // Loading and Error dirs count as listed/in flight.
        assert!(tree.begin_loading(&root.join("docs"), 2));
        assert!(tree.fail_listing(&root.join("docs"), 2, "x".into()));
        assert_eq!(
            tree.loaded_dirs(),
            vec![root.clone(), root.join("docs"), src.clone()]
        );
        // Fully-loaded snapshot trees: every dir counts.
        let (_, built) = sample_tree();
        assert_eq!(
            built.loaded_dirs(),
            vec![root.clone(), root.join("docs"), root.join("src")]
        );
    }

    #[test]
    fn expand_ancestors_is_lexical_and_never_root_or_path() {
        let root = p("/root");
        let mut state = ExpansionState::new();
        // No tree involved: ancestors materialise lexically.
        state.expand_ancestors(&root, &root.join("a/b/c/deep.txt"));
        assert_eq!(
            state.expanded_paths(),
            vec![root.join("a"), root.join("a/b"), root.join("a/b/c")]
        );
        assert!(!state.is_expanded(&root));
        assert!(!state.is_expanded(&root.join("a/b/c/deep.txt")));

        // Direct child, root itself, and outside paths insert nothing.
        let mut state = ExpansionState::new();
        state.expand_ancestors(&root, &root.join("top.txt"));
        state.expand_ancestors(&root, &root.clone());
        state.expand_ancestors(&root, &p("/elsewhere/x/y.txt"));
        state.expand_ancestors(&root, &root.join("onlydir"));
        assert!(!state.is_expanded(&root.join("onlydir")));
        assert!(state.is_empty(), "{:?}", state.expanded_paths());
    }

    #[test]
    fn expand_to_path_on_lazy_tree_only_expands_materialised_ancestors() {
        // The tree-checked variant keeps its semantics: present
        // ancestors expand, absent ones (below the loaded frontier)
        // are simply not found — expand_ancestors is the resumable
        // counterpart for a later slice.
        let (root, tree) = lazy_tree();
        let mut state = ExpansionState::new();
        state.expand_to_path(&tree, &root.join("src/nested/deep.txt"));
        assert_eq!(state.expanded_paths(), vec![root.join("src")]);
    }

    #[test]
    fn sort_listing_entries_dirs_first_case_insensitive() {
        let root = p("/root");
        let mut entries = vec![
            entry(root.join("Banana.txt"), false),
            entry(root.join("cherry"), true),
            entry(root.join("apple.txt"), false),
            entry(root.join("Apricot"), true),
        ];
        sort_listing_entries(&mut entries);
        let names: Vec<String> = entries
            .iter()
            .map(|e| {
                e.path
                    .file_name()
                    .expect("name")
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["Apricot", "cherry", "apple.txt", "Banana.txt"]);
    }

    #[test]
    fn find_mut_and_filter_clone_load_state() {
        let (root, mut tree) = lazy_tree();
        let src = root.join("src");
        assert!(tree.begin_loading(&src, 4));
        let node = tree.find_mut(&src).expect("src");
        node.name = "renamed".into();
        assert_eq!(tree.find(&src).expect("src").name, "renamed");
        assert!(tree.find_mut(&root).is_none(), "root has no node");
        assert!(tree.find_mut(&root.join("nope")).is_none());

        // Filtered views keep node load state and root state.
        let filtered = tree.filter_by_name("renamed");
        assert_eq!(
            filtered.load_state(&src),
            Some(&NodeLoadState::Loading { request_id: 4 })
        );
        let trunc = ExplorerTree::from_listing(
            root.clone(),
            &[entry(root.join("a.rs"), false)],
            DirTruncation::Truncated { omitted: Some(1) },
        );
        assert_eq!(
            trunc.filter_by_name("a").root_truncation(),
            DirTruncation::Truncated { omitted: Some(1) }
        );
    }
}
