//! Table layout: bordered 2-D grids for cells carrying
//! [`TableCellInfo`], plus the legacy cell-per-line padding used by
//! the compact fallback.
//!
//! Grid geometry (fixed): rows are grouped by `TableCellInfo.row`,
//! columns by `column`. A row line is `"│"` followed, per column, by
//! `" {content padded to the column width} │"`, totalling
//! `1 + Σ(w_i + 3)` cells (plus any quote bars). Top, header-separator
//! and bottom borders join `"─" × (w_i + 2)` runs with `┬`/`┼`/`┴`.
//! Natural column widths are the widest measured cell per column; if
//! the grid exceeds the layout width, the widest columns shrink one
//! cell at a time (ties: leftmost) down to [`MIN_COL_WIDTH`], and if
//! it still does not fit the caller degrades the whole table to the
//! cell-per-line rendering. There are no blank lines between grid
//! rows; the blank separator before/after a table is the ordinary
//! block separator emitted by `layout()`.
//!
//! Width measurement choice: a cell's width is the sum of
//! [`grapheme_width`] over the graphemes of `block.text`, with a tab
//! counting `tab_width` cells. Whitespace is *not* collapsed for
//! measurement, so this is an upper bound on the rendered line
//! (rendering collapses a tab to a single joining space, while the
//! revealed source form expands it to `tab_width`): using the upper
//! bound keeps both forms inside the column without per-form widths.
//!
//! [`TableCellInfo`]: tide_document::TableCellInfo

use std::collections::BTreeMap;

use tide_document::{Block, BlockKind, Document, TableAlign};
use tide_render_model::Line;
use tide_types::{ByteOffset, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

use crate::LayoutOptions;
use crate::rendered::rendered_lines;
use crate::source_lines::source_lines;
use crate::spans::{StyledGrapheme, grapheme_width, point_span, spans_from_styled, style_name};

/// Smallest content width a column may shrink to before the grid is
/// abandoned for the cell-per-line fallback.
pub(crate) const MIN_COL_WIDTH: usize = 3;

/// Whether `block` participates in a table group (a table cell by kind or
/// by carrying cell metadata).
pub(crate) fn is_table_cell(block: &Block) -> bool {
    matches!(block.kind, BlockKind::TableCell) || block.table_cell.is_some()
}

/// Display width of a cell's text: the sum of per-grapheme widths
/// over `block.text`, tabs counting `tab_width` (see module docs for
/// why this raw sum, not the whitespace-collapsed rendered width).
pub(crate) fn cell_text_width(block: &Block, tab_width: usize) -> usize {
    block
        .text
        .graphemes(true)
        .map(|grapheme| {
            if grapheme == "\t" {
                tab_width.max(1)
            } else {
                grapheme_width(grapheme)
            }
        })
        .sum()
}

/// Per-block table column widths, parallel to `document.blocks` (`None`
/// for non-cells), for the cell-per-line fallback path.
///
/// Cells group by `table_id`/`column` from [`TableCellInfo`]
/// (identity, not adjacency, so adjacent tables never merge). Cells
/// without [`TableCellInfo`] fall back to table `0`, column `0`, as
/// before; `layout()` keeps such runs entirely on this path.
///
/// [`TableCellInfo`]: tide_document::TableCellInfo
pub(crate) fn table_column_widths(document: &Document, tab_width: usize) -> Vec<Option<usize>> {
    let mut widths: Vec<Option<usize>> = vec![None; document.blocks.len()];
    // (table_id, column) -> widest measured cell in that column.
    let mut by_table_column: BTreeMap<(u32, usize), usize> = BTreeMap::new();
    for block in &document.blocks {
        if !is_table_cell(block) {
            continue;
        }
        let (table_id, column) = block
            .table_cell
            .map_or((0, 0), |info| (info.table_id, info.column));
        let entry = by_table_column.entry((table_id, column)).or_insert(0);
        *entry = (*entry).max(cell_text_width(block, tab_width));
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

/// Splits `amount` alignment padding into `(left, right)`: right
/// alignment pads on the left, centre splits with the smaller half
/// on the left (`amount / 2`), left/none pads on the right.
fn alignment_split(amount: usize, align: TableAlign) -> (usize, usize) {
    match align {
        TableAlign::Right => (amount, 0),
        TableAlign::Center => (amount / 2, amount - amount / 2),
        TableAlign::Left | TableAlign::None => (0, amount),
    }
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
    let (left, right) = alignment_split(amount, pad.align);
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

/// Style for synthetic padding inside a cell: header cells pad in
/// `"table_header"`, other cells in their body style (mirrors the
/// fallback style [`rendered_lines`] uses for table cells).
fn pad_style_for(block: &Block) -> String {
    if block.table_cell.is_some_and(|info| info.header) {
        "table_header".to_owned()
    } else {
        style_name(&block.kind)
    }
}

/// Display width (terminal cells) of a laid-out line.
fn line_display_width(line: &Line) -> usize {
    line.text().graphemes(true).map(grapheme_width).sum()
}

/// End source of a line's last mapped grapheme, or `fallback` when
/// the line carries no mapped grapheme (e.g. an empty cell line).
fn line_end_source(line: &Line, fallback: ByteOffset) -> ByteOffset {
    line.spans
        .iter()
        .rev()
        .find_map(|span| span.grapheme_sources.last())
        .map_or(fallback, |range| range.end)
}

/// Pads one physical cell line to `width` per `align`. The synthetic
/// padding spaces are point-range spans at that line's end source
/// (the cell's source end for a line with no mapped graphemes).
fn align_pad_line(
    mut line: Line,
    block: &Block,
    width: usize,
    align: TableAlign,
    pad_style: &str,
) -> Line {
    let amount = width.saturating_sub(line_display_width(&line));
    if amount == 0 {
        return line;
    }
    let (left, right) = alignment_split(amount, align);
    let at = line_end_source(&line, block.source.end);
    if right > 0 {
        line.spans
            .push(point_span(&" ".repeat(right), pad_style, at));
    }
    if left > 0 {
        line.spans
            .insert(0, point_span(&" ".repeat(left), pad_style, at));
    }
    line
}

/// Hard-wraps already-laid-out source lines to `width` cells by
/// grapheme, preserving every grapheme's styles, destination and
/// source (tabs are already expanded by [`source_lines`]). A single
/// grapheme wider than `width` stays on its own line (it cannot be
/// split without losing its source).
fn wrap_source_lines(
    lines: Vec<Line>,
    width: usize,
    block: &Block,
    tab_width: usize,
    empty_style: &str,
) -> Vec<Line> {
    let mut out = Vec::new();
    for line in lines {
        if line.is_empty() {
            out.push(line);
            continue;
        }
        let mut flat: Vec<StyledGrapheme> = Vec::new();
        for span in line.spans {
            let mut sources = span.grapheme_sources.iter();
            for grapheme in span.text.graphemes(true) {
                let source = sources
                    .next()
                    .unwrap_or(SourceRange::point(block.source.start));
                flat.push(StyledGrapheme {
                    text: grapheme.to_owned(),
                    styles: span.styles.clone(),
                    source,
                    destination: span.destination.clone(),
                    // Wrap/split rebuild: explicit colours copy over
                    // so every fragment keeps them.
                    fg: span.fg,
                    bg: span.bg,
                    bold: span.bold,
                });
            }
        }
        let mut chunk: Vec<StyledGrapheme> = Vec::new();
        let mut chunk_width = 0usize;
        for entry in flat {
            let entry_width = grapheme_width(&entry.text);
            if !chunk.is_empty() && chunk_width + entry_width > width {
                out.push(Line::with_spans(spans_from_styled(
                    std::mem::take(&mut chunk),
                    tab_width,
                    empty_style,
                )));
                chunk_width = 0;
            }
            chunk_width += entry_width;
            chunk.push(entry);
        }
        if !chunk.is_empty() {
            out.push(Line::with_spans(spans_from_styled(
                chunk,
                tab_width,
                empty_style,
            )));
        }
    }
    if out.is_empty() {
        out.push(Line::new());
    }
    out
}

/// The physical lines of one cell at column `width`, alignment-padded:
/// revealed source lines (hard-wrapped to hold the grid) when the
/// cursor is inside the cell and reveal is active, otherwise the
/// rendered lines wrapped at `width` with no quote prefix (the grid
/// draws quote bars itself, outside the borders).
fn cell_physical_lines(
    block: &Block,
    width: usize,
    source: &str,
    cursor: Option<ByteOffset>,
    opts: &LayoutOptions,
) -> Vec<Line> {
    let align = block.table_cell.map_or(TableAlign::None, |info| info.align);
    let inside = cursor.is_some_and(|c| block.source.contains(c));
    let raw_lines = if opts.reveal_active_block && inside {
        let style = style_name(&block.kind);
        let revealed = source_lines(block, source, &style, opts.tab_width);
        wrap_source_lines(revealed, width, block, opts.tab_width, &style)
    } else {
        let mut cell_opts = opts.clone();
        cell_opts.width = width.max(1);
        rendered_lines(block, &cell_opts, None, true)
    };
    let pad_style = pad_style_for(block);
    raw_lines
        .into_iter()
        .map(|line| align_pad_line(line, block, width, align, &pad_style))
        .collect()
}

/// Total width of a grid line: the leading `│`, per column
/// `space + w_i + space + │`, plus the quote bars.
pub(crate) fn grid_total_width(widths: &[usize], bars_width: usize) -> usize {
    widths.iter().fold(bars_width.saturating_add(1), |acc, w| {
        acc.saturating_add(w.saturating_add(3))
    })
}

/// One border line: optional quote bars, then the corner/joins with
/// `"─" × (w_i + 2)` runs, every grapheme a point at `at` (the first
/// cell's source start) in `"table_border"` (bars in `"quote_bar"`).
fn border_line(
    bars: &str,
    widths: &[usize],
    left: &str,
    join: &str,
    right: &str,
    at: ByteOffset,
) -> Line {
    let mut text = String::from(left);
    for (i, w) in widths.iter().enumerate() {
        if i > 0 {
            text.push_str(join);
        }
        text.push_str(&"─".repeat(w + 2));
    }
    text.push_str(right);
    let mut spans = Vec::new();
    if !bars.is_empty() {
        spans.push(point_span(bars, "quote_bar", at));
    }
    spans.push(point_span(&text, "table_border", at));
    Line::with_spans(spans)
}

/// Lays out one table (a consecutive run of cells sharing a
/// `table_id`, all carrying [`TableCellInfo`]) as a bordered grid.
/// Returns `None` when the grid cannot fit even at
/// [`MIN_COL_WIDTH`] per column; the caller then degrades the table
/// to the cell-per-line fallback. Missing cells in a short row are
/// emitted as blank columns so the borders always line up.
///
/// [`TableCellInfo`]: tide_document::TableCellInfo
pub(crate) fn table_grid_lines(
    blocks: &[&Block],
    source: &str,
    cursor: Option<ByteOffset>,
    opts: &LayoutOptions,
) -> Option<Vec<Line>> {
    if blocks.is_empty() || blocks.iter().any(|block| block.table_cell.is_none()) {
        return None;
    }
    let first_start = blocks[0].source.start;
    // Quote bars: one context for the whole table (parser-stamped
    // cells agree); the deepest stamp wins defensively.
    let quote_level = blocks
        .iter()
        .map(|block| block.quote_level)
        .max()
        .unwrap_or(0);
    let bars = "│ ".repeat(usize::from(quote_level));
    let bars_width: usize = bars.graphemes(true).map(grapheme_width).sum();

    // Rows by row index, columns by column; first cell wins a
    // duplicated (row, column) slot.
    let mut rows: BTreeMap<u32, BTreeMap<usize, &Block>> = BTreeMap::new();
    let mut column_count = 0usize;
    for block in blocks.iter().copied() {
        let info = block.table_cell?;
        column_count = column_count.max(info.column + 1);
        rows.entry(info.row)
            .or_default()
            .entry(info.column)
            .or_insert(block);
    }
    if column_count == 0 {
        return None;
    }

    // Natural widths, then shrink-to-fit (widest first, ties
    // leftmost) down to MIN_COL_WIDTH.
    let mut widths = vec![0usize; column_count];
    for row in rows.values() {
        for (column, block) in row {
            widths[*column] = widths[*column].max(cell_text_width(block, opts.tab_width));
        }
    }
    let available = opts.width.max(1);
    while grid_total_width(&widths, bars_width) > available {
        let mut candidate: Option<usize> = None;
        for (idx, &w) in widths.iter().enumerate() {
            if w <= MIN_COL_WIDTH {
                continue;
            }
            match candidate {
                Some(current) if widths[current] >= w => {}
                _ => candidate = Some(idx),
            }
        }
        let Some(idx) = candidate else { break };
        widths[idx] -= 1;
    }
    if grid_total_width(&widths, bars_width) > available {
        return None;
    }

    let has_header = rows.get(&0).is_some_and(|row| {
        row.values()
            .any(|block| block.table_cell.is_some_and(|info| info.header))
    });

    // Physical (wrapped, alignment-padded) lines per cell.
    let mut cell_lines: BTreeMap<(u32, usize), Vec<Line>> = BTreeMap::new();
    for (row_idx, row) in &rows {
        for (column, block) in row {
            cell_lines.insert(
                (*row_idx, *column),
                cell_physical_lines(block, widths[*column], source, cursor, opts),
            );
        }
    }

    let mut out = Vec::new();
    out.push(border_line(&bars, &widths, "┌", "┬", "┐", first_start));
    for (row_idx, row) in &rows {
        let row_first_start = row
            .values()
            .next()
            .map_or(first_start, |block| block.source.start);
        let height = (0..column_count)
            .map(|column| {
                cell_lines
                    .get(&(*row_idx, column))
                    .map_or(0, |lines| lines.len())
            })
            .max()
            .unwrap_or(0)
            .max(1);
        for physical in 0..height {
            let mut spans = Vec::new();
            if !bars.is_empty() {
                spans.push(point_span(&bars, "quote_bar", first_start));
            }
            spans.push(point_span("│", "table_border", first_start));
            for (column, &w) in widths.iter().enumerate() {
                spans.push(point_span(" ", "table_border", first_start));
                match row.get(&column) {
                    Some(block) => {
                        let pad_style = pad_style_for(block);
                        let lines = cell_lines.get(&(*row_idx, column));
                        match lines.and_then(|lines| lines.get(physical)) {
                            Some(line) => spans.extend(line.spans.iter().cloned()),
                            None => {
                                spans.push(point_span(&" ".repeat(w), &pad_style, block.source.end))
                            }
                        }
                    }
                    None => spans.push(point_span(&" ".repeat(w), "table", row_first_start)),
                }
                spans.push(point_span(" │", "table_border", first_start));
            }
            out.push(Line::with_spans(spans));
        }
        if *row_idx == 0 && has_header {
            out.push(border_line(&bars, &widths, "├", "┼", "┤", first_start));
        }
    }
    out.push(border_line(&bars, &widths, "└", "┴", "┘", first_start));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tide_document::TableCellInfo;
    use tide_types::{ByteOffset, Revision, SourceRange};

    fn info(
        header: bool,
        align: TableAlign,
        column: usize,
        table_id: u32,
        row: u32,
    ) -> TableCellInfo {
        TableCellInfo {
            header,
            align,
            column,
            table_id,
            row,
        }
    }

    /// Hand-built cell whose text sits at byte `start` of its source
    /// (ASCII fixtures only: one byte per grapheme in these tests).
    fn make_cell(start: usize, text: &str, info: TableCellInfo) -> Block {
        let mut block = Block::new(
            BlockKind::TableCell,
            SourceRange {
                start: ByteOffset(start),
                end: ByteOffset(start + text.len()),
            },
        );
        block.text = text.to_owned();
        block.grapheme_sources = text
            .graphemes(true)
            .enumerate()
            .map(|(i, grapheme)| SourceRange {
                start: ByteOffset(start + i),
                end: ByteOffset(start + i + grapheme.len()),
            })
            .collect();
        block.table_cell = Some(info);
        block
    }

    fn layout_doc(
        source: &str,
        blocks: Vec<Block>,
        cursor: Option<usize>,
        width: usize,
    ) -> tide_render_model::RenderModel {
        let mut opts = LayoutOptions::new(width);
        opts.reveal_active_block = cursor.is_some();
        let doc = Document {
            revision: Revision::INITIAL,
            blocks,
        };
        crate::layout(&doc, source, cursor, opts)
    }

    fn texts(model: &tide_render_model::RenderModel) -> Vec<String> {
        model.lines.iter().map(|line| line.text()).collect()
    }

    fn border(width: usize) -> String {
        "─".repeat(width)
    }

    #[test]
    fn adjacent_distinct_tables_render_two_separate_grids() {
        // Two 1-column tables back to back (consecutive cell blocks,
        // different table_ids): each gets its own bordered grid,
        // separated by the ordinary blank block separator.
        let source = "A 1 B 2";
        let a = source.find('A').expect("A offset");
        let one = source.find('1').expect("1 offset");
        let b = source.find('B').expect("B offset");
        let two = source.find('2').expect("2 offset");
        let model = layout_doc(
            source,
            vec![
                make_cell(a, "A", info(true, TableAlign::None, 0, 0, 0)),
                make_cell(one, "1", info(false, TableAlign::None, 0, 0, 1)),
                make_cell(b, "B", info(true, TableAlign::None, 0, 1, 0)),
                make_cell(two, "2", info(false, TableAlign::None, 0, 1, 1)),
            ],
            None,
            40,
        );
        let grid = |head: &str, body: &str| {
            vec![
                format!("┌{}┐", border(3)),
                format!("│ {head} │"),
                format!("├{}┤", border(3)),
                format!("│ {body} │"),
                format!("└{}┘", border(3)),
            ]
        };
        let mut expected = grid("A", "1");
        expected.push(String::new());
        expected.extend(grid("B", "2"));
        assert_eq!(texts(&model), expected, "{model:?}");
    }

    #[test]
    fn reveal_cursor_in_one_cell_shows_source_and_grid_holds() {
        // The bold body cell's source is `**bold**` (8 cells) in a
        // column measured from its plain text (4 cells): revealed, it
        // hard-wraps inside the grid and the sibling cell pads to the
        // same row height. Borders stay intact.
        let source = "| H1 | H2 |\n|---|---|\n| **bold** | x |\n";
        let h1 = source.find("H1").expect("H1 offset");
        let h2 = source.find("H2").expect("H2 offset");
        let bold_start = source.find("bold").expect("bold offset");
        let x = source.rfind('x').expect("x offset");
        let mut bold_cell = make_cell(bold_start, "bold", info(false, TableAlign::None, 0, 0, 1));
        bold_cell.source.start = ByteOffset(bold_start - 2);
        bold_cell.source.end = ByteOffset(bold_start + "bold**".len());
        let cursor = bold_start + 1; // inside `**bold**`
        let model = layout_doc(
            source,
            vec![
                make_cell(h1, "H1", info(true, TableAlign::None, 0, 0, 0)),
                make_cell(h2, "H2", info(true, TableAlign::None, 1, 0, 0)),
                bold_cell,
                make_cell(x, "x", info(false, TableAlign::None, 1, 0, 1)),
            ],
            Some(cursor),
            40,
        );
        // Column widths 4 ("bold") and 2 ("H2"): total 1 + 7 + 5 = 13.
        assert_eq!(
            texts(&model),
            vec![
                format!("┌{}┬{}┐", border(6), border(4)),
                format!("│ {:<4} │ {:<2} │", "H1", "H2"),
                format!("├{}┼{}┤", border(6), border(4)),
                format!("│ {} │ {:<2} │", "**bo", "x"),
                format!("│ {} │ {:<2} │", "ld**", ""),
                format!("└{}┴{}┘", border(6), border(4)),
            ],
            "{model:?}"
        );
        // The revealed graphemes keep their exact source bytes.
        let bold_at = source.find("**bold**").expect("markup offset");
        let first = model.lines[3]
            .spans
            .iter()
            .find(|span| span.text.contains("**bo"))
            .expect("revealed chunk");
        assert_eq!(
            first.grapheme_sources.first().expect("first source").start,
            ByteOffset(bold_at)
        );
    }

    #[test]
    fn quote_bars_prepend_every_grid_line_and_count_toward_width() {
        let source = "A B";
        let a = source.find('A').expect("A offset");
        let b = source.find('B').expect("B offset");
        let mut cells = vec![
            make_cell(a, "A", info(false, TableAlign::None, 0, 0, 0)),
            make_cell(b, "B", info(false, TableAlign::None, 1, 0, 0)),
        ];
        for cell in &mut cells {
            cell.quote_level = 1;
        }
        // Bars (2 cells) + grid (1 + 4 + 4 = 9) = 11 cells per line.
        let model = layout_doc(source, cells.clone(), None, 40);
        assert_eq!(
            texts(&model),
            vec![
                format!("│ ┌{}┬{}┐", border(3), border(3)),
                "│ │ A │ B │".to_owned(),
                format!("│ └{}┴{}┘", border(3), border(3)),
            ],
            "{model:?}"
        );
        assert!(
            model
                .lines
                .iter()
                .all(|line| line.spans[0].style == "quote_bar"),
            "{model:?}"
        );

        // At width 10 the bars alone push the minimum grid (11) over
        // budget: the table degrades to cell-per-line (no borders),
        // which keeps its own per-cell quote bars.
        let narrow = layout_doc(source, cells, None, 10);
        let joined = texts(&narrow).concat();
        assert!(!joined.contains('┌'), "{narrow:?}");
        assert_eq!(
            texts(&narrow),
            vec!["│ A".to_owned(), String::new(), "│ B".to_owned()]
        );
    }

    #[test]
    fn missing_cell_info_keeps_cell_per_line_fallback_for_whole_run() {
        let source = "A B";
        let a = source.find('A').expect("A offset");
        let b = source.find('B').expect("B offset");
        let mut first = make_cell(a, "A", info(false, TableAlign::None, 0, 0, 0));
        let mut second = make_cell(b, "B", info(false, TableAlign::None, 1, 0, 0));
        first.table_cell = None;
        second.table_cell = None;
        let model = layout_doc(source, vec![first, second], None, 40);
        assert_eq!(
            texts(&model),
            vec!["A".to_owned(), String::new(), "B".to_owned()],
            "{model:?}"
        );
    }

    #[test]
    fn alignment_left_center_right_padding_is_visible() {
        let source = "L C R aaaa bbbb cccc";
        let at = |needle: &str| source.find(needle).expect("cell offset");
        let model = layout_doc(
            source,
            vec![
                make_cell(at("L"), "L", info(true, TableAlign::Left, 0, 0, 0)),
                make_cell(at("C"), "C", info(true, TableAlign::Center, 1, 0, 0)),
                make_cell(at("R"), "R", info(true, TableAlign::Right, 2, 0, 0)),
                make_cell(at("aaaa"), "aaaa", info(false, TableAlign::Left, 0, 0, 1)),
                make_cell(at("bbbb"), "bbbb", info(false, TableAlign::Center, 1, 0, 1)),
                make_cell(at("cccc"), "cccc", info(false, TableAlign::Right, 2, 0, 1)),
            ],
            None,
            80,
        );
        // Each column is 4 wide (total 1 + 3 × 7 = 22).
        assert_eq!(
            texts(&model),
            vec![
                format!("┌{}┬{}┬{}┐", border(6), border(6), border(6)),
                format!("│ {:<4} │ {:^4} │ {:>4} │", "L", "C", "R"),
                format!("├{}┼{}┼{}┤", border(6), border(6), border(6)),
                "│ aaaa │ bbbb │ cccc │".to_owned(),
                format!("└{}┴{}┴{}┘", border(6), border(6), border(6)),
            ],
            "{model:?}"
        );
    }
}
