# tide-syntax-api

Provider-independent syntax-highlighting contract. Implementations of
`SyntaxHighlighter` turn source text into Tide-owned `HighlightedSpan`s
whose style is a semantic name (`"keyword"`, `"string"`, `"comment"`,
...; see the `style` constants). Provider types (for example `syntect`)
never appear in this API; provider selection belongs in `tide-bootstrap`.
