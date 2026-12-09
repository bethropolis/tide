//! Maps visual positions and interactions back to document/source positions.
//!
//! Screen positions are terminal cell `(line, column)` pairs; this crate is
//! the only place they are converted into source byte offsets, using the
//! per-grapheme source mapping carried by the render model.

use tide_render_model::RenderModel;
use tide_text::char_display_width;
use unicode_segmentation::UnicodeSegmentation;

/// A position in terminal cells: zero-based visual line and column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellPosition {
    /// Visual line index.
    pub line: usize,
    /// Terminal cell column.
    pub column: usize,
}

fn grapheme_width(grapheme: &str) -> usize {
    grapheme.chars().map(char_display_width).sum()
}

/// Source byte offset at visual `position`, if the model covers it.
///
/// Columns inside a wide grapheme resolve to that grapheme's start; columns
/// past the end of a line resolve to the end of its last grapheme.
#[must_use]
pub fn source_at(model: &RenderModel, position: CellPosition) -> Option<usize> {
    let line = model.lines.get(position.line)?;
    let mut column = 0usize;
    let mut last_end: Option<usize> = None;
    for span in &line.spans {
        for (i, grapheme) in span.text.graphemes(true).enumerate() {
            let Some(source) = span.grapheme_sources.get(i).copied() else {
                continue;
            };
            let width = grapheme_width(grapheme).max(1);
            if position.column >= column && position.column < column + width {
                return Some(source.start);
            }
            column += width;
            last_end = Some(source.end);
        }
    }
    last_end
}

/// Visual position of source byte `byte`, if the model covers it.
///
/// Finds the first grapheme whose source range contains `byte` (end
/// inclusive, so a cursor at a grapheme boundary sits before that grapheme).
#[must_use]
pub fn position_of_source(model: &RenderModel, byte: usize) -> Option<CellPosition> {
    for (line_index, line) in model.lines.iter().enumerate() {
        let mut column = 0usize;
        for span in &line.spans {
            for (i, grapheme) in span.text.graphemes(true).enumerate() {
                let Some(source) = span.grapheme_sources.get(i).copied() else {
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
                column += grapheme_width(grapheme).max(1);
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

#[cfg(test)]
mod tests {
    use super::*;
    use tide_layout::{LayoutOptions, layout};
    use tide_markdown_api::MarkdownParser;
    use tide_markdown_pulldown::PulldownParser;
    use tide_types::Revision;

    fn model(source: &str, cursor: Option<usize>, width: usize) -> RenderModel {
        let doc = PulldownParser::new()
            .parse(source, Revision::INITIAL)
            .expect("parse");
        layout(&doc, source, cursor, LayoutOptions::new(width))
    }

    #[test]
    fn revealed_source_round_trips() {
        let source = "Hello **brave** world";
        let m = model(source, Some(8), 40);
        // Every byte in the first line maps round-trip through cells.
        for byte in 0..source.len() {
            let pos = position_of_source(&m, byte).expect("position");
            assert_eq!(source_at(&m, pos), Some(byte), "byte {byte} via {pos:?}");
        }
    }

    #[test]
    fn rendered_position_maps_to_plain_grapheme_source() {
        let source = "# Title\n\nSome **bold** text";
        let m = model(source, None, 40);
        // Heading is line 0 with rendered prefix; 'T' of Title is at cell 2,
        // its source offset is 2 (after "# ").
        let pos = position_of_source(&m, 2).expect("T position");
        assert_eq!(pos.line, 0);
        assert_eq!(source_at(&m, CellPosition { line: 0, column: 2 }), Some(2));
        // 'b' of bold: plain-text grapheme maps into the ** markers.
        let bold_b = source.find("bold").expect("bold");
        let pos = position_of_source(&m, bold_b).expect("b position");
        assert_eq!(source_at(&m, pos), Some(bold_b));
    }

    #[test]
    fn out_of_model_positions() {
        let m = model("hi", None, 10);
        assert_eq!(
            source_at(
                &m,
                CellPosition {
                    line: 99,
                    column: 0
                }
            ),
            None
        );
        assert_eq!(position_of_source(&m, 999), None);
    }
}
