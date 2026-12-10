# tide-buffer-crop

Concrete text-buffer implementation backed by `crop` (`CropBuffer`). The
`crop` rope never appears in public signatures beyond this crate:
callers see only `tide-buffer-api` types. Validation happens before
every rope call because `crop` panics on out-of-bounds offsets.
