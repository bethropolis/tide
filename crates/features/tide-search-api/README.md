# tide-search-api

Provider-independent fuzzy-search contract. Implementations of the
`FuzzyMatcher` trait score candidate labels against a query and return
`FuzzyMatch` results ranked best-first, with the matched characters'
byte offsets in `matched_indices`. Provider types (for example
`nucleo`) never appear in this API; provider selection belongs in
`tide-bootstrap`.

Path search is part of the trait contract: the default
`FuzzyMatcher::search_paths(query, &[PathBuf])` scores paths by their
lossy string form via `search_owned`, so every implementor (including
`dyn FuzzyMatcher` callers) shares one path-search behaviour. It is
object-safe by taking a concrete `&[PathBuf]` slice.
