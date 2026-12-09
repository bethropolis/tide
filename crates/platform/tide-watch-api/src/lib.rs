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
    fn error_display_mentions_path() {
        let err = WatchError::NotWatching(PathBuf::from("gone.md"));
        assert!(err.to_string().contains("gone.md"));
    }
}
