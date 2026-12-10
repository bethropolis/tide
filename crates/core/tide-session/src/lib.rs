//! tide-session: open-document / session state model.
//!
//! A pure value type tracking three things:
//!
//! * the set of open paths, in the order they were first opened
//!   ([`Session::open_paths`]);
//! * the most-recently-used order ([`Session::mru_paths`],
//!   most-recent first), updated by [`open`](Session::open) and
//!   [`set_active`](Session::set_active);
//! * the active path ([`Session::active_path`]).
//!
//! Invariants: every open path appears exactly once in both lists;
//! `active` is either `None` (no open paths) or one of the open paths.
//! Closing the active path activates the most-recent remaining path.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

pub mod store;
pub use store::{
    SESSION_FILE_NAME, SessionStoreError, SessionTomlError, default_session_path,
    load_restored_session, load_session, resolve_config_dir, save_session,
    session_path_with_config_dir, snapshot_from_toml_str, snapshot_to_toml_string,
};

/// Per-document view state, restored when a document is reopened.
///
/// Coordinates stay in their own systems: `cursor_byte` and
/// `anchor_byte` are UTF-8 byte offsets (source coordinates, to be
/// snapped to grapheme boundaries by the editor on restore), while
/// `scroll_line` is a zero-based line index. Pure data — the
/// integrator serialises it (serde derives are provided) and owns
/// any clamping against the restored buffer's length.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DocumentViewState {
    /// Document this state belongs to.
    pub path: PathBuf,
    /// Cursor position as a UTF-8 byte offset.
    #[serde(default)]
    pub cursor_byte: usize,
    /// Selection anchor as a UTF-8 byte offset, if a selection was active.
    #[serde(default)]
    pub anchor_byte: Option<usize>,
    /// First visible line (zero-based line index) for scroll restore.
    #[serde(default)]
    pub scroll_line: usize,
}

impl DocumentViewState {
    /// A fresh view state: cursor at 0, no selection, scrolled to top.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            cursor_byte: 0,
            anchor_byte: None,
            scroll_line: 0,
        }
    }

    /// The active selection range as byte offsets, if both ends are set.
    #[must_use]
    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let anchor = self.anchor_byte?;
        Some((anchor.min(self.cursor_byte), anchor.max(self.cursor_byte)))
    }
}

/// A serialisation-ready snapshot of a [`Session`].
///
/// Produced by [`Session::snapshot`] and consumed by
/// [`Session::restore`], which sanitises inconsistent snapshots
/// (duplicates, dangling MRU/active/view entries) instead of
/// trusting them.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct SessionSnapshot {
    /// Open paths in first-opened order.
    #[serde(default)]
    pub open: Vec<PathBuf>,
    /// Most-recently-used order, most recent first.
    #[serde(default)]
    pub mru: Vec<PathBuf>,
    /// Active path, if any.
    #[serde(default)]
    pub active: Option<PathBuf>,
    /// Per-document view states, in first-recorded order.
    #[serde(default)]
    pub views: Vec<DocumentViewState>,
}

impl SessionSnapshot {
    /// Returns a copy of this snapshot with paths failing `exists`
    /// removed, plus the number of open paths pruned.
    ///
    /// The snapshot is first sanitised exactly as
    /// [`Session::restore`] sanitises it (de-duplicated `open`,
    /// `mru` restricted to open paths with missing open paths
    /// appended, dangling `active` repaired to the MRU front, view
    /// states for non-open or duplicate paths dropped), then pruned
    /// with the same rules as [`Session::prune_missing`]: failing
    /// paths leave `open` and `mru`, their view states are dropped,
    /// and a pruned (or dangling) `active` is repaired to the first
    /// remaining MRU path, or `None` if none remain. Snapshots
    /// produced by [`Session::snapshot`] are already sanitised, so
    /// for them this is purely the filtering step. The returned
    /// count is the number of de-duplicated open paths removed by
    /// the filtering step. `self` is unchanged.
    #[must_use]
    pub fn pruned(&self, exists: impl Fn(&Path) -> bool) -> (Self, usize) {
        let mut session = Session::restore(self.clone());
        let pruned = session.prune_missing(exists);
        (session.snapshot(), pruned)
    }
}

/// Open-document session state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Session {
    /// Open paths in first-opened order.
    open: Vec<PathBuf>,
    /// Open paths, most-recently-used first.
    mru: Vec<PathBuf>,
    /// Currently active path, if any.
    active: Option<PathBuf>,
    /// Per-document view states, in first-recorded order.
    views: Vec<DocumentViewState>,
}

impl Session {
    /// Creates an empty session.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens `path` and makes it active (and most-recently-used).
    ///
    /// Returns `true` if `path` was newly opened, `false` if it was
    /// already open (in which case only recency/active are updated; its
    /// position in [`open_paths`](Self::open_paths) is unchanged).
    pub fn open(&mut self, path: impl Into<PathBuf>) -> bool {
        let path = path.into();
        let is_new = !self.open.contains(&path);
        if is_new {
            self.open.push(path.clone());
        }
        self.touch_mru(&path);
        self.active = Some(path);
        is_new
    }

    /// Makes an already-open `path` active and most-recently-used.
    ///
    /// Returns `false` (and changes nothing) if `path` is not open.
    pub fn set_active(&mut self, path: &Path) -> bool {
        if !self.open.iter().any(|p| p == path) {
            return false;
        }
        self.touch_mru(path);
        self.active = Some(path.to_path_buf());
        true
    }

    /// Closes `path`. Returns `true` if it was open.
    ///
    /// If the closed path was active, the most-recent remaining path
    /// becomes active (or `None` if none remain).
    pub fn close(&mut self, path: &Path) -> bool {
        let Some(index) = self.open.iter().position(|p| p == path) else {
            return false;
        };
        self.open.remove(index);
        if let Some(mru_index) = self.mru.iter().position(|p| p == path) {
            self.mru.remove(mru_index);
        }
        if let Some(view_index) = self.views.iter().position(|v| v.path == path) {
            self.views.remove(view_index);
        }
        if self.active.as_deref() == Some(path) {
            self.active = self.mru.first().cloned();
        }
        true
    }

    /// Closes the active path, if any, and returns it.
    pub fn close_active(&mut self) -> Option<PathBuf> {
        let active = self.active.clone()?;
        if self.close(&active) {
            Some(active)
        } else {
            None
        }
    }

    /// Open paths in first-opened order.
    #[must_use]
    pub fn open_paths(&self) -> &[PathBuf] {
        &self.open
    }

    /// Open paths in most-recently-used order (index `0` is most recent).
    #[must_use]
    pub fn mru_paths(&self) -> &[PathBuf] {
        &self.mru
    }

    /// The active path, if any path is open.
    #[must_use]
    pub fn active_path(&self) -> Option<&Path> {
        self.active.as_deref()
    }

    /// Whether `path` is currently open.
    #[must_use]
    pub fn is_open(&self, path: &Path) -> bool {
        self.open.iter().any(|p| p == path)
    }

    /// Number of open paths.
    #[must_use]
    pub fn len(&self) -> usize {
        self.open.len()
    }

    /// Whether no paths are open.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    /// Position of `path` in first-opened order, if open.
    #[must_use]
    pub fn index_of(&self, path: &Path) -> Option<usize> {
        self.open.iter().position(|p| p == path)
    }

    /// Activates the next (`forward == true`) or previous open path
    /// in first-opened order, wrapping around at both ends, and
    /// returns it. With zero or one open path this is a no-op that
    /// returns the active path (or `None`).
    pub fn cycle_active(&mut self, forward: bool) -> Option<PathBuf> {
        if self.open.is_empty() {
            return None;
        }
        let current = self
            .active
            .as_ref()
            .and_then(|active| self.open.iter().position(|p| p == active))
            .unwrap_or(0);
        let len = self.open.len();
        let next = if forward {
            (current + 1) % len
        } else {
            (current + len - 1) % len
        };
        let path = self.open[next].clone();
        self.touch_mru(&path);
        self.active = Some(path.clone());
        Some(path)
    }

    /// Records view state for an open `state.path`.
    ///
    /// Returns `false` (and stores nothing) if the path is not open,
    /// so view state can never outlive its document in the session.
    /// Re-recording a path replaces its previous state in place.
    pub fn set_view_state(&mut self, state: DocumentViewState) -> bool {
        if !self.is_open(&state.path) {
            return false;
        }
        match self.views.iter_mut().find(|v| v.path == state.path) {
            Some(existing) => *existing = state,
            None => self.views.push(state),
        }
        true
    }

    /// Stored view state for `path`, if any was recorded.
    #[must_use]
    pub fn view_state(&self, path: &Path) -> Option<&DocumentViewState> {
        self.views.iter().find(|v| v.path == path)
    }

    /// All stored view states, in first-recorded order.
    #[must_use]
    pub fn view_states(&self) -> &[DocumentViewState] {
        &self.views
    }

    /// Forgets any view state stored for `path` (the document stays
    /// open). Returns `true` if state was removed.
    pub fn clear_view_state(&mut self, path: &Path) -> bool {
        let Some(index) = self.views.iter().position(|v| v.path == path) else {
            return false;
        };
        self.views.remove(index);
        true
    }

    /// Removes every open path for which `exists` returns `false`
    /// (e.g. a file that no longer exists on disk) and returns the
    /// number of open paths pruned.
    ///
    /// Pruned paths are removed from the open list, the MRU list,
    /// and the stored view states, preserving the relative order of
    /// what remains. If the active path is pruned (or was somehow
    /// dangling), it is repaired exactly as in
    /// [`restore`](Self::restore) and [`close`](Self::close): the
    /// first remaining MRU path becomes active, or `None` if no
    /// paths remain. A surviving active path is left unchanged.
    ///
    /// `exists` is consulted once per open path; MRU and view-state
    /// filtering reuses the retained open list rather than calling
    /// the predicate again. Pruning when every path exists is a
    /// no-op returning `0`; pruning everything leaves a valid empty
    /// session. This method does no filesystem access itself — the
    /// predicate (typically `|p| p.exists()`) stays the caller's.
    pub fn prune_missing(&mut self, exists: impl Fn(&Path) -> bool) -> usize {
        let before = self.open.len();
        self.open.retain(|path| exists(path));
        self.mru.retain(|path| self.open.contains(path));
        self.views.retain(|view| self.open.contains(&view.path));
        if self
            .active
            .as_ref()
            .is_none_or(|active| !self.open.contains(active))
        {
            self.active = self.mru.first().cloned();
        }
        before - self.open.len()
    }

    /// Captures a serialisation-ready snapshot of this session.
    #[must_use]
    pub fn snapshot(&self) -> SessionSnapshot {
        SessionSnapshot {
            open: self.open.clone(),
            mru: self.mru.clone(),
            active: self.active.clone(),
            views: self.views.clone(),
        }
    }

    /// Rebuilds a session from `snapshot`, sanitising it so the
    /// session invariants hold regardless of input:
    ///
    /// * `open` is de-duplicated (first occurrence wins);
    /// * `mru` keeps only open paths (de-duplicated, snapshot order),
    ///   with any remaining open paths appended in open order;
    /// * `active` falls back to the MRU front when it is missing or
    ///   not open;
    /// * view states for non-open or duplicate paths are dropped
    ///   (first state per path wins).
    #[must_use]
    pub fn restore(snapshot: SessionSnapshot) -> Self {
        let mut open: Vec<PathBuf> = Vec::new();
        for path in snapshot.open {
            if !open.contains(&path) {
                open.push(path);
            }
        }

        let mut mru: Vec<PathBuf> = Vec::new();
        for path in &snapshot.mru {
            if open.contains(path) && !mru.contains(path) {
                mru.push(path.clone());
            }
        }
        for path in &open {
            if !mru.contains(path) {
                mru.push(path.clone());
            }
        }

        let active = snapshot
            .active
            .filter(|path| open.contains(path))
            .or_else(|| mru.first().cloned());

        let mut views: Vec<DocumentViewState> = Vec::new();
        for view in snapshot.views {
            if open.contains(&view.path) && !views.iter().any(|existing| existing.path == view.path)
            {
                views.push(view);
            }
        }

        Self {
            open,
            mru,
            active,
            views,
        }
    }

    fn touch_mru(&mut self, path: &Path) {
        if let Some(index) = self.mru.iter().position(|p| p == path) {
            self.mru.remove(index);
        }
        self.mru.insert(0, path.to_path_buf());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(list: &[PathBuf]) -> Vec<String> {
        list.iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn open_tracks_active_and_mru() {
        let mut s = Session::new();
        assert!(s.is_empty());
        assert_eq!(s.active_path(), None);

        assert!(s.open("/docs/a.md"));
        assert!(s.open("/docs/b.md"));
        assert!(s.open("/docs/c.md"));

        assert_eq!(s.len(), 3);
        assert_eq!(s.active_path(), Some(Path::new("/docs/c.md")));
        // Open order = first-opened order; MRU = most-recent first.
        assert_eq!(
            paths(s.open_paths()),
            ["/docs/a.md", "/docs/b.md", "/docs/c.md"]
        );
        assert_eq!(
            paths(s.mru_paths()),
            ["/docs/c.md", "/docs/b.md", "/docs/a.md"]
        );
        assert!(s.is_open(Path::new("/docs/a.md")));
    }

    #[test]
    fn reopen_moves_to_mru_front_without_duplicating() {
        let mut s = Session::new();
        s.open("/a");
        s.open("/b");
        s.open("/c");

        assert!(!s.open("/a"), "already open");
        assert_eq!(s.len(), 3);
        assert_eq!(paths(s.open_paths()), ["/a", "/b", "/c"]);
        assert_eq!(paths(s.mru_paths()), ["/a", "/c", "/b"]);
        assert_eq!(s.active_path(), Some(Path::new("/a")));
    }

    #[test]
    fn set_active_only_for_open_paths() {
        let mut s = Session::new();
        s.open("/a");
        s.open("/b");
        s.open("/c");

        assert!(!s.set_active(Path::new("/missing")));
        assert_eq!(s.active_path(), Some(Path::new("/c")));

        assert!(s.set_active(Path::new("/a")));
        assert_eq!(s.active_path(), Some(Path::new("/a")));
        assert_eq!(paths(s.mru_paths()), ["/a", "/c", "/b"]);
    }

    #[test]
    fn closing_active_falls_back_to_mru() {
        let mut s = Session::new();
        s.open("/a");
        s.open("/b");
        s.open("/c");
        s.set_active(Path::new("/a")); // MRU: a, c, b

        assert!(s.close(Path::new("/a")));
        assert_eq!(s.active_path(), Some(Path::new("/c")));
        assert_eq!(paths(s.open_paths()), ["/b", "/c"]);
        assert_eq!(paths(s.mru_paths()), ["/c", "/b"]);

        // Closing a non-active path leaves the active path alone.
        assert!(s.close(Path::new("/b")));
        assert_eq!(s.active_path(), Some(Path::new("/c")));

        assert!(!s.close(Path::new("/b")), "already closed");
        assert!(s.close(Path::new("/c")));
        assert_eq!(s.active_path(), None);
        assert!(s.is_empty());
    }

    #[test]
    fn close_active() {
        let mut s = Session::new();
        assert_eq!(s.close_active(), None);
        s.open("/a");
        s.open("/b");
        assert_eq!(s.close_active(), Some(PathBuf::from("/b")));
        assert_eq!(s.active_path(), Some(Path::new("/a")));
        assert_eq!(s.close_active(), Some(PathBuf::from("/a")));
        assert_eq!(s.close_active(), None);
    }

    #[test]
    fn view_state_lifecycle() {
        let mut s = Session::new();
        s.open("/a.md");
        s.open("/b.md");

        let mut view = DocumentViewState::new("/a.md");
        view.cursor_byte = 42;
        view.anchor_byte = Some(10);
        view.scroll_line = 7;
        assert_eq!(view.selection_range(), Some((10, 42)));

        assert!(!s.set_view_state(DocumentViewState::new("/missing.md")));
        assert!(s.set_view_state(view));
        assert_eq!(
            s.view_state(Path::new("/a.md")).expect("view").scroll_line,
            7
        );
        assert_eq!(s.view_state(Path::new("/b.md")), None);
        assert_eq!(s.index_of(Path::new("/b.md")), Some(1));

        // Re-recording replaces in place rather than duplicating.
        let mut updated = DocumentViewState::new("/a.md");
        updated.cursor_byte = 1;
        assert!(s.set_view_state(updated));
        assert_eq!(s.view_states().len(), 1);
        assert_eq!(
            s.view_state(Path::new("/a.md")).expect("view").cursor_byte,
            1
        );

        // Closing drops the view state with the document.
        assert!(s.close(Path::new("/a.md")));
        assert_eq!(s.view_state(Path::new("/a.md")), None);
        assert!(!s.clear_view_state(Path::new("/b.md")));
    }

    #[test]
    fn cycle_active_wraps_in_open_order() {
        let mut s = Session::new();
        assert_eq!(s.cycle_active(true), None);
        s.open("/a");
        s.open("/b");
        s.open("/c");
        assert_eq!(s.active_path(), Some(Path::new("/c")));
        assert_eq!(s.cycle_active(true), Some(PathBuf::from("/a")), "wraps");
        assert_eq!(s.cycle_active(true), Some(PathBuf::from("/b")));
        assert_eq!(s.cycle_active(false), Some(PathBuf::from("/a")));
        assert_eq!(
            s.cycle_active(false),
            Some(PathBuf::from("/c")),
            "wraps back"
        );
        assert_eq!(s.mru_paths()[0], PathBuf::from("/c"));
    }

    #[test]
    fn prune_missing_removes_from_all_places_and_repairs_active() {
        let mut s = Session::new();
        s.open("/a.md");
        s.open("/b.md");
        s.open("/c.md");
        assert!(s.set_active(Path::new("/b.md"))); // MRU: b, c, a
        for path in ["/a.md", "/b.md", "/c.md"] {
            assert!(s.set_view_state(DocumentViewState::new(path)));
        }

        let pruned = s.prune_missing(|p| p != Path::new("/b.md"));

        assert_eq!(pruned, 1);
        assert_eq!(paths(s.open_paths()), ["/a.md", "/c.md"]);
        assert_eq!(paths(s.mru_paths()), ["/c.md", "/a.md"]);
        assert_eq!(
            s.active_path(),
            Some(Path::new("/c.md")),
            "pruned active falls back to the MRU front"
        );
        assert!(!s.is_open(Path::new("/b.md")));
        assert_eq!(s.view_state(Path::new("/b.md")), None);
        assert!(s.view_state(Path::new("/a.md")).is_some());
        assert!(s.view_state(Path::new("/c.md")).is_some());
        assert_eq!(s.len(), 2);
    }

    #[test]
    fn prune_missing_keeps_surviving_active() {
        // Restore can produce an active path that is not the MRU
        // front; pruning a different path must not move it.
        let mut s = Session::restore(SessionSnapshot {
            open: vec![
                PathBuf::from("/a"),
                PathBuf::from("/b"),
                PathBuf::from("/c"),
            ],
            mru: vec![
                PathBuf::from("/c"),
                PathBuf::from("/b"),
                PathBuf::from("/a"),
            ],
            active: Some(PathBuf::from("/a")),
            views: Vec::new(),
        });
        assert_eq!(s.active_path(), Some(Path::new("/a")));

        assert_eq!(s.prune_missing(|p| p != Path::new("/b")), 1);
        assert_eq!(s.active_path(), Some(Path::new("/a")));
        assert_eq!(paths(s.mru_paths()), ["/c", "/a"]);
    }

    #[test]
    fn prune_missing_noop_when_all_exist() {
        let mut s = Session::new();
        s.open("/a.md");
        s.open("/b.md");
        assert!(s.set_view_state(DocumentViewState::new("/a.md")));
        let before = s.clone();

        assert_eq!(s.prune_missing(|_| true), 0);
        assert_eq!(s, before);
    }

    #[test]
    fn prune_missing_all_leaves_valid_empty_session() {
        let mut s = Session::new();
        s.open("/a.md");
        s.open("/b.md");
        assert!(s.set_view_state(DocumentViewState::new("/a.md")));

        assert_eq!(s.prune_missing(|_| false), 2);
        assert!(s.is_empty());
        assert_eq!(s.active_path(), None);
        assert!(s.open_paths().is_empty());
        assert!(s.mru_paths().is_empty());
        assert!(s.view_states().is_empty());
        assert_eq!(Session::restore(s.snapshot()), s);
    }

    #[test]
    fn prune_then_snapshot_restore_round_trips() {
        let mut s = Session::new();
        s.open("/a.md");
        s.open("/b.md");
        s.open("/c.md");
        assert!(s.set_active(Path::new("/b.md")));
        let mut view_c = DocumentViewState::new("/c.md");
        view_c.cursor_byte = 11;
        assert!(s.set_view_state(view_c));
        assert!(s.set_view_state(DocumentViewState::new("/b.md")));

        assert_eq!(s.prune_missing(|p| p != Path::new("/b.md")), 1);

        let restored = Session::restore(s.snapshot());
        assert_eq!(restored, s);
        assert_eq!(
            restored
                .view_state(Path::new("/c.md"))
                .expect("view")
                .cursor_byte,
            11
        );
    }

    #[test]
    fn snapshot_pruned_matches_live_prune_and_is_pure() {
        let mut s = Session::new();
        s.open("/a");
        s.open("/b");
        s.open("/c");
        assert!(s.set_active(Path::new("/b"))); // MRU: b, c, a
        assert!(s.set_view_state(DocumentViewState::new("/b")));
        assert!(s.set_view_state(DocumentViewState::new("/c")));
        let snapshot = s.snapshot();

        let (pruned_snapshot, count) = snapshot.pruned(|p| p != Path::new("/b"));

        assert_eq!(count, 1);
        assert_eq!(
            pruned_snapshot.open,
            [PathBuf::from("/a"), PathBuf::from("/c")]
        );
        assert_eq!(
            pruned_snapshot.mru,
            [PathBuf::from("/c"), PathBuf::from("/a")]
        );
        assert_eq!(pruned_snapshot.active, Some(PathBuf::from("/c")));
        assert_eq!(pruned_snapshot.views.len(), 1);
        assert_eq!(pruned_snapshot.views[0].path, PathBuf::from("/c"));
        // Pure: the source snapshot is unchanged and the result
        // equals pruning the live session.
        assert_eq!(snapshot.open.len(), 3);
        assert_eq!(s.prune_missing(|p| p != Path::new("/b")), count);
        assert_eq!(s.snapshot(), pruned_snapshot);
    }

    #[test]
    fn snapshot_pruned_repairs_dangling_active() {
        let snapshot = SessionSnapshot {
            open: vec![
                PathBuf::from("/a"),
                PathBuf::from("/b"),
                PathBuf::from("/c"),
            ],
            mru: vec![
                PathBuf::from("/c"),
                PathBuf::from("/b"),
                PathBuf::from("/a"),
            ],
            active: Some(PathBuf::from("/b")),
            views: vec![
                DocumentViewState::new("/b"),
                DocumentViewState::new("/ghost"),
            ],
        };

        let (pruned, count) = snapshot.pruned(|p| p != Path::new("/b"));

        assert_eq!(count, 1);
        assert_eq!(pruned.active, Some(PathBuf::from("/c")));
        assert!(pruned.views.is_empty(), "pruned/ghost views dropped");
        let restored = Session::restore(pruned);
        assert_eq!(paths(restored.open_paths()), ["/a", "/c"]);
    }

    #[test]
    fn snapshot_restore_round_trip() {
        let mut s = Session::new();
        s.open("/a");
        s.open("/b");
        s.set_active(Path::new("/a"));
        let mut view = DocumentViewState::new("/b");
        view.cursor_byte = 5;
        assert!(s.set_view_state(view));

        let restored = Session::restore(s.snapshot());
        assert_eq!(restored, s);
    }

    #[test]
    fn restore_sanitises_inconsistent_snapshot() {
        let mut stale = DocumentViewState::new("/ghost");
        stale.cursor_byte = 99;
        let mut duplicate = DocumentViewState::new("/a");
        duplicate.cursor_byte = 3;
        let snapshot = SessionSnapshot {
            open: vec![
                PathBuf::from("/a"),
                PathBuf::from("/b"),
                PathBuf::from("/a"),
            ],
            mru: vec![
                PathBuf::from("/ghost"),
                PathBuf::from("/b"),
                PathBuf::from("/b"),
            ],
            active: Some(PathBuf::from("/ghost")),
            views: vec![stale, DocumentViewState::new("/a"), duplicate],
        };
        let s = Session::restore(snapshot);
        assert_eq!(paths(s.open_paths()), ["/a", "/b"]);
        // MRU: snapshot order for known paths, then missing open paths.
        assert_eq!(paths(s.mru_paths()), ["/b", "/a"]);
        assert_eq!(
            s.active_path(),
            Some(Path::new("/b")),
            "dangling active falls back to MRU front"
        );
        assert_eq!(s.view_states().len(), 1);
        assert_eq!(
            s.view_state(Path::new("/a")).expect("view").cursor_byte,
            0,
            "first view state per path wins"
        );
        assert_eq!(s.view_state(Path::new("/ghost")), None);
    }

    #[test]
    fn restore_empty_snapshot_and_missing_mru_or_active() {
        // A wholly empty snapshot restores to a valid empty session.
        let empty = Session::restore(SessionSnapshot::default());
        assert!(empty.is_empty());
        assert_eq!(empty.active_path(), None);
        assert!(empty.mru_paths().is_empty());
        assert!(empty.view_states().is_empty());

        // No MRU and no active: remaining open paths are appended to
        // the MRU in open order, and its front becomes active.
        let s = Session::restore(SessionSnapshot {
            open: vec![PathBuf::from("/a"), PathBuf::from("/b")],
            mru: Vec::new(),
            active: None,
            views: Vec::new(),
        });
        assert_eq!(paths(s.mru_paths()), ["/a", "/b"]);
        assert_eq!(s.active_path(), Some(Path::new("/a")));

        // Missing active with a partial MRU: active is the MRU front,
        // not the first open path.
        let s = Session::restore(SessionSnapshot {
            open: vec![PathBuf::from("/a"), PathBuf::from("/b")],
            mru: vec![PathBuf::from("/b")],
            active: None,
            views: Vec::new(),
        });
        assert_eq!(paths(s.mru_paths()), ["/b", "/a"]);
        assert_eq!(s.active_path(), Some(Path::new("/b")));
    }

    #[test]
    fn restore_preserves_valid_active_and_drops_orphan_views() {
        let mut ghost_view = DocumentViewState::new("/ghost");
        ghost_view.cursor_byte = 9;
        let mut first_a = DocumentViewState::new("/a");
        first_a.cursor_byte = 1;
        let mut duplicate_a = DocumentViewState::new("/a");
        duplicate_a.cursor_byte = 2;
        let s = Session::restore(SessionSnapshot {
            open: vec![PathBuf::from("/a"), PathBuf::from("/b")],
            mru: vec![
                PathBuf::from("/ghost"),
                PathBuf::from("/b"),
                PathBuf::from("/b"),
                PathBuf::from("/ghost"),
            ],
            // Valid but not the MRU front: preserved as-is.
            active: Some(PathBuf::from("/a")),
            views: vec![ghost_view, first_a, duplicate_a],
        });
        assert_eq!(paths(s.open_paths()), ["/a", "/b"]);
        assert_eq!(paths(s.mru_paths()), ["/b", "/a"]);
        assert_eq!(s.active_path(), Some(Path::new("/a")));
        assert_eq!(s.view_states().len(), 1);
        assert_eq!(
            s.view_state(Path::new("/a")).expect("view").cursor_byte,
            1,
            "first view state per path wins"
        );
        assert_eq!(s.view_state(Path::new("/ghost")), None);
    }

    #[test]
    fn cycle_active_single_path_and_empty_backward() {
        let mut s = Session::new();
        assert_eq!(s.cycle_active(false), None);
        assert!(s.open("/only"));
        assert_eq!(s.cycle_active(true), Some(PathBuf::from("/only")));
        assert_eq!(s.cycle_active(false), Some(PathBuf::from("/only")));
        assert_eq!(s.active_path(), Some(Path::new("/only")));
        assert_eq!(s.len(), 1);
        assert_eq!(paths(s.mru_paths()), ["/only"]);
    }

    #[test]
    fn clear_view_state_success_keeps_document_open() {
        let mut s = Session::new();
        s.open("/a.md");
        s.open("/b.md");
        assert!(s.set_view_state(DocumentViewState::new("/a.md")));
        assert!(s.set_view_state(DocumentViewState::new("/b.md")));

        assert!(s.clear_view_state(Path::new("/a.md")));
        assert_eq!(s.view_state(Path::new("/a.md")), None);
        assert!(
            s.is_open(Path::new("/a.md")),
            "clearing a view keeps the path open"
        );
        assert!(
            s.view_state(Path::new("/b.md")).is_some(),
            "other views untouched"
        );
        assert!(!s.clear_view_state(Path::new("/a.md")), "already cleared");
        assert!(!s.clear_view_state(Path::new("/missing")), "never recorded");
    }

    #[test]
    fn set_view_state_unopened_path_is_dropped() {
        let mut s = Session::new();
        s.open("/a.md");
        assert!(!s.set_view_state(DocumentViewState::new("/ghost.md")));
        assert_eq!(s.view_state(Path::new("/ghost.md")), None);
        assert!(s.view_states().is_empty());
        assert!(!s.is_open(Path::new("/ghost.md")));
    }

    #[test]
    fn view_state_selection_range_ordering_cases() {
        let fresh = DocumentViewState::new("/a");
        assert_eq!(fresh.cursor_byte, 0);
        assert_eq!(fresh.anchor_byte, None);
        assert_eq!(fresh.scroll_line, 0);
        assert_eq!(fresh.selection_range(), None);

        let mut reversed = DocumentViewState::new("/a");
        reversed.cursor_byte = 4;
        reversed.anchor_byte = Some(9);
        assert_eq!(reversed.selection_range(), Some((4, 9)));

        let mut collapsed = DocumentViewState::new("/a");
        collapsed.cursor_byte = 5;
        collapsed.anchor_byte = Some(5);
        assert_eq!(collapsed.selection_range(), Some((5, 5)));
    }
}
