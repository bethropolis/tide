# tide-watch-api

Filesystem-watch contract: Tide-owned `WatchEvent { paths, kind }`,
`WatchKind` (`Created`/`Changed`/`Removed`/`Renamed`/`Other`), `WatchFilter`,
`EventCoalescer`, and the `Watcher` trait (`watch`/`unwatch` only — the old
`start_watching`/`stop_watching` aliases are gone). Events are delivered over
a `std::sync::mpsc` channel (`WatchReceiver`). No backend types leak into
this API.

`WatchError::Failed` is now a struct variant,
`Failed { path: Option<PathBuf>, message: String }`, so a failed `watch(path)`
names the path instead of losing it in a backend string; construct via
`WatchError::failed(msg)` (no path) or `WatchError::failed_at(path, msg)`, and
inspect via `path()`/`is_failed()`/`is_not_watching()`.

`WatchFilter::default()` (== `WatchFilter::new()`) accepts everything — the
accept-all filter formerly obtained from the unfiltered `notify` constructors.
Restrict with `only_kinds(...)`, `.under(prefix)`, and `.excluding(prefix)`;
see `WatchFilter::accepts` for the exact rules. `EventCoalescer` folds bursts
consumer-side (latest kind per path wins; create-then-remove cancels).
