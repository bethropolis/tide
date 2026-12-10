# tide-buffer-crop

Concrete text-buffer implementation backed by `crop` (`CropBuffer`). The
`crop` rope never appears in public signatures beyond this crate:
callers see only `tide-buffer-api` types. Validation happens before
every rope call because `crop` panics on out-of-bounds offsets.

All offsets are typed `ByteOffset`/`SourceRange` values from
`tide-types` (fields are `ByteOffset`, not `usize`); convert a raw
parser/`str` offset once with `ByteOffset::from_usize(n)` or
`SourceRange::from_std_range(range)` at the boundary.
