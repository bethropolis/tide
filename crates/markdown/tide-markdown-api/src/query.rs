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

/// Table rows in `document`: consecutive table-cell blocks grouped by row.
///
/// A cell whose [`TableCellInfo::column`] is `0` starts a new row; a cell
/// with a greater column appends to the current row. A non-table block
/// closes the current row. Hand-built cells without [`TableCellInfo`]
/// (`table_cell: None`, e.g. via [`Block::new`]) append to the current
/// row, starting one if needed. The header row, when present, is the
/// first row of a table (its cells have `header: true`).
#[must_use]
pub fn table_rows(document: &Document) -> Vec<Vec<&Block>> {
    let mut rows: Vec<Vec<&Block>> = Vec::new();
    let mut current: Vec<&Block> = Vec::new();
    for block in &document.blocks {
        let is_cell = block.kind == BlockKind::TableCell || block.table_cell.is_some();
        if !is_cell {
            if !current.is_empty() {
                rows.push(std::mem::take(&mut current));
            }
            continue;
        }
        if block.table_cell.is_some_and(|info| info.column == 0) && !current.is_empty() {
            rows.push(std::mem::take(&mut current));
        }
        current.push(block);
    }
    if !current.is_empty() {
        rows.push(current);
    }
    rows
}
