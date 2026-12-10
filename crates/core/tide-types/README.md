# tide-types

Shared identifiers and foundational value types for Tide. These types are
deliberately provider-free: no `crop`, `pulldown-cmark`, `ratatui`, or other
implementation types appear here. Every successful edit produces a new
`Revision`, and derived data is tagged with the revision it was computed
from so stale background results can be discarded.

## Coordinates (`ByteOffset`, `GraphemeIndex`, `CellColumn`)

Three distinct newtypes over `usize` — UTF-8 byte offsets, grapheme-cluster
indexes, and terminal cell columns. They must not be conflated (see
`AGENTS.md`: source ranges are UTF-8 byte offsets, cursor navigation is
grapheme-aware, screen positions are terminal cells). Plain widths and
lengths stay `usize`.

- Construction: public tuple field (`ByteOffset(n)`), `Type::ZERO`,
  `Type::from_usize(n)`, or `n.into()` (`From<usize>`; reverse via
  `usize::from(x)` or `x.get()`).
- Arithmetic with a count in the same unit: `x + n`, `x - n`, `+=`, `-=`
  (plain `usize` overflow semantics), plus `saturating_add` /
  `saturating_sub` and `distance_from` on all three.
- `ByteOffset::clamped_to_len(len)` clamps to a buffer byte length
  (e.g. cursor restore).
- Serde is transparent: a `ByteOffset` serialises as a bare number, so
  existing TOML/JSON shapes are unchanged.

## `SourceRange`

Half-open `[start, end)` byte range. **Fields are `ByteOffset`, not
`usize`** — struct literals like
`SourceRange { start: ByteOffset(0), end: ByteOffset(2) }` (or `.into()`)
are required; `{ start: 0, end: 2 }` no longer compiles.

- Prefer constructors: `SourceRange::try_new(start, end) -> Option<_>`
  (`None` if inverted), `SourceRange::point(offset)`.
- Raw-`usize` adapters for parser/legacy boundaries:
  `point_usize(n)`, `try_new_usize(a, b)`, `from_usize_pair(a, b)`
  (saturates inverted to empty at `start`), `from_std_range(range)` /
  `From<Range<usize>>`, and `From<ByteOffset>` (a point range).
- Slicing: `&text[range.to_std_range()]`. `range.len()` is a byte count.
- `contains` includes the end (cursor-at-EOF semantics); `overlaps` is
  half-open byte overlap. Also `clamped_to_len`, `union`, `intersection`,
  `contains_range`, `is_before`.
