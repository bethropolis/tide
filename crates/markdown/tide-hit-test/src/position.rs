//! Source -> cell lookups: [`position_of_source`] and its snapping
//! variant [`position_of_source_snapped`]. Widths are terminal cells
//! measured exactly as layout measures them (see [`crate::lookup`]).

use tide_render_model::RenderModel;
use tide_types::ByteOffset;
use unicode_segmentation::UnicodeSegmentation;

use crate::{CellPosition, grapheme_width};

/// Visual position of source byte `byte`, if the model covers it.
///
/// Finds the first grapheme whose source range contains `byte` (end
/// inclusive, so a cursor at a grapheme boundary sits before that grapheme).
#[must_use]
pub fn position_of_source(model: &RenderModel, byte: usize) -> Option<CellPosition> {
    let byte = ByteOffset(byte);
    for (line_index, line) in model.lines.iter().enumerate() {
        let mut column = 0usize;
        for span in &line.spans {
            for (i, grapheme) in span.text.graphemes(true).enumerate() {
                let width = grapheme_width(grapheme);
                let Some(source) = span.grapheme_sources.get(i).copied() else {
                    // Sourceless graphemes still occupy cells.
                    column += width;
                    continue;
                };
                if byte >= source.start && byte < source.end {
                    return Some(CellPosition {
                        line: line_index,
                        column,
                    });
                }
                if byte == source.end && source.start == source.end {
                    return Some(CellPosition {
                        line: line_index,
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
                line: line_index,
                column,
            });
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
#[must_use]
pub fn position_of_source_snapped(model: &RenderModel, byte: usize) -> Option<CellPosition> {
    let byte = ByteOffset(byte);
    if let Some(pos) = position_of_source(model, byte.get()) {
        return Some(pos);
    }
    for (line_index, line) in model.lines.iter().enumerate() {
        let mut column = 0usize;
        for span in &line.spans {
            for (i, grapheme) in span.text.graphemes(true).enumerate() {
                let width = grapheme_width(grapheme);
                let Some(source) = span.grapheme_sources.get(i).copied() else {
                    // Sourceless graphemes still occupy cells.
                    column += width;
                    continue;
                };
                if source.start > byte {
                    return Some(CellPosition {
                        line: line_index,
                        column,
                    });
                }
                column += width;
            }
        }
    }
    None
}
