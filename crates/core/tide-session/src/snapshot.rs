//! A serialisation-ready snapshot of a [`Session`](crate::Session).

use std::path::{Path, PathBuf};

use crate::model::{DocumentViewState, Session};

/// A serialisation-ready snapshot of a [`Session`].
///
/// Produced by [`Session::snapshot`] and consumed by
/// [`Session::restore`], which sanitises inconsistent snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct SessionSnapshot {
    #[serde(default)]
    pub open: Vec<PathBuf>,
    #[serde(default)]
    pub mru: Vec<PathBuf>,
    #[serde(default)]
    pub active: Option<PathBuf>,
    #[serde(default)]
    pub views: Vec<DocumentViewState>,
}

impl SessionSnapshot {
    /// This snapshot sanitised exactly as [`Session::restore`] sanitises
    /// it (de-duplicated open, MRU restricted/appended, active repaired,
    /// orphan/duplicate views dropped). Equivalent to
    /// `Session::restore(self.clone()).snapshot()` without the round-trip
    /// through the live type being visible to callers.
    #[must_use]
    pub fn sanitised(self) -> Self {
        Session::restore(self).snapshot()
    }

    /// Returns a copy with paths failing `exists` removed, plus the
    /// number of open paths pruned. Sanitises first (see
    /// [`sanitised`](Self::sanitised)), then prunes with the same rules
    /// as [`Session::prune_missing`]. `self` is unchanged.
    #[must_use]
    pub fn pruned(&self, exists: impl Fn(&Path) -> bool) -> (Self, usize) {
        let mut session = Session::restore(self.clone());
        let pruned = session.prune_missing(exists);
        (session.snapshot(), pruned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DocumentViewState, Session};
    use tide_types::ByteOffset;
    fn paths(list: &[PathBuf]) -> Vec<String> {
        list.iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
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
        view.cursor_byte = ByteOffset(5);
        assert!(s.set_view_state(view));

        let restored = Session::restore(s.snapshot());
        assert_eq!(restored, s);
    }
    #[test]
    fn restore_sanitises_inconsistent_snapshot() {
        let mut stale = DocumentViewState::new("/ghost");
        stale.cursor_byte = ByteOffset(99);
        let mut duplicate = DocumentViewState::new("/a");
        duplicate.cursor_byte = ByteOffset(3);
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
            ByteOffset(0),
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
        ghost_view.cursor_byte = ByteOffset(9);
        let mut first_a = DocumentViewState::new("/a");
        first_a.cursor_byte = ByteOffset(1);
        let mut duplicate_a = DocumentViewState::new("/a");
        duplicate_a.cursor_byte = ByteOffset(2);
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
            ByteOffset(1),
            "first view state per path wins"
        );
        assert_eq!(s.view_state(Path::new("/ghost")), None);
    }
}
