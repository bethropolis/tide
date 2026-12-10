# ADR 0006 — Unicode grapheme segmentation and display width

Status: Accepted.

Tide's coordinate model distinguishes UTF-8 byte offsets (source), grapheme-aware
logical cursor positions, and terminal cell columns. Neither `std` nor the
initial scaffold dependency set provides grapheme segmentation or East Asian
display-width calculation, both of which cursor movement, layout, and
hit-testing depend on.

Decision: add `unicode-segmentation` (1.14, latest) for grapheme cluster
boundaries and `unicode-width` (0.2, latest) for terminal cell widths.
Versions are centralised in the root workspace manifest. All other workspace
dependencies are pinned to their latest available major versions at intake
(notably `usage-rs` 7, `notify` 9, `toml` 1, `toml_edit` 0.25); provider
crates (`crop`, `pulldown-cmark`, `syntect`, `ratatui`/`crossterm`, `ignore`,
`nucleo`, `arboard`) were already at their latest releases.
