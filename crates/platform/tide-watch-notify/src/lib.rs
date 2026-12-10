//! Filesystem watching backed by the `notify` crate.
//!
//! Translates `notify` events into Tide-owned
//! [`tide_watch_api::WatchEvent`]s and delivers them over a
//! `std::sync::mpsc` channel; backend types never escape this crate.
//! The event callback must not panic: mapping is total, access events are
//! dropped, and a disconnected receiver simply ends delivery.
#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

// Anonymous import: brings `notify::Watcher` methods into scope for the
// concrete backend type without clashing with `tide_watch_api::Watcher`.
use notify::Watcher as _;
use tide_watch_api::{WatchError, WatchEvent, WatchFilter, WatchKind, WatchReceiver, Watcher};

fn failed<E: std::fmt::Display>(e: E) -> WatchError {
    WatchError::failed(e.to_string())
}

fn failed_at<E: std::fmt::Display>(path: &Path, e: E) -> WatchError {
    WatchError::failed_at(path.to_path_buf(), e.to_string())
}

/// Maps a `notify` event onto a Tide [`WatchEvent`], or `None` when the
/// event carries no change worth reporting (currently: access events).
fn map_event(event: &notify::Event) -> Option<WatchEvent> {
    use notify::{
        EventKind,
        event::{ModifyKind, RenameMode},
    };

    // A rescan notice means earlier events may have been missed; surface
    // it as `Other` so consumers re-read the watched tree instead of
    // trusting incremental state.
    if event.need_rescan() {
        return Some(WatchEvent::new(WatchKind::Other, event.paths.clone()));
    }

    let kind = match event.kind {
        EventKind::Create(_) => WatchKind::Created,
        EventKind::Modify(ModifyKind::Name(RenameMode::To))
        | EventKind::Modify(ModifyKind::Name(RenameMode::From))
        | EventKind::Modify(ModifyKind::Name(RenameMode::Both))
        | EventKind::Modify(ModifyKind::Name(RenameMode::Any))
        | EventKind::Modify(ModifyKind::Name(RenameMode::Other)) => WatchKind::Renamed,
        // Data/metadata changes, and modifications whose detail the
        // backend did not classify, are all "changed".
        EventKind::Modify(_) => WatchKind::Changed,
        EventKind::Remove(_) => WatchKind::Removed,
        // Reads/opens/closes are noise for a change watcher.
        EventKind::Access(_) => return None,
        EventKind::Any | EventKind::Other => WatchKind::Other,
    };

    Some(WatchEvent::new(kind, event.paths.clone()))
}

/// A `notify`-backed filesystem watcher.
///
/// Dropping the watcher stops all watching. The receiver end of the event
/// channel is owned by the caller.
pub struct NotifyWatcher {
    inner: notify::RecommendedWatcher,
    watched: HashSet<PathBuf>,
    filter: WatchFilter,
}

impl NotifyWatcher {
    /// Creates a watcher delivering only events accepted by `filter`
    /// (see [`WatchFilter::accepts`]) to `sender`; pass
    /// [`WatchFilter::default`] to accept everything. Filtering happens
    /// in the backend callback, so rejected events never reach the
    /// channel. For debounce-style burst folding, feed the receiver
    /// into `tide_watch_api::EventCoalescer` on the consumer side.
    ///
    /// This and [`Self::open`] are the only constructors (the old
    /// `new`/`new_filtered`/`with_channel`/`with_channel_filtered`
    /// quartet collapsed into them).
    pub fn new(sender: Sender<WatchEvent>, filter: WatchFilter) -> Result<Self, WatchError> {
        let callback_filter = filter.clone();
        let inner = notify::recommended_watcher(move |result| {
            // Must not panic: backend callbacks run on notify's threads.
            if let Ok(event) = result
                && let Some(mapped) = map_event(&event)
                && callback_filter.accepts(&mapped)
            {
                // A dropped receiver just ends delivery.
                let _ = sender.send(mapped);
            }
        })
        .map_err(failed)?;

        Ok(Self {
            inner,
            watched: HashSet::new(),
            filter,
        })
    }

    /// Creates a watcher together with its event receiver. Pass
    /// [`WatchFilter::default`] to accept everything.
    pub fn open(filter: WatchFilter) -> Result<(Self, WatchReceiver), WatchError> {
        let (sender, receiver) = std::sync::mpsc::channel();
        Ok((Self::new(sender, filter)?, receiver))
    }

    /// The filter applied to events from this watcher.
    #[must_use]
    pub fn filter(&self) -> &WatchFilter {
        &self.filter
    }

    /// Paths currently passed to [`Watcher::watch`] and not yet
    /// [`Watcher::unwatch`]ed, sorted for determinism.
    #[must_use]
    pub fn watched_paths(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = self.watched.iter().cloned().collect();
        paths.sort();
        paths
    }
}

impl Watcher for NotifyWatcher {
    fn watch(&mut self, path: &Path, recursive: bool) -> Result<(), WatchError> {
        let mode = if recursive {
            notify::RecursiveMode::Recursive
        } else {
            notify::RecursiveMode::NonRecursive
        };
        self.inner
            .watch(path, mode)
            .map_err(|e| failed_at(path, e))?;
        self.watched.insert(path.to_path_buf());
        Ok(())
    }

    fn unwatch(&mut self, path: &Path) -> Result<(), WatchError> {
        match self.inner.unwatch(path) {
            Ok(()) => {
                self.watched.remove(path);
                Ok(())
            }
            Err(e) if matches!(e.kind, notify::ErrorKind::WatchNotFound) => {
                // Backend no longer watches it: keep our set in sync.
                self.watched.remove(path);
                Err(WatchError::NotWatching(path.to_path_buf()))
            }
            Err(e) => Err(failed_at(path, e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    // --- Pure event-mapping tests (no filesystem access) ---

    fn notify_event(kind: notify::EventKind, paths: &[&str]) -> notify::Event {
        let mut event = notify::Event::new(kind);
        for path in paths {
            event = event.add_path(PathBuf::from(path));
        }
        event
    }

    #[test]
    fn maps_create_modify_remove_and_rename_kinds() {
        use notify::event::{
            CreateKind, DataChange, MetadataKind, ModifyKind, RemoveKind, RenameMode,
        };

        let cases = [
            (
                notify::EventKind::Create(CreateKind::File),
                WatchKind::Created,
            ),
            (
                notify::EventKind::Modify(ModifyKind::Data(DataChange::Content)),
                WatchKind::Changed,
            ),
            (
                notify::EventKind::Modify(ModifyKind::Metadata(MetadataKind::Permissions)),
                WatchKind::Changed,
            ),
            (
                notify::EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                WatchKind::Renamed,
            ),
            (
                notify::EventKind::Modify(ModifyKind::Name(RenameMode::To)),
                WatchKind::Renamed,
            ),
            (
                notify::EventKind::Remove(RemoveKind::File),
                WatchKind::Removed,
            ),
            (notify::EventKind::Any, WatchKind::Other),
            (notify::EventKind::Other, WatchKind::Other),
        ];

        for (index, (kind, expected)) in cases.into_iter().enumerate() {
            let paths = [format!("p{index}")];
            let event = notify_event(kind, &[paths[0].as_str()]);
            let mapped = map_event(&event).expect("event should map");
            assert_eq!(mapped.kind, expected, "case {index}");
            assert_eq!(mapped.paths, vec![PathBuf::from(&paths[0])], "case {index}");
        }
    }

    #[test]
    fn access_events_are_dropped_and_rescan_maps_to_other() {
        use notify::{
            EventKind,
            event::{AccessKind, AccessMode, Flag},
        };

        let access = notify_event(
            EventKind::Access(AccessKind::Close(AccessMode::Write)),
            &["watched.md"],
        );
        assert_eq!(map_event(&access), None);

        let rescan = notify_event(EventKind::Any, &[]).set_flag(Flag::Rescan);
        let mapped = map_event(&rescan).expect("rescan should map");
        assert_eq!(mapped.kind, WatchKind::Other);
    }

    // --- Filesystem integration tests ---

    /// A unique temp directory removed on drop. Std-only helper so this
    /// crate needs no extra (non-workspace) test dependency.
    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            for attempt in 0..100u32 {
                let path = std::env::temp_dir().join(format!(
                    "tide-watch-notify-{label}-{}-{nanos}-{attempt}",
                    std::process::id()
                ));
                match fs::create_dir(&path) {
                    Ok(()) => return Self { path },
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("create temp dir {}: {e}", path.display()),
                }
            }
            panic!("could not create a unique temp dir for {label}");
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn creating_and_modifying_a_file_delivers_an_event() {
        let dir = TempDir::new("create-modify");
        let (mut watcher, receiver) = NotifyWatcher::open(WatchFilter::default()).expect("watcher");
        watcher.watch(dir.path(), true).expect("watch temp dir");

        let target = dir.path().join("note.md");

        // Retry-tolerant: rewrite the file until an event naming it
        // arrives, so backend latency/startup races cannot flake the
        // test. Generous overall deadline.
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut writes = 0u32;
        let event = loop {
            writes += 1;
            let body = format!("draft {writes}\n");
            if writes == 1 {
                fs::write(&target, &body).expect("create file");
            } else {
                fs::write(&target, &body).expect("modify file");
            }

            match receiver.recv_timeout(Duration::from_millis(500)) {
                Ok(event) if event.includes(&target) => {
                    assert!(
                        matches!(
                            event.kind,
                            WatchKind::Created | WatchKind::Changed | WatchKind::Renamed
                        ),
                        "unexpected kind for first event about the file: {:?}",
                        event.kind
                    );
                    break event;
                }
                Ok(_) => {} // Unrelated/noise event; keep waiting.
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    panic!("watch channel disconnected after {writes} writes")
                }
            }
            assert!(
                Instant::now() < deadline,
                "no event for {} within 15s",
                target.display()
            );
        };

        assert!(event.includes(&target));
        watcher.unwatch(dir.path()).expect("unwatch temp dir");
    }

    #[test]
    fn removing_a_file_delivers_an_event() {
        let dir = TempDir::new("remove");
        let target = dir.path().join("gone.md");
        fs::write(&target, "bye\n").expect("seed file");

        let (mut watcher, receiver) = NotifyWatcher::open(WatchFilter::default()).expect("watcher");
        watcher.watch(dir.path(), true).expect("watch temp dir");

        let deadline = Instant::now() + Duration::from_secs(15);
        let mut removed = false;
        loop {
            if !removed {
                let _ = fs::remove_file(&target);
                removed = true;
            }
            match receiver.recv_timeout(Duration::from_millis(500)) {
                Ok(event) if event.includes(&target) && event.kind == WatchKind::Removed => {
                    break;
                }
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {
                    // Re-remove in case the first removal raced watch setup.
                    let _ = fs::remove_file(&target);
                }
                Err(RecvTimeoutError::Disconnected) => panic!("watch channel disconnected"),
            }
            assert!(
                Instant::now() < deadline,
                "no Removed event for {} within 15s",
                target.display()
            );
        }

        watcher.unwatch(dir.path()).expect("stop watching");
        assert!(watcher.watched_paths().is_empty());
    }

    #[test]
    fn filtered_watcher_keeps_its_filter_and_default_accepts_all() {
        let filter = WatchFilter::only_kinds([WatchKind::Removed]);
        let (watcher, _receiver) = NotifyWatcher::open(filter.clone()).expect("watcher");
        assert_eq!(watcher.filter(), &filter);

        let (watcher, _receiver) = NotifyWatcher::open(WatchFilter::default()).expect("watcher");
        assert_eq!(watcher.filter(), &WatchFilter::new());
        // The default filter accepts what map_event produces.
        let mapped = map_event(&notify_event(
            notify::EventKind::Remove(notify::event::RemoveKind::File),
            &["gone.md"],
        ))
        .expect("maps");
        assert!(watcher.filter().accepts(&mapped));
        assert!(!filter.accepts(&WatchEvent::new(
            WatchKind::Changed,
            vec![PathBuf::from("a.md")]
        )));
    }

    #[test]
    fn maps_remaining_rename_modes_and_modify_kinds() {
        use notify::event::{CreateKind, ModifyKind, RemoveKind, RenameMode};

        let cases = [
            (
                notify::EventKind::Create(CreateKind::Folder),
                WatchKind::Created,
            ),
            (
                notify::EventKind::Modify(ModifyKind::Name(RenameMode::From)),
                WatchKind::Renamed,
            ),
            (
                notify::EventKind::Modify(ModifyKind::Name(RenameMode::Any)),
                WatchKind::Renamed,
            ),
            (
                notify::EventKind::Modify(ModifyKind::Name(RenameMode::Other)),
                WatchKind::Renamed,
            ),
            (
                notify::EventKind::Modify(ModifyKind::Any),
                WatchKind::Changed,
            ),
            (
                notify::EventKind::Modify(ModifyKind::Other),
                WatchKind::Changed,
            ),
            (
                notify::EventKind::Remove(RemoveKind::Folder),
                WatchKind::Removed,
            ),
        ];
        for (index, (kind, expected)) in cases.into_iter().enumerate() {
            let path = format!("p{index}");
            let event = notify_event(kind, &[path.as_str()]);
            let mapped = map_event(&event).expect("event should map");
            assert_eq!(mapped.kind, expected, "case {index}");
            assert_eq!(mapped.primary_path(), Some(Path::new(&path)));
        }
    }

    #[test]
    fn rescan_overrides_kind_but_keeps_paths_and_any_preserves_paths() {
        use notify::event::Flag;

        // A rescan flag wins over the underlying kind, but any paths
        // the backend attached are preserved.
        let rescan_create = notify_event(
            notify::EventKind::Create(notify::event::CreateKind::File),
            &["watched.md"],
        )
        .set_flag(Flag::Rescan);
        let mapped = map_event(&rescan_create).expect("rescan should map");
        assert_eq!(mapped.kind, WatchKind::Other);
        assert_eq!(mapped.paths, vec![PathBuf::from("watched.md")]);

        // Multi-path events keep every path in order (rename pairs).
        let rename = notify_event(
            notify::EventKind::Modify(notify::event::ModifyKind::Name(
                notify::event::RenameMode::Both,
            )),
            &["old.md", "new.md"],
        );
        let mapped = map_event(&rename).expect("rename should map");
        assert_eq!(mapped.kind, WatchKind::Renamed);
        assert_eq!(
            mapped.paths,
            vec![PathBuf::from("old.md"), PathBuf::from("new.md")]
        );
        assert_eq!(mapped.primary_path(), Some(Path::new("old.md")));

        // Access events are dropped in every access variant spot-checked.
        use notify::event::{AccessKind, AccessMode};
        for kind in [
            notify::EventKind::Access(AccessKind::Read),
            notify::EventKind::Access(AccessKind::Open(AccessMode::Any)),
            notify::EventKind::Access(AccessKind::Close(AccessMode::Read)),
        ] {
            assert_eq!(map_event(&notify_event(kind, &["a.md"])), None);
        }
    }

    #[test]
    fn watch_errors_are_tide_errors() {
        let dir = TempDir::new("errors");
        let (mut watcher, _receiver) =
            NotifyWatcher::open(WatchFilter::default()).expect("watcher");

        // Watching a missing path fails with the Tide error type.
        let missing = dir.path().join("missing");
        match watcher.watch(&missing, true) {
            Err(ref e @ WatchError::Failed { .. })
                if e.is_failed() && e.path() == Some(missing.as_path()) => {}
            other => panic!("expected WatchError::Failed for {missing:?}, got {other:?}"),
        }

        // Unwatching a path that was never watched is NotWatching.
        assert_eq!(
            watcher.unwatch(&missing),
            Err(WatchError::NotWatching(missing.clone()))
        );

        // A successfully watched path can be stop_watching'd exactly once.
        watcher.watch(dir.path(), false).expect("watch temp dir");
        assert_eq!(watcher.watched_paths(), vec![dir.path().to_path_buf()]);
        watcher.unwatch(dir.path()).expect("stop watching");
        assert!(watcher.watched_paths().is_empty());
        assert_eq!(
            watcher.unwatch(dir.path()),
            Err(WatchError::NotWatching(dir.path().to_path_buf()))
        );
    }
}
