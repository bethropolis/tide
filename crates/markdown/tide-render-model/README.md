# tide-render-model

Framework-independent description of terminal content to draw. A
`RenderModel` is a list of lines laid out for a specific terminal
width; each `Span` carries its text, the semantic style name to resolve
through the theme, and — per grapheme — the source byte range it came
from. That per-grapheme mapping is what lets hit-testing and cursor
placement round-trip between screen cells and source edits. This crate
must not expose Ratatui (or any renderer) types.
