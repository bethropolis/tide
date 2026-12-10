//! Block emission: turning a finished [`Frame`] into a [`Block`] and
//! restoring document order.

use std::ops::Range;

use tide_document::{Block, BlockKind};
use tide_markdown_api::{ByteOffset, Document, SourceRange};

use crate::frame::Frame;

/// Builds the leaf [`Block`] for a finished frame ending at `end_byte`.
///
/// Constructed via [`Block::new`] plus the coherence setters
/// (`set_list_depth`/`set_task`/`set_table_cell`/`set_footnote_label`)
/// rather than a struct literal with direct field writes: the setters
/// gate metadata that does not belong on the kind (and raise a list
/// item's defensive depth 0 to the 1-based minimum), so an emitted
/// block always satisfies [`Block::validate`] metadata invariants.
/// `text`/`grapheme_sources`/`inlines` have no setters and are assigned
/// directly.
pub(crate) fn block_from_frame(frame: Frame, end_byte: ByteOffset) -> Option<Block> {
    let kind = frame.leaf_kind?;
    let mut block = Block::new(
        kind,
        SourceRange {
            start: frame.start,
            end: end_byte,
        },
    );
    block.text = frame.text;
    block.grapheme_sources = frame.grapheme_sources;
    block.inlines = frame.inlines;
    let _ = block.set_list_depth(frame.list_depth);
    let _ = block.set_task(frame.task);
    let _ = block.set_table_cell(frame.table_cell);
    let _ = block.set_footnote_label(frame.footnote_label);
    Some(block)
}

/// Builds a thematic-break block for an `Event::Rule` range.
///
/// pulldown ranges are plain `Range<usize>`; that is the genuine
/// provider boundary where raw offsets become [`ByteOffset`]s.
pub(crate) fn thematic_break(range: &Range<usize>) -> Block {
    Block::new(
        BlockKind::ThematicBreak,
        SourceRange {
            start: ByteOffset(range.start),
            end: ByteOffset(range.end),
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
