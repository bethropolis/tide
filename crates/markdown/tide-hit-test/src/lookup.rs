//! Cell -> source lookups: [`source_at`], [`source_range_at`], and
//! the pointer-friendly [`source_at_clamped`].
//!
//! Widths are terminal cells measured exactly as layout measures them
//! (per-grapheme [`crate::grapheme_width`], no `max(1)` floor): a
//! zero-width grapheme (e.g. a standalone combining mark) occupies no
//! cell, so cell->source lookup can never land on it and
//! source->cell lookup places it at the following grapheme's column.
//! Previously a `max(1)` floor here disagreed with layout by one cell
//! per zero-width grapheme.

use tide_render_model::RenderModel;
use tide_types::ByteOffset;
use unicode_segmentation::UnicodeSegmentation;

use crate::{CellPosition, grapheme_width};

/// Source byte offset at visual `position`, if the model covers it.
///
/// Returns the raw byte offset (`usize`): this is the crate's public
/// boundary with callers holding plain cursor offsets; internally the
/// typed [`ByteOffset`] from the grapheme source is carried and only
/// unwrapped here (`.get()`), never conflated with a cell column.
///
/// Columns inside a wide grapheme resolve to that grapheme's start; columns
/// past the end of a line resolve to the end of its last grapheme.
#[must_use]
pub fn source_at(model: &RenderModel, position: CellPosition) -> Option<usize> {
    let line = model.lines.get(position.line)?;
    let mut column = 0usize;
    let mut last_end: Option<ByteOffset> = None;
    for span in &line.spans {
        for (i, grapheme) in span.text.graphemes(true).enumerate() {
            let width = grapheme_width(grapheme);
            let Some(source) = span.grapheme_sources.get(i).copied() else {
                // A grapheme without a source still occupies its cells;
                // advance past it so later graphemes keep their columns.
                column += width;
                continue;
            };
            if position.column >= column && position.column < column + width {
                return Some(source.start.get());
            }
            column += width;
            last_end = Some(source.end);
        }
    }
    last_end.map(ByteOffset::get)
}

/// Full source range of the grapheme under `position`, if any.
///
/// Like [`source_at`], columns inside a wide grapheme resolve to that
/// grapheme; unlike it, columns past the end of a line return `None`
/// instead of the last grapheme's end, and the returned range is the
/// grapheme's own range rather than just its start byte.
#[must_use]
pub fn source_range_at(
    model: &RenderModel,
    position: CellPosition,
) -> Option<tide_types::SourceRange> {
    let line = model.lines.get(position.line)?;
    let mut column = 0usize;
    for span in &line.spans {
        for (i, grapheme) in span.text.graphemes(true).enumerate() {
            let width = grapheme_width(grapheme);
            // Skip (but account the cells of) a grapheme whose span
            // carries no source for it, instead of abandoning the line.
            let Some(source) = span.grapheme_sources.get(i).copied() else {
                column += width;
                continue;
            };
            if position.column >= column && position.column < column + width {
                return Some(source);
            }
            column += width;
        }
    }
    None
}

/// Source byte offset at `position`, clamping out-of-range coordinates.
///
/// The clamped counterpart of [`source_at`] for pointer input: a line past
/// the end resolves against the last visual line, a column past the end
/// of a line resolves to the end of its last grapheme, and a hit on an
/// empty visual line (e.g. the blank separator between blocks) resolves
/// to the end of the nearest preceding line with graphemes, or the first
/// following grapheme if there is none. `None` only for an empty model.
#[must_use]
pub fn source_at_clamped(model: &RenderModel, position: CellPosition) -> Option<usize> {
    let last_line = model.lines.len().checked_sub(1)?;
    let line_index = position.line.min(last_line);
    if let Some(byte) = source_at(
        model,
        CellPosition {
            line: line_index,
            column: position.column,
        },
    ) {
        return Some(byte);
    }
    // Empty visual line: nearest preceding grapheme end, else the next
    // grapheme's start.
    for line in model.lines[..=line_index].iter().rev() {
        if let Some(last) = line
            .spans
            .iter()
            .flat_map(|s| s.grapheme_sources.iter())
            .last()
        {
            return Some(last.end.get());
        }
    }
    for line in &model.lines[line_index + 1..] {
        if let Some(first) = line
            .spans
            .iter()
            .flat_map(|s| s.grapheme_sources.iter())
            .next()
        {
            return Some(first.start.get());
        }
    }
    None
}
