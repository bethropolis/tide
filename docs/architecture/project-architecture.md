# Tide — Project, Architecture, and Crate Guide

> **Status:** Architecture and workspace scaffold with a working vertical-slice editor. The crate boundaries and technology choices are established; §11 records what is actually wired into the running app today.

## 1. What Tide is

Tide is a lightweight, Markdown-first terminal workspace for writing, organising, and working alongside AI agents.

It is intended to feel like a focused writing environment rather than a general-purpose IDE. Its primary job is to make Markdown documents pleasant to read and edit in a terminal, while providing the surrounding workspace features needed to manage notes and projects.

The defining interaction is **hybrid Markdown editing**:

- Markdown is rendered beautifully by default.
- The underlying source remains directly editable.
- Markdown syntax is revealed contextually around the cursor and while the user is editing.
- Moving between rendered and source-oriented views must never damage or silently rewrite the document.

Tide starts with GitHub Flavored Markdown (GFM), multiple project roots, a terminal interface, file exploration, search, syntax highlighting, configuration, and runtime-independent plugin contracts.

Tide is not initially intended to be:
- a full IDE or language-server client;
- a replacement for every terminal editor workflow;
- a plugin-runtime experiment before the core editor works;
- an application whose document model is tied to one rendering framework or parser.

The first meaningful product milestone is a complete vertical slice:

**Open a Markdown file → load it into the text buffer → parse GFM → build a semantic document → lay it out for the terminal width → render it → edit the source → save it.**

Everything else should support or extend this path.

## 2. Core design principles

### 2.1 The buffer is the source of truth

The text buffer owns the canonical document contents. Parsed Markdown, semantic nodes, layout, hit-test information, and rendered output are derived representations.

Derived data must be associated with the source revision from which it was computed. If the buffer changes while a background parse or layout operation is running, the application must be able to recognise and discard stale results.

This keeps the document safe: rendering is a view of the source, not a replacement for it.

### 2.2 Tide owns its interfaces

Replaceable technologies sit behind Tide-owned API crates. Public domain APIs should expose Tide types, not types from crop, pulldown-cmark, Syntect, Ratatui, or another provider.

Concrete implementations are selected in `tide-bootstrap`. This keeps the core independent of provider choices and makes it possible to replace an implementation without rewriting the application.

### 2.3 Keep the dependency graph acyclic

Crates should have one clear responsibility. Domain crates must not depend on provider implementation crates, and provider adapters should depend on the contracts they implement.

Avoid circular dependencies, duplicate frameworks for the same responsibility, and abstractions that do not protect a meaningful boundary.

### 2.4 Separate document coordinates from terminal coordinates

Tide works with three different coordinate systems:

1. **Source offsets:** UTF-8 byte offsets into the canonical text buffer.
2. **Logical cursor positions:** grapheme-aware positions used for editing and navigation.
3. **Screen positions:** terminal rows and cell columns used for rendering and pointer interaction.

These are not interchangeable. Emoji, combining marks, wide characters, and hidden Markdown syntax make explicit conversion and mapping necessary.

Source ranges use half-open intervals: `[start, end)`. A source range must be interpreted against the buffer revision that produced it.

### 2.5 Start simple; optimise with evidence

The initial Markdown implementation should parse the full document for correctness. Incremental parsing and layout can be introduced after profiling demonstrates a need.

The initial application coordination model uses threads and channels. An asynchronous runtime such as Tokio is not part of the initial architecture.

## 3. High-level architecture

The application is organised into layers. The arrows below describe the intended direction of composition, not a claim that every crate is already implemented.

```text
                         tide-cli
                            |
                         tide-app
                            |
                      tide-bootstrap
                            |
        +-------------------+--------------------+
        |                   |                    |
   Core/domain          Markdown/UI          Feature services
        |                   |                    |
   text + buffer       parser + document     workspace + search
   history + session    layout + hit-test    explorer + syntax
   workspace            render model              |
        |                   |                    |
        +-------------------+--------------------+
                            |
                     Platform adapters
                            |
             terminal / filesystem / watch / clipboard

                Configuration and plugin contracts
                   are composed by the bootstrap
```

### 3.1 Application layer

The application layer owns startup and orchestration:

- `tide-cli` defines the command-line entry point.
- `tide-app` owns the application-level state and event loop.
- `tide-bootstrap` constructs the application, selects concrete providers, and wires dependencies together.

The bootstrap crate is the composition root. Provider selection belongs here rather than in domain crates.

### 3.2 Core and domain layer

The core layer defines Tide's shared types and document/workspace behaviour:

- common types and identifiers;
- text and buffer contracts;
- buffer implementation and edit history;
- semantic document representation;
- multi-root workspace and session state.

This layer should remain independent of terminal rendering and concrete infrastructure providers.

### 3.3 Markdown and presentation layer

This layer turns canonical Markdown source into a terminal-ready representation:

1. A parser adapter parses source into parser events or an equivalent intermediate form.
2. Tide's semantic document model represents meaningful Markdown structure.
3. The layout engine turns semantic content into lines and blocks for a specific available width.
4. The render model describes what should be drawn without depending on Ratatui.
5. Hit-testing and source mappings connect rendered positions back to source ranges.
6. The Ratatui adapter draws the render model in the terminal.

The render model is deliberately framework-independent. Ratatui is an output adapter, not the owner of Tide's document or layout model.

### 3.4 Feature services

Feature crates provide capabilities used by the application and workspace:

- virtual filesystem access;
- project-aware file walking;
- file exploration;
- fuzzy search;
- syntax highlighting.

Each replaceable engine is paired with a Tide-owned API where appropriate.

### 3.5 Platform adapters

Platform crates isolate operating-system and terminal integrations:

- terminal input and lifecycle;
- filesystem change notifications;
- clipboard access.

These integrations should be replaceable without allowing platform-specific types to spread through the domain model.

### 3.6 Configuration and extensibility

Configuration is split into a Tide-owned configuration model and a TOML adapter.

The plugin API and host are established as runtime-independent contracts. The scripting/runtime decision is deliberately deferred. The initial work is to define identities, manifests, permissions, commands, keymaps, events, notifications, workspace access, and declarative UI contributions without exposing Rust internals or Ratatui widget types.

A plugin manifest is not itself a security boundary; the host must enforce granted capabilities.

## 4. Markdown editing and rendering pipeline

The Markdown experience is the centre of Tide.

```text
              Canonical text buffer
                       |
                 GFM parser API
                       |
              Parser implementation
                       |
             Tide semantic document
                       |
             Width-aware layout engine
                       |
                 Render model
                  /         \
         Source mappings   Ratatui adapter
          and hit-testing        |
                  \         Terminal output
                   \
             Cursor / pointer action
                       |
              Source range or cursor
                       |
                 Buffer edit
                       |
               New source revision
```

### Important behaviour

- The source buffer remains canonical at all times.
- The initial dialect is GFM.
- Parsing and layout produce derived data, tagged with the input revision.
- Source mappings must allow a rendered block or visual position to be related to the original Markdown source.
- Hit-testing must account for hidden syntax and terminal cell widths.
- Editing a rendered document must result in deliberate source edits, not lossy reconstruction from rendered text.
- Full-document parsing is the initial correctness-first strategy. Incremental work is a later optimisation.

## 5. Workspace and crate structure

The workspace is a Rust Cargo workspace with resolver version 3. Crates are grouped by architectural responsibility rather than placed in one large application crate.

```text
tide/
├── Cargo.toml
├── rust-toolchain.toml
├── rustfmt.toml
├── AGENTS.md
├── README.md
├── crates/
│   ├── application/
│   │   ├── tide-cli/
│   │   ├── tide-app/
│   │   └── tide-bootstrap/
│   ├── core/
│   │   ├── tide-types/
│   │   ├── tide-text/
│   │   ├── tide-buffer-api/
│   │   ├── tide-buffer-crop/
│   │   ├── tide-history/
│   │   ├── tide-document/
│   │   ├── tide-workspace/
│   │   └── tide-session/
│   ├── markdown/
│   │   ├── tide-markdown-api/
│   │   ├── tide-markdown-pulldown/
│   │   ├── tide-layout/
│   │   ├── tide-hit-test/
│   │   ├── tide-render-model/
│   │   ├── tide-theme/
│   │   └── tide-render-ratatui/
│   ├── features/
│   │   ├── tide-vfs-api/
│   │   ├── tide-vfs-std/
│   │   ├── tide-walker-api/
│   │   ├── tide-walker-ignore/
│   │   ├── tide-explorer/
│   │   ├── tide-search-api/
│   │   ├── tide-search-nucleo/
│   │   ├── tide-syntax-api/
│   │   └── tide-syntax-syntect/
│   ├── platform/
│   │   ├── tide-terminal-api/
│   │   ├── tide-terminal-crossterm/
│   │   ├── tide-watch-api/
│   │   ├── tide-watch-notify/
│   │   ├── tide-clipboard-api/
│   │   └── tide-clipboard-arboard/
│   └── extensibility/
│       ├── tide-config-model/
│       ├── tide-config-toml/
│       ├── tide-plugin-api/
│       └── tide-plugin-host/
├── docs/
│   ├── architecture/
│   ├── development/
│   └── product/
├── scripts/
├── themes/
├── examples/
└── tests/
    └── fixtures/
        └── markdown/
```

## 6. Crates and chosen technologies

The following table describes the intended responsibility of each crate and the technology selected for its implementation where one has been chosen. These are architecture decisions and scaffold boundaries; they should not be read as evidence that the crate's functionality is already complete.

### 6.1 Application

| Crate | Responsibility | Choice / notes |
|---|---|---|
| `tide-cli` | Binary entry point and command-line interface. | `usage-rs` is the selected CLI framework. |
| `tide-app` | Application state, event handling, and coordination of user-facing workflows. | Tide-owned application logic. |
| `tide-bootstrap` | Composition root; selects and wires concrete providers. | Keeps provider selection out of domain crates. |

### 6.2 Core

| Crate | Responsibility | Choice / notes |
|---|---|---|
| `tide-types` | Shared identifiers, foundational value types, and common domain types. | Tide-owned types. |
| `tide-text` | Text positions, ranges, and coordinate conversion concepts. | UTF-8 byte ranges plus grapheme-aware cursor semantics. |
| `tide-buffer-api` | Provider-independent text-buffer contract. | Tide-owned abstraction. |
| `tide-buffer-crop` | Concrete text-buffer implementation. | `crop`. |
| `tide-history` | Undo/redo and edit-history behaviour. | Tide-owned history logic built around buffer operations. |
| `tide-document` | Semantic Markdown/document representation. | Independent of parser-specific and renderer-specific types. |
| `tide-workspace` | Multiple project roots and workspace-level organisation. | Tide-owned domain model. |
| `tide-session` | Session state, open documents, and related workspace context. | Tide-owned state model. |

### 6.3 Markdown and presentation

| Crate | Responsibility | Choice / notes |
|---|---|---|
| `tide-markdown-api` | Parser contract and Tide-facing Markdown interface. | Provider-independent. |
| `tide-markdown-pulldown` | GFM parser adapter. | `pulldown-cmark`. |
| `tide-layout` | Width-aware layout of semantic document content. | Tide-owned layout; independent of Ratatui. |
| `tide-hit-test` | Maps visual positions and interactions back to document/source positions. | Uses explicit source and screen mappings. |
| `tide-render-model` | Framework-independent description of terminal content to draw. | Must not expose Ratatui types. |
| `tide-theme` | Theme and visual-style definitions. | Tide-owned theme model. |
| `tide-render-ratatui` | Draws the render model using the selected TUI framework. | `Ratatui`. |

### 6.4 Feature services

| Crate | Responsibility | Choice / notes |
|---|---|---|
| `tide-vfs-api` | Virtual filesystem contract. | Tide-owned provider boundary. |
| `tide-vfs-std` | Standard local filesystem implementation. | Rust standard library filesystem APIs. |
| `tide-walker-api` | File-walking contract. | Tide-owned provider boundary. |
| `tide-walker-ignore` | Project-aware file traversal and ignore handling. | `ignore`, including Git ignore conventions. |
| `tide-explorer` | File/project exploration behaviour and presentation state. | Tide-owned feature logic. |
| `tide-search-api` | Search and fuzzy-matching contract. | Tide-owned provider boundary. |
| `tide-search-nucleo` | Fuzzy matching implementation. | `nucleo`. |
| `tide-syntax-api` | Syntax-highlighting contract. | Tide-owned provider boundary. |
| `tide-syntax-syntect` | Syntax-highlighting implementation. | `Syntect`; this is not the Markdown parser. |

### 6.5 Platform integrations

| Crate | Responsibility | Choice / notes |
|---|---|---|
| `tide-terminal-api` | Terminal input, capabilities, and lifecycle contract. | Tide-owned provider boundary. |
| `tide-terminal-crossterm` | Terminal events and terminal lifecycle integration. | `Crossterm`. |
| `tide-watch-api` | Filesystem-watch contract. | Tide-owned provider boundary. |
| `tide-watch-notify` | Filesystem change notifications. | `notify`. |
| `tide-clipboard-api` | Clipboard contract. | Tide-owned provider boundary. |
| `tide-clipboard-arboard` | System clipboard implementation. | `arboard`. |

### 6.6 Configuration and plugins

| Crate | Responsibility | Choice / notes |
|---|---|---|
| `tide-config-model` | Typed configuration model and defaults. | Tide-owned model. |
| `tide-config-toml` | Read/write configuration adapter. | `toml` and `toml_edit` are workspace dependencies. |
| `tide-plugin-api` | Runtime-independent plugin contracts and contribution types. | Runtime deliberately deferred. |
| `tide-plugin-host` | Host-side plugin lifecycle, capability checks, and dispatch boundary. | No scripting runtime selected yet. |

## 7. Key workspace dependencies

Dependency versions are centralised in the root `Cargo.toml` so they can be reviewed and updated consistently.

| Dependency | Intended use |
|---|---|
| `ratatui` | Terminal UI rendering. |
| `crossterm` | Terminal input, events, and lifecycle. |
| `crop` | Rope-like text buffer implementation. |
| `pulldown-cmark` | Markdown/GFM parsing. |
| `syntect` | Code-block and source syntax highlighting. |
| `ignore` | Ignore-aware project file traversal. |
| `nucleo` | Fuzzy matching and search. |
| `notify` | Filesystem change notifications. |
| `arboard` | System clipboard integration. |
| `serde` | Serialization and deserialization support. |
| `toml`, `toml_edit` | TOML configuration parsing and editing. |
| `thiserror`, `anyhow` | Error definitions and application-level error handling. |
| `tracing`, `tracing-subscriber` | Structured diagnostics and logging. |
| `usage-rs` | Command-line interface. |
| `unicode-segmentation` | Grapheme cluster boundaries for cursor movement and layout. |
| `unicode-width` | Terminal cell widths for display strings. |

The workspace also uses Rust 2024, resolver 3, and a declared minimum Rust version of 1.100.0. Dependency versions are centralised in the root manifest; this architecture document does not certify that every declared version or feature combination has been build-verified.

## 8. Events, concurrency, and stale work

Tide uses Tide-owned events and message passing. The initial approach is ordinary threads and channels rather than introducing an asynchronous runtime.

Background work may include Markdown parsing, layout, search, file walking, and filesystem operations. Workers should not mutate application state directly. Instead, they send results or events back to the application.

Any result derived from a document must carry the source revision used to compute it. Request IDs should be used where appropriate for operations such as search. The application decides whether a result is still current before applying it.

This keeps state ownership clear and prevents slow background work from overwriting newer user edits.

## 9. Dependency and implementation rules

The following rules apply across the workspace:

1. Domain crates must not depend on provider implementation crates.
2. Provider-specific types must not leak through public Tide APIs.
3. Every replaceable provider implements a Tide-owned contract.
4. Concrete provider selection belongs in `tide-bootstrap`.
5. Provider adapters should have independent conformance tests.
6. Optional providers must not become mandatory dependencies accidentally.
7. Avoid multiple frameworks or engines for the same responsibility without a clear reason.
8. New dependencies need a documented architectural or product reason.
9. Dependency versions are managed centrally in the root manifest.
10. Background results carry source revisions or request identifiers.
11. Keep crate ownership clear when implementing in parallel; shared contracts and root workspace files need a single coordinating owner.

## 10. Deliberately deferred decisions and non-goals

These decisions are intentionally not part of the initial implementation:

- **Plugin runtime:** Lua, Luau, WASM, or another runtime has not been selected. Define and test the host contract first.
- **LSP:** Language Server Protocol support is outside the initial scope.
- **Async runtime:** Do not add Tokio unless a concrete requirement justifies it.
- **Incremental Markdown parsing:** Begin with full-document parsing; optimise after profiling.
- **Alternative TUI frameworks:** Ratatui is the selected framework for the initial implementation.
- **Alternative terminal backends:** Crossterm is the selected initial backend.
- **Tree-sitter:** Syntect is the selected syntax-highlighting engine for the initial implementation.
- **Bundled fonts:** Tide does not bundle or install terminal fonts. Font selection belongs to the user's terminal environment; glyph fallback modes may be provided by Tide.

These are not necessarily permanent exclusions. They are scope controls intended to keep the first usable editor focused.

## 11. Implementation status (verified in source)

The sections above are the durable architecture. This section records what
is actually wired into the running editor as of the wave-4 integration;
update it when wiring changes, and keep claims greppable in source.

### Wired into the running app

| Feature | Where |
|---|---|
| Editing, undo/redo, selection (keyboard + mouse) | `tide-app` (`action_for`, `handle_key`, `handle_mouse`) |
| Explorer sidebar (open by default at startup, `Ctrl+E` toggles, Left/Right/Enter collapse/expand/toggle) | `tide-app` (`with_explorer` + `with_explorer_open`) + `tide-explorer` `ExpansionState`; tree built in `tide-bootstrap::build_explorer_and_files` and rebuilt on watcher events |
| Fuzzy palette (`Ctrl+P`, scrolling window) | `tide-app` (`PaletteState`, `ensure_palette_selection_visible`) + `tide-search-nucleo`; file list from the same startup walk |
| Mouse click/drag/wheel | `tide-terminal-crossterm` (`EnableMouseCapture`, event mapping) → `tide-app::handle_mouse` |
| System clipboard with internal-yank fallback | `tide-clipboard-arboard` via `tide-bootstrap::build_app_with_config` (`ArboardClipboard::new()` as the probe + `choose_clipboard`, in-memory fallback); `tide-app::{copy_or_cut, paste_source}` |
| Syntax highlighting (code blocks) | `tide-syntax-syntect` → `tide-layout::layout_with_syntax` in `App::refresh` |
| Config load, layered (defaults < per-user XDG/`~/.config` file when present < `--config` overlay; missing flag file contributes no layer; a broken layer errors naming its path) | `tide-cli::layered_config` (via `resolve_config`) over `tide-config-toml::{load, load_merged_over}` / `ConfigOverlay::apply_to`; `editor.tab_width` reaches `LayoutOptions` |
| Watch reload + list refresh (non-recursive parent dir, re-aimed on file change, bursts coalesced) | `tide-watch-notify` via `tide-bootstrap::watcher()`; loop in `tide-cli::run` rebuilds explorer/palette lists on any burst and reloads via `App::handle_external_change` on a current-file match (never clobbers a modified buffer) |
| Session restore/save (`tide-session`, `session.toml` under the config dir, `./.tide/session.toml` fallback) | `tide-bootstrap` restores the active existing document (explicit CLI path wins, deleted files filtered, view state snapped/clamped); `tide-cli` saves on clean exit after terminal restore; save errors warn without affecting exit code; `App::save_session_to` persists a snapshot pruned of paths that no longer exist (`SessionSnapshot::pruned`), leaving the live session untouched |
| Workspace restore/save (`tide-workspace`, `workspace.toml`, same path rules) | `tide-bootstrap` restores non-fatally (even with an explicit path), prunes missing roots, and moves the startup explorer root to the front as primary (`resolve_workspace`); `App` holds the `Workspace` (`with_workspace`/`add_workspace_root`); `tide-cli` saves on clean exit via `App::save_workspace_to` (pruned, live workspace untouched, warn-only on failure). Limitation: the explorer tree still builds from the single startup root alone — multi-root persistence, not yet a multi-tree UI |
| `LayoutCache` (`tide-layout`) | Wired into `App::refresh` with a caller-supplied syntax epoch (bumped when the highlighter setter runs); `App::layout_cache_stats()` exposes hit/miss counters |
| Parse cache (`tide-markdown-api::CachingParser`) | Wired into `App::refresh`, keyed by (revision, source hash, length), capacity 2; `App::parse_cache_stats()` exposes hit/miss counters. Any source change still reparses the full document — there is no incremental parse |
| Clipboard fallback | `tide-bootstrap` probes arboard and falls back to in-memory `MemoryClipboard` when headless |
| Theme selection, `scroll_off`, `file_icons`, `log_level` | `theme_for_config` always returns `Theme::dark()` (dark-only since 2026-12-14; `theme = "light"` and any other value fall back to dark silently, with no warning); `scroll_off` is honored by cursor scrolling (clamped to half the body height); `file_icons` (default on) prefixes explorer/palette entries with Nerd Font glyphs from `tide_explorer::icons` (Devicons + Font Awesome; requires a Nerd Font terminal font, opt out with `file_icons = false`); `log_level` initializes a stderr `tracing` subscriber (`init_logging`, called before terminal start; no log call sites yet) |

### Library-level only — not wired into the app

| Feature | State |
|---|---|
| Plugins (`tide-plugin-api`, `tide-plugin-host`) | Manifest/contribution types and a capability grant-checking in-process registry (`register`, `resolve_command`, `ensure_subscribed`). **No plugin code is executed** — there is no runtime, loader, or I/O, and the app does not construct a host. |
| `tide-vfs-std` beyond startup | Used by `tide-bootstrap` for the walker fallback listing; the app itself does not hold a `VirtualFileSystem`. |

### Rich metadata: model/parse level vs rendering level

Wave 2 added machine-readable metadata to the document model
(`tide-document::Block` / `InlineSpan`). The split matters:

| Metadata | Model / parse | Rendering in `tide-layout` today |
|---|---|---|
| Link/image `destination`, `title`, `label` on `InlineSpan` | Populated by `tide-markdown-pulldown` (incl. reference links). Footnote references are dedicated `InlineKind::FootnoteReference` spans (`destination: None`, `label: Some(..)`); definition blocks carry `Block.footnote_label`. Query helper: `tide-markdown-api::links_in_block`. | Destined links/images render in the `link` style; footnote references in `footnote`. Destination/title text is not displayed; `Alt+Enter` copies the destination to the clipboard (no external opener/link following). |
| Task state (`Block::task: Option<TaskState>`) | Populated from GFM task-list markers; the `[ ] ` / `[x] ` text also remains at the start of `Block::text`. Helper: `tasks()`. | The marker graphemes render in `task_checked` / `task_unchecked` styles. `Ctrl+T` toggles the marker in source (undoable, cursor preserved). |
| Table info (`Block::table_cell: Option<TableCellInfo>` — header flag, column alignment, column index) | Populated per cell by the pulldown adapter. Helper: `table_rows()` groups cells into rows. | Header cells render in `table_header`; single-line cells are padded to their column width per alignment (synthetic padding spaces carry zero-length sources). The model stays block-per-cell lines — no grid layout, and no padding in revealed-source mode. |
| List depth (`Block::list_depth: u8`, 1-based; 0 for non-list blocks) | Populated by the pulldown adapter, mirroring the rendered prefix indentation. | Continuation indent is computed from `list_depth` (identical to the old prefix-derived value for parser-built documents); the marker prefix itself still renders from the `ListItem { prefix }` string. |

### Layout cache contract

`LayoutCache` is wired into `App::refresh` (see the status table above).
Its documented limits: a highlighter is an opaque `&dyn`, so changing
highlighter *behaviour* without bumping the syntax epoch can return stale
models — bumping the epoch (the app does so in its highlighter setter) is
the caller's obligation. The cache keys on revision, source hash/length,
a document fingerprint, cursor, selection, width/tab width, syntax
presence, and epoch. Parsing is likewise cached (`CachingParser`, same
key discipline), so an unchanged refresh skips both parse and layout;
any source change still reparses the full document.

### Known gaps

- The explorer/palette file lists are rebuilt on watcher events in the
  opened file's parent directory (preserving expansion/selection; the
  watcher is non-recursive, so subdirectory changes do not trigger a
  rebuild or a buffer reload).
- Record ADR supersession in a new ADR rather than rewriting history.
