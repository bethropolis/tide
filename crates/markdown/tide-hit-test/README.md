# tide-hit-test

Maps visual positions and interactions back to document/source
positions. Screen positions are terminal cell `(line, column)` pairs
(`CellPosition`); this crate is the only place they are converted into source byte offsets (`source_at`, `source_at_clamped`,
`position_of_source`), using the per-grapheme source mapping carried by
the render model.

## Layout

- `lookup` — cell -> source (`source_at`, `source_range_at`, `source_at_clamped`)
- `position` — source -> cell (`position_of_source`, `position_of_source_snapped`)
- `index` — binary-search `SourceIndex` for the snapped lookup;
  provably identical to the linear function on monotonic models,
  linear fallback on non-monotonic ones (bordered tables, code
  cards; see the module docs)

## Coordinates

Grapheme sources in the render model are typed `SourceRange`s
(`ByteOffset` ends); this crate carries `ByteOffset` internally and
unwraps (`.get()`) only at its public boundary, where `source_at` /
`source_at_clamped` return a raw byte offset (`usize`) and
`position_of_source*` take one — callers hold plain cursor offsets
there. Cell columns stay plain cell counts throughout.

## Width semantics

Widths are measured exactly as layout measures them, with no `max(1)`
floor, in both directions:

- A zero-width grapheme (e.g. a standalone combining mark) occupies
  **no cell**: cell->source lookup can never land on it, and
  source->cell lookup places it at the following grapheme's column.
- A grapheme with **no source entry still occupies its cells**:
  lookups advance past it instead of aborting the line or shifting
  later graphemes one column left.
- Synthetic zero-length sources (table/selection padding) hit-test to
  their point source.
- PUA (Nerd Font icon) glyphs hit-test as ordinary 1-cell graphemes
  (widths delegate to `tide_text`), so their cells round-trip to their
  exact source bytes.
