# tide-badge-api

Provider-independent contract for fetching dynamic badge data:
the `BadgeFetcher` trait (`fetch(host, json_path) ->
Result<FetchedBadge, FetchError>`, synchronous/blocking for a
future worker thread) and the `FetchedBadge` / `FetchError` types.
Badge domain types (`BadgeSpec`, `BadgeRef`, …) are re-exported
from `tide-badge` so results are applied without duplication.

No provider types appear here and nothing is fetched by this
crate; implementations (e.g. `tide-badge-curl`) are selected in
`tide-bootstrap`. The fetch URL is always built from an
allow-listed host plus a validated `.json` path — never from a raw
document URL.
