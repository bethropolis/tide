# tide-terminal-api

Terminal input, capabilities, and lifecycle contract: Tide-owned event
types (`TerminalEvent`, key/mouse events, `Modifiers`) and the
`Terminal` trait. No crossterm (or other backend) types appear in this
API. Rendering is deliberately not part of this trait — the selected
backend adapter owns the concrete terminal/frame types.
