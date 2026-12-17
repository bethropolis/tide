# tide-terminal-crossterm

Terminal lifecycle and input backed by `crossterm`
(`CrosstermTerminal`: raw mode, alternate screen, bracketed paste, and
mouse capture). It converts crossterm key/mouse/resize events into
Tide-owned `tide-terminal-api` events; backend types never escape this
crate except `Frame` in `CrosstermTerminal::draw`. There is no raw
terminal accessor — lifecycle goes through the `Terminal` trait only.

Mapping notes: key presses and autorepeats map to
`KeyKind::Press` / `KeyKind::Repeat`, key releases are dropped at the
boundary, and `Insert` is preserved. `start()` rolls back on
mid-sequence failure; `stop()` is best-effort (every restore step runs,
and `started` stays set if raw mode could not be disabled so a retry
is possible). Event reads and `draw` before `start()` return
`TerminalError::NotStarted`. `next_event_timeout` honours its deadline.

The Kitty graphics presenter places RGBA rasters on direct Kitty, Rex
and Warp sessions. It reuses unchanged placements and deletes Tide's image
IDs when the document moves, an overlay opens, or the terminal stops.
