//! Source -> cell lookups: [`position_of_source`] and its snapping
//! variant [`position_of_source_snapped`]. Widths are terminal cells
//! measured exactly as layout measures them (see [`crate::lookup`]).
//!
//! The per-line helpers below are the single-line slices of the
//! linear scans; the indexed lookup in [`crate::index`] reuses them
//! for its candidate line(s) so indexed and linear results cannot
//! drift apart in how a line is interpreted.

use tide_render_model::RenderModel;
use tide_types::ByteOffset;
use unicode_segmentation::UnicodeSegmentation;

use crate::{CellPosition, grapheme_width};

/// Exact position within one line: the first grapheme whose source
/// contains `byte` (end inclusive for zero-length point sources, so
/// a cursor at a point sits before that grapheme), or — failing
/// that — the end-of-line position when `byte` is exactly the end
/// of the line's last mapped grapheme. This is precisely the part
/// of [`position_of_source`] attributable to a single line, in the
/// same order (grapheme scan first, end-of-line check second).
///
/// `line_index` is a *slice* index into `model.lines`; the returned
/// [`CellPosition::line`] is absolute (`line_offset + line_index`),
/// so windowed models report the same absolute lines a full model
/// would (windowed-layout §3.2).
pub(crate) fn exact_position_in_line(
    model: &RenderModel,
    line_index: usize,
    byte: usize,
) -> Option<CellPosition> {
    let line = model.lines.get(line_index)?;
    let absolute_line = model.line_offset.saturating_add(line_index);
    let byte = ByteOffset(byte);
    let mut column = 0usize;
    for span in &line.spans {
        let mut sources = span.grapheme_sources.iter();
        for grapheme in span.text.graphemes(true) {
            let width = grapheme_width(grapheme);
            let Some(source) = sources.next() else {
                // Sourceless graphemes still occupy cells.
                column += width;
                continue;
            };
            if byte >= source.start && byte < source.end {
                return Some(CellPosition {
                    line: absolute_line,
                    column,
                });
            }
            if byte == source.end && source.start == source.end {
                return Some(CellPosition {
                    line: absolute_line,
                    column,
                });
            }
            column += width;
        }
    }
    // Cursor exactly at the end of the line's last grapheme.
    let last_end = line
        .spans
        .iter()
        .flat_map(|s| s.grapheme_sources.iter())
        .last()
        .map(|r| r.end);
    if last_end == Some(byte) {
        return Some(CellPosition {
            line: absolute_line,
            column,
        });
    }
    None
}

/// First position strictly after `byte` within one line: the first
/// grapheme whose source starts after `byte`, with the columns of
/// any preceding (including sourceless) graphemes accounted. This
/// is precisely the per-line step of the snapping half of
/// [`position_of_source_snapped`]. `line_index` is a slice index;
/// the returned line is absolute (see [`exact_position_in_line`]).
pub(crate) fn first_position_after_in_line(
    model: &RenderModel,
    line_index: usize,
    byte: usize,
) -> Option<CellPosition> {
    let line = model.lines.get(line_index)?;
    let absolute_line = model.line_offset.saturating_add(line_index);
    let byte = ByteOffset(byte);
    let mut column = 0usize;
    for span in &line.spans {
        let mut sources = span.grapheme_sources.iter();
        for grapheme in span.text.graphemes(true) {
            let width = grapheme_width(grapheme);
            let Some(source) = sources.next() else {
                // Sourceless graphemes still occupy cells.
                column += width;
                continue;
            };
            if source.start > byte {
                return Some(CellPosition {
                    line: absolute_line,
                    column,
                });
            }
            column += width;
        }
    }
    None
}

/// Visual position of source byte `byte`, if the model covers it.
///
/// Finds the first grapheme whose source range contains `byte` (end
/// inclusive, so a cursor at a grapheme boundary sits before that grapheme).
/// The returned line is absolute in a windowed model (see
/// [`exact_position_in_line`]); bytes whose graphemes are outside the
/// materialized slice return `None`.
#[must_use]
pub fn position_of_source(model: &RenderModel, byte: usize) -> Option<CellPosition> {
    for line_index in 0..model.lines.len() {
        if let Some(position) = exact_position_in_line(model, line_index, byte) {
            return Some(position);
        }
    }
    None
}

/// Visual position for source byte `byte`, snapping forward over gaps.
///
/// [`position_of_source`] returns `None` for bytes that belong to no
/// grapheme — markup delimiters in rendered mode (the `**` around bold),
/// or the newline bytes between blocks. This variant instead returns the
/// position of the first grapheme starting *after* `byte` (the cursor's
/// resting place when it sits on such a byte), or `None` only when no
/// grapheme follows (past the end of the document / empty model).
/// Bytes inside a grapheme resolve exactly as in [`position_of_source`].
///
/// In a windowed model the scan is over the materialized slice
/// only: a byte in an unmaterialized unit snaps to the next
/// materialized grapheme after it (the linear semantics applied to
/// the slice), which is not its true cursor position. Callers must
/// materialize the byte's unit first when an exact position is
/// required (windowed-layout §3.2; the app mandates the cursor
/// unit before querying).
#[must_use]
pub fn position_of_source_snapped(model: &RenderModel, byte: usize) -> Option<CellPosition> {
    if let Some(pos) = position_of_source(model, byte) {
        return Some(pos);
    }
    for line_index in 0..model.lines.len() {
        if let Some(position) = first_position_after_in_line(model, line_index, byte) {
            return Some(position);
        }
    }
    None
}
