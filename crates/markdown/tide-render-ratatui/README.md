# tide-render-ratatui

Draws the Tide render model using Ratatui. This is an output adapter
only: it owns no document or layout state. It translates
`tide_render_model::RenderModel` spans (styled via `tide_theme::Theme`)
into terminal cells, reserving the last row for a status line supplied
by the application. Selection highlighting is layout's job: spans
intersecting the selection already carry the `"selection"` style by the
time they reach this adapter.
