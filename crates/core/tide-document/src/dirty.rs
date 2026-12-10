//! Tracks the revision last written to disk, for dirty detection.

use tide_types::Revision;

/// Tracks the revision last written to disk, for dirty detection.
///
/// Pure value type: the caller saves the buffer, then calls
/// [`mark_saved`](Self::mark_saved) with the buffer's revision at save
/// time. Edits after that point make the document dirty again; undoing
/// back to the saved revision makes it clean again. Loading a different
/// file into the buffer is expressed by calling `mark_saved` with the
/// new buffer's revision (re-baselining) — there is intentionally no
/// separate `reset`: the two operations were identical.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirtyTracker {
    saved_revision: Revision,
}

impl DirtyTracker {
    /// Creates a tracker whose saved revision is `revision`.
    #[must_use]
    pub fn new(revision: Revision) -> Self {
        Self {
            saved_revision: revision,
        }
    }

    /// The revision most recently marked saved.
    #[must_use]
    pub fn saved_revision(&self) -> Revision {
        self.saved_revision
    }

    /// Whether `current` differs from the saved revision.
    #[must_use]
    pub fn is_dirty(&self, current: Revision) -> bool {
        current != self.saved_revision
    }

    /// Records `revision` (the buffer revision at save time, or a new
    /// file's baseline revision) as saved.
    pub fn mark_saved(&mut self, revision: Revision) {
        self.saved_revision = revision;
    }
}

impl Default for DirtyTracker {
    fn default() -> Self {
        Self::new(Revision::INITIAL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dirty_tracker_round_trip() {
        let mut tracker = DirtyTracker::new(Revision::INITIAL);
        assert!(!tracker.is_dirty(Revision::INITIAL));
        assert!(tracker.is_dirty(Revision(1)));
        tracker.mark_saved(Revision(2));
        assert_eq!(tracker.saved_revision(), Revision(2));
        assert!(!tracker.is_dirty(Revision(2)));
        assert!(tracker.is_dirty(Revision(3)));
        assert!(
            !tracker.is_dirty(Revision(2)),
            "undo back to the saved revision is clean again"
        );
        tracker.mark_saved(Revision(9));
        assert!(!tracker.is_dirty(Revision(9)));
        assert_eq!(DirtyTracker::default().saved_revision(), Revision::INITIAL);
    }
    #[test]
    fn dirty_tracker_resave_transitions() {
        let mut tracker = DirtyTracker::new(Revision(5));
        assert!(!tracker.is_dirty(Revision(5)));
        assert!(
            tracker.is_dirty(Revision(4)),
            "earlier revision differs too"
        );
        tracker.mark_saved(Revision(5));
        assert!(!tracker.is_dirty(Revision(5)), "re-saving same revision");
        tracker.mark_saved(Revision(6));
        assert!(!tracker.is_dirty(Revision(6)));
        assert!(
            tracker.is_dirty(Revision(5)),
            "previous saved revision now dirty"
        );
        tracker.mark_saved(Revision(10));
        assert_eq!(tracker.saved_revision(), Revision(10));
        assert!(!tracker.is_dirty(Revision(10)));
        assert!(tracker.is_dirty(Revision(6)));
        // Saving an older revision (e.g. undo-to-disk) re-baselines again.
        tracker.mark_saved(Revision(3));
        assert!(!tracker.is_dirty(Revision(3)));
        assert!(tracker.is_dirty(Revision(10)));
    }
}
