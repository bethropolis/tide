# tide-markdown-api

Provider-independent Markdown parser contract: implementations of
`MarkdownParser` turn canonical source text into a Tide semantic
`tide_document::Document`, reporting what they support through
`ParserCapabilities` (all flags default to `false`, CommonMark only).
Parser-specific types (pulldown-cmark events, ranges, options) never
appear in this API. `CachingParser` wraps a parser with a small cache
keyed by (revision, source hash, length); any source change still
reparses the full document — there is no incremental parse.

## Layout

- `parser` — the `MarkdownParser` trait, `ParseError`, `ParserCapabilities`
- `cache` — `CachingParser`, `ParseCacheStats`
- `fingerprint` — shared cache identities (below)
- `query` — read-only helpers (`blocks_in_range`, `tasks`, `table_rows`, …)

## Coordinates

`SourceRange` ends are `tide_types::ByteOffset` (re-exported here with
`GraphemeIndex` and `Revision`), never raw `usize`: construct with
`ByteOffset(n)` / `SourceRange::try_new` / `SourceRange::point(offset)`,
compare typed values directly, and unwrap with `.get()` or
`to_std_range()` only at genuine `usize` boundaries (e.g. slicing).

## Caching and fingerprints

`CachingParser` implements `MarkdownParser` itself (`parse(&self)`, via a
lock-protected cache) in addition to the `&mut self` `parse_cached` fast
path. Its cache key is a `SourceFingerprint` (revision + source hash +
byte length) **plus the inner parser's `ParserCapabilities`**, so a
configuration flip invalidates retained entries without a manual
`clear()`.

`document_fingerprint(&Document) -> u64` (in `fingerprint`) is the shared
document identity also used by `tide-layout`'s `LayoutCache`: it hashes
field-wise — revision, block kind fields, source ranges, text,
grapheme sources, inline spans (kind/source/text/destination/title/label),
and list/task/table/footnote metadata — so a restyle such as a changed
link destination misses. Hashing is cache-validation only, never
persisted; collisions are narrowed, not eliminated.
