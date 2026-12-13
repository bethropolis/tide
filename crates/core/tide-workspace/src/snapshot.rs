//! A serialisation-ready snapshot of a [`Workspace`](crate::Workspace).

use std::path::Path;

use crate::model::Workspace;

/// A serialisation-ready snapshot of a [`Workspace`]'s roots.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct WorkspaceSnapshot {
    /// Roots in insertion order.
    #[serde(default)]
    pub roots: Vec<std::path::PathBuf>,
    /// Per-workspace badges-mode override (`"strict"`/`"off"`; plan
    /// §4). Absent (the default) means "no override — use the
    /// `[badges] mode` config default". Serialised only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badges_mode: Option<String>,
}

impl WorkspaceSnapshot {
    /// This snapshot de-duplicated exactly as [`Workspace::restore`]
    /// de-duplicates it.
    #[must_use]
    pub fn sanitised(self) -> Self {
        Workspace::restore(self).snapshot()
    }

    /// Returns a copy with roots failing `exists` removed, plus the
    /// number pruned. Sanitises first (see [`sanitised`](Self::sanitised)),
    /// then prunes with the same rules as [`Workspace::prune_missing`].
    /// `self` is unchanged.
    #[must_use]
    pub fn pruned(&self, exists: impl Fn(&Path) -> bool) -> (Self, usize) {
        let mut workspace = Workspace::restore(self.clone());
        let pruned = workspace.prune_missing(exists);
        (workspace.snapshot(), pruned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Workspace;
    use std::path::PathBuf;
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
            badges_mode: None,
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
}
