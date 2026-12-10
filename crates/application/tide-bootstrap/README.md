# tide-bootstrap

Composition root: selects concrete providers and wires them together, so
domain crates depend only on Tide-owned contracts. This is where the
`crop`, `pulldown-cmark`, `crossterm`, and `ratatui` implementations are
chosen, along with the `nucleo`, `syntect`, `ignore`, `notify`, and
`arboard` providers (with an in-memory clipboard fallback when no system
clipboard is available; since wave 1 `ArboardClipboard::new()` itself is
the availability probe — there is no separate `probe()`). No plugin code
is executed (the plugin host is contracts/registry only and is not
constructed by the app). Frame drawing goes through
`tide_render_ratatui::draw` with a `FrameParams` value, and the watcher is
created with `NotifyWatcher::open(WatchFilter::default())`.

The loaded configuration is passed to the app (`with_config`), so the
default-on Nerd Font file icons in the explorer sidebar and fuzzy
palette follow `editor.file_icons`: set `file_icons = false` under
`[editor]` in `config.toml` to render plain names instead. The icons
require a terminal font with Nerd Font glyphs.

Explorer root policy (`initial_explorer_root`, from the explicit
startup path alone, independent of any restored session): an explicit
directory argument roots the explorer at that directory and opens an
empty, unbound buffer (session restore suppressed); an explicit file
roots it at the file's parent (the current directory for a bare
relative filename); with no argument it roots at the current
directory, even if a restored document elsewhere opens in the buffer.
Watcher-driven refreshes preserve the startup tree root.
