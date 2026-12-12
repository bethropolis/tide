# tide-app

Application state, event handling, and coordination of user-facing
workflows. Input interpretation (which key does what) is a pure mapping
from `tide-terminal-api` events to editor actions (`action_for`,
`handle_key`, `handle_mouse`), separate from buffer logic.

Editing is modal (Phase 1, a deliberate breaking change from the
pre-modal behaviour): an orthogonal `EditorMode` (`Normal`/`Insert`)
and `PaneFocus` (`Document`/`Explorer`) decide what a key does. The
fuzzy palette, outline picker and inline find bar are further modal
overlays, checked first and mutually exclusive: while the palette is
open, arrows move its selection by one item, PageUp/PageDown by one
visible page (clamped at both ends), Enter opens the selected file,
and a mouse click on a drawn palette item opens that file (clicks
elsewhere while the palette is open are ignored).

## Modes and pane focus

- `EditorMode` and `PaneFocus` are public types re-exported from
  `tide_app` (defined in `src/types.rs`); `App::mode()` / `App::focus()`
  report the current values. `EditorMode::default()` is `Normal`.
- Startup mode: `App::new` with a bound path starts in **Normal**;
  with no path (empty unnamed buffer) it starts in **Insert**.
  `with_restored_session` on an app bound to a path (re)sets Normal.
  Other builders preserve the mode. Opening a file
  (`open_file`, via palette/explorer/link) does not change pane
  focus; it keeps the current mode for Markdown files and forces
  Normal for code files (they are read-only, see below).
- Focus transitions: opening the explorer (`Ctrl+E`, or
  `with_explorer_open(true)` at startup) leaves/becomes **Document**
  focus. Closing it while explorer-focused returns focus to the
  document. A sidebar mouse click (or wheel over the sidebar) focuses
  the explorer; a document mouse click focuses the document. Hiding
  the sidebar can never leave focus on the explorer.
- Reveal follows the mode: in Insert the active block renders its raw
  source (`LayoutOptions::reveal_active_block`); in Normal every
  block renders. Switching mode re-lays out, so the change is
  immediate.
- Cursor reporting: `AppView.cursor_shape` is
  `Some(TerminalCursorShape::Block)` in Normal (document focused),
  `Some(TerminalCursorShape::Bar)` in Insert, and `None` when the
  document cursor is hidden — explorer-focused or palette open — in
  which cases `AppView.cursor` (position) is also `None`. Consumers
  map `cursor_shape: None` to hiding the terminal cursor.

**`Esc` never quits** (breaking change): in Insert it switches to
Normal (cursor/selection kept), in Normal document focus it clears
the selection, and in the explorer pane it returns focus to the
document without closing the sidebar. `Ctrl+Q` is the only quit key
from the document.

## File kinds and read-only code files

The bound path's extension decides how the app treats it
(`FileKind::from_path`, case-insensitive): `md`, `markdown`, `mdown`,
`mkd`, `mdx`, `mdwn`, `mdtxt`, `mdtext` and `rmd` are **Markdown**;
every other extension, and an extensionless path, is **Code**. An
unnamed buffer counts as Markdown.

- Markdown files use the rich renderer and stay editable.
  `App::is_markdown()` reports this kind. Layout gets one cell of
  left and right content padding.
- Code files render as plain source: one source line per row with a
  `line_number` gutter, syntax highlighting hinted by the lowercased
  extension, and hard wrapping (`LayoutOptions::plain_text` /
  `plain_language`). They get no left padding (the gutter is the
  margin) and one trailing cell. Markdown syntax is literal there:
  `#` lines are not headings and `![x](y)` is not an image slot.
- Code files are **read-only** (`App::is_read_only()`): `open_file`
  re-derives the kind and forces Normal mode, and
  `refuse_read_only` blocks insertion/deletion (`insert_text`,
  `delete_selection`, Backspace/Delete), cut, task toggling
  (`Ctrl+T`) and every Insert entry (`i`/`a`/`I`/`A`/`o`/`O`, and the
  Normal Enter fallback), with the status `Read-only: code file`.
  Navigation, selections, find, outline, palette, explorer, details
  folding and link activation remain available. Undo/redo need no
  guard because opening a file clears history.

## Keymap

Key autorepeat (`KeyKind::Repeat`) is handled exactly like a press,
in every dispatch layer.

### Global (both editor modes, either pane focus, unless a modal overlay is open)

`Ctrl+E`/`Ctrl+P`/`Ctrl+O`/`Ctrl+F`/`Ctrl+Q`/`Ctrl+S` interception is
preserved ahead of mode/pane dispatch; the other global Ctrl commands
below also run while the explorer pane is focused (an open
palette/outline/find bar still wins).

| Key | Action |
|---|---|
| `Ctrl+Q` | Quit (the only quit key from the document) |
| `Ctrl+S` | Save |
| `Ctrl+E` | Toggle explorer sidebar (ends on document focus) |
| `Ctrl+P` | Open fuzzy palette |
| `Ctrl+O` | Toggle document outline picker |
| `Ctrl+F` | Open the inline find bar (focuses the document) |
| `Ctrl+T` | Toggle task marker under the cursor |
| `Alt+Enter` | Copy link/image destination under the cursor |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | Copy / cut / paste (clipboard, yank fallback) |
| `Ctrl+Z` | Undo |
| `Ctrl+Y`, `Ctrl+Shift+Z` | Redo |
| `Ctrl+A` | Select all |

### Insert mode (document pane)

Exactly the pre-modal behaviour, except `Esc` → Normal and
`Ctrl+Home`/`Ctrl+End` (below) — i.e. printable keys and Space insert,
Enter inserts `\n`, Tab/BackTab insert `\t`, Backspace/Delete edit,
arrows/Home/End (visual line) and PageUp/PageDown move (Shift
extends the selection), plus the global commands.

| Key | Action |
|---|---|
| `Esc` | Switch to Normal (cursor/selection kept) |
| `Ctrl+Home` / `Ctrl+End` | Document start / end |

### Normal mode (document pane)

Printable keys never insert. Line positions are source lines (byte
offsets, excluding the line terminator).

| Key | Action |
|---|---|
| `h`/`Left`, `l`/`Right` | Move one grapheme left/right |
| `j`/`Down`, `k`/`Up` | Move one visual line down/up |
| `hjkl` with Shift (or uppercase `HJKL`) | Same moves, extending the selection |
| `Home` / `End` | Visual-line start / end (Shift extends) |
| `PageUp` / `PageDown` | Page up/down (Shift extends) |
| `Ctrl+D` / `Ctrl+U` | Half a page down/up (`body_rows()/2` visual lines, minimum 1) |
| `Ctrl+Home` / `Ctrl+End`, `g`, `G` | Document start / end (`g` is a single key, no `gg` chord) |
| `i` | Enter Insert at the cursor |
| `a` | One grapheme right (clamped to line end), then Insert |
| `I` / `A` | Line start / line end, then Insert |
| `o` | Insert `"\n"` at line end, cursor on the new line, then Insert |
| `O` | Insert `"\n"` at line start, cursor on the new blank line above, then Insert |
| `u` | Undo |
| `y` | Yank: the selection if any; else, with no selection and the cursor inside a fenced/indented code block, that block's exact source slice; else a "Nothing selected" status hint |
| `Enter` / `Space` | Contextual, in order: toggle task under cursor → fold/unfold `<details>` under cursor → activate link under cursor → enter Insert (inserting nothing) |
| `Esc` | Clear the selection |
| `Tab` / `BackTab` | Focus the explorer if the sidebar is shown, else a status hint (no-op) |
| `/` | Open the inline find bar with an empty query |
| `n` / `N` | Repeat the last accepted find query: next / previous match (wraps) |
| Other printable keys (incl. `q`, `x`, `:`) | Ignored (no edit) |
| `Backspace` / `Delete` | Ignored in Normal mode |

`i`/`a`/`I`/`A`/`o`/`O` collapse any selection before taking effect.

### Explorer-focused (sidebar shown, either editor mode)

| Key | Action |
|---|---|
| `Up`/`k`, `Down`/`j` | Move explorer selection by one entry |
| `PageUp` / `PageDown` | Move by one visible page (clamped) |
| `Home` / `End` | Jump to the first / last visible entry (scroll follows) |
| `Left`/`h` | Collapse the selected directory (ignored on a file) |
| `Right`/`l` | Expand the selected directory (ignored on a file) |
| `Enter` / `Space` | Activate: toggle a directory, or open a file (sidebar stays open, focus stays on the explorer) |
| `Esc`, `Tab`, `BackTab` | Focus the document (sidebar stays open) |
| `Ctrl+E` | Close the sidebar (focus → document) |
| Other printable keys | Ignored with a status hint: never edit the buffer, never change the mode |

There is no fall-through document editing while the explorer is
focused (Left/Right on a file no longer move the document cursor,
typing no longer inserts). While the sidebar is merely *shown* but
the document is focused, document keys behave as above and
navigation keys move the document, not the explorer selection.

### Mouse

Sidebar geometry (Phase 5): row 0 is the header (the tree-root
label), entries are drawn on body rows `1..body_rows()`, and the
last sidebar column is the divider. The entry capacity is
`body_rows() - 1` (at least 1).

- A sidebar entry click selects the entry drawn on that row
  (mapped through the current scroll offset), and clicking the
  already-selected row activates it like Enter (the sidebar stays
  open); it also focuses the explorer pane. A header-row click
  focuses the explorer without changing the selection. A document
  click places the cursor/starts a drag exactly as before and
  focuses the document. Clicks on blank sidebar rows or the status
  row are ignored.
- The explorer has an independent scroll offset (the first drawn
  entry; see `App::explorer_scroll_offset`): the wheel over the
  sidebar focuses the explorer and scrolls that offset by 3
  entries without moving the selection, while keyboard navigation,
  collapse/expand and refresh scroll it to keep the selection
  visible. The wheel elsewhere scrolls the document by 3 lines
  per notch.
- Dragging the divider (press on the last sidebar column, then
  drag) sets an explicit sidebar width
  (`App::explorer_width_cells`, clamped to 12..terminal width/2 by
  the shared `sidebar_width_sized`); it does not take explorer
  keyboard focus. The explicit width survives hide/show, refresh
  and file opens, and is reset only by the startup builder
  `with_explorer`.
- Pointer moves with no button held track sidebar hover
  (`App::explorer_hovered`): moving onto an entry highlights it in
  the overlay without changing focus, selection or the document
  cursor, and a move that does not change the hovered entry is a
  no-op. Hover is cleared on refresh.

### Outline picker (`Ctrl+O`)

`Ctrl+O` opens a modal list of the document headings in document
order (levels 1–6, indented two cells per level). It closes the
palette/find overlays and starts on the nearest heading at or after
the cursor (the first entry when there is none); with no headings it
stays closed and the status line says `No headings in document`.

| Key | Action |
|---|---|
| `Up`/`k`, `Down`/`j` | Move the selection by one heading (clamped) |
| `PageUp` / `PageDown` | Move by one visible page (clamped) |
| `Enter` / `Space` | Jump the cursor to the heading's source start and close |
| `Esc`, `Ctrl+O` | Close without moving the cursor |
| Other keys | Ignored (the picker has no query) |

A mouse click on a drawn heading selects and jumps to it (mapped
through the same scrolled window the renderer draws); the wheel moves
the selection by one. Jumping collapses any selection and re-scrolls
the document to the heading.

### Inline find bar (`/` or `Ctrl+F`)

`/` in Normal mode (document focus) or `Ctrl+F` in either mode and
pane focus opens the find bar on the status row. It closes the palette
and outline overlays (and opening either of those closes it). Matching
is ASCII-case-insensitive and non-overlapping, left to right over the
buffer source; non-ASCII query bytes must match exactly. The current
match starts at the nearest match at or after the cursor (wrapping to
the first) and is highlighted as `search_current`, the others as
`search_match` (the selection still wins over both).

While the bar is open it is modal and **non-destructive**: the cursor
and selection do not move until Enter accepts a match. `Esc`/`Ctrl+F`
cancel and restore the cursor and selection saved on open.

| Key | Action |
|---|---|
| Printable chars | Append to the query (paste appends too, CR/LF stripped) |
| `Backspace` | Remove the last grapheme of the query |
| `Down`, `Ctrl+N` | Next match (wraps) |
| `Up`, `Ctrl+P` | Previous match (wraps) |
| `Enter` | Accept: jump to the current match start, collapse the selection, close |
| `Esc`, `Ctrl+F` | Cancel: restore cursor/selection, close |

The status row shows `/{query}` followed by `[current/count]` or
`[no matches]`; on a 1-row terminal there is no status row, so the bar
is not drawn. After accepting a non-empty query, Normal-mode `n`/`N`
repeat it (next/previous, wrapping) without opening the bar; with no
previous query the status says `No previous search`.

### Link activation (Normal-mode Enter/Space)

- The activatable span is an inline `Link` (never `Image`) in the
  cursor block whose source range contains the cursor and which has
  a destination; image spans fall through to "enter Insert".
  `Alt+Enter` copy-link (above) still covers both links and images.
- The destination is split at the first `#` into path part and
  fragment.
- `http://`/`https://` destinations are handed, in full, to the
  opener closure wired with `App::with_link_opener`
  (`Arc<dyn Fn(&str) + Send + Sync>`; the composition root launches
  with an argument vector, never shell interpolation). With no
  opener wired, an explanatory error status is shown instead.
- Local destinations resolve relative to the current file's parent
  directory (an absolute path part replaces it). In an unnamed
  buffer a non-empty path part is an error. A missing/non-file
  target is a status error and leaves the buffer untouched. An
  existing file is opened with the usual `open_file` semantics.
- An empty path part (`#heading`) targets the current buffer: the
  cursor jumps in place without re-opening, preserving unsaved
  edits and history.
- Fragment matching slugifies both sides with one function: trim,
  lowercase, each whitespace character becomes `-`, keep Unicode
  alphanumeric characters, `-` and `_`, drop everything else; no
  hyphen collapsing. The first heading whose slug matches wins and
  the cursor moves to its source start; no match is a warning
  status. An absent/empty fragment is a plain open/jump-less success.

### Details folding (Normal-mode Enter/Space)

- With the cursor on a `<summary>` line — or on the `<details>`
  open line when there is no summary — Enter/Space folds or unfolds
  that element: the summary stays visible with a `▸`/`▾` indicator
  and the body lines appear/disappear. Folding is pure view state
  (`App::collapsed_details`, copied into layout on every refresh):
  the buffer text is preserved exactly, no history entry is made,
  and the mode stays Normal. Enter on body text does not fold (it
  falls through to link activation, then Insert). In Insert mode the
  summary/body under the cursor likewise reveals its raw source, so
  hidden content stays editable.
- The safe inline-HTML subset renders with composed styles:
  `<b>`/`<strong>`, `<i>`/`<em>`, `<s>`/`<del>`, `<code>`,
  `<a>`/`<img>`, plus `<u>` (the `underline` style) and `<kbd>`
  (the `kbd` style). Tags outside the subset are ignored and their
  inner text kept plain; nothing is ever executed or fetched.

## Explorer sidebar rendering

The explorer starts fully collapsed: only the startup root's direct
children are visible. `Right`/`Enter` (or clicking a directory)
expands it, `Left` collapses it. A watcher refresh re-expands only
directories that were expanded before and still exist in the new
tree; newly created directories stay collapsed, and the selected
path is preserved when it is still visible.

Nerd Font file icons are on by default: explorer sidebar lines and
fuzzy palette items are prefixed with a single-glyph icon
(`tide_explorer::file_icon` / `folder_icon`; directories keep their
trailing `/`, and an expanded directory uses the folder-open glyph).
This requires a terminal font with Nerd Font glyphs (private-use-area
codepoints render as one cell).

Phase 5 rich rows: each sidebar row is built from styled segments
— indent and `▾`/`▸` chevrons in `explorer_guide`, directory
names/folder icons in `explorer_dir`, file icons in an `icon_*`
style chosen by extension (`icon_markdown`, `icon_rust`,
`icon_config`, `icon_git`, `icon_image`, `icon_doc`, `icon_code`,
else `icon_default`), the active file's name in
`explorer_active_file` with a ` ●` marker in `explorer_modified`
when it has unsaved edits. Files carry a 2-cell guide spacer where
directories carry the chevron, so names align with icons on or
off. To render the plain names instead (still with chevron/spacer
alignment), opt out in the configuration:

```toml
[editor]
file_icons = false
```

Multi-root workspace state (`tide_workspace::Workspace`) is held by the
app (`workspace()` / `with_workspace` / `add_workspace_root` /
`save_workspace_to`, persisted pruned of missing roots like the
session). It is restored and saved by the composition root/CLI; the
explorer tree still builds from the single startup root alone.

Wave-2 notes (typed coordinates & shared geometry):

- Source positions crossing into `tide-text`, `tide-history`,
  `tide-document`, the buffer API, or session view state are
  `tide_types::ByteOffset` / `SourceRange` (session
  `cursor_byte`/`anchor_byte` are `ByteOffset`s; `selection()` returns
  a `SourceRange`). The app's internal cursor stays a plain byte
  offset and converts explicitly at those typed boundaries, matching
  the still-`usize` layout/hit-test signatures. History failures
  (insert/delete/replace/undo/redo) surface as `AppError::History`
  wrapping `tide_history::HistoryError` whole — it is not flattened
  into `AppError::Buffer`, because `HistoryError::OpenTransaction`
  has no buffer-error equivalent.
- Sidebar width and palette-box placement are no longer re-derived
  here: they come from `tide_render_model::sidebar_width_sized`
  (the explicit dragged width when set) / `palette_box`, the same
  functions the renderer draws with.
  Palette hit-testing uses `PaletteBox::first_item_row()` /
  `capacity()` / `contains_column()`, so borderless tiny boxes
  (height < 3 or width < 2) hit-test on their drawn item rows.
  A 1-cell-wide terminal now has no sidebar (body-only); clicks at
  column 0 land in the body.
- Key autorepeat (`KeyKind::Repeat`) is handled exactly like a press,
  in normal and modal dispatch alike, preserving the pre-wave-1
  behaviour. Key releases never reach the app (the terminal backend
  drops them).
