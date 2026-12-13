# tide-render-model

Framework-independent description of terminal content to draw. A
`RenderModel` is a list of lines laid out for a specific terminal
width; each `Span` carries its text, the semantic style name to resolve
through the theme, and — per grapheme — the source range it came from
(`grapheme_sources: GraphemeSources` — compact storage for the
per-grapheme `Vec<SourceRange>` sequence: O(1) for contiguous ASCII /
uniform-length and repeated synthetic spans, 1 byte/grapheme for
other contiguous spans, explicit vector fallback otherwise; whose `start`/`end` are
`tide_types::ByteOffset` UTF-8 byte offsets; see `Span::with_sources`,
`Span::source`, and `Line::graphemes()`). That per-grapheme mapping is
what lets hit-testing and cursor placement round-trip between screen
cells and source offsets. This crate must not expose Ratatui (or any
renderer) types.

Overlay geometry shared with the app's hit-testing lives here so the
two cannot drift: `sidebar_width(terminal_width, visible)` (a third of
the width clamped to `1..=28` and never the whole terminal; a 1-cell
terminal gets width `0`), `palette_box(width, body_height, item_count)`
returning a `PaletteBox` (`bordered()`, `capacity()`,
`first_item_row()`, `contains_column()` — borderless below 3 rows or
2 columns), and `visible_window(...)` (renamed from `palette_window`;
also windows the sidebar) plus `PaletteData::visible_window` /
`clamped_selected()`.
