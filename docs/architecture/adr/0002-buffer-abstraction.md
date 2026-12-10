# ADR 0002 — Buffer abstraction

Status: Accepted.

## Context

The text buffer is the canonical source of document contents; parsing, layout, and rendering are derived, revision-tagged views (`project-architecture.md` §2.1). Callers, history, and derived-data invalidation need buffer operations without depending on a concrete rope implementation or its panic behaviour.

## Decision

Define the Tide-owned contract in `tide-buffer-api`: the `TextBuffer` trait (`revision`, `byte_len`, `text`, `slice`, `insert`, `delete`, `replace`, plus defaulted `is_empty`/`full_range`/`text_via_slice`), positions as UTF-8 byte-offset `SourceRange`s (`[start, end)`), and edits returning an `EditOutcome` (post-edit `Revision`, replaced range, `deleted` text, `inserted_len`) so undo/redo and invalidation need no provider knowledge. Ranges and points are validated before use (`validate_range`/`validate_point` → `BufferError::OutOfBounds`, `NotCharBoundary`, `InvalidRange`). The initial implementation is `CropBuffer` in `tide-buffer-crop`, backed by the `crop` rope, which never appears in public signatures; it validates before every rope call because `crop` panics on out-of-bounds offsets.

## Consequences

Buffer consumers depend only on Tide types, and every successful edit increments the revision that derived data is tagged with. Replacing the rope implementation means writing a new `TextBuffer` adapter; why `crop` was preferred over alternatives is not recorded beyond "rope-like buffer implementation" (`project-architecture.md` §6.2) — flagged uncertain.
