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
            let source = span.grapheme_sources.get(i).copied()?;
            let width = grapheme_width(grapheme).max(1);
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
            return Some(last.end);
        }
    }
    for line in &model.lines[line_index + 1..] {
        if let Some(first) = line
            .spans
            .iter()
            .flat_map(|s| s.grapheme_sources.iter())
            .next()
        {
            return Some(first.start);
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
    if let Some(pos) = position_of_source(model, byte) {
        return Some(pos);
    }
    for (line_index, line) in model.lines.iter().enumerate() {
        let mut column = 0usize;
        for span in &line.spans {
            for (i, grapheme) in span.text.graphemes(true).enumerate() {
                let Some(source) = span.grapheme_sources.get(i).copied() else {
                    continue;
                };
                if source.start > byte {
                    return Some(CellPosition {
                        line: line_index,
                        column,
                    });
                }
                column += grapheme_width(grapheme).max(1);
            }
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

    #[test]
    fn wide_grapheme_cells_resolve_to_its_start() {
        let source = "a\u{4e16}b"; // a | wide CJK char (2 cells) | b
        let m = model(source, None, 40);
        let wide_start = source.find('\u{4e16}').expect("wide char");
        let pos = position_of_source(&m, wide_start).expect("wide position");
        assert_eq!(pos, CellPosition { line: 0, column: 1 });
        // Both cells of the wide grapheme hit-test to its start byte.
        assert_eq!(source_at(&m, pos), Some(wide_start));
        assert_eq!(
            source_at(
                &m,
                CellPosition {
                    line: 0,
                    column: pos.column + 1
                }
            ),
            Some(wide_start)
        );
        let range = source_range_at(&m, pos).expect("wide range");
        assert_eq!(&source[range.start..range.end], "\u{4e16}");
        // Past-the-end columns have no grapheme range.
        assert_eq!(
            source_range_at(
                &m,
                CellPosition {
                    line: 0,
                    column: 99
                }
            ),
            None
        );
    }

    #[test]
    fn snapped_position_covers_markup_gap_bytes() {
        let source = "a **b** c";
        let m = model(source, None, 40);
        let star = source.find('*').expect("markup star");
        // Exact lookup misses delimiter bytes in rendered mode...
        assert_eq!(position_of_source(&m, star), None);
        // ...while the snapped variant rests before the next grapheme
        // (the synthetic space / 'b' at rendered column 1..=2), and the
        // exact variant still resolves real grapheme bytes.
        let snapped = position_of_source_snapped(&m, star).expect("snapped");
        assert_eq!(snapped.line, 0);
        assert!(snapped.column <= 2, "snapped: {snapped:?}");
        let b = source.find('b').expect("b");
        assert_eq!(
            source_at(&m, position_of_source_snapped(&m, b).expect("b pos")),
            Some(b)
        );
        assert_eq!(position_of_source_snapped(&m, 999), None);
    }

    #[test]
    fn clamped_lookup_tolerates_pointer_overshoot() {
        let source = "hi\n\nbye";
        let m = model(source, None, 40);
        // Line past the end clamps to the last line, column past its end
        // to that line's last grapheme end.
        let clamped = source_at_clamped(
            &m,
            CellPosition {
                line: 99,
                column: 99,
            },
        )
        .expect("clamped");
        assert_eq!(&source[clamped - 1..clamped], "e");
        // The blank separator line (index 1) resolves to the end of 'hi'.
        let blank =
            source_at_clamped(&m, CellPosition { line: 1, column: 0 }).expect("blank line clamped");
        assert_eq!(blank, source.find('i').expect("i") + 1);
    }

    #[test]
    fn empty_model_has_no_positions() {
        let m = RenderModel::new(Revision::INITIAL, 80);
        assert_eq!(
            source_at_clamped(&m, CellPosition { line: 0, column: 0 }),
            None
        );
        assert_eq!(position_of_source_snapped(&m, 0), None);
        assert_eq!(
            source_range_at(&m, CellPosition { line: 0, column: 0 }),
            None
        );
    }

    #[test]
    fn position_of_source_at_eof_is_past_last_grapheme() {
        let source = "hi";
        let m = model(source, None, 40);
        // EOF (one past the last byte) sits just after the final
        // grapheme, at the column where a cursor would rest.
        assert_eq!(
            position_of_source(&m, source.len()),
            Some(CellPosition { line: 0, column: 2 })
        );
        assert_eq!(
            position_of_source_snapped(&m, source.len()),
            Some(CellPosition { line: 0, column: 2 })
        );
        // The exact lookups stay bounded: one byte further is uncovered.
        assert_eq!(position_of_source(&m, source.len() + 1), None);
        assert_eq!(position_of_source_snapped(&m, source.len() + 1), None);

        // With no cursor, the paragraph renders joined as one visual
        // line ("hi bye" — the soft line break becomes a space), so
        // EOF rests just after the final grapheme on that line.
        let source = "hi\nbye";
        let m = model(source, None, 40);
        assert_eq!(m.lines.len(), 1, "rendered paragraph is one line");
        assert_eq!(
            position_of_source(&m, source.len()),
            Some(CellPosition { line: 0, column: 6 })
        );
    }

    #[test]
    fn position_of_source_inside_wide_grapheme() {
        let source = "a\u{4e16}b";
        let m = model(source, None, 40);
        let wide_start = source.find('\u{4e16}').expect("wide char");
        // Bytes strictly inside the multi-byte grapheme (not char
        // boundaries) still resolve to that grapheme's cell.
        for byte in wide_start..wide_start + 3 {
            assert_eq!(
                position_of_source(&m, byte),
                Some(CellPosition { line: 0, column: 1 }),
                "byte {byte} inside wide grapheme"
            );
        }
        // The byte at the grapheme's end is the next grapheme's start.
        assert_eq!(
            position_of_source(&m, wide_start + 3),
            Some(CellPosition { line: 0, column: 3 })
        );
    }

    #[test]
    fn synthetic_padding_graphemes_hit_test_to_their_point() {
        use tide_render_model::{Line, Span};
        use tide_types::SourceRange;
        // Synthetic model mimicking selection-split/table padding: two
        // display spaces carry zero-length sources at the insertion
        // point (byte 2), like layout's padding spans.
        let mut model = RenderModel::new(Revision::INITIAL, 40);
        model.lines = vec![Line::with_spans(vec![
            Span {
                text: "ab".to_owned(),
                style: "text".to_owned(),
                grapheme_sources: vec![
                    SourceRange { start: 0, end: 1 },
                    SourceRange { start: 1, end: 2 },
                ],
            },
            Span {
                text: "  ".to_owned(),
                style: "text".to_owned(),
                grapheme_sources: vec![SourceRange::point(2), SourceRange::point(2)],
            },
        ])];

        // Padding cells hit-test to the shared point source start.
        assert_eq!(
            source_at(&model, CellPosition { line: 0, column: 2 }),
            Some(2)
        );
        assert_eq!(
            source_at(&model, CellPosition { line: 0, column: 3 }),
            Some(2)
        );
        assert_eq!(
            source_range_at(&model, CellPosition { line: 0, column: 3 }),
            Some(SourceRange::point(2))
        );
        // The point byte resolves to the first padding cell (the
        // zero-length special case in position_of_source), not to the
        // end-of-line past both padding cells.
        assert_eq!(
            position_of_source(&model, 2),
            Some(CellPosition { line: 0, column: 2 })
        );
        assert_eq!(
            position_of_source_snapped(&model, 2),
            Some(CellPosition { line: 0, column: 2 })
        );
        // Real graphemes are unaffected by the trailing padding.
        assert_eq!(
            source_at(&model, CellPosition { line: 0, column: 1 }),
            Some(1)
        );
        assert_eq!(
            position_of_source(&model, 0),
            Some(CellPosition { line: 0, column: 0 })
        );
    }

    #[test]
    fn clamped_and_exact_lookups_diverge_at_edges() {
        let source = "hi\n\nbye";
        let m = model(source, None, 40);
        // Past-the-end column on a real line: exact source_at falls back
        // to the last grapheme's end, while source_range_at finds no
        // grapheme there.
        assert_eq!(
            source_at(
                &m,
                CellPosition {
                    line: 0,
                    column: 99
                }
            ),
            Some(2)
        );
        assert_eq!(
            source_range_at(
                &m,
                CellPosition {
                    line: 0,
                    column: 99
                }
            ),
            None
        );
        // Out-of-range line: exact lookups miss entirely, the clamped
        // variant folds onto the last line's end.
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
        assert_eq!(
            source_range_at(
                &m,
                CellPosition {
                    line: 99,
                    column: 0
                }
            ),
            None
        );
        assert_eq!(
            source_at_clamped(
                &m,
                CellPosition {
                    line: 99,
                    column: 99
                }
            ),
            Some(source.len())
        );
        // Empty visual line (the blank separator): exact misses,
        // clamped resolves to the preceding grapheme's end.
        assert_eq!(source_at(&m, CellPosition { line: 1, column: 0 }), None);
        assert_eq!(
            source_at_clamped(&m, CellPosition { line: 1, column: 0 }),
            Some(2)
        );
        // The second newline byte (the blank separator) belongs to no
        // grapheme: exact position misses, snapped rests at the next
        // grapheme in reading order. (The first newline byte, at 2,
        // instead resolves to the end of line 0 via its last grapheme.)
        assert_eq!(
            position_of_source(&m, 2),
            Some(CellPosition { line: 0, column: 2 })
        );
        assert_eq!(position_of_source(&m, 3), None);
        let snapped = position_of_source_snapped(&m, 3).expect("snapped over newline");
        assert_eq!(source_at(&m, snapped), Some(source.find('b').expect("b")));
    }

    #[test]
    fn empty_model_and_empty_line_lookups() {
        let m = RenderModel::new(Revision::INITIAL, 80);
        assert_eq!(source_at(&m, CellPosition { line: 0, column: 0 }), None);
        assert_eq!(position_of_source(&m, 0), None);
        assert_eq!(position_of_source_snapped(&m, 0), None);
        assert_eq!(
            source_range_at(&m, CellPosition { line: 0, column: 0 }),
            None
        );
        assert_eq!(
            source_at_clamped(&m, CellPosition { line: 0, column: 0 }),
            None
        );
    }
}
