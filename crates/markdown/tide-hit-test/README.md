# tide-hit-test

Maps visual positions and interactions back to document/source
positions. Screen positions are terminal cell `(line, column)` pairs
(`CellPosition`); this crate is the only place they are converted into
source byte offsets (`source_at`, `source_at_clamped`,
`position_of_source`), using the per-grapheme source mapping carried by
the render model.
