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
