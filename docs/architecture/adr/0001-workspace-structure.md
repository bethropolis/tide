# ADR 0001 — Workspace structure

Status: Accepted.

## Context

Tide must keep provider choices (buffer rope, parser, terminal backend, render framework, and others) replaceable without leaking provider types into domain code, and must stay independently testable per concern (`project-architecture.md` §2.2–2.3, §9).

## Decision

Use a modular Cargo workspace of 37 focused crates, grouped by layer under `crates/`: application (`tide-cli`, `tide-app`, `tide-bootstrap`), core (types, text, buffer, history, document, workspace, session), markdown (parser API/adapter, layout, hit-test, render model/theme/Ratatui adapter), features (VFS, walker, explorer, search, syntax), platform (terminal, watch, clipboard APIs and adapters), and extensibility (config model/TOML, plugin API/host). Resolver 3, edition 2024, Rust 1.100.0; dependency versions are centralised in the root manifest. The dependency graph stays acyclic: domain crates never depend on provider implementation crates, provider adapters implement Tide-owned contracts, and concrete provider selection belongs only in the composition root, `tide-bootstrap`. Boundaries are script-checked (`scripts/check-dependency-boundaries.sh`).

## Consequences

Provider types stay behind their adapters, and crates can be tested independently. The cost is more crates and wiring to coordinate; root manifests and shared contracts need a single coordinating owner. Alternatives considered for individual providers are not recorded here — see their ADRs and `project-architecture.md` §6–§7.
