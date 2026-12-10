# tide-history

Undo/redo edit history built on the `tide-buffer-api` contract. History
operates purely in Tide-owned types (`SourceRange` byte offsets plus the
deleted/inserted text captured from `EditOutcome`), so it works with any
buffer implementation. Consecutive edits can be grouped into a
transaction (e.g. join-lines, paste-over-selection) that undoes
atomically.
