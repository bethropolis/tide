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
}
