# tide-buffer-api

Provider-independent text-buffer contract. The buffer is the canonical
source of document contents; implementations must not leak provider
types through this API.

- All positions are `SourceRange` (`start`/`end` are `tide_types::ByteOffset`,
  not `usize`) and all edits (`EditOutcome`) report a
  `tide_types::Revision` plus the text they displaced, so history and
  derived-data invalidation never need provider knowledge.
- `TextBuffer` methods take `ByteOffset`/`SourceRange`; use
  `range.to_std_range()` when slicing the buffer text, and
  `ByteOffset::clamped_to_len(len)` to clamp a restored cursor.
- Errors are the Tide-owned `BufferError`; its fields carry `ByteOffset`s
  (`OutOfBounds { index, len }`, `NotCharBoundary { index }`,
  `InvalidRange { start, end }`), so pattern matches must compare against
  typed offsets.
- `validate_point` / `validate_range` are the shared pre-flight checks
  implementations run before touching any backing rope.
