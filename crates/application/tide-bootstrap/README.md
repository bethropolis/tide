# tide-bootstrap

Composition root: selects concrete providers and wires them together, so
domain crates depend only on Tide-owned contracts. This is where the
`crop`, `pulldown-cmark`, `crossterm`, and `ratatui` implementations are
chosen, along with the `nucleo`, `syntect`, `ignore`, `notify`, and
`arboard` providers (with an in-memory clipboard fallback when no system
clipboard is available; since wave 1 `ArboardClipboard::new()` itself is
the availability probe — there is no separate `probe()`). It also constructs the deny-all plugin host
(`plugin_host()`); no plugin code is executed. Frame drawing goes through
`tide_render_ratatui::draw` with a `FrameParams` value, and the watcher is
created with `NotifyWatcher::open(WatchFilter::default())`.
