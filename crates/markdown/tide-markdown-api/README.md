# tide-markdown-api

Provider-independent Markdown parser contract: implementations of
`MarkdownParser` turn canonical source text into a Tide semantic
`tide_document::Document`, reporting what they support through
`ParserCapabilities` (all flags default to `false`, CommonMark only).
Parser-specific types (pulldown-cmark events, ranges, options) never
appear in this API. `CachingParser` wraps a parser with a small cache
keyed by (revision, source hash, length); any source change still
reparses the full document — there is no incremental parse.
