//! Open-document session model and per-document view state.

use std::path::{Path, PathBuf};

use tide_types::{ByteOffset, SourceRange, paths::dedup_paths};

/// Per-document view state, restored when a document is reopened.
///
/// Coordinates stay in their own systems: `cursor_byte` and
/// `anchor_byte` are [`ByteOffset`]s (UTF-8 byte offsets, to be snapped
/// to grapheme boundaries by the editor on restore), while
/// `scroll_line` is a zero-based line index (a count). Pure data — the
/// integrator serialises it and owns any clamping against the restored
/// buffer's length.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DocumentViewState {
    /// Document this state belongs to.
    pub path: PathBuf,
    /// Cursor position as a UTF-8 byte offset.
    #[serde(default)]
    pub cursor_byte: ByteOffset,
    /// Selection anchor as a UTF-8 byte offset, if a selection was active.
    #[serde(default)]
    pub anchor_byte: Option<ByteOffset>,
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
            cursor_byte: ByteOffset::ZERO,
            anchor_byte: None,
            scroll_line: 0,
        }
    }

    /// The active selection as a byte [`SourceRange`], if both ends are set.
    #[must_use]
    pub fn selection_range(&self) -> Option<SourceRange> {
        let anchor = self.anchor_byte?;
        SourceRange::try_new(anchor.min(self.cursor_byte), anchor.max(self.cursor_byte))
    }
}

/// Open-document session state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Session {
    open: Vec<PathBuf>,
    mru: Vec<PathBuf>,
    active: Option<PathBuf>,
    views: Vec<DocumentViewState>,
}

impl Session {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens `path` and makes it active (and most-recently-used).
    /// Returns `true` if `path` was newly opened.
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
    /// Returns `false` (and changes nothing) if `path` is not open.
    pub fn set_active(&mut self, path: &Path) -> bool {
        if !self.open.iter().any(|p| p == path) {
            return false;
        }
        self.touch_mru(path);
        self.active = Some(path.to_path_buf());
        true
    }

    /// Closes `path`. Returns `true` if it was open. If the closed path
    /// was active, the most-recent remaining path becomes active.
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

    /// Activates the next/previous open path in first-opened order,
    /// wrapping around at both ends, and returns it.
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

    /// Records view state for an open `state.path`. Returns `false`
    /// (stores nothing) if the path is not open.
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

    /// Forgets any view state stored for `path` (the document stays open).
    pub fn clear_view_state(&mut self, path: &Path) -> bool {
        let Some(index) = self.views.iter().position(|v| v.path == path) else {
            return false;
        };
        self.views.remove(index);
        true
    }

    /// Removes every open path for which `exists` returns `false` and
    /// returns the number of open paths pruned. Pruned paths leave the
    /// open/MRU lists and lose their view states; a pruned active path
    /// is repaired to the MRU front (see [`repair_active`](Self::repair_active)).
    pub fn prune_missing(&mut self, exists: impl Fn(&Path) -> bool) -> usize {
        let before = self.open.len();
        self.open.retain(|path| exists(path));
        self.mru.retain(|path| self.open.contains(path));
        self.views.retain(|view| self.open.contains(&view.path));
        self.repair_active();
        before - self.open.len()
    }

    /// Shared active-path repair used by restore and prune: if `active`
    /// is missing or not open, fall back to the MRU front.
    fn repair_active(&mut self) {
        if self
            .active
            .as_ref()
            .is_none_or(|active| !self.open.contains(active))
        {
            self.active = self.mru.first().cloned();
        }
    }

    /// Captures a serialisation-ready snapshot of this session.
    #[must_use]
    pub fn snapshot(&self) -> crate::snapshot::SessionSnapshot {
        crate::snapshot::SessionSnapshot {
            open: self.open.clone(),
            mru: self.mru.clone(),
            active: self.active.clone(),
            views: self.views.clone(),
        }
    }

    /// Rebuilds a session from `snapshot`, sanitising it so the session
    /// invariants hold regardless of input: `open` de-duplicated (first
    /// wins, via the shared `dedup_paths`); `mru` restricted to open
    /// paths with missing open paths appended; `active` repaired to the
    /// MRU front when missing/dangling; view states for non-open or
    /// duplicate paths dropped (first per path wins).
    #[must_use]
    pub fn restore(snapshot: crate::snapshot::SessionSnapshot) -> Self {
        let open = dedup_paths(snapshot.open);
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
        let mut views: Vec<DocumentViewState> = Vec::new();
        for view in snapshot.views {
            if open.contains(&view.path) && !views.iter().any(|existing| existing.path == view.path)
            {
                views.push(view);
            }
        }
        let mut session = Self {
            open,
            mru,
            active: snapshot.active,
            views,
        };
        session.repair_active();
        session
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
    use crate::snapshot::SessionSnapshot;
    use tide_types::ByteOffset;
    fn paths(list: &[PathBuf]) -> Vec<String> {
        list.iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
    }
    fn sr(a: usize, b: usize) -> tide_types::SourceRange {
        tide_types::SourceRange::try_new(ByteOffset(a), ByteOffset(b)).expect("valid")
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
        view.cursor_byte = ByteOffset(42);
        view.anchor_byte = Some(ByteOffset(10));
        view.scroll_line = 7;
        assert_eq!(view.selection_range(), Some(sr(10, 42)));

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
        updated.cursor_byte = ByteOffset(1);
        assert!(s.set_view_state(updated));
        assert_eq!(s.view_states().len(), 1);
        assert_eq!(
            s.view_state(Path::new("/a.md")).expect("view").cursor_byte,
            ByteOffset(1)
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
        view_c.cursor_byte = ByteOffset(11);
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
            ByteOffset(11)
        );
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
        assert_eq!(fresh.cursor_byte, ByteOffset(0));
        assert_eq!(fresh.anchor_byte, None);
        assert_eq!(fresh.scroll_line, 0);
        assert_eq!(fresh.selection_range(), None);

        let mut reversed = DocumentViewState::new("/a");
        reversed.cursor_byte = ByteOffset(4);
        reversed.anchor_byte = Some(ByteOffset(9));
        assert_eq!(reversed.selection_range(), Some(sr(4, 9)));

        let mut collapsed = DocumentViewState::new("/a");
        collapsed.cursor_byte = ByteOffset(5);
        collapsed.anchor_byte = Some(ByteOffset(5));
        assert_eq!(collapsed.selection_range(), Some(sr(5, 5)));
    }
}
