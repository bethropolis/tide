# tide-search-api

Provider-independent fuzzy-search contract. Implementations of the
`FuzzyMatcher` trait score candidate labels against a query and return
`FuzzyMatch` results ranked best-first, with the matched characters'
byte offsets in `matched_indices`. Provider types (for example
`nucleo`) never appear in this API; provider selection belongs in
`tide-bootstrap`.
