# tide-render-ratatui

Draws the Tide render model using Ratatui. This is an output adapter
only: it owns no document or layout state. It translates
`tide_render_model::RenderModel` spans (styled via `tide_theme::Theme`)
into terminal cells, reserving the last row for a status line supplied
by the application. Selection highlighting is layout's job for document
text: spans intersecting the selection already carry the `"selection"`
style by the time they reach this adapter.

Entry point: `draw(frame, model, theme, &FrameParams { scroll_line,
cursor, status, overlay })`. Theme styles map 1:1 onto Ratatui styles
(`Style { foreground: Option<Rgb>, background: Option<Rgb>, attributes }`
→ `Color::Rgb` + modifiers; there is no reversed flag), so selection —
including sidebar and palette rows, which overlay the selection style
on the base text style — renders as an explicit background. Sidebar
width, palette placement, and list windowing come from
`tide-render-model`'s `sidebar_width` / `palette_box` /
`visible_window` helpers, shared with app hit-testing; tiny frames
draw borderless/windowed instead of panicking.
