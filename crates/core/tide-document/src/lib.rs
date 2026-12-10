//! Tide's semantic Markdown document representation.
//!
//! This model is independent of any parser or renderer: a block records what
//! it *is* (heading, paragraph, code block, ...), the plain text it contains
//! with markup removed, and — for every grapheme of that plain text — the
//! source byte range it came from. Layout and hit-testing use that mapping
//! to convert between rendered positions and source edits without ever
//! reconstructing source from rendered output.

use tide_text::{grapheme_count, grapheme_to_byte};
use tide_types::{Revision, SourceRange};

/// The structural kind of a leaf block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    /// `# Heading` … `###### Heading`; level is 1–6.
    Heading { level: u8 },
    /// A paragraph of prose.
    Paragraph,
    /// A blockquote's inner paragraph (rendered with a `>` gutter).
    BlockQuote { level: u8 },
    /// A list item; `prefix` is the rendered marker (`- `, `1. `, ...).
    ListItem { prefix: String },
    /// A fenced or indented code block.
    CodeBlock {
        language: Option<String>,
        fenced: bool,
    },
    /// A single table cell.
    TableCell,
    /// A horizontal rule.
    ThematicBreak,
    /// Raw HTML block, kept verbatim.
    HtmlBlock,
    /// Anything else, kept as plain text.
    Other,
}

/// The kind of an inline span within a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineKind {
    /// `*emphasis*`
    Emphasis,
    /// `**strong**`
    Strong,
    /// `~~strikethrough~~`
    Strikethrough,
    /// `` `code` ``
    Code,
    /// `[text](url)`
    Link,
    /// `![alt](src)`
    Image,
    /// `[^label]` footnote reference in prose. `InlineSpan::text` and
    /// `InlineSpan::label` carry the bare label, `destination`/`title`
    /// are `None`, and `source` covers the whole `[^label]`.
    FootnoteReference,
}

/// Checked state of a GFM task-list item (`- [ ]` / `- [x]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskState {
    /// `- [x] ...`
    Checked,
    /// `- [ ] ...`
    Unchecked,
}

/// Horizontal alignment of a table column, from the table separator row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TableAlign {
    /// No explicit alignment (`---`).
    #[default]
    None,
    /// Left-aligned (`:---`).
    Left,
    /// Center-aligned (`:---:`).
    Center,
    /// Right-aligned (`---:`).
    Right,
}

/// Table position/metadata for a [`BlockKind::TableCell`] block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TableCellInfo {
    /// Cell is in the table head (header) row.
    pub header: bool,
    /// Column alignment declared for this cell's column.
    pub align: TableAlign,
    /// Zero-based column index within its row.
    pub column: usize,
}

/// A styled run inside a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineSpan {
    /// What kind of span this is.
    pub kind: InlineKind,
    /// Source range including any markup delimiters.
    pub source: SourceRange,
    /// Plain text content (markup removed).
    pub text: String,
    /// Link URL or image source (`[text](url)` / `![alt](src)`).
    ///
    /// `Some` only for [`InlineKind::Link`] / [`InlineKind::Image`] spans
    /// the parser resolved a destination for (possibly empty for
    /// `[text]()`); `None` for every other span kind.
    pub destination: Option<String>,
    /// Link/image title (`[text](url "title")`), if one was present.
    ///
    /// The parser reports an absent title as an empty string; that maps
    /// to `None` here, so `Some("")` never occurs from the pulldown adapter.
    pub title: Option<String>,
    /// Reference/footnote label identity, if any.
    ///
    /// For reference-style links/images this is the pulldown `id`
    /// (`world` in `[hello][world]`). For
    /// [`InlineKind::FootnoteReference`] spans this is the bare footnote
    /// identifier (the `n` in `[^n]`), with `destination: None` and
    /// `title: None`; `links_in_block`-style queries that require a
    /// destination therefore exclude footnote references.
    pub label: Option<String>,
}

/// A leaf block of the semantic document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// Structural kind of the block.
    pub kind: BlockKind,
    /// Source range of the whole block, markup included.
    pub source: SourceRange,
    /// Plain text content with markup removed.
    ///
    /// For code blocks this is the literal code. For prose it is the
    /// paragraph text with soft line breaks as spaces.
    pub text: String,
    /// Source range for each grapheme of `text`, in order.
    ///
    /// Length equals `grapheme_count(text)`. This is the bridge between
    /// rendered positions and source edits.
    pub grapheme_sources: Vec<SourceRange>,
    /// Inline spans (emphasis, code, links, ...) inside this block.
    pub inlines: Vec<InlineSpan>,
    /// List nesting depth: `0` for non-list blocks; for
    /// [`BlockKind::ListItem`] the 1-based depth (outermost item is `1`,
    /// an item nested one level inside it is `2`, ...). The rendered
    /// `prefix` string is unchanged and still carries the indentation
    /// layout has always used; this field is the machine-readable form.
    pub list_depth: u8,
    /// Task-list state if this block is a GFM task item
    /// (`- [ ]` / `- [x]`), else `None`. The `[ ] ` / `[x] ` marker also
    /// remains at the start of `text` for layout compatibility.
    pub task: Option<TaskState>,
    /// Table position/metadata if this block is a table cell, else `None`.
    pub table_cell: Option<TableCellInfo>,
    /// Footnote label if this block is a footnote definition
    /// (`[^label]: ...`, kept as [`BlockKind::Other`]), else `None`.
    /// The bare label, without the `[^` / `]` delimiters.
    pub footnote_label: Option<String>,
}

impl Block {
    /// Creates an empty block.
    #[must_use]
    pub fn new(kind: BlockKind, source: SourceRange) -> Self {
        Self {
            kind,
            source,
            text: String::new(),
            grapheme_sources: Vec::new(),
            inlines: Vec::new(),
            list_depth: 0,
            task: None,
            table_cell: None,
            footnote_label: None,
        }
    }

    /// Number of graphemes in the block's plain text.
    #[must_use]
    pub fn grapheme_count(&self) -> usize {
        grapheme_count(&self.text)
    }

    /// Source range of the grapheme at `grapheme_index`, if any.
    #[must_use]
    pub fn grapheme_source(&self, grapheme_index: usize) -> Option<SourceRange> {
        self.grapheme_sources.get(grapheme_index).copied()
    }

    /// Source byte offset where grapheme `grapheme_index` starts.
    ///
    /// Past-the-end indexes map to the end of the last grapheme's range (or
    /// the block's source end for an empty block) — the resting place of a
    /// cursor at the end of the block's text.
    #[must_use]
    pub fn byte_of_grapheme(&self, grapheme_index: usize) -> usize {
        if let Some(range) = self.grapheme_sources.get(grapheme_index) {
            return range.start;
        }
        match self.grapheme_sources.last() {
            Some(last) => last.end,
            None => self.source.end,
        }
    }

    /// Grapheme index whose source range contains `byte`, if any.
    #[must_use]
    pub fn grapheme_at_byte(&self, byte: usize) -> Option<usize> {
        self.grapheme_sources
            .iter()
            .position(|range| range.contains(byte) && !(range.is_empty() && byte != range.start))
    }

    /// Byte offset of grapheme `grapheme_index` within `text`.
    ///
    /// Convenience for callers holding only the plain text.
    #[must_use]
    pub fn text_byte_of_grapheme(&self, grapheme_index: usize) -> usize {
        grapheme_to_byte(&self.text, grapheme_index)
    }
}

/// A parsed document: derived data tagged with the buffer [`Revision`] it
/// was computed from. Stale documents (older revision than the buffer) must
/// be discarded by the application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    /// Buffer revision this document was parsed from.
    pub revision: Revision,
    /// Leaf blocks in document order.
    pub blocks: Vec<Block>,
}

impl Document {
    /// Creates an empty document for `revision`.
    #[must_use]
    pub fn new(revision: Revision) -> Self {
        Self {
            revision,
            blocks: Vec::new(),
        }
    }

    /// The block whose source range contains `byte`, if any.
    #[must_use]
    pub fn block_at_byte(&self, byte: usize) -> Option<&Block> {
        self.blocks.iter().find(|block| block.source.contains(byte))
    }

    /// Index of the block whose source range contains `byte`, if any.
    #[must_use]
    pub fn block_index_at_byte(&self, byte: usize) -> Option<usize> {
        self.blocks
            .iter()
            .position(|block| block.source.contains(byte))
    }

    /// Blocks whose source ranges overlap `range` (half-open).
    pub fn blocks_overlapping(&self, range: SourceRange) -> impl Iterator<Item = &Block> {
        self.blocks
            .iter()
            .filter(move |block| block.source.overlaps(range))
    }

    /// Whether this document was computed from a different revision
    /// than `current`, i.e. its derived data is stale and must be
    /// discarded (AGENTS.md rule: tag background results with the
    /// source revision used to compute them).
    #[must_use]
    pub fn is_stale(&self, current: Revision) -> bool {
        self.revision != current
    }

    /// Whether every block's `grapheme_sources` length matches its
    /// plain-text grapheme count (the mapping invariant layout and
    /// hit-testing rely on).
    #[must_use]
    pub fn grapheme_sources_consistent(&self) -> bool {
        self.blocks
            .iter()
            .all(|block| block.grapheme_sources.len() == block.grapheme_count())
    }
}

/// Tracks the revision last written to disk, for dirty detection.
///
/// Pure value type: the caller saves the buffer, then calls
/// [`mark_saved`](Self::mark_saved) with the buffer's revision at
/// save time. Edits after that point make the document dirty again;
/// undoing back to the saved revision makes it clean again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirtyTracker {
    saved_revision: Revision,
}

impl DirtyTracker {
    /// Creates a tracker whose saved revision is `revision`
    /// (typically the buffer's initial revision).
    #[must_use]
    pub fn new(revision: Revision) -> Self {
        Self {
            saved_revision: revision,
        }
    }

    /// The revision most recently marked saved.
    #[must_use]
    pub fn saved_revision(&self) -> Revision {
        self.saved_revision
    }

    /// Whether `current` differs from the saved revision.
    #[must_use]
    pub fn is_dirty(&self, current: Revision) -> bool {
        current != self.saved_revision
    }

    /// Records `revision` (the buffer revision at save time) as saved.
    pub fn mark_saved(&mut self, revision: Revision) {
        self.saved_revision = revision;
    }

    /// Forgets any saved state, treating `revision` as the new
    /// baseline — e.g. after loading a different file into the buffer.
    pub fn reset(&mut self, revision: Revision) {
        self.saved_revision = revision;
    }
}

impl Default for DirtyTracker {
    fn default() -> Self {
        Self::new(Revision::INITIAL)
    }
}

/// Byte-offset line index over a text snapshot.
///
/// `line_of_byte` / `line_range` are in UTF-8 byte offsets (source
/// coordinates), never grapheme or cell coordinates. Lines are split
/// after each `\n` (so a `\r\n` terminator belongs to the line it
/// ends); a trailing newline starts a final empty line, matching
/// how editors count lines in `"a\n"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineIndex {
    /// Byte offset where each line starts; always starts with `0`.
    starts: Vec<usize>,
    /// Byte offset where each line's content ends, excluding any
    /// trailing `\n` or `\r\n`; parallel to `starts`.
    content_ends: Vec<usize>,
    /// Total text length in bytes the index was built from.
    len: usize,
}

impl LineIndex {
    /// Builds an index over `text`.
    #[must_use]
    pub fn from_text(text: &str) -> Self {
        let mut starts = vec![0];
        let mut content_ends = Vec::new();
        for (byte, ch) in text.char_indices() {
            if ch == '\n' {
                // `\r` is ASCII, so it can never be a UTF-8
                // continuation byte of a preceding scalar.
                let crlf = byte > 0 && text.as_bytes()[byte - 1] == b'\r';
                content_ends.push(if crlf { byte - 1 } else { byte });
                starts.push(byte + 1);
            }
        }
        content_ends.push(text.len());
        Self {
            starts,
            content_ends,
            len: text.len(),
        }
    }

    /// Byte length of the text this index was built from.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the indexed text was empty.
    ///
    /// Note an empty text still has one (empty) line:
    /// [`line_count`](Self::line_count) returns 1.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Number of lines, including a final empty line after a
    /// trailing newline.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    /// Zero-based line containing byte offset `byte`.
    ///
    /// Offsets past the end clamp to the last line; the byte of a
    /// `\n` itself belongs to the line it terminates.
    #[must_use]
    pub fn line_of_byte(&self, byte: usize) -> usize {
        let byte = byte.min(self.len);
        match self.starts.binary_search(&byte) {
            Ok(line) => line,
            Err(next) => next - 1,
        }
    }

    /// Byte offset where line `line` starts.
    ///
    /// Out-of-range lines clamp to the closest valid line (the first
    /// line for underflow — impossible for `usize` — and the last
    /// line otherwise).
    #[must_use]
    pub fn byte_of_line(&self, line: usize) -> usize {
        let index = line.min(self.starts.len() - 1);
        self.starts[index]
    }

    /// Byte range of line `line`, including its trailing line break.
    ///
    /// Out-of-range lines clamp as in [`byte_of_line`](Self::byte_of_line).
    #[must_use]
    pub fn line_range(&self, line: usize) -> SourceRange {
        let line = line.min(self.starts.len() - 1);
        let end = self.starts.get(line + 1).copied().unwrap_or(self.len);
        SourceRange {
            start: self.starts[line],
            end,
        }
    }

    /// Byte range of line `line` without its trailing `\n` or `\r\n`.
    #[must_use]
    pub fn line_content_range(&self, line: usize) -> SourceRange {
        let line = line.min(self.starts.len() - 1);
        SourceRange {
            start: self.starts[line],
            end: self.content_ends[line],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grapheme_mapping_helpers() {
        let mut block = Block::new(BlockKind::Paragraph, SourceRange { start: 10, end: 20 });
        block.text = "aé".to_owned(); // a: 1 byte, é: 2 bytes in source terms below
        block.grapheme_sources = vec![
            SourceRange { start: 11, end: 12 },
            SourceRange { start: 13, end: 15 },
        ];
        assert_eq!(block.grapheme_count(), 2);
        assert_eq!(block.byte_of_grapheme(0), 11);
        assert_eq!(block.byte_of_grapheme(1), 13);
        assert_eq!(
            block.byte_of_grapheme(2),
            15,
            "past end rests after last grapheme"
        );
        assert_eq!(block.byte_of_grapheme(99), 15);
        assert_eq!(block.grapheme_at_byte(13), Some(1));
        assert_eq!(block.grapheme_at_byte(0), None);
    }

    fn sample_document() -> Document {
        let mut doc = Document::new(Revision(3));
        let mut first = Block::new(BlockKind::Paragraph, SourceRange { start: 0, end: 4 });
        first.text = "ab".to_owned();
        first.grapheme_sources = vec![
            SourceRange { start: 0, end: 1 },
            SourceRange { start: 1, end: 2 },
        ];
        let mut second = Block::new(
            BlockKind::Heading { level: 1 },
            SourceRange { start: 5, end: 9 },
        );
        second.text = "cd".to_owned();
        second.grapheme_sources = vec![
            SourceRange { start: 6, end: 7 },
            SourceRange { start: 7, end: 8 },
        ];
        doc.blocks = vec![first, second];
        doc
    }

    #[test]
    fn block_new_defaults_rich_metadata() {
        let block = Block::new(BlockKind::Paragraph, SourceRange { start: 0, end: 1 });
        assert_eq!(block.list_depth, 0);
        assert_eq!(block.task, None);
        assert_eq!(block.table_cell, None);
        assert_eq!(block.footnote_label, None);
        assert_eq!(TableAlign::default(), TableAlign::None);
        let info = TableCellInfo {
            header: true,
            align: TableAlign::Center,
            column: 2,
        };
        assert!(info.header && info.column == 2);
    }

    #[test]
    fn document_queries_and_staleness() {
        let doc = sample_document();
        assert!(!doc.is_stale(Revision(3)));
        assert!(doc.is_stale(Revision(4)));
        assert_eq!(doc.block_index_at_byte(6), Some(1));
        assert_eq!(
            doc.block_index_at_byte(4),
            Some(0),
            "end-inclusive containment"
        );
        assert_eq!(doc.block_at_byte(50), None);
        let overlapping: Vec<_> = doc
            .blocks_overlapping(SourceRange { start: 3, end: 6 })
            .map(|b| b.source)
            .collect();
        assert_eq!(overlapping.len(), 2);
        let none: Vec<_> = doc
            .blocks_overlapping(SourceRange { start: 4, end: 5 })
            .collect();
        assert!(none.is_empty(), "the gap between blocks overlaps neither");
        assert!(doc.grapheme_sources_consistent());

        let mut broken = sample_document();
        broken.blocks[0].grapheme_sources.pop();
        assert!(!broken.grapheme_sources_consistent());
    }

    #[test]
    fn dirty_tracker_round_trip() {
        let mut tracker = DirtyTracker::new(Revision::INITIAL);
        assert!(!tracker.is_dirty(Revision::INITIAL));
        assert!(tracker.is_dirty(Revision(1)));
        tracker.mark_saved(Revision(2));
        assert_eq!(tracker.saved_revision(), Revision(2));
        assert!(!tracker.is_dirty(Revision(2)));
        assert!(tracker.is_dirty(Revision(3)));
        assert!(
            !tracker.is_dirty(Revision(2)),
            "undo back to the saved revision is clean again"
        );
        tracker.reset(Revision(9));
        assert!(!tracker.is_dirty(Revision(9)));
        assert_eq!(DirtyTracker::default().saved_revision(), Revision::INITIAL);
    }

    #[test]
    fn line_index_offsets() {
        let text = "foo\nbär\r\nbaz\n"; // lines: 0:"foo\n" 1:"bär\r\n" 2:"baz\n" 3:""
        let index = LineIndex::from_text(text);
        assert_eq!(index.len(), text.len());
        assert!(!index.is_empty());
        assert_eq!(index.line_count(), 4);
        assert_eq!(index.line_of_byte(0), 0);
        assert_eq!(index.line_of_byte(3), 0, "the '\\n' byte belongs to line 0");
        assert_eq!(index.line_of_byte(4), 1);
        assert_eq!(index.line_of_byte(9), 1, "byte of '\\n' in CRLF");
        assert_eq!(index.line_of_byte(10), 2);
        assert_eq!(index.line_of_byte(text.len()), 3);
        assert_eq!(index.line_of_byte(999), 3, "clamps to the last line");

        assert_eq!(index.byte_of_line(0), 0);
        assert_eq!(index.byte_of_line(1), 4);
        assert_eq!(index.byte_of_line(2), 10);
        assert_eq!(index.byte_of_line(3), text.len());
        assert_eq!(
            index.byte_of_line(99),
            text.len(),
            "clamps to the last line start"
        );

        assert_eq!(index.line_range(1), SourceRange { start: 4, end: 10 });
        assert_eq!(
            &text[4..10],
            "bär\r\n",
            "line_range includes the terminator"
        );
        let content = index.line_content_range(1);
        assert_eq!(&text[content.start..content.end], "bär");
        let lf = index.line_content_range(0);
        assert_eq!(&text[lf.start..lf.end], "foo");
        let last = index.line_content_range(3);
        assert!(last.is_empty() && last.start == text.len());
    }

    #[test]
    fn line_index_empty_and_unterminated() {
        let empty = LineIndex::from_text("");
        assert!(empty.is_empty());
        assert_eq!(empty.line_count(), 1);
        assert_eq!(empty.line_of_byte(5), 0);
        assert_eq!(empty.line_range(0), SourceRange::point(0));

        let index = LineIndex::from_text("a\nb");
        assert_eq!(index.line_count(), 2);
        assert_eq!(index.line_range(1), SourceRange { start: 2, end: 3 });
        assert_eq!(
            index.line_content_range(1),
            SourceRange { start: 2, end: 3 }
        );
        assert_eq!(index.line_of_byte(3), 1);
    }

    #[test]
    fn line_index_crlf_only_and_blank_line_edges() {
        // CRLF alone: the terminator belongs to line 0, and a final
        // empty line starts at EOF.
        let crlf = LineIndex::from_text("\r\n");
        assert_eq!(crlf.len(), 2);
        assert_eq!(crlf.line_count(), 2);
        assert_eq!(crlf.line_of_byte(0), 0, "'\\r' belongs to line 0");
        assert_eq!(crlf.line_of_byte(1), 0, "'\\n' belongs to line 0");
        assert_eq!(crlf.line_of_byte(2), 1);
        assert_eq!(crlf.byte_of_line(1), 2);
        assert_eq!(crlf.line_range(0), SourceRange { start: 0, end: 2 });
        assert_eq!(
            crlf.line_content_range(0),
            SourceRange { start: 0, end: 0 },
            "content excludes the whole CRLF terminator"
        );
        assert_eq!(crlf.line_content_range(1), SourceRange { start: 2, end: 2 });

        // Consecutive LF-only terminators produce an empty middle line.
        let blanks = LineIndex::from_text("\n\n");
        assert_eq!(blanks.line_count(), 3);
        assert_eq!(blanks.line_of_byte(0), 0);
        assert_eq!(blanks.line_of_byte(1), 1);
        assert_eq!(blanks.line_of_byte(2), 2);
        assert_eq!(blanks.line_range(1), SourceRange { start: 1, end: 2 });
        assert!(blanks.line_content_range(1).is_empty());

        // A lone CR is not a terminator: content keeps it verbatim.
        let lone_cr = LineIndex::from_text("\r");
        assert_eq!(lone_cr.line_count(), 1);
        assert_eq!(
            lone_cr.line_content_range(0),
            SourceRange { start: 0, end: 1 }
        );

        // CRLF blank line in the middle: content range is empty
        // between the two terminators.
        let text = "a\r\n\r\nb";
        let mixed = LineIndex::from_text(text);
        assert_eq!(mixed.line_count(), 3);
        let middle = mixed.line_content_range(1);
        assert_eq!(&text[middle.start..middle.end], "");
        assert_eq!(middle, SourceRange { start: 3, end: 3 });
        assert_eq!(
            &text[mixed.line_range(1).start..mixed.line_range(1).end],
            "\r\n"
        );
    }

    #[test]
    fn blocks_overlapping_excludes_touching_and_empty_ranges() {
        let doc = sample_document(); // blocks [0,4] and [5,9]
        let sources = |range: SourceRange| {
            doc.blocks_overlapping(range)
                .map(|block| block.source)
                .collect::<Vec<_>>()
        };
        // Ends exactly at the second block's start: first only.
        assert_eq!(
            sources(SourceRange { start: 3, end: 5 }),
            [SourceRange { start: 0, end: 4 }]
        );
        // Starts exactly at the first block's end: second only.
        assert_eq!(
            sources(SourceRange { start: 4, end: 6 }),
            [SourceRange { start: 5, end: 9 }]
        );
        // Touches the second block's end exactly: nothing.
        assert!(sources(SourceRange { start: 9, end: 20 }).is_empty());
        // A range covering both blocks (and the gap) returns both.
        assert_eq!(sources(SourceRange { start: 0, end: 9 }).len(), 2);
        // Empty ranges overlap nothing, even strictly inside a block
        // (half-open `overlaps` semantics, unlike containment queries).
        assert!(sources(SourceRange { start: 1, end: 1 }).is_empty());
        assert!(sources(SourceRange::point(0)).is_empty());
        assert!(sources(SourceRange::point(7)).is_empty());
    }

    #[test]
    fn block_index_at_byte_gaps_and_inclusive_ends() {
        let mut doc = Document::new(Revision::INITIAL);
        doc.blocks = vec![
            Block::new(BlockKind::Paragraph, SourceRange { start: 0, end: 2 }),
            Block::new(BlockKind::Paragraph, SourceRange { start: 10, end: 12 }),
        ];
        // Interior of the 3..10 gap belongs to neither block.
        assert_eq!(doc.block_index_at_byte(3), None);
        assert_eq!(doc.block_index_at_byte(9), None);
        assert_eq!(doc.block_at_byte(5), None);
        // Starts and (inclusive) ends belong to their block.
        assert_eq!(doc.block_index_at_byte(0), Some(0));
        assert_eq!(doc.block_index_at_byte(2), Some(0), "end-inclusive");
        assert_eq!(doc.block_index_at_byte(10), Some(1));
        assert_eq!(doc.block_index_at_byte(12), Some(1), "end-inclusive");
        assert_eq!(doc.block_index_at_byte(13), None);

        let empty = Document::new(Revision::INITIAL);
        assert_eq!(empty.block_index_at_byte(0), None);
        assert_eq!(empty.block_at_byte(0), None);
        assert!(
            empty
                .blocks_overlapping(SourceRange { start: 0, end: 10 })
                .next()
                .is_none()
        );
    }

    #[test]
    fn grapheme_sources_consistent_empty_and_too_many_sources() {
        // An empty document is trivially consistent.
        assert!(Document::new(Revision::INITIAL).grapheme_sources_consistent());

        // Empty text with a stray source range is inconsistent.
        let mut doc = Document::new(Revision::INITIAL);
        let mut block = Block::new(BlockKind::Paragraph, SourceRange { start: 0, end: 2 });
        block.grapheme_sources = vec![SourceRange::point(0)];
        doc.blocks = vec![block];
        assert!(!doc.grapheme_sources_consistent());

        // More sources than graphemes is inconsistent in the other
        // direction from the popped-source case above.
        let mut doc = sample_document();
        doc.blocks[0].grapheme_sources.push(SourceRange::point(2));
        assert!(!doc.grapheme_sources_consistent());
    }

    #[test]
    fn dirty_tracker_reset_and_resave_transitions() {
        let mut tracker = DirtyTracker::new(Revision(5));
        assert!(!tracker.is_dirty(Revision(5)));
        assert!(
            tracker.is_dirty(Revision(4)),
            "earlier revision differs too"
        );
        tracker.mark_saved(Revision(5));
        assert!(!tracker.is_dirty(Revision(5)), "re-saving same revision");
        tracker.mark_saved(Revision(6));
        assert!(!tracker.is_dirty(Revision(6)));
        assert!(
            tracker.is_dirty(Revision(5)),
            "previous saved revision now dirty"
        );
        tracker.reset(Revision(10));
        assert_eq!(tracker.saved_revision(), Revision(10));
        assert!(!tracker.is_dirty(Revision(10)));
        assert!(tracker.is_dirty(Revision(6)));
        // Saving an older revision (e.g. undo-to-disk) re-baselines again.
        tracker.mark_saved(Revision(3));
        assert!(!tracker.is_dirty(Revision(3)));
        assert!(tracker.is_dirty(Revision(10)));
    }

    #[test]
    fn empty_block_grapheme_helpers_rest_at_source_end() {
        let block = Block::new(BlockKind::Paragraph, SourceRange { start: 7, end: 9 });
        assert_eq!(block.grapheme_count(), 0);
        assert_eq!(block.grapheme_source(0), None);
        assert_eq!(
            block.byte_of_grapheme(0),
            9,
            "empty block rests at its source end"
        );
        assert_eq!(block.byte_of_grapheme(99), 9);
        assert_eq!(block.grapheme_at_byte(7), None);
        assert_eq!(block.grapheme_at_byte(9), None);
        assert_eq!(block.text_byte_of_grapheme(0), 0);
    }
}
