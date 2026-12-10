# tide-buffer-api

Provider-independent text-buffer contract. The buffer is the canonical
source of document contents; implementations must not leak provider
types through this API. All positions are `SourceRange` byte offsets and
all edits (`EditOutcome`) report a `tide_types::Revision` plus the text
they displaced, so history and derived-data invalidation never need
provider knowledge. Errors are the Tide-owned `BufferError`.
