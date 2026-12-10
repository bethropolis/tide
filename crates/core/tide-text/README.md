# tide-text

Text positions, ranges, and coordinate conversion. Tide keeps three
coordinate systems strictly separate — source offsets (`ByteOffset`, UTF-8
bytes), logical cursor positions (`GraphemeIndex`, grapheme-cluster
indexes), and screen positions (`CellColumn`, terminal cells) — and this
crate converts between them. It never conflates them: a grapheme may be
several bytes wide and zero, one, or two terminal cells wide.

All conversion functions take and return the typed coordinates from
`tide-types` (re-exported here); there are no raw-`usize` variants. Wrap
once at the boundary where a `usize` is produced (e.g. `text.len()` →
`ByteOffset::from_usize(text.len())`).

- Grapheme ↔ byte: `byte_to_grapheme`, `grapheme_to_byte`,
  `grapheme_at_byte`, `byte_range_of_graphemes`, `grapheme_count`
  (a count, so plain `usize`), `next_grapheme_boundary`,
  `prev_grapheme_boundary`.
- Byte ↔ cell (per line, given `tab_width`): `byte_to_display_col`,
  `display_col_to_byte`.
- Widths are plain `usize` measures, not coordinates:
  `display_width`, `grapheme_display_width`, `char_display_width`.

## Nerd Font icons

Private Use codepoints are the Nerd Font icon space in Tide
(`is_private_use`: U+E000–U+F8FF, U+F0000–U+FFFFD, U+100000–U+10FFFD).
Terminals supply the font; with a mono Nerd Font (patcher `--mono`,
every icon exactly one cell) PUA icons measure 1 cell —
`char_display_width` pins every PUA character to 1. Two non-PUA Nerd
glyphs are pinned narrowly the same way, U+26A1 and U+2630 (only those
codepoints; upstream `unicode-width` measures them as 2). All
byte ↔ cell conversions here delegate to `char_display_width`, so it
is the single width fix point.
