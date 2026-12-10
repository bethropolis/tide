# tide-history

Undo/redo edit history built on the `tide-buffer-api` contract. History
operates purely in Tide-owned types (`SourceRange` byte offsets plus the
deleted/inserted text captured from `EditOutcome`), so it works with any
buffer implementation. `undo`/`redo` return `Option<ByteOffset>` (the
cursor position to restore). Consecutive edits can be grouped into a
transaction (`begin_transaction` / `end_transaction`,
`discard_open_transaction`) that undoes atomically.

## Errors

`HistoryError` has two variants: `Buffer(BufferError)` (the buffer
rejected an edit) and `OpenTransaction { operation }` (undo/redo while a
transaction is open — commit or discard it first).

Callers whose error type already converts from `BufferError` can map
without matching variants:

- `err.buffer_error() -> Option<&BufferError>`
- `err.into_buffer_error() -> Result<BufferError, HistoryError>`
  (`Err(self)` for `OpenTransaction`)
