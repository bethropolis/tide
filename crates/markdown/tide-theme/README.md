# tide-theme

Theme and visual-style definitions. A `Style` is a framework-independent
description: `Style { foreground: Option<Rgb>, background: Option<Rgb>,
attributes: Attributes, underline_color: Option<Rgb>,
underline_style: UnderlineStyle }` (true-colour `Rgb` triples, `None` =
terminal default; `Attributes` is a
bold/italic/dim/underlined/strikethrough bitflags set).
There is deliberately no `reversed` flag: selection is the `selection`
style with an explicit foreground/background pair. A `Theme` maps
semantic style names to `Style`s (`Theme::dark()` / `Theme::light()` are
the built-in themes; `Style::overlay` layers one style over another).
Canonical names live in `tide_theme::style_name` (including
`style_name::heading(level)` and the syntax-token constants, kept
value-identical to `tide-syntax-api` by a dev-dependency parity test).
Render adapters (e.g. `tide-render-ratatui`) map these onto their own
style types; nothing here depends on Ratatui. The `image_backdrop`
token approximates the terminal background (dark `(30, 30, 46)`, light
white) and is used only to composite partially-transparent image
pixels; fully transparent image cells are reset so the terminal's
real background shows through.
