//! Maps visual positions and interactions back to document/source positions.
//!
//! Screen positions are terminal cell `(line, column)` pairs; this crate is
//! the only place they are converted into source byte offsets, using the
//! per-grapheme source mapping carried by the render model. Source byte
//! offsets are never conflated with grapheme indexes or cell columns.
//!
//! Module map: [`lookup`] (cell -> source), [`position`]
//! (source -> cell) and [`index`] (the binary-search
//! [`SourceIndex`] over the same snapped lookup).

mod index;
mod lookup;
mod position;

pub use index::SourceIndex;
pub use lookup::{source_at, source_at_clamped, source_range_at};
pub use position::{position_of_source, position_of_source_snapped};

/// A position in terminal cells: zero-based visual line and column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellPosition {
    /// Visual line index.
    pub line: usize,
    /// Terminal cell column.
    pub column: usize,
}

/// Display width of one grapheme in terminal cells (0 for zero-width
/// graphemes such as standalone combining marks). Delegates to
/// Tide's single grapheme-width definition in `tide-text`
/// (Phase 0 contract §9), matching layout exactly.
pub(crate) use tide_text::grapheme_display_width as grapheme_width;

#[cfg(test)]
mod tests {
    use super::*;
    use tide_layout::{LayoutOptions, layout};
    use tide_markdown_api::MarkdownParser;
    use tide_markdown_pulldown::PulldownParser;
    use tide_render_model::RenderModel;
    use tide_types::Revision;

    fn model(source: &str, cursor: Option<usize>, width: usize) -> RenderModel {
        let doc = PulldownParser::new()
            .parse(source, Revision::INITIAL)
            .expect("parse");
        // A `Some` cursor in these tests means "cursor inside,
        // revealed": preserve that intent under the new
        // default-off `reveal_active_block` flag. (Lookup/position
        // algorithms are unchanged.)
        let mut opts = LayoutOptions::new(width);
        opts.reveal_active_block = cursor.is_some();
        layout(&doc, source, cursor, opts)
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
        // Heading markers are hidden: 'T' of Title is at cell 0 of
        // line 0, its source offset still 2 (after "# ").
        let pos = position_of_source(&m, 2).expect("T position");
        assert_eq!(pos.line, 0);
        assert_eq!(pos.column, 0);
        assert_eq!(source_at(&m, CellPosition { line: 0, column: 0 }), Some(2));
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
        assert_eq!(&source[range.to_std_range()], "\u{4e16}");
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
    fn emoji_clusters_occupy_two_cells_end_to_end() {
        // Layout and hit-testing share tide-text's single grapheme
        // width: a ZWJ family and a flag each occupy 2 cells, so
        // the following graphemes sit at columns 2 and 5.
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        let flag = "\u{1f1fa}\u{1f1f8}";
        let source = format!("{family}x{flag}y");
        let m = model(&source, Some(0), 40);
        let x_byte = family.len();
        let flag_byte = x_byte + 1;
        let y_byte = flag_byte + flag.len();
        assert_eq!(
            position_of_source(&m, x_byte),
            Some(CellPosition { line: 0, column: 2 })
        );
        assert_eq!(
            position_of_source(&m, flag_byte),
            Some(CellPosition { line: 0, column: 3 })
        );
        assert_eq!(
            position_of_source(&m, y_byte),
            Some(CellPosition { line: 0, column: 5 })
        );
        for (column, byte) in [
            (0, 0),
            (1, 0),
            (2, x_byte),
            (3, flag_byte),
            (4, flag_byte),
            (5, y_byte),
        ] {
            assert_eq!(
                source_at(&m, CellPosition { line: 0, column }),
                Some(byte),
                "column {column}"
            );
        }
    }

    #[test]
    fn centered_block_hit_test_accounts_for_pad_offset() {
        // Phase A2: a centred HTML paragraph at width 20 renders
        // "Hi" at columns 9..11 (9-cell sourceless pad). Text cells
        // hit-test to the right source bytes and source->cell
        // lookup reports the padded columns (the §8 centering
        // offset test). Convention for pad clicks at this layer:
        // the pad is sourceless (2c precedent), so `source_at`
        // treats a pad column like any past-the-end column and
        // returns the line's last grapheme end; the app's pointer
        // path (`source_byte_at_cell`) maps pad clicks to the
        // line's first source byte instead — pinned in tide-app's
        // HTML-header tests.
        let source = "<p align=\"center\">Hi</p>\n";
        let m = model(source, None, 20);
        let h = source.find("Hi").expect("H byte");
        assert_eq!(
            position_of_source(&m, h),
            Some(CellPosition { line: 0, column: 9 })
        );
        assert_eq!(
            position_of_source(&m, h + 1),
            Some(CellPosition {
                line: 0,
                column: 10
            })
        );
        assert_eq!(source_at(&m, CellPosition { line: 0, column: 9 }), Some(h));
        assert_eq!(
            source_at(
                &m,
                CellPosition {
                    line: 0,
                    column: 10
                }
            ),
            Some(h + 1)
        );
        // Documented pad convention at this layer: line end.
        assert_eq!(
            source_at(&m, CellPosition { line: 0, column: 0 }),
            Some(h + 2),
            "pad click resolves to last grapheme end (sourceless pad)"
        );
        assert_eq!(
            source_at(&m, CellPosition { line: 0, column: 8 }),
            Some(h + 2)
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
            Span::new(
                "ab",
                "text",
                vec![
                    SourceRange {
                        start: tide_types::ByteOffset(0),
                        end: tide_types::ByteOffset(1),
                    },
                    SourceRange {
                        start: tide_types::ByteOffset(1),
                        end: tide_types::ByteOffset(2),
                    },
                ],
            ),
            Span::new(
                "  ",
                "text",
                vec![
                    SourceRange::point(tide_types::ByteOffset(2)),
                    SourceRange::point(tide_types::ByteOffset(2)),
                ],
            ),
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
            Some(SourceRange::point(tide_types::ByteOffset(2)))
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

    #[test]
    fn sourceless_grapheme_still_occupies_its_cell() {
        use tide_render_model::{Line, Span};
        use tide_types::SourceRange;
        // First span's grapheme has no source entry; the second span's
        // grapheme is at byte 5. Both occupy one cell, so byte 5 sits
        // at column 1 — not column 0 as the old skip-without-advance
        // produced — and source_range_at no longer aborts the line.
        let mut model = RenderModel::new(Revision::INITIAL, 40);
        model.lines = vec![Line::with_spans(vec![
            Span::new("a", "text", Vec::new()),
            Span::new(
                "b",
                "text",
                vec![SourceRange {
                    start: tide_types::ByteOffset(5),
                    end: tide_types::ByteOffset(6),
                }],
            ),
        ])];
        assert_eq!(
            position_of_source(&model, 5),
            Some(CellPosition { line: 0, column: 1 })
        );
        assert_eq!(
            source_at(&model, CellPosition { line: 0, column: 1 }),
            Some(5)
        );
        assert_eq!(
            source_range_at(&model, CellPosition { line: 0, column: 0 }),
            None
        );
        assert_eq!(
            source_range_at(&model, CellPosition { line: 0, column: 1 }),
            Some(SourceRange {
                start: tide_types::ByteOffset(5),
                end: tide_types::ByteOffset(6),
            })
        );
    }

    #[test]
    fn zero_width_grapheme_occupies_no_cell() {
        use tide_render_model::{Line, Span};
        use tide_types::SourceRange;
        // A standalone combining mark (U+0301, width 0) followed by
        // "a": layout measures the mark as 0 cells, so "a" is at
        // column 0 and the mark resolves to column 0 too.
        let mut model = RenderModel::new(Revision::INITIAL, 40);
        model.lines = vec![Line::with_spans(vec![Span::new(
            "\u{301}a",
            "text",
            vec![
                SourceRange {
                    start: tide_types::ByteOffset(0),
                    end: tide_types::ByteOffset(2),
                },
                SourceRange {
                    start: tide_types::ByteOffset(2),
                    end: tide_types::ByteOffset(3),
                },
            ],
        )])];
        assert_eq!(
            position_of_source(&model, 2),
            Some(CellPosition { line: 0, column: 0 })
        );
        assert_eq!(
            source_at(&model, CellPosition { line: 0, column: 0 }),
            Some(2)
        );
        assert_eq!(
            position_of_source(&model, 0),
            Some(CellPosition { line: 0, column: 0 })
        );
    }

    #[test]
    fn nerd_pua_icons_round_trip() {
        use tide_types::SourceRange;
        // PUA icons are ordinary 1-cell graphemes: cells (icon=0,
        // space=1, "folder"=2..=7, space=8, icon=9, space=10,
        // "title"=11..=15) round-trip to their exact source bytes.
        let source = "\u{F07B} folder \u{E73E} title";
        let folder_icon = source.find('\u{F07B}').expect("folder icon");
        let rust_icon = source.find('\u{E73E}').expect("rust icon");
        assert_eq!(folder_icon, 0);

        // Revealed source (mirrors `revealed_source_round_trips`):
        // every grapheme-start byte, plus EOF, round-trips exactly.
        // Bytes strictly inside a multi-byte icon grapheme collapse to
        // that grapheme's start (existing semantics, see
        // `position_of_source_inside_wide_grapheme`), asserted below.
        let m = model(source, Some(0), 40);
        let mut starts: Vec<usize> = source.char_indices().map(|(b, _)| b).collect();
        starts.push(source.len());
        for byte in starts {
            let pos = position_of_source(&m, byte).expect("position");
            assert_eq!(
                source_at(&m, pos),
                Some(byte),
                "revealed byte {byte} via {pos:?}"
            );
        }
        assert_eq!(
            position_of_source(&m, folder_icon),
            Some(CellPosition { line: 0, column: 0 })
        );
        assert_eq!(
            position_of_source(&m, rust_icon),
            Some(CellPosition { line: 0, column: 9 })
        );
        assert_eq!(
            source_range_at(&m, CellPosition { line: 0, column: 9 }),
            Some(SourceRange {
                start: tide_types::ByteOffset(rust_icon),
                end: tide_types::ByteOffset(rust_icon + "\u{E73E}".len()),
            })
        );
        for byte in folder_icon + 1..folder_icon + "\u{F07B}".len() {
            let pos = position_of_source(&m, byte).expect("interior position");
            assert_eq!(pos, CellPosition { line: 0, column: 0 });
            assert_eq!(source_at(&m, pos), Some(folder_icon));
        }

        // Rendered mode: the icons still round-trip byte-wise. (A word
        // following a synthetic joining space may resolve via that
        // space's point source, so assert bytes, not its column.)
        let rendered = model(source, None, 40);
        for byte in [folder_icon, rust_icon] {
            let pos = position_of_source(&rendered, byte).expect("rendered icon position");
            assert_eq!(
                source_at(&rendered, pos),
                Some(byte),
                "rendered byte {byte} via {pos:?}"
            );
        }
        assert_eq!(
            position_of_source(&rendered, folder_icon),
            Some(CellPosition { line: 0, column: 0 })
        );
    }

    /// Asserts the indexed snapped lookup equals the linear one for
    /// every byte offset of a fixture whose source is `source_len`
    /// bytes long, plus past-the-end offsets.
    fn assert_indexed_snapped_matches_linear(m: &RenderModel, source_len: usize) {
        let index = SourceIndex::build(m);
        assert_eq!(index.line_count(), index.len(), "accessor alias");
        for byte in 0..=source_len {
            assert_eq!(
                index.position_of_source_snapped_indexed(m, byte),
                position_of_source_snapped(m, byte),
                "byte {byte} of {source_len}"
            );
        }
        for byte in [source_len + 1, source_len + 2, source_len + 101] {
            assert_eq!(
                index.position_of_source_snapped_indexed(m, byte),
                position_of_source_snapped(m, byte),
                "past-end byte {byte} of {source_len}"
            );
        }
    }

    #[test]
    fn indexed_snapped_matches_linear_plain_wrapped_prose() {
        let source = "Alpha beta gamma delta epsilon zeta eta theta iota \
                      kappa lambda mu nu xi omicron pi rho sigma tau.";
        let m = model(source, None, 20);
        assert!(m.lines.len() > 1, "fixture must actually wrap: {m:?}");
        assert_indexed_snapped_matches_linear(&m, source.len());
    }

    #[test]
    fn indexed_snapped_matches_linear_heading_and_code_card() {
        let source = "# Title\n\n```rust\nfn main() { println!(\"hi\"); }\nlet x = 1;\n```\n\nAfter **bold** text.";
        let m = model(source, None, 40);
        assert_indexed_snapped_matches_linear(&m, source.len());
    }

    #[test]
    fn indexed_snapped_matches_linear_bordered_table() {
        let source = "| Name | Value |\n|---|---|\n| alpha | 1 |\n| beta | 22 |\n\nAfter.";
        let m = model(source, None, 40);
        assert_indexed_snapped_matches_linear(&m, source.len());
    }

    #[test]
    fn indexed_snapped_matches_linear_collapsed_details() {
        let source = "<details>\n<summary>Title</summary>\n\nBody text that is hidden.\n\n</details>\n\nAfter.";
        let doc = PulldownParser::new()
            .parse(source, Revision::INITIAL)
            .expect("parse");
        let mut opts = LayoutOptions::new(40);
        opts.collapsed_details = [1].into_iter().collect();
        let m = layout(&doc, source, None, opts);
        // The body is really hidden in this fixture.
        assert!(
            !m.lines.iter().any(|line| line.text().contains("hidden")),
            "{m:?}"
        );
        assert_indexed_snapped_matches_linear(&m, source.len());
    }

    #[test]
    fn indexed_snapped_matches_linear_block_image_slot() {
        let source = "Before.\n\n![alt text](img.png)\n\nAfter **bold**.";
        let m = model(source, None, 40);
        assert!(!m.images.is_empty(), "fixture must slot the image: {m:?}");
        assert_indexed_snapped_matches_linear(&m, source.len());
    }

    #[test]
    fn indexed_snapped_matches_linear_emoji_cjk_and_combining_widths() {
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        let flag = "\u{1f1fa}\u{1f1f8}";
        let source =
            format!("a {family} x {flag} y \u{4e16}\u{754c} e\u{301}clair \u{4e2d}\u{6587} done");
        let rendered = model(&source, None, 12);
        assert_indexed_snapped_matches_linear(&rendered, source.len());
        // Revealed (cursor inside), where the same grapheme sources
        // lay out verbatim instead of wrapped-rendered.
        let revealed = model(&source, Some(0), 12);
        assert_indexed_snapped_matches_linear(&revealed, source.len());
    }

    #[test]
    fn indexed_snapped_matches_linear_markup_gaps() {
        let source = "a **b** c and [link](https://example.com) end";
        let m = model(source, None, 40);
        assert_indexed_snapped_matches_linear(&m, source.len());
        // Revealed block: the `**` bytes are real graphemes then.
        let b = source.find('b').expect("b");
        let revealed = model(source, Some(b), 40);
        assert_indexed_snapped_matches_linear(&revealed, source.len());
        // Heading markup (`# `) is a gap in rendered mode too.
        let heading_source = "# Title **bold**\n\nSome [link](https://example.com) text.";
        let heading = model(heading_source, None, 40);
        assert_indexed_snapped_matches_linear(&heading, heading_source.len());
    }

    #[test]
    fn source_index_build_skips_spanless_and_sourceless_lines() {
        use tide_render_model::{Line, Span};
        use tide_types::SourceRange;
        let range = |start: usize, end: usize| SourceRange {
            start: tide_types::ByteOffset(start),
            end: tide_types::ByteOffset(end),
        };
        let mut m = RenderModel::new(Revision::INITIAL, 40);
        m.lines = vec![
            // Line 0: sourced.
            Line::with_spans(vec![Span::new(
                "ab",
                "text",
                vec![range(0, 1), range(1, 2)],
            )]),
            // Line 1: spanless (e.g. a block-image placeholder).
            Line::new(),
            // Line 2: spans present but no grapheme sources.
            Line::with_spans(vec![Span::new("cd", "text", Vec::new())]),
            // Line 3: sourced again.
            Line::with_spans(vec![Span::new(
                "ef",
                "text",
                vec![range(5, 6), range(6, 7)],
            )]),
        ];
        let index = SourceIndex::build(&m);
        assert_eq!(index.len(), 2, "only the two sourced lines are indexed");
        assert_eq!(index.line_count(), 2);
        assert!(!index.is_empty());
        assert!(!index.uses_linear_fallback());
        // Line indexes are preserved across the skipped lines: the
        // gap bytes (2..5) snap forward to line 3.
        for byte in 0..=8 {
            assert_eq!(
                index.position_of_source_snapped_indexed(&m, byte),
                position_of_source_snapped(&m, byte),
                "byte {byte}"
            );
        }
        assert_eq!(
            index.position_of_source_snapped_indexed(&m, 3),
            Some(CellPosition { line: 3, column: 0 })
        );
    }

    #[test]
    fn source_index_empty_model_has_no_entries() {
        let m = RenderModel::new(Revision::INITIAL, 80);
        let index = SourceIndex::build(&m);
        assert_eq!(index.len(), 0);
        assert_eq!(index.line_count(), 0);
        assert!(index.is_empty());
        assert_eq!(index.position_of_source_snapped_indexed(&m, 0), None);
        assert_eq!(index.position_of_source_snapped_indexed(&m, 99), None);
    }

    #[test]
    fn indexed_snapped_boundary_sourcemap_and_sourceless_grapheme() {
        use tide_render_model::{Line, Span};
        use tide_types::SourceRange;
        // Hand-built monotonic model pinning the boundary rules the
        // binary search must reproduce:
        // - line 0 "ab" covers 0..1, 10..11 (bytes 1..10 are a gap);
        // - line 1 has a sourceless "x" (occupying column 0) before
        //   "cd" covering 11..12, 12..13, so byte 11 is both line
        //   0's end and line 1's first mapped start.
        let range = |start: usize, end: usize| SourceRange {
            start: tide_types::ByteOffset(start),
            end: tide_types::ByteOffset(end),
        };
        let mut m = RenderModel::new(Revision::INITIAL, 40);
        m.lines = vec![
            Line::with_spans(vec![Span::new(
                "ab",
                "text",
                vec![range(0, 1), range(10, 11)],
            )]),
            Line::with_spans(vec![
                Span::new("x", "text", Vec::new()),
                Span::new("cd", "text", vec![range(11, 12), range(12, 13)]),
            ]),
        ];
        let index = SourceIndex::build(&m);
        assert!(
            !index.uses_linear_fallback(),
            "synthetic model is monotonic"
        );
        for byte in 0..=14 {
            assert_eq!(
                index.position_of_source_snapped_indexed(&m, byte),
                position_of_source_snapped(&m, byte),
                "byte {byte}"
            );
        }
        // Gap byte snaps to the next grapheme in the same line.
        assert_eq!(
            index.position_of_source_snapped_indexed(&m, 5),
            Some(CellPosition { line: 0, column: 1 })
        );
        // Shared boundary: line 0's end-of-line wins over line 1's
        // first grapheme.
        assert_eq!(
            index.position_of_source_snapped_indexed(&m, 11),
            Some(CellPosition { line: 0, column: 2 })
        );
        // The sourceless "x" still occupies column 0 of line 1, so
        // "c" is at column 1 and "d" (byte 12) at column 2.
        assert_eq!(
            index.position_of_source_snapped_indexed(&m, 12),
            Some(CellPosition { line: 1, column: 2 })
        );
        assert_eq!(
            index.position_of_source_snapped_indexed(&m, 13),
            Some(CellPosition { line: 1, column: 3 })
        );
        assert_eq!(index.position_of_source_snapped_indexed(&m, 14), None);
    }

    #[test]
    fn indexed_snapped_handles_excess_sources_through_end_of_line() {
        use tide_render_model::{Line, Span};
        use tide_types::SourceRange;
        // One grapheme, two sources: the second is beyond the
        // grapheme count, so only the linear end-of-line check can
        // see it (byte 6). The flat build sequence is monotonic, so
        // the indexed path must reproduce exactly that.
        let mut m = RenderModel::new(Revision::INITIAL, 40);
        m.lines = vec![Line::with_spans(vec![Span::new(
            "a",
            "text",
            vec![
                SourceRange {
                    start: tide_types::ByteOffset(0),
                    end: tide_types::ByteOffset(1),
                },
                SourceRange {
                    start: tide_types::ByteOffset(5),
                    end: tide_types::ByteOffset(6),
                },
            ],
        )])];
        let index = SourceIndex::build(&m);
        assert!(!index.uses_linear_fallback());
        for byte in 0..=7 {
            assert_eq!(
                index.position_of_source_snapped_indexed(&m, byte),
                position_of_source_snapped(&m, byte),
                "byte {byte}"
            );
        }
        assert_eq!(
            index.position_of_source_snapped_indexed(&m, 6),
            Some(CellPosition { line: 0, column: 1 })
        );
        assert_eq!(index.position_of_source_snapped_indexed(&m, 5), None);
    }

    #[test]
    fn source_index_falls_back_for_nonmonotonic_table_shaped_model() {
        use tide_render_model::{Line, Span};
        use tide_types::SourceRange;
        // Bordered-table shape: border graphemes are points at the
        // first cell's start (byte 10), interleaved with cell
        // sources that run past it. Scan-order starts decrease, so
        // the index must fall back to the linear scan.
        let point = |at: usize| SourceRange::point(tide_types::ByteOffset(at));
        let range = |start: usize, end: usize| SourceRange {
            start: tide_types::ByteOffset(start),
            end: tide_types::ByteOffset(end),
        };
        let mut m = RenderModel::new(Revision::INITIAL, 40);
        m.lines = vec![
            Line::with_spans(vec![Span::new(
                "top",
                "table_border",
                vec![point(10), point(10), point(10)],
            )]),
            Line::with_spans(vec![
                Span::new("\u{2502}", "table_border", vec![point(10)]),
                Span::new("ab", "table", vec![range(10, 11), range(11, 12)]),
                Span::new("\u{2502}", "table_border", vec![point(10)]),
            ]),
            Line::with_spans(vec![Span::new(
                "bot",
                "table_border",
                vec![point(10), point(10), point(10)],
            )]),
        ];
        let index = SourceIndex::build(&m);
        assert!(index.uses_linear_fallback());
        for byte in 0..=13 {
            assert_eq!(
                index.position_of_source_snapped_indexed(&m, byte),
                position_of_source_snapped(&m, byte),
                "byte {byte}"
            );
        }
        assert_eq!(index.position_of_source_snapped_indexed(&m, 999), None);
    }

    /// Slices `full` to absolute lines `[start, end)` the way a
    /// windowed layout would: `lines` becomes the slice, the
    /// offset/virtual fields describe it, and image slots keep
    /// their absolute `line_start`s (only slots starting inside
    /// the slice are kept, mirroring a layout window).
    fn slice_model(full: &RenderModel, start: usize, end: usize) -> RenderModel {
        let mut sliced = full.clone();
        sliced.lines = full.lines[start..end].to_vec();
        sliced.line_offset = start;
        sliced.virtual_line_count = full.lines.len();
        sliced
            .images
            .retain(|slot| slot.line_start >= start && slot.line_start < end);
        sliced
    }

    #[test]
    fn windowed_model_absolute_positions_match_full_model() {
        // Multi-block fixture at a wrapping width so the slice
        // starts mid-document with separators inside it.
        let source = "# Title\n\nAlpha beta gamma delta epsilon zeta.\n\nSecond para here.\n\nThird block **bold** end.";
        let full = model(source, None, 16);
        assert!(
            full.lines.len() >= 6,
            "fixture wraps: {:?}",
            full.lines.len()
        );
        let offset = 2;
        let end = full.lines.len() - 1;
        let sliced = slice_model(&full, offset, end);
        assert_eq!(sliced.line_offset, offset);
        assert_eq!(sliced.virtual_line_count(), full.lines.len());
        assert_eq!(sliced.line_count(), end - offset);

        // Every byte whose exact full-model position lies inside
        // the slice resolves identically (absolute line) on the
        // slice, in both directions.
        let mut checked = 0usize;
        for byte in 0..source.len() {
            let Some(pos) = position_of_source(&full, byte) else {
                continue;
            };
            if !(offset..end).contains(&pos.line) {
                continue;
            }
            checked += 1;
            assert_eq!(
                position_of_source(&sliced, byte),
                Some(pos),
                "byte {byte} source->cell"
            );
            assert_eq!(
                position_of_source_snapped(&sliced, byte),
                Some(pos),
                "byte {byte} snapped source->cell"
            );
            assert_eq!(
                source_at(&sliced, pos),
                source_at(&full, pos),
                "byte {byte}"
            );
            assert_eq!(
                source_range_at(&sliced, pos),
                source_range_at(&full, pos),
                "byte {byte} range"
            );
        }
        assert!(checked > 10, "fixture must exercise slice bytes: {checked}");

        // The indexed lookup agrees with the linear one on the
        // slice for every byte (the §3.2 guarantee on a slice).
        let index = SourceIndex::build(&sliced);
        for byte in 0..=source.len() {
            assert_eq!(
                index.position_of_source_snapped_indexed(&sliced, byte),
                position_of_source_snapped(&sliced, byte),
                "indexed byte {byte}"
            );
        }
    }

    #[test]
    fn windowed_model_out_of_slice_lookups_miss_without_clamping() {
        let source = "hi\n\nbye\n\nlast block here";
        let full = model(source, None, 40);
        // Lines: 0 "hi", 1 blank, 2 "bye", 3 blank, 4 "last...".
        assert_eq!(full.lines.len(), 5, "{full:?}");
        let sliced = slice_model(&full, 2, 4);
        assert_eq!(sliced.line_count(), 2);

        // Cell -> source: absolute lines outside the slice miss,
        // even lines that exist in the virtual document.
        assert_eq!(
            source_at(&sliced, CellPosition { line: 0, column: 0 }),
            None
        );
        assert_eq!(
            source_at(&sliced, CellPosition { line: 1, column: 0 }),
            None
        );
        assert_eq!(
            source_at(&sliced, CellPosition { line: 4, column: 0 }),
            None
        );
        assert_eq!(
            source_range_at(&sliced, CellPosition { line: 4, column: 0 }),
            None
        );
        // Inside the slice: exact positions are absolute.
        let b = source.find('b').expect("b");
        assert_eq!(
            source_at(&sliced, CellPosition { line: 2, column: 0 }),
            Some(b)
        );

        // Clamped lookup must not fold an out-of-slice line into
        // the slice (windowed-layout §3.2).
        assert_eq!(
            source_at_clamped(&sliced, CellPosition { line: 0, column: 0 }),
            None,
            "above the slice"
        );
        assert_eq!(
            source_at_clamped(&sliced, CellPosition { line: 4, column: 3 }),
            None,
            "below the slice but inside the virtual document"
        );
        assert_eq!(
            source_at_clamped(
                &sliced,
                CellPosition {
                    line: 99,
                    column: 99
                }
            ),
            None,
            "past the virtual end"
        );
        // Inside the slice, clamping keeps today's semantics:
        // past-end column -> last grapheme end; the blank
        // separator (absolute line 3) -> preceding grapheme end
        // within the slice.
        assert_eq!(
            source_at_clamped(
                &sliced,
                CellPosition {
                    line: 2,
                    column: 99
                }
            ),
            Some(b + 3)
        );
        assert_eq!(
            source_at_clamped(&sliced, CellPosition { line: 3, column: 0 }),
            Some(b + 3)
        );

        // Source -> cell: bytes before the slice do not resolve
        // exactly; snapped falls to the first materialized
        // grapheme (absolute line 2) — the documented slice
        // semantics, pinned so it cannot silently change.
        let h = source.find('h').expect("h");
        assert_eq!(position_of_source(&sliced, h), None);
        assert_eq!(
            position_of_source_snapped(&sliced, h),
            Some(CellPosition { line: 2, column: 0 })
        );
    }

    #[test]
    fn windowed_offset_zero_truncated_end_is_still_windowed() {
        // A window starting at line 0 but ending before the
        // virtual end is windowed: lines past the slice end miss
        // instead of clamping to the slice's last line.
        let source = "hi\n\nbye\n\nlast";
        let full = model(source, None, 40);
        let sliced = slice_model(&full, 0, 3);
        assert_eq!(sliced.line_offset, 0);
        assert_eq!(
            source_at_clamped(&sliced, CellPosition { line: 4, column: 0 }),
            None
        );
        assert_eq!(
            source_at_clamped(
                &sliced,
                CellPosition {
                    line: 99,
                    column: 0
                }
            ),
            None
        );
        // The full model keeps clamping (legacy overshoot test
        // above covers it; pin the contrast here).
        assert!(
            source_at_clamped(
                &full,
                CellPosition {
                    line: 99,
                    column: 0
                }
            )
            .is_some()
        );
    }

    #[test]
    fn windowed_empty_slice_has_no_positions() {
        let source = "hi\n\nbye";
        let full = model(source, None, 40);
        let sliced = slice_model(&full, full.lines.len(), full.lines.len());
        assert_eq!(sliced.line_count(), 0);
        assert_eq!(sliced.virtual_line_count(), full.lines.len());
        assert_eq!(
            source_at(&sliced, CellPosition { line: 0, column: 0 }),
            None
        );
        assert_eq!(
            source_at_clamped(&sliced, CellPosition { line: 1, column: 0 }),
            None
        );
        assert_eq!(position_of_source(&sliced, 0), None);
        assert_eq!(position_of_source_snapped(&sliced, 0), None);
        let index = SourceIndex::build(&sliced);
        assert!(index.is_empty());
        assert_eq!(index.position_of_source_snapped_indexed(&sliced, 0), None);
    }

    #[test]
    fn layout_window_model_hit_tests_at_absolute_lines() {
        // End-to-end slice-1 check: a model produced by
        // tide-layout's layout_window hit-tests to the same
        // absolute positions as the full layout.
        use tide_layout::{HeightIndex, LayoutOptions, layout_window};
        let source = "First block here.\n\nSecond **bold** block wraps a bit.\n\nThird block.";
        let doc = PulldownParser::new()
            .parse(source, Revision::INITIAL)
            .expect("parse");
        let opts = LayoutOptions::new(16);
        let no_dims = |_: &str| None;
        let index = HeightIndex::build(&doc, source, &opts, &no_dims);
        let full = model(source, None, 16);
        assert!(
            index.unit_count() >= 3,
            "fixture units: {:?}",
            index.unit_count()
        );
        let window = layout_window(
            &doc,
            source,
            None,
            opts,
            None,
            &index,
            1..index.unit_count(),
        );
        assert!(window.line_offset > 0, "window starts mid-document");
        assert_eq!(window.virtual_line_count(), full.lines.len());
        assert_eq!(
            window.lines,
            full.lines[window.line_offset..window.line_offset + window.lines.len()],
            "windowed lines equal the full-model slice"
        );
        // Every byte in the windowed units resolves at exactly
        // its full-model absolute line; bytes in block 0 (not
        // materialized) do not resolve exactly.
        let first_byte = source.find("Second").expect("second block");
        let full_pos = position_of_source(&full, first_byte).expect("full position");
        assert_eq!(position_of_source(&window, first_byte), Some(full_pos));
        assert_eq!(source_at(&window, full_pos), Some(first_byte));
        assert_eq!(
            position_of_source(&window, 0),
            None,
            "block 0 not materialized"
        );
    }
}
