# ADR 0004 — Terminal backend

Status: Accepted.

## Context

Tide renders through Ratatui but must not expose Ratatui or terminal backend types in its domain APIs (`project-architecture.md` §2.2, §3.3). Terminal input includes keys, mouse, resize, and bracketed paste, all reported in terminal cells — a different coordinate system from source byte offsets and grapheme cursor positions (§2.4).

## Decision

Define the Tide-owned contract in `tide-terminal-api`: the `Terminal` trait (lifecycle `start`/`stop`, `size`, `next_event`, `next_event_timeout`) and backend-neutral events — `TerminalEvent::Key`, `Mouse` (kind, cell `column`/`row`, modifiers), `Resize { width, height }`, and `Paste(String)` — with `TerminalError::Failed`. Rendering is deliberately not part of this trait. The initial adapter, `tide-terminal-crossterm` (`CrosstermTerminal`), implements the trait over crossterm (raw mode, alternate screen, bracketed paste, mouse capture; horizontal wheel, key releases, and focus events dropped) and owns the concrete Ratatui terminal internally. Concrete selection happens in `tide-bootstrap::build_terminal()`; Ratatui presentation stays in `tide-render-ratatui` (ADR 0001 boundaries).

## Consequences

Domain and app code consume only Tide event types; swapping the backend means a new `Terminal` adapter plus bootstrap wiring. Backend-specific capabilities not mapped into `tide-terminal-api` are unavailable to callers — adding one is a contract change, not an adapter detail.
