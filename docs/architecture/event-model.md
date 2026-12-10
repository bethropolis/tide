# Event model

Use Tide-owned events and message passing. Start with threads and channels; do not add an async
runtime without a concrete need. Background parse/layout/search results carry input revisions
or request IDs. Workers never mutate application state directly.
