# tide-watch-notify

`notify`-backed implementation of `tide-watch-api`. Two constructors only
(the old `new`/`new_filtered`/`with_channel`/`with_channel_filtered` quartet
collapsed into them):

- `NotifyWatcher::new(sender, filter)` — deliver accepted events to `sender`.
- `NotifyWatcher::open(filter)` — create the watcher and its `WatchReceiver`.

Pass `WatchFilter::default()` to accept everything; that is exactly what the
old unfiltered `with_channel()` did (`WatchFilter::new()` == `default()`), and
what `tide-bootstrap::watcher()` passes. Start/stop via `watch`/`unwatch`
(`Watcher` trait). Backend events are mapped to Tide `WatchKind`s, access
events are dropped, rescan notices become `WatchKind::Other`, filtering
happens in the backend callback, and the callback never panics. `watch`/
`unwatch` failures about a path surface as `WatchError::Failed { path, .. }`
(via `failed_at`); backend-type errors never escape.
