# tide-markdown-api

Provider-independent Markdown parser contract: implementations of
`MarkdownParser` turn canonical source text into a Tide semantic
`tide_document::Document`, reporting what they support through
`ParserCapabilities` (all flags default to `false`, CommonMark only).
Parser-specific types (pulldown-cmark events, ranges, options) never
appear in this API. `CachingParser` wraps a parser with a small cache
keyed by (revision, source hash, length).

Incremental reparse (dormant; design
`docs/architecture/incremental-reparse.md`): `MarkdownParser::parse_windowed`
is an additive defaulted trait method returning `Ok(None)` (decline ⇒
whole parse) unless an implementor can prove a windowed result
identical to the corresponding slice of a whole parse. `Some` carries a
**window-only** document whose ranges are already in full-source
coordinates; splicing it into the previous document is a later slice
(`tide-document`). `window` expands an `EditSpan` hull to a safe
reparse window (`expand_dirty_window`, `None` ⇒ whole parse), and
`CachingParser::parse_cached_windowed` consults/delegates without ever
retaining window-only results under the whole-source key.

## Layout

- `parser` — the `MarkdownParser` trait, `ParseError`, `ParserCapabilities`, `WindowedParseRequest`
- `window` — `EditSpan`, `expand_dirty_window`, safe-start/gap predicates, global triggers (§3.1a/§2.2)
- `cache` — `CachingParser`, `ParseCacheStats`, `WindowedCacheStats`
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
