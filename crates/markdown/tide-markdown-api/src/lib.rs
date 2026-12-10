//! Provider-independent Markdown parser contract.
//!
//! Implementations turn canonical source text into a Tide semantic
//! [`tide_document::Document`]. Parser-specific types (pulldown-cmark events,
//! ranges, options) never appear in this API.

pub use tide_document::{Block, BlockKind, Document, InlineKind, InlineSpan};
pub use tide_types::{Revision, SourceRange};

/// Errors returned by Markdown parsing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// The parser failed with a provider-specific message.
    #[error("markdown parse failed: {0}")]
    Failed(String),
}

/// Provider-independent feature set reported by a [`MarkdownParser`].
///
/// All flags default to `false` (CommonMark only); implementations that
/// enable GitHub Flavored Markdown extensions override
/// [`MarkdownParser::capabilities`] to say so. Callers must not assume a
/// feature (tables, task lists, ...) is present in the produced
/// [`Document`] unless the parser reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ParserCapabilities {
    /// GitHub Flavored Markdown is enabled.
    pub gfm: bool,
    /// GFM tables are parsed into `BlockKind::TableCell` blocks.
    pub tables: bool,
    /// Strikethrough (`~~text~~`) is parsed into `InlineKind::Strikethrough`.
    pub strikethrough: bool,
    /// Task-list markers (`- [ ]`, `- [x]`) are recognised and kept in the
    /// item's plain text as `[ ] ` / `[x] `.
    pub task_lists: bool,
    /// Footnotes (references and definitions) are parsed rather than dropped.
    pub footnotes: bool,
}

impl ParserCapabilities {
    /// The full GFM feature set (as enabled by the pulldown-cmark adapter).
    #[must_use]
    pub const fn gfm_full() -> Self {
        Self {
            gfm: true,
            tables: true,
            strikethrough: true,
            task_lists: true,
            footnotes: true,
        }
    }
}

/// Parses Markdown source at a known buffer revision into a semantic document.
pub trait MarkdownParser: Send + Sync {
    /// Parses `source` (the full buffer contents at `revision`).
    fn parse(&self, source: &str, revision: Revision) -> Result<Document, ParseError>;

    /// Feature set this parser was configured with. Defaults to plain
    /// CommonMark (no extensions).
    fn capabilities(&self) -> ParserCapabilities {
        ParserCapabilities::default()
    }
}

/// Heading level (1–6) of `block`, if it is a heading.
#[must_use]
pub fn heading_level(block: &Block) -> Option<u8> {
    match block.kind {
        BlockKind::Heading { level } => Some(level.clamp(1, 6)),
        _ => None,
    }
}

/// Blocks whose source range intersects `range`, in document order.
///
/// Intersection is half-open (`start < range.end && range.start < end`),
/// matching the selection semantics used by layout: a block ending exactly
/// at `range.start` (or starting exactly at `range.end`) does not count.
/// An empty `range` intersects blocks strictly containing its byte offset.
#[must_use]
pub fn blocks_in_range(document: &Document, range: SourceRange) -> Vec<&Block> {
    document
        .blocks
        .iter()
        .filter(|block| block.source.start < range.end && range.start < block.source.end)
        .collect()
}

/// Inline spans of `kind` inside `block`, in document order.
#[must_use]
pub fn inlines_of_kind<'a>(block: &'a Block, kind: InlineKind) -> Vec<&'a InlineSpan> {
    block
        .inlines
        .iter()
        .filter(|span| span.kind == kind)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(kind: BlockKind, start: usize, end: usize) -> Block {
        Block::new(kind, SourceRange { start, end })
    }

    #[test]
    fn capabilities_default_is_commonmark_and_gfm_full_enables_all() {
        let caps = ParserCapabilities::default();
        assert!(!caps.gfm && !caps.tables && !caps.task_lists && !caps.footnotes);
        let gfm = ParserCapabilities::gfm_full();
        assert!(gfm.gfm && gfm.tables && gfm.strikethrough && gfm.task_lists && gfm.footnotes);
    }

    #[test]
    fn heading_level_clamps_and_rejects_non_headings() {
        assert_eq!(
            heading_level(&block(BlockKind::Heading { level: 3 }, 0, 5)),
            Some(3)
        );
        assert_eq!(
            heading_level(&block(BlockKind::Heading { level: 9 }, 0, 5)),
            Some(6)
        );
        assert_eq!(heading_level(&block(BlockKind::Paragraph, 0, 5)), None);
    }

    #[test]
    fn blocks_in_range_uses_half_open_intersection() {
        let mut doc = Document::new(Revision::INITIAL);
        doc.blocks.push(block(BlockKind::Paragraph, 0, 10));
        doc.blocks.push(block(BlockKind::Paragraph, 20, 30));

        let range = SourceRange { start: 5, end: 20 };
        let found = blocks_in_range(&doc, range);
        // First overlaps; second starts exactly at range.end and is excluded.
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].source.start, 0);

        let empty = SourceRange { start: 25, end: 25 };
        assert_eq!(blocks_in_range(&doc, empty).len(), 1);
    }

    #[test]
    fn inlines_of_kind_filters_by_kind() {
        let mut span_block = block(BlockKind::Paragraph, 0, 20);
        span_block.inlines = vec![
            InlineSpan {
                kind: InlineKind::Strong,
                source: SourceRange { start: 0, end: 5 },
                text: "a".to_owned(),
            },
            InlineSpan {
                kind: InlineKind::Code,
                source: SourceRange { start: 6, end: 9 },
                text: "b".to_owned(),
            },
            InlineSpan {
                kind: InlineKind::Strong,
                source: SourceRange { start: 10, end: 15 },
                text: "c".to_owned(),
            },
        ];
        assert_eq!(inlines_of_kind(&span_block, InlineKind::Strong).len(), 2);
        assert_eq!(inlines_of_kind(&span_block, InlineKind::Emphasis).len(), 0);
    }
}
