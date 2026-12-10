# tide-types

Shared identifiers and foundational value types for Tide (`Revision`,
`SourceRange`). These types are deliberately provider-free: no `crop`,
`pulldown-cmark`, `ratatui`, or other implementation types appear here.
Every successful edit produces a new `Revision`, and derived data is
tagged with the revision it was computed from so stale background
results can be discarded.
