# Event model

Use Tide-owned events and message passing. Start with threads and channels; do not add an async
runtime without a concrete need. Background parse/layout/search results carry input revisions
or request IDs. Workers never mutate application state directly.

Terminal input uses the Tide-owned `TerminalEvent` (`tide-terminal-api`): `Key`, `Mouse`
(cell column/row plus modifiers), `Resize`, and bracketed-paste `Paste` — mapped from backend
events by `tide-terminal-crossterm`, which enables mouse capture and bracketed paste.
