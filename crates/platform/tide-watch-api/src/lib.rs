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
    /// Directory/file names excluded at *any* depth (B20): a path is
    /// dropped when any of its components equals one of these names,
    /// unlike `excluded` prefixes which only cover one location.
    /// Note this also drops a *file* carrying the name, not only a
    /// directory of that name — watchers trade that rarity for
    /// silencing nested `node_modules`/`target` trees in monorepos.
    excluded_names: Vec<String>,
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
            excluded_names: Vec::new(),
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

    /// Drop paths having a component equal to `name`, at any depth
    /// (chainable builder; B20). Matching is exact and case-sensitive
    /// on the component's lossy string form.
    #[must_use]
    pub fn excluding_name(mut self, name: impl Into<String>) -> Self {
        self.excluded_names.push(name.into());
        self
    }

    /// Whether this filter accepts everything (no kind, path, or
    /// exclusion restriction).
    #[must_use]
    pub fn is_accept_all(&self) -> bool {
        self.allowed_kinds.is_none()
            && self.under.is_none()
            && self.excluded.is_empty()
            && self.excluded_names.is_empty()
    }

    /// Kinds this filter accepts, or `None` for all kinds.
    #[must_use]
    pub fn allowed_kinds(&self) -> Option<&[WatchKind]> {
        self.allowed_kinds.as_deref()
    }

    /// The `under` prefix restriction, if any.
    #[must_use]
    pub fn under_prefix(&self) -> Option<&Path> {
        self.under.as_deref()
    }

    /// Excluded prefixes, in insertion order.
    #[must_use]
    pub fn excluded_prefixes(&self) -> &[PathBuf] {
        &self.excluded
    }

    /// Excluded component names (any depth), in insertion order.
    #[must_use]
    pub fn excluded_names(&self) -> &[String] {
        &self.excluded_names
    }

    fn path_passes(&self, path: &Path) -> bool {
        if self
            .excluded
            .iter()
            .any(|excluded| path == excluded || path.starts_with(excluded))
        {
            return false;
        }
        if !self.excluded_names.is_empty()
            && path.components().any(|component| {
                self.excluded_names
                    .iter()
                    .any(|name| component.as_os_str().to_string_lossy() == *name)
            })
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

    /// Folds every event from `events` into the pending set, in order.
    pub fn extend(&mut self, events: impl IntoIterator<Item = WatchEvent>) {
        for event in events {
            self.push(event);
        }
    }

    /// Takes all pending events in first-occurrence order, leaving the
    /// coalescer empty.
    pub fn drain(&mut self) -> Vec<WatchEvent> {
        std::mem::take(&mut self.pending)
    }
}

/// Filesystem-watch backend errors.
///
/// Path-carrying: a
/// `Failed` from `watch(path)` names that `path` instead of losing it
/// in an opaque backend string (the old `Failed(String)` did).
/// `Unavailable` is deliberately absent: watching has no
/// "no backend at all" state distinct from a failed `watch` call.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WatchError {
    /// Backend operation failed. `path` is the path the failing call
    /// was about, when there is one (constructor failures have none).
    #[error("watch operation failed{}: {message}", path.as_ref().map_or_else(String::new, |p| format!(" for {}", p.display())))]
    Failed {
        /// Path the failing operation was about, if any.
        path: Option<PathBuf>,
        /// Backend-supplied detail.
        message: String,
    },
    /// The path was not being watched (for example, `unwatch` of a path
    /// that was never `watch`ed).
    #[error("path is not being watched: {0}")]
    NotWatching(PathBuf),
}

impl WatchError {
    /// A backend failure with no associated path (e.g. watcher creation).
    #[must_use]
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed {
            path: None,
            message: message.into(),
        }
    }

    /// A backend failure about `path`.
    #[must_use]
    pub fn failed_at(path: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self::Failed {
            path: Some(path.into()),
            message: message.into(),
        }
    }

    /// The path this error is about, if any.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        match self {
            WatchError::Failed { path, .. } => path.as_deref(),
            WatchError::NotWatching(path) => Some(path),
        }
    }

    /// Whether the backend operation itself failed.
    #[must_use]
    pub fn is_failed(&self) -> bool {
        matches!(self, WatchError::Failed { .. })
    }

    /// Whether the path simply was not being watched.
    #[must_use]
    pub fn is_not_watching(&self) -> bool {
        matches!(self, WatchError::NotWatching(_))
    }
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
    ///
    /// Fails with [`WatchError::NotWatching`] if `path` was not watched.
    fn unwatch(&mut self, path: &Path) -> Result<(), WatchError>;
    // No start/stop aliases: one verb pair (`watch`/`unwatch`) only.
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Records calls so `watch`/`unwatch` can be exercised without a real backend.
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
    fn watch_and_unwatch_round_trip() {
        let mut watcher = StubWatcher {
            watching: BTreeSet::new(),
        };
        let path = Path::new("notes");

        watcher.watch(path, true).expect("watch");
        assert!(watcher.watching.contains(path));

        watcher.unwatch(path).expect("unwatch");
        assert!(watcher.watching.is_empty());

        let err = watcher.unwatch(path).expect_err("not watching anymore");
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
        assert_eq!(err.path(), Some(Path::new("gone.md")));
        assert!(err.is_not_watching() && !err.is_failed());

        let failed = WatchError::failed_at("missing.md", "no such path");
        assert!(failed.is_failed() && !failed.is_not_watching());
        assert_eq!(failed.path(), Some(Path::new("missing.md")));
        assert!(failed.to_string().contains("missing.md"), "{failed}");
        assert_eq!(WatchError::failed("boom").path(), None);
    }

    #[test]
    fn filter_accessors_and_coalescer_extend() {
        let filter = WatchFilter::only_kinds([WatchKind::Removed])
            .under("root")
            .excluding("root/target");
        assert!(!filter.is_accept_all());
        assert_eq!(filter.allowed_kinds(), Some(&[WatchKind::Removed][..]));
        assert_eq!(filter.under_prefix(), Some(Path::new("root")));
        assert_eq!(filter.excluded_prefixes(), &[PathBuf::from("root/target")]);
        assert!(WatchFilter::new().is_accept_all());

        let mut coalescer = EventCoalescer::new();
        coalescer.extend([
            WatchEvent::new(WatchKind::Created, vec![PathBuf::from("a.md")]),
            WatchEvent::new(WatchKind::Changed, vec![PathBuf::from("a.md")]),
        ]);
        assert_eq!(
            coalescer.drain(),
            vec![WatchEvent::new(
                WatchKind::Changed,
                vec![PathBuf::from("a.md")]
            )]
        );
    }

    #[test]
    fn coalescer_passes_renames_through_untouched() {
        let mut coalescer = EventCoalescer::new();
        let ev = |kind, path: &str| WatchEvent::new(kind, vec![PathBuf::from(path)]);

        coalescer.push(ev(WatchKind::Created, "a.md"));
        // A multi-path rename is never folded into the pending
        // single-path event for either endpoint.
        coalescer.push(WatchEvent::new(
            WatchKind::Renamed,
            vec![PathBuf::from("a.md"), PathBuf::from("b.md")],
        ));
        // A later change to a.md folds into the first pending event
        // only; the rename is untouched.
        coalescer.push(ev(WatchKind::Changed, "a.md"));
        // A single-path event explicitly kinded Renamed also passes
        // through instead of rewriting the pending a.md event's kind
        // through the create/remove cancellation or latest-wins fold.
        coalescer.push(ev(WatchKind::Renamed, "a.md"));
        // Identical renames are not deduplicated.
        coalescer.push(WatchEvent::new(
            WatchKind::Renamed,
            vec![PathBuf::from("a.md"), PathBuf::from("b.md")],
        ));
        assert_eq!(coalescer.len(), 4);

        assert_eq!(
            coalescer.drain(),
            vec![
                ev(WatchKind::Changed, "a.md"),
                WatchEvent::new(
                    WatchKind::Renamed,
                    vec![PathBuf::from("a.md"), PathBuf::from("b.md")]
                ),
                ev(WatchKind::Renamed, "a.md"),
                WatchEvent::new(
                    WatchKind::Renamed,
                    vec![PathBuf::from("a.md"), PathBuf::from("b.md")]
                ),
            ]
        );
        assert!(coalescer.is_empty());
    }

    #[test]
    fn coalescer_dedups_meta_events_by_kind_not_across_kinds() {
        let mut coalescer = EventCoalescer::new();
        let meta = |kind| WatchEvent::new(kind, vec![]);

        coalescer.push(meta(WatchKind::Other));
        coalescer.push(meta(WatchKind::Other)); // same kind: dropped
        coalescer.push(meta(WatchKind::Changed)); // different kind: kept
        coalescer.push(meta(WatchKind::Changed)); // dropped
        coalescer.push(meta(WatchKind::Other)); // dropped (still pending)
        assert_eq!(coalescer.len(), 2);
        assert_eq!(
            coalescer.drain(),
            vec![meta(WatchKind::Other), meta(WatchKind::Changed)]
        );

        // After draining, the same meta event may be pushed again:
        // dedup applies only among currently pending events.
        coalescer.push(meta(WatchKind::Other));
        assert_eq!(coalescer.len(), 1);

        // clear() discards everything, including meta events.
        coalescer.push(WatchEvent::new(
            WatchKind::Created,
            vec![PathBuf::from("x.md")],
        ));
        assert_eq!(coalescer.len(), 2);
        coalescer.clear();
        assert!(coalescer.is_empty());
        assert_eq!(coalescer.len(), 0);
        assert!(coalescer.drain().is_empty());

        // Folding position is first-occurrence even after a cancel:
        // create-then-remove of b.md frees its slot, others keep order.
        let ev = |kind, path: &str| WatchEvent::new(kind, vec![PathBuf::from(path)]);
        coalescer.push(ev(WatchKind::Changed, "a.md"));
        coalescer.push(ev(WatchKind::Created, "b.md"));
        coalescer.push(ev(WatchKind::Changed, "c.md"));
        coalescer.push(ev(WatchKind::Removed, "b.md"));
        assert_eq!(
            coalescer.drain(),
            vec![
                ev(WatchKind::Changed, "a.md"),
                ev(WatchKind::Changed, "c.md")
            ]
        );
    }

    #[test]
    fn filter_excluded_wins_over_under_and_pathless_still_passes_kinds() {
        let event =
            |kind, paths: &[&str]| WatchEvent::new(kind, paths.iter().map(PathBuf::from).collect());

        // The excluded prefix is an ancestor of the `under` prefix:
        // exclusion still wins for paths under `under`.
        let filter = WatchFilter::new().under("root/sub").excluding("root");
        assert!(!filter.accepts(&event(WatchKind::Changed, &["root/sub/a.md"])));
        assert!(!filter.accepts(&event(WatchKind::Changed, &["root/sub"])));
        // A path equal to the excluded prefix itself is excluded.
        let exact = WatchFilter::new().excluding("root/target");
        assert!(!exact.accepts(&event(WatchKind::Changed, &["root/target"])));
        // Sibling sharing a textual prefix is not under the exclusion
        // (path-prefix semantics, not string-prefix).
        assert!(exact.accepts(&event(WatchKind::Changed, &["root/targetx"])));

        // Path-less events bypass path filters entirely, but a kind
        // filter still applies to them.
        let kinds_and_under = WatchFilter::only_kinds([WatchKind::Changed]).under("root");
        assert!(kinds_and_under.accepts(&event(WatchKind::Changed, &[])));
        assert!(!kinds_and_under.accepts(&event(WatchKind::Other, &[])));
        assert!(!kinds_and_under.accepts(&event(WatchKind::Removed, &[])));
        // Even an ignore-everything path filter passes path-less events.
        let exclude_all = WatchFilter::new().excluding("root");
        assert!(exclude_all.accepts(&event(WatchKind::Other, &[])));
        assert!(!exclude_all.accepts(&event(WatchKind::Other, &["root/a.md"])));
    }

    #[test]
    fn filter_excluding_name_drops_component_at_any_depth() {
        let event =
            |kind, paths: &[&str]| WatchEvent::new(kind, paths.iter().map(PathBuf::from).collect());
        let filter = WatchFilter::new()
            .excluding_name("node_modules")
            .excluding_name("target");
        assert_eq!(
            filter.excluded_names(),
            ["node_modules", "target"].as_slice()
        );
        assert!(!filter.is_accept_all());

        // Nested occurrences (monorepo layouts, B20) are dropped.
        for noisy in [
            "node_modules",
            "node_modules/pkg/index.js",
            "crates/app/node_modules/pkg/index.js",
            "a/b/target/debug/tide",
            "target",
        ] {
            assert!(
                !filter.accepts(&event(WatchKind::Changed, &[noisy])),
                "{noisy:?} must be filtered out"
            );
        }
        // Component-exact: names merely containing the excluded name pass.
        assert!(filter.accepts(&event(WatchKind::Changed, &["crates/app/src/a.md"])));
        assert!(filter.accepts(&event(WatchKind::Changed, &["a/target-notes.md"])));
        assert!(filter.accepts(&event(WatchKind::Changed, &["a/mytarget/x"])));
        // Path-less events still pass.
        assert!(filter.accepts(&event(WatchKind::Other, &[])));
    }

    #[test]
    fn event_primary_path_and_includes_on_empty_and_rename_events() {
        let rename = WatchEvent::new(
            WatchKind::Renamed,
            vec![PathBuf::from("old.md"), PathBuf::from("new.md")],
        );
        assert_eq!(rename.primary_path(), Some(Path::new("old.md")));
        assert!(rename.includes(Path::new("new.md")));
        assert!(!rename.includes(Path::new("other.md")));

        let meta = WatchEvent::new(WatchKind::Other, vec![]);
        assert_eq!(meta.primary_path(), None);
        assert!(!meta.includes(Path::new("old.md")));
    }
}
