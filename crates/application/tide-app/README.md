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
- CLI startup uses `App::new_file_editor` and always starts in
  **Normal**. On the welcome screen, Insert commands open the
  new-file prompt. `App::new` still supports unnamed scratch buffers
  for library callers.
  `with_restored_session` on an app bound to a path (re)sets Normal.
  Other builders preserve the mode. Successfully opening a file
  (`open_file`, via palette/explorer/link) always lands in
  **Normal**, for Markdown and code alike (code files are
  read-only, see below), whatever the mode was before, and `Esc`
  exits Insert to Normal. If the current buffer has unsaved
  changes, or the target cannot be read, the open is refused with
  a status line and nothing changes (buffer, path, mode and
  history are untouched);
  the palette stays open in that case so another file can be picked.
  (There is no mode-toggle key: `i`/`a`/`I`/`A`/`o`/`O` enter Insert
  from the document pane and `Esc` exits it.)
- Focus transitions: opening the explorer (`Ctrl+E`, or
  `with_explorer_open(true)` at startup) leaves/becomes **Document**
  focus. Closing it while explorer-focused returns focus to the
  document. A single sidebar mouse click on a file row selects and
  opens it and focuses the document (a refused open, e.g. unsaved
  changes, keeps explorer focus with a status hint; clicking the
  already-open file only focuses it, never reloads); a click on a
  directory row toggles expand/collapse and keeps explorer focus,
  as do a header-row click and the sidebar wheel. A document mouse
  click focuses the document. Hiding the sidebar can never leave
  focus on the explorer.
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

**`Esc` never quits**: in Insert it switches to
Normal (cursor/selection kept), in Normal document focus it clears
the selection and, with no selection, closes the open document
(auto-saving unsaved changes when auto-save on close is enabled —
the default; `s` toggles it, and with it off a modified document is
refused with a status), and in the explorer pane it returns focus to
the document without closing the sidebar. `Ctrl+C` is the only quit
key from the document (it copies instead when a selection exists).

## File kinds and read-only code files

The bound path's extension decides how the app treats it
(`FileKind::from_path`, case-insensitive): `md`, `markdown`, `mdown`,
`mkd`, `mdx`, `mdwn`, `mdtxt`, `mdtext` and `rmd` are **Markdown**;
`svg`, `svgz`, `png`, `jpg`, `jpeg`, `gif`, `webp` and `bmp` are
**Image**; every other extension, and an extensionless path, is
**Code**. An unnamed buffer counts as Markdown.

- Markdown files use the rich renderer and stay editable.
  `App::is_markdown()` reports this kind. Layout gets one cell of
  left and right content padding.
- Code files render as plain source: one source line per row with a
  `line_number` gutter, syntax highlighting hinted by the lowercased
  extension, and hard wrapping (`LayoutOptions::plain_text` /
  `plain_language`). They get no left padding (the gutter is the
  margin) and one trailing cell. Markdown syntax is literal there:
  `#` lines are not headings and `![x](y)` is not an image slot.
- Dynamic badges fetch under the `[badges]` policy (`mode`
  `strict`/`off`, default `strict`; `endpoint` https URL, default
  `https://img.shields.io`; `allow_hosts` extra bare hostnames;
  `cache_ttl_secs`, default 3600): only allow-listed https hosts are
  contacted, lazily for badges near the viewport, on a background
  worker via the CLI pump (`drain_badge_requests` /
  `apply_badge_result`); results are disk-cached stale-while-
  revalidate. A per-workspace `badges_mode` (`workspace.toml`)
  overrides the config default; pressing `b` in the help overlay
  toggles the effective mode for the workspace root. Blocked/off
  dynamic badges render a lock marker, failed fetches `?`; static
  badges never enqueue. (Custom-endpoint badges are not yet
  *recognised* as badges at parse time — recognition uses the
  default hosts; the configured endpoint host is used for fetch
  routing of recognised badges.)
- A Markdown file larger than `editor.max_markdown_bytes` (default
  16 MiB) opens as **Code** instead: plain source, no Markdown
  semantics, and **read-only** (it is necessarily non-empty, so the
  non-empty-Code rule applies — guarding the buffer cost of a huge
  document also guards its edit cost). The status line persistently
  hints `plain: Markdown exceeds <limit>-byte limit`, and refused
  edits say so too. `App::over_markdown_limit()` reports this state
  and `App::is_markdown()` is `false` for such a file. The limit is
  applied when a file is loaded (`App::new` under the default limit,
  `open_file` and external reload under the configured limit) and
  re-derived by `with_config` against the open buffer (lowering the
  limit flips an open file plain; raising it restores Markdown); it
  is not re-applied retroactively while typing grows a buffer.
- Code files **with contents** are **read-only**
  (`App::is_read_only()`): `open_file` re-derives the kind and
  forces Normal mode, and `refuse_read_only` blocks
  insertion/deletion (`insert_text`, `delete_selection`,
  Backspace/Delete), cut, task toggling (`Ctrl+T`) and every Insert
  entry (`i`/`a`/`I`/`A`/`o`/`O`),
  with the status `Read-only: code file`. An *empty/new* code file
  (`tide todo.txt`, `tide Makefile`) is editable, so it can be
  created by typing and saving. Code files carry no Markdown
  document semantics at all: the outline reports itself unavailable
  (no `#` comment lines as headings), and details folding, task
  toggling, link activation/copy and code-block copy actions
  have nothing to act on. Navigation, selections, find, palette and
  explorer remain available. Undo/redo need no guard for genuinely
  read-only files because opening a file clears history (a newly
  created code file's edits undo normally until it is reopened).

- Image files are **always read-only** (both views below; the
  Markdown size limit never downgrades them). Opening one defaults
  to **Preview**: a synthetic one-line Markdown document naming
  the file is laid out instead of the buffer, so the ordinary
  block-image pipeline renders the picture (a decode failure shows
  the usual card). Raster buffers are empty (the binary payload is
  never read as text); `.svg` buffers hold the XML text and
  `.svgz` buffers hold the decompressed XML (the status line notes
  `compressed, preview only`). `p` in Normal mode toggles between
  Preview and the plain **Source** view (line-number gutter, as for
  Code; an empty plain view for rasters); the status line hints
  `p: toggle preview/source` while an image is bound. The toggle
  can never enable editing: Insert entry, typing, deletion and
  saving are all refused (`Read-only: image file`), in both views,
  so a raster can never be truncated by a save and an `.svgz` never
  rewritten as plain XML. Preview is session-volatile (a reopened
  image defaults to Preview again). Block images in Markdown also
  accept `data:` destinations (`image/svg+xml` base64 or
  percent-encoded, `image/png|jpeg|gif|webp` base64): the raw URI
  is forwarded to the loader and decoded by the composition root
  (remote URLs are still never fetched); oversize URIs are
  rejected before queueing. Local block-image destinations get
  the same normalisation as link targets: any `?query` is dropped
  and the path percent-decoded (`my%20pic.png?v=2` resolves to
  `my pic.png`; malformed escapes stay literal and `+` is a
  literal plus).

Saving is atomic (temp sibling + rename, permissions and symlink
preserved) and, when the file changed on disk since it was opened,
the first `Ctrl+S` only warns — a second consecutive `Ctrl+S`
overwrites. Closing the document with `Esc` auto-saves first by
default (`s` in Normal toggles that off; a modified document is then
refused with a status). `Ctrl+C` with unsaved changes likewise asks
first: a second consecutive `Ctrl+C` (with nothing selected) quits
without saving. The `[+]`
modified marker tracks the history save point, so undoing back to
exactly the saved text clears it. Consecutive typed characters,
Backspaces and Deletes coalesce into single undo steps (a cursor
move, whitespace, paste or any command breaks the run).

Large Markdown files (≥512 KiB) may show the previous frame briefly
while parse/layout completes on a worker thread; buffer, cursor and
status stay current. Until image offload lands, this applies only
in Card image mode — Auto/HalfBlock documents render synchronously.

## Keymap

Key autorepeat (`KeyKind::Repeat`) is handled exactly like a press,
in every dispatch layer.

### Global (both editor modes, either pane focus, unless a modal overlay is open)

`Ctrl+E`/`Ctrl+P`/`Ctrl+O`/`Ctrl+F`/`Ctrl+S` interception is
preserved ahead of mode/pane dispatch; the other global Ctrl commands
below also run while the explorer pane is focused (an open
palette/outline/find bar still wins).

| Key | Action |
|---|---|
| `Ctrl+Q` | Quit (same two-step confirmation as `Ctrl+C` when there are unsaved changes) |
| `Ctrl+C` | Copy the selection if one exists; otherwise quit (the only quit key from the document) — with unsaved changes, the first press warns and a second consecutive press quits |
| `Ctrl+S` | Save (atomically); if the file changed on disk since it was opened, the first press warns and a second consecutive press overwrites. On an unnamed buffer it opens the Save-As prompt instead |
| `Ctrl+W` | Close the active tab (same as `Esc` in Normal mode with no selection: auto-saves per `autosave_on_close`; the last tab becomes an empty buffer) |
| `Alt+Left` / `Alt+Right` | Previous / next tab, wrapping |
| `Ctrl+N` | Open the new-file prompt (prefilled `<explorer-root>/untitled.md`, or `./untitled.md` unwired); Enter creates and binds the file, Esc cancels |
| `F1` | Open the help overlay (static keymap). While open: Esc closes, arrows/PgUp/PgDn/Home/End page, `Ctrl+P`/`Ctrl+F`/`Ctrl+N`/`Ctrl+O` close it and open that overlay |
| `Ctrl+E` / `Ctrl+B` / `Cmd+B` | Toggle explorer sidebar (ends on document focus). `Cmd+B` needs a terminal speaking the kitty keyboard protocol (kitty, Ghostty, WezTerm, recent iTerm2) that passes the Cmd key through; `Ctrl+B` works everywhere |
| `Ctrl+P` | Open fuzzy palette |
| `Ctrl+O` | Open document outline picker (Esc closes it) |
| `Ctrl+G` | Switch the sidebar between the file tree and Source Control (Changes / History tabs, `Tab` switches). Git runs lazily on a background worker; nothing runs at launch |
| `Ctrl+F` | Open the inline find bar (focuses the document) |
| `Ctrl+T` | Toggle task marker under the cursor |
| `Alt+Enter` | Copy link/image destination under the cursor |
| `Ctrl+X` / `Ctrl+V` | Cut / paste (clipboard, yank fallback) |
| `Ctrl+Z` | Undo |
| `Ctrl+Shift+Z` | Redo |
| `Ctrl+A` | Select all |

### Insert mode (document pane)

Exactly the pre-modal behaviour, except `Esc` → Normal and
`Ctrl+Home`/`Ctrl+End` (below) — i.e. printable keys and Space insert,
Enter inserts the file's dominant line ending (`\n`, or `\r\n` when
CRLF endings strictly outnumber lone LFs in the text as loaded;
recomputed on open/reload, not mid-session — pasted newlines are
normalised to the same ending), Tab inserts `\t`,
Backspace/Delete edit,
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
| `Left`/`Right` | Move one grapheme left/right |
| `Down`/`Up` | Move one visual line down/up |
| Arrows with Shift | Same moves, extending the selection |
| `Home` / `End` | Visual-line start / end (Shift extends) |
| `PageUp` / `PageDown` | Page up/down (Shift extends) |
| `Ctrl+Home` / `Ctrl+End` | Document start / end |
| `i` | Enter Insert at the cursor |
| `a` | One grapheme right (clamped to line end), then Insert |
| `I` / `A` | Line start / line end, then Insert |
| `o` | Insert the dominant line ending (above) at line end, cursor on the new line, then Insert |
| `O` | Insert the dominant line ending (above) at line start, cursor on the new blank line above, then Insert |
| `Enter` | Contextual, in order: fold/unfold `<details>` under cursor → activate link under cursor (otherwise a no-op) |
| `Esc` | Clear the selection; with no selection, close the open document (auto-saves unsaved changes unless `s` turned that off, in which case a modified document is refused) |
| `Tab` | Focus the explorer if the sidebar is shown, else a status hint (no-op) |
| `n` / `N` | Repeat the last accepted find query: next / previous match (wraps) — `n` is never "new file" (that is `Ctrl+N`) |
| `p` | Toggle an opened image file between Preview and Source view (no-op for other files; both views stay read-only) |
| `s` | Toggle auto-save on close (on by default; the status line confirms) |
| Other printable keys (incl. `q`, `x`, `:`) | Ignored (no edit) |
| `Backspace` / `Delete` | Ignored in Normal mode |

`i`/`a`/`I`/`A`/`o`/`O` collapse any selection before taking effect.

Empty state: an empty, unnamed, unmodified buffer with no modal open
shows a centred landing block with a title, tagline, and shortcuts.
The filesystem editor lists `Ctrl+N`, `F1`, and `Ctrl+C`.
The welcome screen also shows the root directory. When there are
explorer entries, it adds `Ctrl+P` and `Ctrl+E`. Small terminals use a
one-line fallback. The welcome screen disappears when a file opens or
a modal is active, and comes back when the document is closed with
`Esc`. Finishing a mouse selection auto-copies it when
`editor.copy_on_select` is enabled (the default).

### Explorer-focused (sidebar shown, either editor mode)

| Key | Action |
|---|---|
| `Up`, `Down` | Move explorer selection by one entry |
| `PageUp` / `PageDown` | Move by one visible page (clamped) |
| `Home` / `End` | Jump to the first / last visible entry (scroll follows) |
| `Left` | Collapse the selected directory (ignored on a file) |
| `Right` | Expand the selected directory (ignored on a file) |
| `Enter` | Activate: toggle a directory, or open a file (sidebar stays open, focus stays on the explorer) |
| `Esc` | Focus the document (sidebar stays open) |
| `Ctrl+E` | Close the sidebar (focus → document) |
| Other printable keys | Ignored with a status hint: never edit the buffer, never change the mode |

There is no fall-through document editing while the explorer is
focused (Left/Right on a file no longer move the document cursor,
typing no longer inserts). While the sidebar is merely *shown* but
the document is focused, document keys behave as above and
navigation keys move the document, not the explorer selection.

### Mouse

Sidebar geometry (Phase 5): row 0 is the header (the tree-root
label), entries are drawn on sidebar rows `1..sidebar_rows()`, and the
last sidebar column is the divider. The sidebar starts at `pane_top`
(screen row 1 on terminals of 20+ rows), one row above the editor body
(which sits below the tab bar and a margin row), so `sidebar_rows()` is
`body_rows() + 1`. The entry capacity is `sidebar_rows() - 1` (at least 1).

- A sidebar entry click selects the entry drawn on that row
  (mapped through the current scroll offset) and activates it on
  that single click, like Enter (the sidebar stays open): a
  directory toggles in place, a file that opens focuses the
  document, a refused open keeps explorer focus, and clicking the
  already-open bound file only focuses the document (no
  re-open/reload). A header-row click
  focuses the explorer without changing the selection. A document
  click places the cursor/starts a drag exactly as before and
  focuses the document. Clicks on blank sidebar rows or the status
  row are ignored. Releasing a document drag (or a Shift+click) with
  a non-empty selection auto-copies it (yank + clipboard,
  `Copied N chars`) when `editor.copy_on_select` is enabled (the
  default); a plain click copies nothing, and keyboard selections
  never auto-copy.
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
| `Up`, `Down` | Move the selection by one heading (clamped) |
| `PageUp` / `PageDown` | Move by one visible page (clamped) |
| `Enter` | Jump the cursor to the heading's source start and close |
| `Esc` | Close without moving the cursor |
| Other keys | Ignored (the picker has no query) |

A mouse click on a drawn heading selects and jumps to it (mapped
through the same scrolled window the renderer draws); the wheel moves
the selection by one. Jumping collapses any selection and re-scrolls
the document to the heading.

### Inline find bar (`Ctrl+F`)

`Ctrl+F` in either mode and pane focus opens the find bar on the
status row. It closes the palette
and outline overlays (and opening either of those closes it). Matching
is ASCII-case-insensitive and non-overlapping, left to right over the
buffer source; non-ASCII query bytes must match exactly. The current
match starts at the nearest match at or after the cursor (wrapping to
the first) and is highlighted as `search_current`, the others as
`search_match` (the selection still wins over both).

While the bar is open it is modal and **non-destructive**: the cursor
and selection do not move until Enter accepts a match. `Esc`
cancels and restores the cursor and selection saved on open.

| Key | Action |
|---|---|
| Printable chars | Append to the query (paste appends too, CR/LF stripped) |
| `Backspace` | Remove the last grapheme of the query |
| `Down` | Next match (wraps) |
| `Up` | Previous match (wraps) |
| `Enter` | Accept: jump to the current match start, collapse the selection, close |
| `Esc` | Cancel: restore cursor/selection, close |

The status row shows `/{query}` followed by `[current/count]` or
`[no matches]`; on a 1-row terminal there is no status row, so the bar
is not drawn. After accepting a non-empty query, Normal-mode `n`/`N`
repeat it (next/previous, wrapping) without opening the bar; with no
previous query the status says `No previous search`.

### Link activation (Normal-mode Enter)

- The activatable span is an inline `Link` (never `Image`) in the
  cursor block whose source range contains the cursor and which has
  a destination; image spans are not activated.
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

### Details folding (Normal-mode Enter)

- With the cursor on a `<summary>` line — or on the `<details>`
  open line when there is no summary — Enter folds or unfolds
  that element: the summary stays visible with a `▸`/`▾` indicator
  and the body lines appear/disappear. Folding is pure view state
  (`App::collapsed_details`, copied into layout on every refresh):
  the buffer text is preserved exactly, no history entry is made,
  and the mode stays Normal. Enter on body text does not fold (it
  falls through to link activation). In Insert mode the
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

### Source control (`Ctrl+G`) and the button strip

**Diff tabs** (Enter on a file or commit) use a dedicated Zed-style view:
a header bar per file (name, directory, `+added −removed`), line-number
gutters, red/green row washes with word-level highlights, and syntax
colouring. It is **side-by-side** when the pane is at least 120 columns wide
and **unified** below that (resize the window or sidebar to switch). The tab
is scroll-only: `↑/↓` `j/k`, `PageUp/PageDown`, `Home/End`, and `]` / `[` to
jump to the next/previous file.

**Avatars.** On terminals with native graphics, History shows each author's
GitHub avatar (initials until it arrives or when the commit is not linked to
a GitHub account). Nothing is fetched at launch; after the first History
page loads, one `gh api` call maps commits to accounts (using your existing
`gh` login) and `curl` downloads the small avatar images from
`avatars.githubusercontent.com`. Failures are silent. Requires `git`, `gh`
and `curl` on `PATH`; only `github.com` remotes qualify.

**Pointer.** Hovering the sidebar divider's drag zone lights the divider and
asks the terminal for a resize pointer (OSC 22; terminals that ignore it
still show the highlight).

Like Zed's git panel, Source Control has two **tabs** on the sidebar's
header row: **Changes** (the working tree, grouped *Tracked* /
*Untracked*, with the directory dimmed and `+added −removed` right-aligned,
`U` = untracked) and **History** (commits newest first, two lines each:
the subject, then dimmed `author • time • hash`, e.g. `2 hours ago` /
`Yesterday`; `✦` marks agent/bot commits). Each tab keeps its own
selection and scroll. `Ctrl+G` (or the git button) swaps the file tree for
it and back, reopening on the tab it was left on; `Tab` or a click on a tab
header switches tabs.

The last sidebar row (terminals with at least 10 sidebar rows) is a
**button strip** in every sidebar view: files (tree), source control,
outline, find files and help — each mirrors its shortcut (`Ctrl+E`/`Ctrl+B`
tree, `Ctrl+G`, `Ctrl+O`, `Ctrl+P`, `F1`). The active view's button is
highlighted; glyphs are Nerd Font icons under `editor.file_icons`, plain
characters otherwise; buttons that do not fit a narrow sidebar are dropped
from the right.

The sidebar is resizable by dragging its divider (grab zone: the line plus
the two blank columns left of it, on any sidebar row; terminals that
report drags as plain motion work too), or from the keyboard with `<` /
`>` (or `Ctrl+Left`/`Ctrl+Right`) while it is focused.

While it is focused: `Up`/`Down`/`PageUp`/`PageDown`/`Home`/`End` move in
the active list; `Enter` (or a click) opens a changed file's unified diff,
or a commit's **whole diff** ("View Commit Diff": header, stat and every
file), in a **read-only, unbound tab** (highlighted with the `diff`
syntax); `Load more…` pages further back; `r` refreshes; `Esc` focuses the
document. Git runs only on a lazily spawned worker thread: opening
Changes queues the working status, History the log (once); nothing runs
at launch, and failures (not a repo, no `git`) show in the status line.
Staging and committing are not part of the viewer.
