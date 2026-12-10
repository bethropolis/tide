# tide-search-nucleo

`nucleo`-backed implementation of the `tide-search-api` `FuzzyMatcher`
contract (`NucleoFuzzyMatcher`). Matching is synchronous and
in-process: the low-level `nucleo` matcher engine scores each item on
the calling thread instead of using `nucleo`'s background worker pool,
with one engine kept behind a mutex and reused across searches.
