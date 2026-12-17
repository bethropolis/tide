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

One installer for every platform — Linux, macOS, BSDs, WSL, and
Windows via Git Bash/MSYS2/Cygwin (where it installs `tide.exe`):

```bash
./scripts/install.sh                  # builds (release) and installs to ~/.local/bin/tide
./scripts/install.sh --system         # install to /usr/local/bin (may need sudo)
./scripts/install.sh --prefix /opt/tide
./scripts/install.sh --uninstall
```

Requires bash and a Rust toolchain (`cargo`, see
`rust-toolchain.toml`). Run `./scripts/install.sh --help` for all
options. If the install directory is not on your `PATH`, the script
prints the `export PATH=...` line to add. Native Windows
cmd/PowerShell is not supported — use Git Bash or WSL as above.

## Running

```bash
cargo run -p tide-cli -- path/to/note.md
cargo run -p tide-cli -- --config path/to/config.toml path/to/note.md
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
bash scripts/check-dependency-boundaries.sh
```

- With no file argument, Tide starts on the welcome screen in Normal
  mode. Open a file or press `Ctrl+N` to create one before entering
  Insert mode. An Insert command from the welcome screen opens the
  new-file prompt.
- Naming a file that does not exist yet also starts from an empty buffer
  bound to that path; saving creates the file.
- `--help` / `--version` are handled by the `usage-rs` parser in
  `crates/application/tide-cli/src/main.rs`.
- Requires the Rust toolchain pinned in `rust-toolchain.toml` (1.100.0),
  edition 2024, 38-crate Cargo workspace.
- `samples/` has documents to try: `welcome.md` (tour),
  `kitchen-sink.md` (every construct), `lists.md`,
  `tables-and-code.md`, plus code files (`script.sh`, `code.rs`,
  `data.json`) for the non-Markdown rendering path.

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
copy_on_select = true # finishing a mouse selection copies it (default on)
image_mode = "auto" # auto | halfblock | card — block-image rendering
svg_background = "theme" # theme | white | black | "#rrggbb" — background baked behind SVGs (theme keeps transparency)
max_markdown_bytes = 16777216 # Markdown files over this (16 MiB) open plain + read-only

[badges]
mode = "strict"    # strict (default) | off — dynamic-badge fetches from allow-listed https hosts only
endpoint = "https://img.shields.io" # badge service endpoint (https only; http is a config error)
allow_hosts = []   # extra allow-listed badge hosts (bare hostnames)
cache_ttl_secs = 3600 # fetched-badge disk-cache TTL

[terminal]
osc8 = true      # emit OSC 8 hyperlinks (default: unset = detected/off)
```

What the running app actually consumes today:

- `editor.tab_width` reaches layout (`LayoutOptions.tab_width`).
- `theme` is resolved in `tide-bootstrap::theme_for_config`: there
  is a single built-in theme, so every name — `dark`, `default`,
  `light` (any casing/whitespace), and any unknown name — falls
  back to `Theme::dark()`. It is the "Soft Ink / Purple" refresh
  (violet accent, no new chrome): Tide keeps your terminal's
  background for the document, painting surfaces only for the
  sidebar, status line, and overlays. Landed palette anchors —
  accent `#B4A0F5`, border `#76748F`, sidebar surface `#181825`,
  selection `#393053`, code `#242236`; muted is `#8C91AA`.
  `surface`/`sidebar_bg` share one field this wave and
  `overlay_border` takes the border colour. See
  `crates/markdown/tide-theme/README.md` for the palette.
- `editor.file_icons` (default `true`) prefixes explorer sidebar entries
  and palette items with Nerd Font glyphs (folder/file icons by name and
  extension; mapping in `tide_explorer::icons`, Devicons + Font Awesome
  codepoints). This requires a Nerd Font as your terminal font (e.g. any
  `*Nerd`/`*NF` patched mono font); on terminals without one the glyphs
  show as tofu boxes, so set `file_icons = false` there for plain names.
  Icon glyphs in document text measure one cell (mono Nerd Fonts).
- `editor.copy_on_select` (default `true`): releasing a mouse drag (or
  Shift+click) with a non-empty selection copies it to the yank buffer
  and clipboard (`Copied N chars`); set `false` to copy only via
  `Ctrl+C`. Keyboard selections never auto-copy.
- `editor.max_markdown_bytes` (default 16777216, 16 MiB; `0` is a
  validation error) caps rich Markdown rendering: a larger Markdown
  file opens as plain, read-only source with a status hint naming the
  limit. Image files (`.svg`, `.png`, …) are exempt — they always open
  as read-only image previews (see `editor.image_mode` below).
- `[badges]` controls dynamic shields.io-style badges (the coloured
  pills; static badges never touch the network). Privacy: with
  `mode = "strict"` (the default) Tide contacts the allow-listed
  badge hosts (`img.shields.io`, `badgen.net`, `github.com`, plus any
  `[badges] allow_hosts`) for badges present in documents you open —
  the same exposure as the VS Code Markdown preview or a browser
  loading the same page. Only the badge path leaves the machine (no
  query, no referrer); fetches are https-only, size/time-capped, and
  run on a background worker through `curl`. Set `mode = "off"` (or
  press `b` in the help overlay, which remembers the choice per
  workspace root) to disable fetching entirely — dynamic badges then
  show a lock marker. Fetched `{label, message, colour}` values are
  cached on disk (`~/.cache/tide/badges.toml`, TTL `cache_ttl_secs`)
  and sanitised before display. Policy note: "remote images are
  never fetched" stays true for pixels — badges are the single,
  allow-listed, text-only exception, and badge SVGs are parsed as
  text, never rasterized.
- `editor.scroll_off` is honored by cursor scrolling (context lines kept
  around the cursor, clamped to half the body height). `log_level`
  initializes a stderr `tracing` subscriber at startup (invalid values
  fall back to `warn`); log sites currently warn on terminal
  cursor-shape and hyperlink-presentation failures.
- `editor.image_mode` (`auto` default, `halfblock`, or `card`; unknown
  values behave as `auto`) controls lone block images: local files
  resolve relative to the document (remote URLs are never fetched), and
  `data:` destinations (`image/svg+xml` base64/percent-encoded,
  `image/png|jpeg|gif|webp` base64) decode from the URI itself. Both
  use native graphics in `auto` mode on supported terminals, with true-colour
  half-blocks as the fallback. Tide shows a labelled card when decoding
  is unavailable or `card` is selected. Images embedded in prose keep
  their alt text. Decoded images are cached (bounded, keyed by path,
  modification time, length, and target size — or by length/hash plus
  the full URI for `data:` sources). Opening an image file directly
  (`.svg`, `.svgz`, `.png`, `.jpg`, …) shows a read-only Preview of the
  picture; `p` in Normal mode toggles to its plain source view (SVG
  text, decompressed for `.svgz`; empty for rasters).
  Native SVG previews rasterize the vector shapes at the display
  resolution, including SVG icons with small declared dimensions.
- `editor.svg_background` (default `"theme"`; also `"white"`, `"black"`,
  or `"#rrggbb"`, case-insensitive) controls the background baked
  behind rasterized SVGs: `"theme"` keeps SVG transparency (the
  terminal background shows through), the other values composite the
  SVG over that opaque colour. Use it when a dark-on-transparent SVG
  is unreadable on a dark terminal. Invalid values are config errors.
- `[terminal]` keys (`kitty_graphics`, `sixel`, `osc8`,
  `kitty_keyboard`, all unset by default) override terminal capability
  detection for the matching features — e.g. `osc8 = true` enables OSC 8
  hyperlinks on top of the styled link text. Detection is conservative:
  Tide enables native Kitty graphics for direct Kitty, Rex and Warp sessions.
  Set `kitty_graphics = true` for another compatible terminal, or
  `kitty_graphics = false` to use half-blocks.
- Overlay/merge (`ConfigOverlay::apply_to`, `load_merged_over`) backs
  the CLI's layered startup (per-user config under a `--config`
  overlay). `[terminal]` keys merge field-wise: a capability set in the
  overlay replaces the base's override, an absent one keeps the base's.

## Session and workspace files

Each launch starts a fresh editing session. Run `tide` to open an empty
buffer in the current directory, or `tide file.md` to open a specific file.
On clean exit Tide saves a session snapshot and the multi-root workspace.
Saved workspace roots are loaded on startup.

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

Tide starts in Normal mode. Once a file is open, press `i` to enter
Insert mode. `Esc` never quits — only
`Ctrl+C` does (and only when nothing is selected; otherwise it copies). The full, authoritative keymap lives in
`crates/application/tide-app/README.md`; this is the condensed version.

### Global (both modes, either pane focus, unless a modal is open)

| Key | Action |
|---|---|
| Ctrl+C | Copy the selection; quit when nothing is selected (twice with unsaved changes) |
| Ctrl+S | Save (to the bound path; creates it if missing); on an unnamed buffer, Save As prompt |
| Ctrl+N | New file (prompt; creates and binds the file on Enter) |
| F1 | Help overlay (static keymap) |
| Ctrl+E | Toggle explorer sidebar |
| Ctrl+W | Close the active tab (the last tab closes to an empty buffer) |
| Alt+Left / Alt+Right | Previous / next tab (wraps); you can also click a tab, or its `×` to close it |
| Ctrl+P | Fuzzy file palette |
| Ctrl+O | Document outline picker |
| Ctrl+F | Find bar |
| Ctrl+T | Toggle the task marker (`[ ]` ↔ `[x]`) of the block containing the cursor |
| Ctrl+Z / Ctrl+Shift+Z | Undo / redo |
| Ctrl+A | Select all |
| Ctrl+X / Ctrl+V | Cut / paste (see Clipboard) |
| Alt+Enter | Copy the destination of the link/image under the cursor to the clipboard |

### Insert mode

| Key | Action |
|---|---|
| Typing, Enter, Tab | Insert text |
| Arrow keys, Home/End, PgUp/PgDn | Move cursor (Shift extends the selection) |
| Backspace / Delete | Delete grapheme before / after cursor (replaces a selection) |
| Esc | Switch to Normal (cursor and selection kept) |

### Normal mode

| Key | Action |
|---|---|
| Arrow keys | Move by grapheme / visual line (Shift extends the selection) |
| Home / End, PgUp / PgDn | Line start/end, page up/down (Shift extends) |
| Ctrl+Home/End | Document start / end |
| `i` `a` `I` `A` `o` `O` | Enter Insert at cursor / after grapheme / line start / line end / new line below / new line above |
| Enter | Contextual, in order: fold/unfold `<details>` → activate link |
| Esc | Clear the selection |
| Tab | Focus the explorer sidebar (if shown) |
| `n` / `N` | Repeat the last find, next / previous match |
| `p` | Toggle an opened image file between Preview and Source (no-op otherwise) |
| Other printable keys | Ignored — Normal mode never inserts |

Open files appear as tabs in the top row of the editor pane (terminals of
20+ rows). Opening a file from the explorer or palette adds a tab, or
switches to it if it is already open; each tab keeps its own unsaved
edits, undo history, cursor and scroll. `●` marks unsaved changes and `×`
closes a tab. Quitting warns if any tab has unsaved changes. Opening
another file no longer requires saving first.

An empty unnamed buffer shows a centred, block-letter `TIDE` wordmark (solid letters with an outline shadow),
the tagline, and shortcuts (`Ctrl+N` new file,
`F1` help, `Ctrl+C` quit, plus `Ctrl+P`/`Ctrl+E` when the folder has files).
Command icons follow `editor.file_icons`, and shortcuts align on the right.
Smaller terminals use a plain title or a one-line fallback. The empty
state disappears when a file opens and while any modal
(palette/outline/find/new-file/help) is
open. Finishing a mouse selection copies it to the clipboard
(`editor.copy_on_select`, on by default).

On taller terminals the tab bar takes the top row, followed by a blank
margin row before the editor and explorer, and the footer has a blank row
above and below it. The footer spans the whole
window, under the explorer, and wide Markdown panes keep a margin of up to
8 cells on each side.

### Explorer sidebar — Ctrl+E toggles

Open by default at startup (toggle anytime with `Ctrl+E`). Its root is
decided once at startup: a directory argument (`tide some/dir`) roots it
there and opens an empty buffer; a file argument roots it at the file's
parent. With no argument, Tide roots the explorer at the current directory
and opens an empty buffer. Built via
the `ignore`-backed walker with a single-level filesystem fallback, and
rebuilt whenever the file watcher reports a change in that directory
(collapsed/expanded state and selection are preserved; new directories
start collapsed). Subdirectories start collapsed: only the root's direct
children are shown until you expand a directory (Enter/Right/click), and
the sidebar scrolls independently of the selection. Opening a file from
the sidebar leaves it open.

| Key | Action (while explorer pane is focused) |
|---|---|
| Up / Down | Move selection over visible entries |
| PageUp / PageDown | Move selection by one visible page (clamped at both ends) |
| Left / Right | Collapse / expand the selected directory (ignored on a file) |
| Enter | Toggle directory, or open file (sidebar stays open) |
| Esc | Focus the document (sidebar stays open) |
| Ctrl+E | Toggle the sidebar (closing returns focus to the document) |

Tab in Normal mode focuses the sidebar; while it is focused, other
printable keys are ignored with a status hint (the buffer is never
edited). With the document focused, the sidebar stays open and normal
editing keys apply.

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

### Outline picker — Ctrl+O opens

Lists the document headings in order, indented by level. While open the
picker is modal.

| Key | Action (while outline open) |
|---|---|
| Up / Down | Move selection (clamped) |
| PageUp / PageDown | Move by one visible page |
| Enter | Jump the cursor to the heading's source and close |
| Esc or Ctrl+O | Close without moving the cursor |

Clicking a drawn heading jumps to it; the wheel moves the selection.

### Find bar — Ctrl+F opens (document pane)

Typing filters the buffer live: all matches are highlighted, the current
one distinctly. Highlighting never touches your selection (the selection
is drawn on top), and the cursor does not move until you accept.

| Key | Action (while find bar open) |
|---|---|
| Typing, Backspace | Edit the query (matches recomputed live) |
| Enter | Accept: move the cursor to the current match and close |
| Down / Ctrl+N, Up / Ctrl+P | Next / previous match (wraps around) |
| Esc or Ctrl+F | Close and restore the cursor/selection from before the search |

Matching is case-insensitive for ASCII queries and exact for non-ASCII
text. After closing, `n` / `N` in Normal mode repeat the last search
forward / backward.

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
| Left click in explorer sidebar | Select that row and activate it on the single click, like Enter (toggle directory — explorer keeps focus / open file — document takes focus; a refused open keeps explorer focus, and clicking the already-open file only focuses the document). Clicking the header row only focuses the pane |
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

## File kinds

Markdown files (`.md`, `.markdown`, `.mdown`, `.mkd`, `.mdx`, `.mdwn`,
`.mdtxt`, `.mdtext`, `.rmd`) get the full hybrid rendering: rich layout in
Normal mode, source reveal while editing, images, tables, details and
search. Every other file (`.sh`, `.rs`, `.json`, `.txt`, extensionless
scripts, …) opens as **plain source**: no Markdown interpretation, a
line-number gutter, syntax highlighting by extension, hard wrapping, and
**read-only Normal mode** when the file has contents (navigation, find,
palette and the explorer still work; edits and Insert mode are refused
with a status hint; there are no Markdown semantics — no outline
headings from `#` comments, no link/task activation on source text).
An *empty/new* code file is editable so it can be created
(`tide todo.txt`, press `i`, then type and save).

## Watching

The CLI watches the explorer root recursively (via `notify`), falling
back to the current file's parent directory (non-recursive) when no
explorer tree is wired. Events under noisy directories (`.git`,
`target`, `node_modules` — the latter two at any depth) are filtered
out. Event bursts that could change the tree refresh the explorer
tree and palette file list (preserving the user's place) and rebuilds
are capped at 50,000 walked entries; a burst that is only Tide's own
save (or an edit of the open file) skips the rebuild;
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
- Syntect syntax highlighting, `ignore` file walking, `nucleo-matcher`
  fuzzy search, `notify` watching, `arboard` clipboard, `image` decoding
  (through `tide-image`) — each behind a Tide-owned API crate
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

- Multi-root explorer UI — workspace state persists, but the sidebar
  shows one tree.
- Plugin execution — registry and capability checks only.

## Limitations

- Explorer and palette lists refresh on watcher events under the startup
  root; a file opened later from outside that root is still editable and
  saveable, but external changes to it do not trigger a list rebuild.
- Palette navigation is Up/Down/PageUp/PageDown/Enter/Esc only (plus
  mouse wheel and click-to-open on a drawn item).
- Explorer sidebar clicks select and activate a row on the single
  click (toggle a directory, or open a file); there is no
  double-click timing. Clicking the already-open file only focuses
  the document, without re-opening it.
- Explorer Home/End fall through to document cursor movement while the
  sidebar is focused.
- The Kitty graphics presenter handles fully visible blocks. Images at
  the bottom edge of the viewport or covered by a modal use half-blocks.
- No configurable keybindings, no LSP, no Tokio/async runtime, no plugin
  execution.
- Full reparse and relayout on every edit (see `LayoutCache` above);
  layout results and decoded images are cached, but parsing is not
  incremental.

The legacy Go editor is frozen at v1.4.0 on the `v1` branch.

See `AGENTS.md` and `docs/architecture/project-architecture.md`.
