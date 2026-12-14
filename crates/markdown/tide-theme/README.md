# tide-theme

Theme and visual-style definitions. A `Style` is a framework-independent
description: `Style { foreground: Option<Rgb>, background: Option<Rgb>,
attributes: Attributes, underline_color: Option<Rgb>,
underline_style: UnderlineStyle }` (true-colour `Rgb` triples, `None` =
terminal default; `Attributes` is a
bold/italic/dim/underlined/strikethrough bitflags set).
There is deliberately no `reversed` flag: selection is the `selection`
style with an explicit foreground/background pair. A `Theme` maps
semantic style names to `Style`s (`Theme::dark()` is the single
built-in theme; `Style::overlay` layers one style over another).
Canonical names live in `tide_theme::style_name` (including
`style_name::heading(level)` and the syntax-token constants, kept
value-identical to `tide-syntax-api` by a dev-dependency parity test).
Render adapters (e.g. `tide-render-ratatui`) map these onto their own
style types; nothing here depends on Ratatui. The `image_backdrop`
token approximates the terminal background (dark `(30, 30, 46)`) and
is used only to composite partially-transparent image
pixels; fully transparent image cells are reset so the terminal's
real background shows through.

## Palettes ("Soft Ink / Purple")

The single built-in theme follows the "Soft Ink / Purple" refresh:
dark, a violet accent, the document as the hero, and no new chrome.
`Theme::dark()` is selected by `theme = "dark"` or
`theme = "default"` in the config (see the root README); every
other name — including `"light"` — falls back to it. The palette is
summarised by role below — only the values the refresh pins are
given; the remaining tokens keep their role without a hex stated
here.

- Text: body, heading, link, status, and selection foregrounds carry
  the readable text; the muted text token is `#6C7086` (see the
  contrast policy below). Headings form a stepped ladder:
  H1 `#9D7BEB` bold, H2 `#B4A0F5` bold, H3 `#CDB9F5`, H4 text
  (`#CDD6F4`) bold, H5 secondary (`#A6ADC8`) bold, H6 secondary dim.
- Accent: `#B4A0F5`.
- Borders: the border colour is `#45435F`, used for the border
  roles (code, table, details, and pane) rather than the muted
  text colour.
- Selection: selection background `#393053`.
- Code: `code_bg` is `#242236`.
- Sidebar surface: `sidebar_bg` is `#181825`; `surface` and
  `sidebar_bg` share this one palette field this wave. The
  explorer hover wash (`hover_bg`) is its midpoint tint toward
  the selection wash: `#28243C`, distinct from the selected-row
  wash.
- Lists and code cards (Phase 6): unordered bullets colour by depth
  via `list_marker_1` / `list_marker_2` / `list_marker_3` (accent,
  lighter purple, secondary — `#B4A0F5`/`#CDB9F5`/`#A6ADC8`).
  Fenced and indented code
  cards carry gutter-style per-block line numbers (`line_number`,
  sourceless spans) when rendered at width ≥ 8; revealed source and
  cards below width 8 keep the previous plain lines unchanged.
- Syntax tone: syntax tokens are toned down in saturation, subject to
  the contrast policy below.

## New semantic style names

Alongside the existing names, the refresh adds:

- `surface` — a local filled surface for sidebar, status, and overlay
  areas (not a global editor background). This wave it shares the
  `sidebar_bg` palette field (see above).
- `sidebar_bg` — the explorer sidebar fill (same field as `surface`
  this wave).
- `overlay_border` — the border of modal overlay boxes; coloured
  with the border colour (`#45435F`).
- `status_file` — the filename segment of the status line.
- `status_modified` — the modified indicator segment of the status line.
- `status_position` — the cursor-position segment of the status line.
- `status_msg_ok` — a transient successful status message.
- `status_msg_warn` — a transient warning status message.
- `status_msg_err` — a transient error status message.
- `selection_row` — the highlighted row for the selected item in a list.

The three `status_msg_*` tokens are mapped but not yet consumed by
the renderer: structured status-severity plumbing is deferred (see
`docs/plans/visual-refresh.md` §G), so transient messages currently
render unsegmented on the surface fill.

## Contrast policy

Text tokens keep a 4.5:1 contrast floor: body text, headings, links,
status text, and selection. The floor is deliberately relaxed only for
the muted/decorative set — `muted`, `comment`, `line_number`,
`explorer_guide`, `rule`, and borders — so the brief's muted
`#6C7086` can be used without weakening readable text. In practice
the relaxed floor applies on the dark base: the muted tokens
(`#6C7086` reaches only ≈3.4:1 there) and the border tokens, which
stay relaxed as hairlines, are held to a >1.5:1 sanity floor instead
of 4.5:1.

## Terminal background, surfaces, and `is_light()`

The renderer paints no global editor background: the terminal's own
background is retained and shows through the document. Painted
surfaces are local fills only, for the sidebar, status line, and
overlays. `image_backdrop` therefore only approximates the terminal
background (`(30, 30, 46)`): it composites partially-transparent
image pixels, and drives `Theme::is_light()` (by backdrop
luminance) and the contrast checks. For the built-in theme the
backdrop luminance classifies dark, so the picture colour scheme
derived from `is_light()` is `Dark`.
