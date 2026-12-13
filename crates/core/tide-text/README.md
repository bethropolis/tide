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
  `prev_grapheme_boundary`, `snap_down_to_grapheme_boundary`
  (windowed floor-to-boundary snap; see its doc comment for the
  bounded-window + fallback contract).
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
codepoints; upstream `unicode-width` measures them as 2).

## Grapheme widths

`grapheme_display_width` is Tide's single grapheme-width definition
(Phase 0 contract §9); layout and hit-testing delegate to it. The
terminal-behaviour battery in `src/width.rs` (ZWJ emoji, flag
sequences, skin-tone modifiers, keycaps, VS15/VS16 presentation,
combining marks, wide CJK, PUA icons) eliminated measuring a
cluster as the `max()` or `sum()` of its scalar widths: multi-scalar
clusters delegate to `unicode-width`'s string width, which
implements the emoji sequence rules terminals implement.
Single scalars keep the pins above and the controls-are-zero rule,
and `byte_to_display_col` sums per-grapheme widths so it is the
true inverse of `display_col_to_byte` at grapheme boundaries.
