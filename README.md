# Tide

A lightweight, Markdown-first terminal workspace.

Tide's defining experience is **hybrid Markdown editing**: Markdown renders
by default, the underlying source stays directly editable, and syntax is
revealed contextually around the cursor. The text buffer is always the
canonical source; parsing, layout, and rendering are revision-tagged derived
views, so editing never lossily rewrites your document.

Coordinates: source ranges are UTF-8 byte offsets, cursor navigation is
grapheme-aware, screen positions are terminal cells. These are never mixed.

## Installing

```bash
./scripts/install.sh                  # builds (release) and installs to ~/.local/bin/tide
./scripts/install.sh --system         # install to /usr/local/bin (may need sudo)
./scripts/install.sh --prefix /opt/tide
./scripts/install.sh --uninstall
```

Requires a Rust toolchain (`cargo`, see `rust-toolchain.toml`). Run
`./scripts/install.sh --help` for all options. If the install directory is
not on your `PATH`, the script prints the `export PATH=...` line to add.

## Running

```bash
cargo run -p tide-cli -- path/to/note.md
cargo run -p tide-cli -- --config path/to/config.toml path/to/note.md
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
bash scripts/check-dependency-boundaries.sh
```

- The file argument is optional. With no file, Tide starts with an empty,
  unnamed buffer (`[No Name]` in the status line); `Ctrl+S` then reports
  `No file name — cannot save`.
- Naming a file that does not exist yet also starts from an empty buffer
  bound to that path; saving creates the file.
- `--help` / `--version` are handled by the `usage-rs` parser in
  `crates/application/tide-cli/src/main.rs`.
- Requires the Rust toolchain pinned in `rust-toolchain.toml` (1.100.0),
  edition 2024, 37-crate Cargo workspace.

## Configuration

```bash
tide --config <path> [file]
```

Configuration is layered, lowest precedence first: built-in defaults,
then the per-user file (`$XDG_CONFIG_HOME/tide/config.toml` when
`XDG_CONFIG_HOME` is set and non-empty, else `$HOME/.config/tide/config.toml`)
when it exists, then the `--config` file as an overlay. Keys a layer
sets replace the lower layers'; keys it omits keep their values. A
missing `--config` file contributes no layer (the per-user config stays
in effect). Invalid TOML or invalid values in any layer are errors
naming that layer's file.

Known keys (all optional, missing keys take defaults):

```toml
theme = "default"
log_level = "info"

[editor]
tab_width = 4    # 1..=64, validated — invalid values are errors, not clamped
scroll_off = 3
file_icons = true   # Nerd Font icons in the explorer + palette (default on)
image_mode = "auto" # auto | halfblock | card — block-image rendering

[terminal]
osc8 = true      # emit OSC 8 hyperlinks (default: unset = detected/off)
```

What the running app actually consumes today:

- `editor.tab_width` reaches layout (`LayoutOptions.tab_width`).
- `theme` selects a built-in theme in `tide-bootstrap::theme_for_config`:
  `light` (case-insensitive, surrounding whitespace ignored) →
  `Theme::light()`; `dark`, `default`, and unknown names fall back to
  `Theme::dark()`.
- `editor.file_icons` (default `true`) prefixes explorer sidebar entries
  and palette items with Nerd Font glyphs (folder/file icons by name and
  extension; mapping in `tide_explorer::icons`, Devicons + Font Awesome
  codepoints). This requires a Nerd Font as your terminal font (e.g. any
  `*Nerd`/`*NF` patched mono font); on terminals without one the glyphs
  show as tofu boxes, so set `file_icons = false` there for plain names.
  Icon glyphs in document text measure one cell (mono Nerd Fonts).
- `editor.scroll_off` is honored by cursor scrolling (context lines kept
  around the cursor, clamped to half the body height). `log_level`
  initializes a stderr `tracing` subscriber at startup (invalid values
  fall back to `warn`); log sites currently warn on terminal
  cursor-shape and hyperlink-presentation failures.
- `editor.image_mode` (`auto` default, `halfblock`, or `card`; unknown
  values behave as `auto`) controls lone block images: local files
  resolve relative to the document (remote URLs are never fetched) and
  render as true-colour half-blocks, or as a labelled card when decoding
  is unavailable or `card` is selected. Images embedded in prose keep
  their alt text. Decoded images are cached (bounded, keyed by path,
  modification time, length, and target size).
- `[terminal]` keys (`kitty_graphics`, `sixel`, `osc8`,
  `kitty_keyboard`, all unset by default) override terminal capability
  detection for the matching features — e.g. `osc8 = true` enables OSC 8
  hyperlinks on top of the styled link text. Detection is conservative:
  undetected features stay off (see
  `docs/architecture/terminal-compatibility.md`); native Kitty/Sixel
  image protocols are not emitted yet and fall back to half-blocks.
- Overlay/merge (`ConfigOverlay::apply_to`, `load_merged_over`) backs
  the CLI's layered startup (per-user config under a `--config`
  overlay). `[terminal]` keys are read from the base layer only; the
  overlay merger does not carry them yet.

## Session and workspace files

`tide-session` implements TOML persistence and is wired into the app:
launching without a file argument restores the active document (and its
cursor/scroll view state, snapped to grapheme boundaries) from the saved
session, and a clean exit saves it back. An explicit file argument always
wins and starts a fresh session. `tide-workspace` persistence remains
library-only; the app has no multi-root concept yet.

| Library | Default path | Fallback | Contents |
|---|---|---|---|
| `tide-session` (`default_session_path`) | `$XDG_CONFIG_HOME/tide/session.toml`, else `$HOME/.config/tide/session.toml` | `./.tide/session.toml` | Open paths, MRU order, active path, per-document view state (cursor/anchor byte offsets, scroll line) |
| `tide-workspace` (`default_workspace_path`) | `$XDG_CONFIG_HOME/tide/workspace.toml`, else `$HOME/.config/tide/workspace.toml` | `./.tide/workspace.toml` | Ordered, de-duplicated project roots |

Both stores write atomically (temp file + rename in the same directory) and
treat a missing file as `Ok(None)`; `load_restored_session` /
`load_restored_workspace` additionally sanitise snapshots on restore.
Session save failures on exit are reported as a warning and never change
the exit code. On save, `App::save_session_to` persists a snapshot pruned
of paths that no longer exist on disk (`SessionSnapshot::pruned`); the
live session is left untouched.

## Controls

Conventional, non-modal editing, except while the fuzzy palette is open
(see below). All bindings are implemented in
`crates/application/tide-app/src/lib.rs` (`action_for`, `handle_key`,
`handle_palette_key`, `handle_explorer_key`, `handle_mouse`).

### Editing and cursor

| Key | Action |
|---|---|
| Typing, Enter, Tab | Insert text |
| Arrow keys, Home/End, PgUp/PgDn | Move cursor (grapheme- and visual-line-aware) |
| Backspace / Delete | Delete grapheme before / after cursor |
| Ctrl+S | Save (to the bound path; creates it if missing) |
| Ctrl+Q or Esc | Quit |
| Ctrl+Z / Ctrl+Y (or Ctrl+Shift+Z) | Undo / redo |
| Shift+arrows/Home/End/PgUp/PgDn | Extend selection |
| Ctrl+A | Select all |
| Typing, Backspace, Delete (with a selection) | Replace / delete the selection |
| Ctrl+C / Ctrl+X / Ctrl+V | Copy / cut / paste (see Clipboard) |
| Ctrl+T | Toggle the task marker (`[ ]` ↔ `[x]`) of the block containing the cursor |
| Alt+Enter | Copy the destination of the link/image under the cursor to the clipboard (status shows it; no external opener). Alt rather than Ctrl because classic terminals send Ctrl+Enter as plain Enter |

### Explorer sidebar — Ctrl+E toggles

Open by default at startup (toggle anytime with `Ctrl+E`). Its root is
decided once at startup: a directory argument (`tide some/dir`) roots it
there and opens an empty buffer; a file argument roots it at the file's
parent; with no argument it is always the current directory (a restored
session document may still open, but does not move the root). Built via
the `ignore`-backed walker with a single-level filesystem fallback, and
rebuilt whenever the file watcher reports a change in that directory
(collapsed/expanded state and selection are preserved; new directories
start expanded). Directories start expanded. Opening a file from the
sidebar leaves it open.

| Key | Action (while sidebar open) |
|---|---|
| Up / Down | Move selection over visible entries |
| PageUp / PageDown | Move selection by one visible page (clamped at both ends) |
| Left | Collapse selected directory (on a file, falls through to cursor movement) |
| Right | Expand selected directory (on a file, falls through) |
| Enter | Toggle directory, or open file (sidebar stays open) |
| Esc | Close the sidebar (does not quit) |
| Ctrl+E | Toggle the sidebar |

Other keys (typing, `Ctrl+S`, `Ctrl+P`, …) fall through to normal editing
while the sidebar is open.

### Fuzzy palette — Ctrl+P opens

Lists the files collected at startup (non-directory walker entries under
the same root as the explorer). While open the palette is modal: keys go
to the query, never the buffer.

| Key | Action (while palette open) |
|---|---|
| Typing | Edit the query (nucleo fuzzy matching; substring fallback if no matcher is wired) |
| Backspace | Delete one grapheme from the query |
| Up / Down | Move selection (clamped; the list scrolls to keep it visible) |
| PageUp / PageDown | Move selection by one visible page (clamped at both ends) |
| Enter | Open the selected file and close the palette |
| Esc or Ctrl+P | Close without opening |

Mouse wheel over the palette also moves its selection. Left-clicking a
drawn palette item opens that file and closes the palette; clicks
elsewhere (box chrome/outside the box) and clicks/drags on the document
are ignored while the palette is open.

### Mouse

Mouse capture is enabled by the Crossterm terminal. Left-button only;
middle/right buttons are ignored. The explorer sidebar has a header
row naming its root and a divider column (brighter/`┃` while the
explorer pane is focused); its rows show tree chevrons, file-type
icons, the active file highlighted, and a `●` marker when the active
file has unsaved changes.

| Interaction | Action |
|---|---|
| Left click in document | Place cursor (hit-tested against the current layout) |
| Left drag in document | Extend selection from the press point |
| Shift+click / Shift+drag | Extend selection from the existing anchor (or cursor) |
| Left click in explorer sidebar | Select that row and focus the pane; clicking the already-selected row again activates it like Enter (toggle directory / open file). Clicking the header row only focuses the pane |
| Drag the sidebar divider | Resize the sidebar (clamped between 12 columns and half the terminal width) |
| Hover over an explorer row | Highlight that row (selection and focus unchanged) |
| Wheel over document | Scroll 3 lines per notch (cursor does not move) |
| Wheel over explorer sidebar | Scroll the explorer list by 3 rows per notch without moving the selection |
| Wheel anywhere with palette open | Move palette selection by one entry |
| Left click on a palette item | Open that file and close the palette |
| Click on the status row | Ignored |

### Clipboard

`Ctrl+C` / `Ctrl+X` always set the internal yank buffer first, then try the
system clipboard (`arboard`, wired by `tide-bootstrap` when a display
backend is available); provider failures are ignored. `Ctrl+V` pastes from
the system clipboard when it yields non-empty text, otherwise from the
internal yank buffer. With no display backend the internal buffer alone is
used. Copy/cut with no selection only updates the status line
(`Nothing selected`).

## Watching

The CLI watches the explorer root recursively (via `notify`), falling
back to the current file's parent directory (non-recursive) when no
explorer tree is wired. Events under noisy directories (`.git`,
`target`, `node_modules`) are filtered out. Any event burst refreshes
the explorer tree and palette file list (preserving the user's place);
when the current file itself changes on disk:

- an unmodified buffer is reloaded (`Reloaded (changed on disk)`; history
  is cleared);
- a modified buffer is never clobbered — the status line warns
  `File changed on disk (buffer modified - not reloaded)`.

Watch failures are non-fatal: editing continues without auto-reload.

## Architecture decisions

- Rust 2024 / Rust 1.100.0, 38-crate Cargo workspace (see
  `docs/architecture/project-architecture.md`)
- Release profile: thin LTO, one codegen unit, stripped symbols
  (measured in `docs/architecture/phase0-release-profile.md`); panics
  unwind (never `panic = "abort"`) so terminal restoration — Drop
  teardown plus a panic hook — always runs
- Hybrid Markdown editing, GFM dialect (`pulldown-cmark` behind
  `tide-markdown-api`)
- `crop` rope behind `tide-buffer-api`; undo/redo with transactions in
  `tide-history`
- Ratatui presentation, Crossterm terminal I/O; providers wired only in
  `tide-bootstrap` (the composition root)
- Syntect syntax highlighting, `ignore` file walking, `nucleo` fuzzy search,
  `notify` watching, `arboard` clipboard — each behind a Tide-owned API crate
- TOML configuration (`tide-config-model` / `tide-config-toml`); see
  Configuration above for what is and isn't consumed yet
- Plugin API/host are runtime-independent contracts: an in-process registry
  with capability grant checks only. **No plugin code is executed** — there
  is no scripting runtime, no LSP, and no async runtime
- CLI parsing via `usage-rs`

## Status

Working vertical slice, plus the wired UI around it: open a Markdown file →
buffer → GFM parse → semantic document → width-aware layout (with Syntect
highlighting of code blocks) → Ratatui render → edit (contextual source
reveal) → save. Explorer sidebar, fuzzy palette, mouse support, system
clipboard, config loading (`--config` / XDG path), and watch-reload are all
wired into the interactive app on this base.

Rich Markdown metadata is parsed into the document model (link/image
destinations and titles, task-list state, table cell info, list depth,
footnote references and definition labels) with query helpers in
`tide-markdown-api`, and rendered by layout: links, task markers, table
headers/alignment padding, footnote references, and list-depth indents
all carry dedicated styles.

Session persistence is wired (restore-on-start without a file argument,
save-on-exit; see above). `LayoutCache` is wired into `refresh`, and
parsing goes through `tide-markdown-api::CachingParser` (capacity 2,
keyed by revision/source hash/length) — any source change still reparses
the full document, with layout results cached by
revision/source/cursor/selection/options/syntax-epoch.

Not yet wired into the app (library implementations exist):

- Workspace persistence (`workspace.toml`) — no multi-root app concept.
- Plugin execution — registry and capability checks only.

## Limitations

- Palette and explorer file lists are rebuilt on watcher events in the
  explorer's startup root directory (non-recursive: changes in
  subdirectories do not trigger a rebuild), and opening a file elsewhere
  does not rebuild the lists (the explorer only expands to reveal the
  opened path if it is already in the tree).
- Palette navigation is Up/Down/PageUp/PageDown/Enter/Esc only (plus
  mouse wheel and click-to-open on a drawn item).
- Explorer sidebar clicks select a row, and a second click on the
  already-selected row activates it; there is no double-click timing
  (activation is purely based on the current selection).
- Explorer PageUp/PageDown move the selection by one visible page,
  but the sidebar has no scroll window: on a tree taller than the
  terminal the selection can move past the drawn rows (the same
  pre-existing limitation as Down). Home/End still fall through to
  document cursor movement while the sidebar is open.
- No configurable keybindings, no LSP, no Tokio/async runtime, no plugin
  execution.
- Full reparse and relayout on every edit (see `LayoutCache` above).
- Saving an unnamed buffer (`[No Name]`) is not possible; there is no
  save-as prompt.

The legacy Go editor is frozen at v1.4.0 on the `v1` branch.

See `AGENTS.md` and `docs/architecture/project-architecture.md`.
