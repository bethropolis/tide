# tide-layout

Width-aware layout of semantic document content: turns a
`tide_document::Document` into a framework-independent
`tide_render_model::RenderModel` for a specific terminal width
(`layout`, `layout_with_syntax`; `LayoutCache` memoises unchanged
results). It is independent of Ratatui — it produces spans, styles, and
per-grapheme source mappings only.

Hybrid editing rule: a block containing the cursor is laid out from its
**source** (syntax visible, mapping exact); other blocks are laid out
from their plain text (syntax hidden, wrapping applied). Code blocks
always show their literal contents; fences appear only while the cursor
is inside the block.

## Layout

- `rendered` — syntax-hidden wrapping of plain text
- `source_lines` — verbatim source-revealed lines and code lines
- `spans` — styled-grapheme grouping, tab expansion, syntax-style lookup
- `tables` — table column widths and alignment padding
- `inline_style` — task/footnote/link/table-header grapheme styles
- `selection` — splitting spans at selection boundaries
- `cache` — `LayoutCache` (LRU over `layout_with_syntax`)

## Coordinates

All source ranges are `SourceRange` (`ByteOffset` ends). The public
`cursor: Option<usize>` parameter of `layout` / `layout_with_syntax` /
`LayoutCache` methods (and test helpers) remains a raw UTF-8 byte offset
at this crate's public boundary for caller compatibility; it is converted
to `ByteOffset` once at entry and carried typed through all internals
(`.get()` only where a genuine `usize` is needed, e.g. char-boundary
slicing of the source string). `LayoutOptions.selection` is a typed
`Option<SourceRange>`. Widths remain plain cell counts — bytes,
graphemes, and cells are never conflated. PUA (Nerd Font icon) glyphs
in document text lay out as ordinary 1-cell graphemes with exact
per-grapheme sources (widths delegate to `tide_text`).

## Caching

`LayoutCache` keys reuse `tide-markdown-api`'s canonical fingerprints —
`SourceFingerprint` (revision + source hash/length) and
`document_fingerprint` (field-wise, including inline
destination/title/label, so a restyled document misses) — plus cursor
(typed `ByteOffset` in the key), width, tab width, selection, and
syntax presence/epoch. There is no layout-local hashing scheme.
There is no `layout_simple`/`model_revision` API.
