# ADR 0005 — Plugin runtime deferred

Status: Accepted.

## Context

Tide intends runtime-independent plugin contracts (identity, manifests, permissions, commands, keymaps, events, notifications, workspace access, declarative UI) before choosing a scripting runtime, without exposing Rust internals or Ratatui widget types (`project-architecture.md` §3.6, §10). A plugin runtime experiment before the core editor works is an explicit non-goal (§1).

## Decision

Define and test the contracts first, defer the runtime. `tide-plugin-api` defines types only: `PluginId`/`PluginVersion`/`PluginIdentity`, `PluginManifest` (requested capabilities), the 8-variant `Capability` vocabulary, `CommandContribution`/`KeymapContribution`/`EventKind`/`EventSubscription`, and `PluginContributions`. `tide-plugin-host` enforces requested ∧ granted against a host-owned grant table (deny-all by default) and keeps an in-process registry (`register`/`unregister`, `dispatch_command` re-checking capabilities at dispatch, `subscribers`). There is no plugin execution, loading, discovery, or I/O, and no Lua/Luau/WASM (or other) runtime is selected; `tide-bootstrap::plugin_host()` constructs a deny-all host that nothing in the app calls. See [`plugin-contract.md`](../plugin-contract.md) for the full contract.

## Consequences

The capability boundary is testable now, and any future runtime must route privileged operations through the host's checks — a manifest alone is never a security boundary. The cost is that plugins cannot run at all until a runtime ADR supersedes this one; contributions are validated declarations, not behaviour. Which runtime, if any, will be chosen is genuinely undecided in the current record — flagged uncertain.
