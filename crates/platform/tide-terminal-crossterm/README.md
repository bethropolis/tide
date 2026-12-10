# tide-terminal-crossterm

Terminal lifecycle and input backed by `crossterm`
(`CrosstermTerminal`: raw mode, alternate screen, bracketed paste, and
mouse capture). It converts crossterm key/mouse/resize events into
Tide-owned `tide-terminal-api` events; backend types never escape this
crate.
