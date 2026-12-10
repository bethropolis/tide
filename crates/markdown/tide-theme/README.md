# tide-theme

Theme and visual-style definitions. A `Style` is a framework-independent
description (true-colour foreground plus text attributes) and a `Theme`
maps semantic style names to `Style`s (`Theme::dark()` / `Theme::light()`
are the built-in themes). Render adapters (e.g. `tide-render-ratatui`)
map these onto their own style types; nothing here depends on Ratatui.
