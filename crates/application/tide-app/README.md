# tide-app

Application state, event handling, and coordination of user-facing
workflows. Input interpretation (which key does what) is a pure mapping
from `tide-terminal-api` events to editor actions (`action_for`,
`handle_key`, `handle_mouse`), separate from buffer logic. This version
is conventional and non-modal: typing inserts, arrows move, Ctrl+S
saves, Ctrl+Q quits. While the fuzzy palette is open it is modal:
arrows move its selection by one item, PageUp/PageDown by one visible
page (clamped at both ends), Enter opens the selected file, and a
mouse click on a drawn palette item opens that file (clicks elsewhere
while the palette is open are ignored). In the
explorer sidebar Up/Down move its selection by one entry and
PageUp/PageDown by one visible page (clamped at both ends, consumed
while the sidebar is open); a mouse click selects the clicked row;
clicking the already-selected row again activates it like Enter
(toggles a directory, or opens a file; the sidebar stays open).

Nerd Font file icons are on by default: explorer sidebar lines and
fuzzy palette items are prefixed with a single-glyph icon
(`tide_explorer::file_icon` / `folder_icon`; directories keep their
trailing `/`, and an expanded directory uses the folder-open glyph).
This requires a terminal font with Nerd Font glyphs (private-use-area
codepoints render as one cell). To render the plain legacy names
instead, opt out in the configuration:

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
  here: they come from `tide_render_model::sidebar_width` /
  `palette_box`, the same functions the renderer draws with.
  Palette hit-testing uses `PaletteBox::first_item_row()` /
  `capacity()` / `contains_column()`, so borderless tiny boxes
  (height < 3 or width < 2) hit-test on their drawn item rows.
  A 1-cell-wide terminal now has no sidebar (body-only); clicks at
  column 0 land in the body.
- Key autorepeat (`KeyKind::Repeat`) is handled exactly like a press,
  in normal and modal dispatch alike, preserving the pre-wave-1
  behaviour. Key releases never reach the app (the terminal backend
  drops them).
