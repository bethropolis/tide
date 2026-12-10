//! Block emission: turning a finished [`Frame`] into a [`Block`] and
//! restoring document order.

use std::ops::Range;

use tide_document::{Block, BlockKind};
use tide_markdown_api::{Document, SourceRange};

use crate::frame::Frame;

/// Builds the leaf [`Block`] for a finished frame ending at `end_byte`.
pub(crate) fn block_from_frame(frame: Frame, end_byte: usize) -> Option<Block> {
    let kind = frame.leaf_kind?;
    Some(Block {
        kind,
        source: SourceRange {
            start: frame.start,
            end: end_byte,
        },
        text: frame.text,
        grapheme_sources: frame.grapheme_sources,
        inlines: frame.inlines,
        list_depth: frame.list_depth,
        task: frame.task,
        table_cell: frame.table_cell,
        footnote_label: frame.footnote_label,
    })
}

/// Builds a thematic-break block for an `Event::Rule` range.
pub(crate) fn thematic_break(range: &Range<usize>) -> Block {
    Block::new(
        BlockKind::ThematicBreak,
        SourceRange {
            start: range.start,
            end: range.end,
        },
    )
}

/// Container blocks (list items, footnote definitions) end *after*
/// blocks nested inside them, so emission order is not document order
/// for nested lists. A stable sort by source start restores it; sibling
/// blocks are already ascending and unaffected.
pub(crate) fn sort_document_order(document: &mut Document) {
    document.blocks.sort_by_key(|block| block.source.start);
}
