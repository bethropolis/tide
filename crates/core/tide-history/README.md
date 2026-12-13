# tide-history

Undo/redo edit history built on the `tide-buffer-api` contract. History
operates purely in Tide-owned types (`SourceRange` byte offsets plus the
deleted/inserted text captured from `EditOutcome`), so it works with any
buffer implementation. `undo`/`redo` return `Option<ByteOffset>` (the
cursor position to restore). Consecutive edits can be grouped into a
transaction (`begin_transaction` / `end_transaction`,
`discard_open_transaction`) that undoes atomically.

## Applied-edit spans

`History::take_last_applied() -> Option<AppliedEdit>` returns (and
resets) the hull of every edit applied through the history since the
previous take — forward edits, transaction members (committed or
discarded), and undo/redo groups. `AppliedEdit { range, len_delta }`
is in post-edit (current-buffer) coordinates: `range` is a
conservative superset hull of the touched bytes (untouched bytes
between disjoint touches are included), and `len_delta` is the total
signed length change, so bytes after the hull are shifted by exactly
`len_delta` relative to the pre-edit buffer. `None` means "nothing
applied since the last take" — also the result after `clear()` and
after a failed undo/redo (buffer suspect ⇒ treat the whole buffer as
changed). Noop edits and empty transactions create no span. The
accumulator is write-only side state and never affects undo/redo.

## Errors

`HistoryError` has two variants: `Buffer(BufferError)` (the buffer
rejected an edit) and `OpenTransaction { operation }` (undo/redo while a
transaction is open — commit or discard it first).

Callers whose error type already converts from `BufferError` can map
without matching variants:

- `err.buffer_error() -> Option<&BufferError>`
- `err.into_buffer_error() -> Result<BufferError, HistoryError>`
  (`Err(self)` for `OpenTransaction`)
