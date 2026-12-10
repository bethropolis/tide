# ADR 0003 — Markdown document model

Status: Accepted.

## Context

Hybrid Markdown editing renders by default while the source stays directly editable; editing a rendered view must produce deliberate source edits, never lossy reconstruction from rendered text (`project-architecture.md` §1, §4). Parser- and renderer-specific types must not enter the domain model (§2.2).

## Decision

Parse GFM through a Tide-owned contract (`tide-markdown-api`: `MarkdownParser::parse(source, revision) -> Document`, with `ParserCapabilities`) into a semantic model in `tide-document`, independent of parser and renderer: `Document { revision, blocks }` of leaf `Block`s (`BlockKind`: heading, paragraph, blockquote, list item, code block, table cell, thematic break, HTML, other) with plain `text`, rich metadata (`list_depth`, `task: Option<TaskState>`, `table_cell: Option<TableCellInfo>`, `footnote_label`), and `InlineSpan`s (`InlineKind`: emphasis, strong, strikethrough, code, link, image, footnote reference, with `destination`/`title`/`label`). The bridge between rendered positions and source edits is `Block::grapheme_sources`: one half-open source range per grapheme of plain text, whose length must match `grapheme_count(text)`. Layout, hit-testing, and rendering are separate downstream steps. The initial adapter, `tide-markdown-pulldown`, converts pulldown-cmark's offset-tagged events (GFM tables, strikethrough, task lists, footnotes enabled) into this model.

## Consequences

Layout and hit-testing work only on Tide types and map rendered positions back to source ranges; query helpers (`links_in_block`, `tasks`, `table_rows` in `tide-markdown-api`) read the metadata directly. Stale documents are detectable via `Document::is_stale`. Full-document parsing is the initial strategy, optimised later only with profiling evidence (§2.5); incremental parsing is deferred (§10).
