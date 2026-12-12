# tide-search-nucleo

`nucleo-matcher`-backed implementation of the `tide-search-api`
`FuzzyMatcher` contract (`NucleoFuzzyMatcher`; the public type name
is retained from the earlier `nucleo`-backed version). Matching is
synchronous and in-process: the low-level `nucleo-matcher` engine
(the sync core the `nucleo` crate re-exports) scores each item on
the calling thread instead of using `nucleo`'s background worker
pool, with one engine kept behind a mutex and reused across
searches. Using `nucleo-matcher` directly keeps the unused async
worker and its `rayon` dependency out of the tree. Path search uses
the trait-default `search_paths` from `tide-search-api` (lossy path
labels scored via `search`); this crate overrides only `search`, so
`nucleo-matcher` types never leak through the API.
