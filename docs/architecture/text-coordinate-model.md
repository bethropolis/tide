# Text coordinate model

- Source offsets: UTF-8 byte offsets into the canonical buffer.
- Logical cursor positions: grapheme-aware positions for user navigation and editing.
- Screen positions: terminal row and cell-column coordinates.

Ranges are half-open `[start, end)` and validated against a buffer revision. Emoji, combining
marks, wide glyphs, and hidden Markdown syntax make conversions explicit.
