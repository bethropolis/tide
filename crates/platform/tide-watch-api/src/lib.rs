//! Filesystem-watch contract.
//!
//! Tide-owned event types: no `notify` (or other backend) types appear in
//! this API. Backend adapters (for example `tide-watch-notify`) translate
//! their native events into [`WatchEvent`]s and deliver them over a
//! [`std::sync::mpsc`] channel. No async runtime is involved.
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

/// The kind of change a [`WatchEvent`] describes.
///
/// This is intentionally coarse: adapters map their richer native event
/// hierarchies onto these variants and drop backend-specific detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WatchKind {
    /// A file or folder was created.
    Created,
    /// The contents or metadata of an existing path changed.
    Changed,
    /// A file or folder was removed (or moved out of the watched tree).
    Removed,
    /// A path was renamed or moved. For a rename within the watched tree,
    /// `paths` holds `[from, to]` when the backend reports both.
    Renamed,
    /// Anything else, including backend "rescan" notices signalling that
    /// events may have been missed and watched state should be re-read.
    Other,
}

/// A single filesystem-change notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchEvent {
    /// Paths the event is about, as reported under the watched root.
    /// May be empty for backend meta-events such as a rescan notice.
    pub paths: Vec<PathBuf>,
    /// What happened to `paths`.
    pub kind: WatchKind,
}

impl WatchKind {
    /// All kinds, in declaration order.
    pub const ALL: [WatchKind; 5] = [
        WatchKind::Created,
        WatchKind::Changed,
        WatchKind::Removed,
        WatchKind::Renamed,
        WatchKind::Other,
    ];
}

impl WatchEvent {
    /// Creates an event of `kind` about `paths`.
    #[must_use]
    pub fn new(kind: WatchKind, paths: Vec<PathBuf>) -> Self {
        Self { paths, kind }
    }

    /// Whether this event concerns `path`.
    #[must_use]
    pub fn includes(&self, path: &Path) -> bool {
        self.paths.iter().any(|p| p == path)
    }

    /// First (primary) path, e.g. the rename source. `None` for
    /// path-less meta-events such as rescan notices.
    #[must_use]
    pub fn primary_path(&self) -> Option<&Path> {
        self.paths.first().map(PathBuf::as_path)
    }
}

/// Which [`WatchEvent`]s a consumer wants. Pure value logic: adapters
/// may apply it before delivery, consumers after receipt.
///
/// Rules: a kind filter (`None` = all kinds) is always applied. Path
/// filters apply per path and an event passes when *any* of its paths
/// passes (renames report `[from, to]`); path-less events (rescan
/// notices) are not filtered by path, only by kind. Excluded prefixes
/// win over an `under` prefix.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WatchFilter {
    allowed_kinds: Option<Vec<WatchKind>>,
    under: Option<PathBuf>,
    excluded: Vec<PathBuf>,
}

impl WatchFilter {
    /// A filter accepting everything.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Accept only the given kinds.
    #[must_use]
    pub fn only_kinds(kinds: impl IntoIterator<Item = WatchKind>) -> Self {
        Self {
            allowed_kinds: Some(kinds.into_iter().collect()),
            under: None,
            excluded: Vec::new(),
        }
    }

    /// Restrict to paths equal to or under `prefix` (chainable builder).
    #[must_use]
    pub fn under(mut self, prefix: impl Into<PathBuf>) -> Self {
        self.under = Some(prefix.into());
        self
    }

    /// Drop paths equal to or under `prefix` (chainable builder).
    #[must_use]
    pub fn excluding(mut self, prefix: impl Into<PathBuf>) -> Self {
        self.excluded.push(prefix.into());
        self
    }

    fn path_passes(&self, path: &Path) -> bool {
        if self
            .excluded
            .iter()
            .any(|excluded| path == excluded || path.starts_with(excluded))
        {
            return false;
        }
        match &self.under {
            Some(prefix) => path == prefix || path.starts_with(prefix),
            None => true,
        }
    }

    /// Whether `event` passes this filter.
    #[must_use]
    pub fn accepts(&self, event: &WatchEvent) -> bool {
        if let Some(allowed) = &self.allowed_kinds
            && !allowed.contains(&event.kind)
        {
            return false;
        }
        event.paths.is_empty() || event.paths.iter().any(|path| self.path_passes(path))
    }
}

/// Debounce-ready coalescing of a burst of [`WatchEvent`]s.
///
/// Backends emit several events per logical change (create + modify,
/// metadata churn). `push` folds single-path events for the same path
/// into one pending event — latest kind wins, except create-then-remove
/// inside one burst cancels out entirely. Multi-path events (renames)
/// and path-less meta-events pass through untouched (meta-events
/// deduplicated by kind). Order is first-occurrence. Callers drive
/// timing: drain after their debounce window (or immediately).
#[derive(Debug, Default)]
pub struct EventCoalescer {
    pending: Vec<WatchEvent>,
}

impl EventCoalescer {
    /// Creates an empty coalescer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of pending coalesced events.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// Whether nothing is pending.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Discards all pending events.
    pub fn clear(&mut self) {
        self.pending.clear();
    }

    /// Folds `event` into the pending set.
    pub fn push(&mut self, event: WatchEvent) {
        // Renames (multi-path or explicit kind) and path-less events
        // are never merged into single-path events.
        if event.paths.len() != 1 || event.kind == WatchKind::Renamed {
            if event.paths.is_empty()
                && self
                    .pending
                    .iter()
                    .any(|pending| pending.paths.is_empty() && pending.kind == event.kind)
            {
                return;
            }
            self.pending.push(event);
            return;
        }
        let path = event.paths[0].clone();
        if let Some(index) = self
            .pending
            .iter()
            .position(|pending| pending.paths.len() == 1 && pending.paths[0] == path)
        {
            if self.pending[index].kind == WatchKind::Created && event.kind == WatchKind::Removed {
                // Created and removed within one burst: net no-op.
                self.pending.remove(index);
            } else {
                self.pending[index].kind = event.kind;
            }
            return;
        }
        self.pending.push(event);
    }

    /// Takes all pending events in first-occurrence order, leaving the
    /// coalescer empty.
    pub fn drain(&mut self) -> Vec<WatchEvent> {
        std::mem::take(&mut self.pending)
    }
}

/// Filesystem-watch backend errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WatchError {
    /// Backend operation failed with a message.
    #[error("watch operation failed: {0}")]
    Failed(String),
    /// The path was not being watched (for example, `unwatch` of a path
    /// that was never `watch`ed).
    #[error("path is not being watched: {0}")]
    NotWatching(PathBuf),
}

/// Receiving end of a watch-event channel.
pub type WatchReceiver = std::sync::mpsc::Receiver<WatchEvent>;

/// The Tide-owned filesystem-watch contract: start/stop watching paths and
/// receive [`WatchEvent`]s on a channel owned by the adapter.
pub trait Watcher: Send {
    /// Starts watching `path`. When `recursive` is true and `path` is a
    /// directory, changes anywhere under it are reported.
    fn watch(&mut self, path: &Path, recursive: bool) -> Result<(), WatchError>;

    /// Stops watching a previously `watch`ed `path`.
    fn unwatch(&mut self, path: &Path) -> Result<(), WatchError>;

    /// Alias for [`Watcher::watch`] using start/stop vocabulary.
    fn start_watching(&mut self, path: &Path, recursive: bool) -> Result<(), WatchError> {
        self.watch(path, recursive)
    }

    /// Alias for [`Watcher::unwatch`] using start/stop vocabulary.
    fn stop_watching(&mut self, path: &Path) -> Result<(), WatchError> {
        self.unwatch(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Records calls so the default `start_watching`/`stop_watching`
    /// forwarding can be exercised without a real backend.
    struct StubWatcher {
        watching: BTreeSet<PathBuf>,
    }

    impl Watcher for StubWatcher {
        fn watch(&mut self, path: &Path, _recursive: bool) -> Result<(), WatchError> {
            self.watching.insert(path.to_path_buf());
            Ok(())
        }

        fn unwatch(&mut self, path: &Path) -> Result<(), WatchError> {
            if self.watching.remove(path) {
                Ok(())
            } else {
                Err(WatchError::NotWatching(path.to_path_buf()))
            }
        }
    }

    #[test]
    fn start_and_stop_watching_delegate_to_watch_and_unwatch() {
        let mut watcher = StubWatcher {
            watching: BTreeSet::new(),
        };
        let path = Path::new("notes");

        watcher.start_watching(path, true).expect("start watching");
        assert!(watcher.watching.contains(path));

        watcher.stop_watching(path).expect("stop watching");
        assert!(watcher.watching.is_empty());

        let err = watcher
            .stop_watching(path)
            .expect_err("not watching anymore");
        assert_eq!(err, WatchError::NotWatching(path.to_path_buf()));
    }

    #[test]
    fn event_includes_only_listed_paths() {
        let event = WatchEvent::new(WatchKind::Changed, vec![PathBuf::from("a.md")]);
        assert!(event.includes(Path::new("a.md")));
        assert!(!event.includes(Path::new("b.md")));
    }

    #[test]
    fn filter_applies_kind_and_path_rules() {
        let event =
            |kind, paths: &[&str]| WatchEvent::new(kind, paths.iter().map(PathBuf::from).collect());
        let all = WatchFilter::new();
        assert!(all.accepts(&event(WatchKind::Changed, &["a.md"])));

        let kinds = WatchFilter::only_kinds([WatchKind::Removed]);
        assert!(!kinds.accepts(&event(WatchKind::Changed, &["a.md"])));
        assert!(kinds.accepts(&event(WatchKind::Removed, &["a.md"])));

        let under_root = WatchFilter::new().under("root");
        assert!(under_root.accepts(&event(WatchKind::Changed, &["root/a.md"])));
        assert!(under_root.accepts(&event(WatchKind::Changed, &["root"])));
        assert!(!under_root.accepts(&event(WatchKind::Changed, &["other/a.md"])));
        // Rescan-style path-less events pass path filters.
        assert!(under_root.accepts(&event(WatchKind::Other, &[])));

        let excluded = WatchFilter::new().under("root").excluding("root/target");
        assert!(!excluded.accepts(&event(WatchKind::Changed, &["root/target/x"])));
        assert!(excluded.accepts(&event(WatchKind::Changed, &["root/src/x"])));
        // Rename passes if either endpoint passes.
        assert!(excluded.accepts(&event(WatchKind::Renamed, &["root/target/x", "root/src/y"])));
    }

    #[test]
    fn coalescer_folds_bursts_and_cancels_create_remove() {
        let mut coalescer = EventCoalescer::new();
        let ev = |kind, path: &str| WatchEvent::new(kind, vec![PathBuf::from(path)]);
        coalescer.push(ev(WatchKind::Created, "a.md"));
        coalescer.push(ev(WatchKind::Changed, "a.md"));
        coalescer.push(ev(WatchKind::Changed, "a.md"));
        coalescer.push(ev(WatchKind::Changed, "b.md"));
        coalescer.push(ev(WatchKind::Created, "tmp.md"));
        coalescer.push(ev(WatchKind::Removed, "tmp.md")); // cancels
        coalescer.push(ev(WatchKind::Removed, "b.md")); // latest wins
        coalescer.push(WatchEvent::new(WatchKind::Other, vec![]));
        coalescer.push(WatchEvent::new(WatchKind::Other, vec![])); // deduped
        assert_eq!(coalescer.len(), 3);

        let drained = coalescer.drain();
        assert!(coalescer.is_empty());
        assert_eq!(
            drained,
            vec![
                ev(WatchKind::Changed, "a.md"),
                ev(WatchKind::Removed, "b.md"),
                WatchEvent::new(WatchKind::Other, vec![]),
            ]
        );
        assert_eq!(drained[0].primary_path(), Some(Path::new("a.md")));
        assert_eq!(WatchKind::ALL.len(), 5);
    }

    #[test]
    fn error_display_mentions_path() {
        let err = WatchError::NotWatching(PathBuf::from("gone.md"));
        assert!(err.to_string().contains("gone.md"));
    }
}
