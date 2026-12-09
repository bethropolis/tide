# tide-watch-notify

`notify`-backed implementation of `tide-watch-api`. `NotifyWatcher::new(sender)`
or `NotifyWatcher::with_channel()`; start/stop via `watch`/`unwatch`
(`Watcher` trait). Backend events are mapped to Tide `WatchKind`s, access
events are dropped, rescan notices become `WatchKind::Other`, and the
callback never panics.
