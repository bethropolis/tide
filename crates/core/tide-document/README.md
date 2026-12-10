# tide-document

Tide's semantic Markdown document representation, independent of any
parser or renderer. A `Block` records what it *is* (heading, paragraph,
code block, ... in `BlockKind`), the plain text it contains with markup
removed, and — for every grapheme of that plain text — the source byte
range it came from (`InlineSpan`s carry link/task/table metadata).
Layout and hit-testing use that mapping to convert between rendered
positions and source edits without reconstructing source from rendered
output.

## Typed coordinates

Block/document/line-index lookups take typed coordinates, not `usize`:
`Block::grapheme_source(GraphemeIndex)`, `Block::byte_of_grapheme` /
`text_byte_of_grapheme` return `ByteOffset`, `Block::grapheme_at_byte(ByteOffset)`,
`Document::block_at_byte(ByteOffset)`, `LineIndex::line_of_byte(ByteOffset)`
vs `byte_of_line(line: usize)`. `Block::source` is a `SourceRange` whose
fields are `ByteOffset`. Grapheme *counts* and block *indexes* remain
plain `usize`.

## `DirtyTracker`

`DirtyTracker::reset(revision)` was **removed**: it was identical to
`mark_saved(revision)`. To re-baseline after loading a different file,
call `mark_saved(new_revision)`; after saving, `mark_saved(revision_at_save)`.
`is_dirty(current)` compares by revision equality, so undoing back to the
saved revision is clean again.
