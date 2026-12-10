# tide-syntax-api

Provider-independent syntax-highlighting contract. Implementations of
`SyntaxHighlighter` turn source text into Tide-owned `HighlightedSpan`s
whose style is a semantic name (`"keyword"`, `"string"`, `"comment"`,
...; see the `style` constants). Provider types (for example `syntect`)
never appear in this API; provider selection belongs in `tide-bootstrap`.

Span ranges are typed: `HighlightedSpan::range` is a `SourceRange`
whose ends are `ByteOffset`s (from `tide-types`, re-exported here
alongside `SourceRange`), so `SourceRange::try_new`/`point` take
`ByteOffset` values — wrap raw `usize` byte positions at construction.
