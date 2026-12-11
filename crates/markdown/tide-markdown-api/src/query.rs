//! Read-only queries over a parsed [`Document`].

use tide_document::{Block, BlockKind, Document, InlineKind, InlineSpan, TaskState};
use tide_types::SourceRange;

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
pub fn inlines_of_kind(block: &Block, kind: InlineKind) -> Vec<&InlineSpan> {
    block
        .inlines
        .iter()
        .filter(|span| span.kind == kind)
        .collect()
}

/// Link and image spans inside `block` that carry a destination, in
/// document order.
///
/// Footnote-reference spans (see [`InlineSpan::label`]) are
/// [`InlineKind::FootnoteReference`] spans with `destination: None` and
/// are therefore excluded, as are link-kind spans a parser could not
/// resolve.
#[must_use]
pub fn links_in_block(block: &Block) -> Vec<&InlineSpan> {
    block
        .inlines
        .iter()
        .filter(|span| {
            matches!(span.kind, InlineKind::Link | InlineKind::Image) && span.destination.is_some()
        })
        .collect()
}

/// Task-list blocks in `document` with their [`TaskState`], in document order.
#[must_use]
pub fn tasks(document: &Document) -> Vec<(&Block, TaskState)> {
    document
        .blocks
        .iter()
        .filter_map(|block| block.task.map(|task| (block, task)))
        .collect()
}

/// Table rows in `document`: table-cell blocks grouped by
/// `(table_id, row)` from [`TableCellInfo`], in first-appearance
/// (document) order of each group.
///
/// Grouping is by identity, not adjacency, so two tables with no
/// intervening block stay separate rows of separate tables and a
/// cell never merges into a neighbouring table's row. Hand-built
/// cells must therefore set `table_id`/`row` (parser-built cells
/// always do); cells carrying no [`TableCellInfo`] at all
/// (`table_cell: None`, e.g. via [`Block::new`]) keep the old
/// behaviour of appending to the most recent row while consecutive,
/// starting a new anonymous row when none is current. The header
/// row, when present, is the row with `row == 0` (its cells have
/// `header: true`).
#[must_use]
pub fn table_rows(document: &Document) -> Vec<Vec<&Block>> {
    use std::collections::HashMap;

    let mut rows: Vec<Vec<&Block>> = Vec::new();
    let mut by_key: HashMap<(u32, u32), usize> = HashMap::new();
    // Row index of the immediately preceding cell, if it was a cell:
    // only info-less cells consult it (see above).
    let mut previous_cell_row: Option<usize> = None;
    for block in &document.blocks {
        let is_cell = block.kind == BlockKind::TableCell || block.table_cell.is_some();
        if !is_cell {
            previous_cell_row = None;
            continue;
        }
        let index = match block.table_cell {
            Some(info) => {
                let key = (info.table_id, info.row);
                let index = *by_key.entry(key).or_insert_with(|| {
                    rows.push(Vec::new());
                    rows.len() - 1
                });
                rows[index].push(block);
                index
            }
            None => match previous_cell_row {
                Some(index) => {
                    rows[index].push(block);
                    index
                }
                None => {
                    rows.push(vec![block]);
                    rows.len() - 1
                }
            },
        };
        previous_cell_row = Some(index);
    }
    rows
}
