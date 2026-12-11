//! Table layout: per-column widths and alignment padding of
//! single-line rendered cells.

use tide_document::{Block, BlockKind, Document, TableAlign};
use tide_render_model::Line;
use unicode_segmentation::UnicodeSegmentation;

use crate::spans::{grapheme_width, point_span};

/// Whether `block` participates in a table group (a table cell by kind or
/// by carrying cell metadata).
pub(crate) fn is_table_cell(block: &Block) -> bool {
    matches!(block.kind, BlockKind::TableCell) || block.table_cell.is_some()
}

/// Display width of a block's rendered (whitespace-collapsed) text: words
/// joined by single spaces, as [`rendered_lines`] emits them.
fn rendered_text_width(block: &Block) -> usize {
    let mut width = 0usize;
    let mut in_word = false;
    for grapheme in block.text.graphemes(true) {
        if matches!(grapheme, " " | "\n" | "\r\n" | "\r" | "\t") {
            in_word = false;
            continue;
        }
        if !in_word {
            if width > 0 {
                width += 1; // the single joining space
            }
            in_word = true;
        }
        width += grapheme_width(grapheme);
    }
    width
}

/// Per-block table column widths, parallel to `document.blocks` (`None`
/// for non-cells).
///
/// Cells group by `table_id` from [`TableCellInfo`] (identity, not
/// adjacency, so adjacent tables never merge); the `row` field
/// distinguishes rows within a table but a column's width is still
/// the maximum rendered display width over every row of its table,
/// exactly as the old consecutive-segment grouping computed it for
/// parser-built documents. Cells without [`TableCellInfo`] fall
/// back to table `0`, column `0`, as before. The existing
/// block-per-cell line model is kept: each cell still gets its own
/// visual line(s), padded to its column width in [`rendered_lines`].
///
/// [`TableCellInfo`]: tide_document::TableCellInfo
pub(crate) fn table_column_widths(document: &Document) -> Vec<Option<usize>> {
    let mut widths: Vec<Option<usize>> = vec![None; document.blocks.len()];
    // (table_id, column) -> widest rendered cell in that column.
    let mut by_table_column: std::collections::BTreeMap<(u32, usize), usize> =
        std::collections::BTreeMap::new();
    for block in &document.blocks {
        if !is_table_cell(block) {
            continue;
        }
        let (table_id, column) = block
            .table_cell
            .map_or((0, 0), |info| (info.table_id, info.column));
        let entry = by_table_column.entry((table_id, column)).or_insert(0);
        *entry = (*entry).max(rendered_text_width(block));
    }
    for (i, block) in document.blocks.iter().enumerate() {
        if !is_table_cell(block) {
            continue;
        }
        let (table_id, column) = block
            .table_cell
            .map_or((0, 0), |info| (info.table_id, info.column));
        widths[i] = by_table_column.get(&(table_id, column)).copied();
    }
    widths
}

/// Padding applied to a rendered table-cell line to reach its column width.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TablePad {
    pub(crate) width: usize,
    pub(crate) align: TableAlign,
}

/// Pads a single-line rendered table cell to its column width.
///
/// Synthetic padding spaces get zero-length sources at the cell's source
/// start, following the prefix/synthetic-space convention elsewhere in
/// layout. Multi-line (wrapped) cells and columns wider than the
/// terminal keep their unpadded lines.
pub(crate) fn pad_table_lines(
    mut lines: Vec<Line>,
    block: &Block,
    pad: TablePad,
    body_style: &str,
    terminal_width: usize,
) -> Vec<Line> {
    if lines.len() != 1 || pad.width > terminal_width {
        return lines;
    }
    let display_width: usize = lines[0].text().graphemes(true).map(grapheme_width).sum();
    let Some(amount) = pad.width.checked_sub(display_width) else {
        return lines;
    };
    if amount == 0 {
        return lines;
    }
    let (left, right) = match pad.align {
        TableAlign::Right => (amount, 0),
        TableAlign::Center => (amount / 2, amount - amount / 2),
        TableAlign::Left | TableAlign::None => (0, amount),
    };
    let line = &mut lines[0];
    if right > 0 {
        line.spans.push(point_span(
            &" ".repeat(right),
            body_style,
            block.source.start,
        ));
    }
    if left > 0 {
        line.spans.insert(
            0,
            point_span(&" ".repeat(left), body_style, block.source.start),
        );
    }
    lines
}
