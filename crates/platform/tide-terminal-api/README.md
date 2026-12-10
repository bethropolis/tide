# tide-terminal-api

Terminal input, capabilities, and lifecycle contract: Tide-owned event
types (`TerminalEvent`, key/mouse events, `Modifiers`) and the
`Terminal` trait. No crossterm (or other backend) types appear in this
API. Rendering is deliberately not part of this trait — the selected
backend adapter owns the concrete terminal/frame types.

Wave-1 event shape: `KeyEvent { code, modifiers, kind }` with
`KeyKind::Press` / `KeyKind::Repeat` only (releases are never delivered)
and `KeyEvent::press(..)` / `KeyEvent::repeat(..)` constructors;
`KeyCode::Insert` is distinct from `Unknown`; `Modifiers::bits()` reads
the raw bits back. Lifecycle: `TerminalError::NotStarted` for
operations before `start()`, and `next_event_timeout` is required —
every backend implements it explicitly, there is no blocking default.
