# tide-watch-api

Filesystem-watch contract: Tide-owned `WatchEvent { paths, kind }`,
`WatchKind` (`Created`/`Changed`/`Removed`/`Renamed`/`Other`), `WatchError`,
and the `Watcher` trait (`watch`/`unwatch`, plus `start_watching`/
`stop_watching` aliases). Events are delivered over a `std::sync::mpsc`
channel (`WatchReceiver`). No backend types leak into this API.
