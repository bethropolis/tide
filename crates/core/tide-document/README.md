# tide-document

Tide's semantic Markdown document representation, independent of any
parser or renderer. A `Block` records what it *is* (heading, paragraph,
code block, ... in `BlockKind`), the plain text it contains with markup
removed, and — for every grapheme of that plain text — the source byte
range it came from (`InlineSpan`s carry link/task/table metadata).
Layout and hit-testing use that mapping to convert between rendered
positions and source edits without reconstructing source from rendered
output.
