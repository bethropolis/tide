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

/// Slice index of absolute `line` in `model`, if the model's
/// materialized slice covers it (`line_offset <= line <
/// line_offset + lines.len()`).
///
/// `CellPosition::line` is absolute everywhere in this crate
/// (windowed-layout §3.2); the models' `lines` vec is indexed by
/// slice position, so every cell->source lookup translates through
/// this. Full models (`line_offset == 0`) translate identically.
fn slice_index_of(model: &RenderModel, line: usize) -> Option<usize> {
    line.checked_sub(model.line_offset)
        .filter(|slice_index| *slice_index < model.lines.len())
}

/// Whether `model` is a windowed slice rather than a full model:
/// materialization starts after line 0, or the stored virtual
/// total extends beyond (or falls short of) the slice end. A
/// hand-built model with `line_offset == 0` and no stored total
/// (fields at their defaults) is a full model, preserving the
/// pre-windowing clamp behaviour of [`source_at_clamped`].
fn is_windowed(model: &RenderModel) -> bool {
    let slice_end = model.line_offset.saturating_add(model.lines.len());
    model.line_offset != 0
        || (model.virtual_line_count != 0 && model.virtual_line_count != slice_end)
}

/// Source byte offset at visual `position`, if the model covers it.
///
/// Returns the raw byte offset (`usize`): this is the crate's public
/// boundary with callers holding plain cursor offsets; internally the
/// typed [`ByteOffset`] from the grapheme source is carried and only
/// unwrapped here (`.get()`), never conflated with a cell column.
///
/// `position.line` is absolute: in a windowed model it is translated
/// through [`RenderModel::line_offset`](tide_render_model::RenderModel::line_offset),
/// and lines outside the materialized slice return `None`.
///
/// Columns inside a wide grapheme resolve to that grapheme's start; columns
/// past the end of a line resolve to the end of its last grapheme.
#[must_use]
pub fn source_at(model: &RenderModel, position: CellPosition) -> Option<usize> {
    let line = model.lines.get(slice_index_of(model, position.line)?)?;
    let mut column = 0usize;
    let mut last_end: Option<ByteOffset> = None;
    for span in &line.spans {
        let mut sources = span.grapheme_sources.iter();
        for grapheme in span.text.graphemes(true) {
            let width = grapheme_width(grapheme);
            let Some(source) = sources.next() else {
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
/// Like [`source_at`] (including the absolute-line translation in a
/// windowed model), columns inside a wide grapheme resolve to that
/// grapheme; unlike it, columns past the end of a line return `None`
/// instead of the last grapheme's end, and the returned range is the
/// grapheme's own range rather than just its start byte.
#[must_use]
pub fn source_range_at(
    model: &RenderModel,
    position: CellPosition,
) -> Option<tide_types::SourceRange> {
    let line = model.lines.get(slice_index_of(model, position.line)?)?;
    let mut column = 0usize;
    for span in &line.spans {
        let mut sources = span.grapheme_sources.iter();
        for grapheme in span.text.graphemes(true) {
            let width = grapheme_width(grapheme);
            // Skip (but account the cells of) a grapheme whose span
            // carries no source for it, instead of abandoning the line.
            let Some(source) = sources.next() else {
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
///
/// Windowed models are the exception (windowed-layout §3.2): a line
/// outside the materialized slice
/// (`[line_offset, line_offset + lines.len())`) returns `None`
/// instead of folding into the slice — a pointer can only name
/// visible (materialized) rows, so an out-of-slice hit is a stale
/// coordinate that must not silently land on the slice's edge line.
/// Full models keep the legacy clamp-to-last-line behaviour above
/// (covered by the pre-existing pointer-overshoot test).
#[must_use]
pub fn source_at_clamped(model: &RenderModel, position: CellPosition) -> Option<usize> {
    let last_slice_index = model.lines.len().checked_sub(1)?;
    if is_windowed(model) {
        // No clamping into (or out of) the slice: outside is `None`.
        let slice_index = slice_index_of(model, position.line)?;
        return clamped_within_slice(model, slice_index, position.column);
    }
    let slice_index = position
        .line
        .saturating_sub(model.line_offset)
        .min(last_slice_index);
    clamped_within_slice(model, slice_index, position.column)
}

/// Clamping lookup restricted to slice indexes inside the model:
/// `source_at` on slice line `slice_index`, falling back (for empty
/// visual lines) to the nearest preceding grapheme end *within the
/// slice*, else the next grapheme start within the slice.
fn clamped_within_slice(model: &RenderModel, slice_index: usize, column: usize) -> Option<usize> {
    if let Some(byte) = source_at(
        model,
        CellPosition {
            line: model.line_offset.saturating_add(slice_index),
            column,
        },
    ) {
        return Some(byte);
    }
    // Empty visual line: nearest preceding grapheme end, else the next
    // grapheme's start.
    for line in model.lines[..=slice_index].iter().rev() {
        if let Some(last) = line
            .spans
            .iter()
            .flat_map(|s| s.grapheme_sources.iter())
            .last()
        {
            return Some(last.end.get());
        }
    }
    for line in &model.lines[slice_index + 1..] {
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
