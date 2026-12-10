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
