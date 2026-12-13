# tide-markdown-pulldown

GFM Markdown parser adapter backed by `pulldown-cmark`
(`PulldownParser`): converts pulldown-cmark's offset-tagged event stream
(tables, strikethrough, task lists, and footnotes enabled) into Tide's
semantic `tide_document::Document`. Every grapheme of a block's plain
text is mapped back to the source byte range it was parsed from, which
is what makes rendered-view editing lossless: edits always target
source ranges in the canonical buffer, never reconstructed text.

## Layout

- `events` — the pulldown event loop (`run`) and tag dispatch
- `window` — windowed reparse: substring parse seeded from the previous
  document's prefix (`WindowSeed`), offset rebasing, resync verification
- `frame` — open-tag stack frames (leaf/structural, open inlines)
- `inline` — per-grapheme text mapping, task markers, inline closing
- `emit` — turning finished frames into `Block`s, document ordering

## Coordinates and block coherence

pulldown-cmark reports plain `Range<usize>`; that is the one provider
boundary where raw offsets become `tide_types::ByteOffset`s. From there
`ByteOffset` is carried end-to-end (frame starts, open-inline starts,
grapheme sources, block emission) and slicing uses
`SourceRange::to_std_range()`; grapheme lookups use
`Block::grapheme_source(GraphemeIndex(..))`. pulldown types never leak
through `tide-markdown-api`.

Emission constructs blocks with `Block::new` plus the coherence setters
(`set_list_depth` / `set_task` / `set_table_cell` / `set_footnote_label`)
instead of direct field writes, so emitted metadata always satisfies
`Block::validate()` (e.g. a defensive list depth of 0 is raised to the
1-based minimum; a task on a non-list leaf is dropped rather than
stored incoherently). `text`/`grapheme_sources`/`inlines` have no
setters and are assigned directly.

## Dependencies

`pulldown-cmark` is used parser-only with `default-features = false`:
the default `getopts` feature (pulldown's own CLI binary) and `html`
feature (the `pulldown-cmark-escape` HTML writers) are unused here —
this crate consumes the offset-tagged event stream only. Measured
Phase 0 experiment (guide §10.7, phase0-contracts §10.4): the resolved
workspace graph drops from 226 to 224 packages (`getopts 0.2.24` and
`pulldown-cmark-escape 0.11.0` leave; `unicode-width` stays via
`tide-text`), this crate's subtree from 28 to 26 unique packages, and
the `tide-cli` release binary is effectively unchanged (8,620,736 →
8,620,792 bytes) because neither crate was linked into it. The
feature choice is declared on this crate's dependency line for now
and should move into the root workspace manifest by the integrator.
