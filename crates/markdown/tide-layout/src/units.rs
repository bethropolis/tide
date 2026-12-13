//! Explicit layout-unit decomposition (windowed-layout design §2.1,
//! slice 0): the single source of truth for what the layout loop
//! walks. `layout_with_syntax` iterates [`layout_units`] and
//! materializes each unit through the shared `layout_unit` in
//! `lib.rs`; later slices (height index, windowing) must reuse this
//! same decomposition so unit boundaries, separators, and emission
//! cannot drift.
//!
//! A unit is *not* always one block: a table grid (or a whole
//! missing-info fallback run) spans many blocks, a `<details>`
//! structural tag or a hidden block emits nothing, and plain-text
//! mode has no blocks at all (one unit per source row, see
//! [`plain_row_units`]). The blank separator preceding a unit and
//! whether the unit emits at all are precomputed here, using the
//! exact state machine the old loop carried (`first_unit` /
//! tight-list `previous_list_item`, updated only by emitted units).

use std::collections::HashSet;

use tide_document::{BlockKind, DetailsPart, Document};
use tide_types::ByteOffset;

use crate::hidden_details_blocks;
use crate::tables::is_table_cell;

/// What a [`LayoutUnit`] is made of.
///
/// `TableGrid` marks a same-`table_id` segment whose cells all carry
/// `TableCellInfo`; materialization may still degrade it to the
/// cell-per-line fallback when the grid does not fit (classification
/// here cannot know without measuring). `TableFallback` is a whole
/// consecutive cell run in which at least one cell lacks
/// `TableCellInfo`. A sole-image block is a plain [`UnitKind::Block`]
/// whose slot (if any) is detected at materialization time, because
/// that needs pixel data this pure block scan deliberately avoids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnitKind {
    /// One block laid out through the ordinary block path (including
    /// a revealed details tag and a sole-image block).
    Block,
    /// Consecutive table cells sharing one `table_id` (grid, possibly
    /// degraded to the fallback at materialization).
    TableGrid,
    /// Whole consecutive table-cell run with a missing-info cell.
    TableFallback,
    /// Rendered-mode `<summary>` block (non-revealed).
    DetailsSummary,
    /// Rendered-mode `<details>` Open with no Summary sibling:
    /// emits the synthetic label line.
    DetailsSynthetic,
    /// Rendered-mode structural tag that emits nothing: an Open with
    /// a Summary sibling, or a Close.
    DetailsStructural,
}

/// One layout unit: a span of blocks with its emission facts.
///
/// `block_end` is exclusive; units partition `document.blocks` in
/// order. `hidden` is the effective collapsed-`<details>` flag for
/// the unit's first block (the cursor-in-hidden-body exception is
/// already applied, exactly as `hidden_details_blocks` computes it
/// for the full-layout caller). `base_hidden` is the same flag
/// *without* the cursor exception — the cursor-free decomposition
/// the height index keys on (slice 1): the exception is applied at
/// materialization time by [`effective_units`], never baked into
/// the base decomposition, because the cursor byte is not part of
/// the height key (windowed-layout §2.1/§2.3). For base units
/// (`hidden == base_hidden`), `emits`/`separator` describe the
/// rendered form; for effective units they describe this cursor's
/// materialization. `emits` mirrors the old loop's `emit_unit`:
/// hidden units and non-revealed structural tags do not emit, do
/// not take a separator, and do not update tight-list state.
/// `separator` is true iff a blank line precedes this unit in the
/// full model (every emitted unit except the first, unless it
/// continues a tight list at the same quote level).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LayoutUnit {
    pub(crate) block_start: usize,
    pub(crate) block_end: usize,
    pub(crate) kind: UnitKind,
    pub(crate) hidden: bool,
    /// Collapsed-`<details>` hidden flag without the
    /// cursor-in-hidden-block exception (see the type docs). Set
    /// on every unit, base or effective; judged at the unit's
    /// first block, like `hidden`.
    pub(crate) base_hidden: bool,
    pub(crate) emits: bool,
    pub(crate) separator: bool,
}

impl LayoutUnit {
    /// The tight-list identity of the unit's first block: its quote
    /// level when it is a list item, `None` otherwise. Table units
    /// start at a table cell, so they are never tight-list members.
    fn list_item(document: &Document, unit: &LayoutUnit) -> Option<u8> {
        match document.blocks[unit.block_start].kind {
            BlockKind::ListItem { .. } => Some(document.blocks[unit.block_start].quote_level),
            _ => None,
        }
    }
}

/// Decomposes `document` into its *base* layout units (markdown
/// mode): the cursor-free decomposition the height index is built
/// from.
///
/// Pure scan of blocks plus the `<details>` stack: no source text,
/// cursor, or pixel data are consulted. `hidden == base_hidden`
/// on every unit (no cursor-in-hidden-block exception), details
/// tags are classified in their rendered (non-revealed) form, and
/// `emits`/`separator` describe that rendered form — exactly the
/// decomposition for a Normal-mode cursor, and the input
/// [`effective_units`] transforms at materialization time for a
/// specific cursor/reveal (slice 1 split; see
/// `docs/architecture/windowed-layout.md` §2.1).
#[must_use]
pub(crate) fn layout_units_base(
    document: &Document,
    collapsed_details: &HashSet<u64>,
) -> Vec<LayoutUnit> {
    // Base hidden flags: the `<details>` stack evaluation with no
    // cursor exception (`reveal_active_block: false` makes
    // `hidden_details_blocks` ignore the cursor entirely).
    let hidden = hidden_details_blocks(document, collapsed_details, None, false);
    // Ids that have a Summary sibling anywhere: an Open with one is
    // structural (emits nothing); without one it emits the synthetic
    // label. Whole-document set, as the old loop computed inline.
    let details_summary_ids: HashSet<u64> = document
        .blocks
        .iter()
        .filter(|block| block.details_part == Some(DetailsPart::Summary))
        .filter_map(|block| block.details_id)
        .collect();

    let mut units: Vec<LayoutUnit> = Vec::new();
    let mut index = 0;
    while index < document.blocks.len() {
        let block = &document.blocks[index];
        let unit_hidden = hidden[index];
        if is_table_cell(block) {
            // Consecutive cell run: one fallback unit for the whole
            // run when any cell lacks info, otherwise one grid unit
            // per same-`table_id` segment. Hidden is judged at the
            // unit's first block only, as in the old loop.
            let mut run_end = index + 1;
            while run_end < document.blocks.len() && is_table_cell(&document.blocks[run_end]) {
                run_end += 1;
            }
            if document.blocks[index..run_end]
                .iter()
                .any(|cell| cell.table_cell.is_none())
            {
                units.push(LayoutUnit {
                    block_start: index,
                    block_end: run_end,
                    kind: UnitKind::TableFallback,
                    hidden: unit_hidden,
                    base_hidden: unit_hidden,
                    emits: !unit_hidden,
                    separator: false,
                });
                index = run_end;
            } else {
                let table_id = block.table_cell.expect("checked above").table_id;
                let mut segment_end = index + 1;
                while segment_end < run_end
                    && document.blocks[segment_end]
                        .table_cell
                        .is_some_and(|info| info.table_id == table_id)
                {
                    segment_end += 1;
                }
                units.push(LayoutUnit {
                    block_start: index,
                    block_end: segment_end,
                    kind: UnitKind::TableGrid,
                    hidden: unit_hidden,
                    base_hidden: unit_hidden,
                    emits: !unit_hidden,
                    separator: false,
                });
                index = segment_end;
            }
            continue;
        }
        // Base classification is the rendered (non-revealed) form;
        // materialization-time reveal is applied afterwards by
        // `effective_units`.
        let (kind, emits) = if unit_hidden {
            // Hidden single blocks keep their would-be kind for
            // callers that inspect the decomposition; emission is
            // governed by `hidden`/`emits` above all.
            let kind = match block.details_part {
                Some(DetailsPart::Summary) => UnitKind::DetailsSummary,
                _ => UnitKind::Block,
            };
            (kind, false)
        } else {
            match block.details_part {
                Some(DetailsPart::Close) => (UnitKind::DetailsStructural, false),
                Some(DetailsPart::Open) => {
                    let has_summary_sibling = block
                        .details_id
                        .is_some_and(|id| details_summary_ids.contains(&id));
                    if has_summary_sibling {
                        (UnitKind::DetailsStructural, false)
                    } else {
                        (UnitKind::DetailsSynthetic, true)
                    }
                }
                Some(DetailsPart::Summary) => (UnitKind::DetailsSummary, true),
                _ => (UnitKind::Block, true),
            }
        };
        units.push(LayoutUnit {
            block_start: index,
            block_end: index + 1,
            kind,
            hidden: unit_hidden,
            base_hidden: unit_hidden,
            emits,
            separator: false,
        });
        index += 1;
    }

    assign_separators(document, &mut units);
    units
}

/// (Re)assigns every unit's `separator` flag from the current
/// `emits` state: separator attribution is charged to the
/// following (emitting) unit. Non-emitting units neither take a
/// separator nor update the first-emitted / tight-list state —
/// the exact state machine the old loop threaded through its
/// iterations. Shared by the base decomposition and by
/// [`effective_units`], whose reveal transform can change which
/// units emit.
fn assign_separators(document: &Document, units: &mut [LayoutUnit]) {
    let mut first_emitted = true;
    let mut previous_list_item: Option<u8> = None;
    for unit in units.iter_mut() {
        unit.separator = false;
        if !unit.emits {
            continue;
        }
        let current_list_item = LayoutUnit::list_item(document, unit);
        let same_tight_list = !first_emitted
            && current_list_item.is_some()
            && previous_list_item == current_list_item;
        unit.separator = !first_emitted && !same_tight_list;
        first_emitted = false;
        previous_list_item = current_list_item;
    }
}

/// Applies materialization-time reveal to a base decomposition:
/// the cursor-in-hidden-`<details>` exception and the revealed
/// details-tag classification, for one specific cursor.
///
/// This is the slice-1 split (windowed-layout §2.1): the height
/// index is built from [`layout_units_base`] units, whose
/// `base_hidden` flags and rendered-form kinds/separators are
/// cursor-free; whatever a given cursor reveals is decided here,
/// per materialization, so cursor moves never invalidate heights.
/// The transform reproduces the pre-split `layout_units`
/// behaviour exactly:
///
/// - a base-hidden unit whose first block contains the cursor
///   (reveal on) becomes unhidden and emitting — judged at the
///   unit's first block only, as the old loop judged table units;
/// - a revealed single-block unit (cursor inside, reveal on)
///   becomes a plain [`UnitKind::Block`] emitting its source
///   lines, whatever its rendered-form details kind was
///   (structural Open/Close, synthetic Open, Summary);
/// - table units keep their kind; only their emission follows the
///   effective hidden flag (per-cell reveal happens inside
///   materialization, as before);
/// - separators are recomputed over the effective emission
///   state, whole-document (never window-local).
#[must_use]
pub(crate) fn effective_units(
    base_units: &[LayoutUnit],
    document: &Document,
    cursor: Option<ByteOffset>,
    reveal_active_block: bool,
) -> Vec<LayoutUnit> {
    let mut units: Vec<LayoutUnit> = base_units.to_vec();
    for unit in &mut units {
        let block = &document.blocks[unit.block_start];
        let revealed =
            reveal_active_block && cursor.is_some_and(|position| block.source.contains(position));
        let effective_hidden = unit.base_hidden && !revealed;
        unit.hidden = effective_hidden;
        match unit.kind {
            UnitKind::TableGrid | UnitKind::TableFallback => {
                unit.emits = !effective_hidden;
            }
            UnitKind::Block
            | UnitKind::DetailsSummary
            | UnitKind::DetailsSynthetic
            | UnitKind::DetailsStructural => {
                if effective_hidden {
                    unit.kind = match block.details_part {
                        Some(DetailsPart::Summary) => UnitKind::DetailsSummary,
                        _ => UnitKind::Block,
                    };
                    unit.emits = false;
                } else if revealed {
                    unit.kind = UnitKind::Block;
                    unit.emits = true;
                }
                // Otherwise not hidden and not revealed: base_hidden
                // is false here (effective_hidden == base_hidden &&
                // !revealed), so the base kind/emits already are the
                // rendered-form classification.
            }
        }
    }
    assign_separators(document, &mut units);
    units
}

/// Decomposes `document` into layout units for one specific cursor
/// (markdown mode): the base decomposition
/// ([`layout_units_base`]) with materialization-time reveal
/// applied ([`effective_units`]).
///
/// Pure scan of blocks plus the `<details>` stack: no source text
/// and no pixel data are consulted. `collapsed_details`, `cursor`,
/// and `reveal_active_block` are the same inputs
/// `hidden_details_blocks` and the old loop's reveal checks used,
/// so `hidden`/`emits`/`separator` reproduce the full-layout loop
/// exactly for this cursor (the slice-0 characterization tests pin
/// this); `base_hidden` additionally records the cursor-free flag
/// for height-index consumers.
#[must_use]
pub(crate) fn layout_units(
    document: &Document,
    collapsed_details: &HashSet<u64>,
    cursor: Option<ByteOffset>,
    reveal_active_block: bool,
) -> Vec<LayoutUnit> {
    let base = layout_units_base(document, collapsed_details);
    effective_units(&base, document, cursor, reveal_active_block)
}

/// One plain-text source row (plain mode has no blocks; the unit is
/// the source row). `start` is the absolute byte offset of the row's
/// first grapheme; a trailing `\r` of a CRLF pair is dropped from
/// `text` while the offset still counts the raw bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlainRow<'a> {
    pub(crate) index: usize,
    pub(crate) start: usize,
    pub(crate) text: &'a str,
}

/// Enumerates the plain-text units of `source`: rows split on `\n`,
/// with a trailing newline terminating the last row instead of
/// opening an extra blank one (an all-empty source still yields one
/// row). This is the plain-mode analogue of [`layout_units`].
#[must_use]
pub(crate) fn plain_row_units(source: &str) -> Vec<PlainRow<'_>> {
    let mut rows: Vec<PlainRow<'_>> = Vec::new();
    let mut offset = 0usize;
    for line in source.split('\n') {
        rows.push(PlainRow {
            index: rows.len(),
            start: offset,
            text: line.strip_suffix('\r').unwrap_or(line),
        });
        offset = offset.saturating_add(line.len()).saturating_add(1);
    }
    if source.ends_with('\n') && rows.len() > 1 {
        rows.pop();
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use tide_document::{Block, BlockKind};
    use tide_markdown_api::MarkdownParser;
    use tide_markdown_pulldown::PulldownParser;
    use tide_types::{ByteOffset, Revision, SourceRange};
    use unicode_segmentation::UnicodeSegmentation;

    fn parse(source: &str) -> Document {
        PulldownParser::new()
            .parse(source, Revision::INITIAL)
            .expect("parse")
    }

    fn shape(units: &[LayoutUnit]) -> Vec<(UnitKind, bool, bool, bool)> {
        units
            .iter()
            .map(|unit| (unit.kind, unit.hidden, unit.emits, unit.separator))
            .collect()
    }

    #[test]
    fn units_partition_blocks_and_mark_tight_list_separators() {
        let doc = parse("- a\n- b\n\npara\n");
        let units = layout_units(&doc, &HashSet::new(), None, false);
        assert_eq!(units.len(), doc.blocks.len(), "{units:?}");
        assert_eq!(
            shape(&units),
            vec![
                (UnitKind::Block, false, true, false),
                (UnitKind::Block, false, true, false),
                (UnitKind::Block, false, true, true),
            ]
        );
        for (position, unit) in units.iter().enumerate() {
            assert_eq!((unit.block_start, unit.block_end), (position, position + 1));
        }
    }

    #[test]
    fn units_mark_hidden_and_structural_details_without_separators() {
        let source = "<details>\n<summary>T</summary>\n\nBody.\n\n</details>\n\nAfter.\n";
        let doc = parse(source);
        let collapsed: HashSet<u64> = [1].into_iter().collect();
        let units = layout_units(&doc, &collapsed, None, false);
        let kinds: Vec<UnitKind> = units.iter().map(|unit| unit.kind).collect();
        assert!(kinds.contains(&UnitKind::DetailsStructural), "{units:?}");
        assert!(kinds.contains(&UnitKind::DetailsSummary), "{units:?}");
        let hidden_body = units
            .iter()
            .find(|unit| unit.hidden)
            .expect("hidden body unit");
        assert!(
            !hidden_body.emits && !hidden_body.separator,
            "{hidden_body:?}"
        );
        // First emitted unit (the summary) takes no separator; the
        // paragraph after the details does.
        let emitting: Vec<&LayoutUnit> = units.iter().filter(|unit| unit.emits).collect();
        assert_eq!(emitting.len(), 2, "{units:?}");
        assert!(!emitting[0].separator && emitting[1].separator, "{units:?}");
    }

    #[test]
    fn units_split_adjacent_tables_and_keep_missing_info_as_one_fallback() {
        let doc = parse("| A |\n|---|\n| 1 |\n\n| B |\n|---|\n| 2 |\n");
        let units = layout_units(&doc, &HashSet::new(), None, false);
        assert_eq!(units.len(), 2, "{units:?}");
        assert!(
            units.iter().all(|unit| unit.kind == UnitKind::TableGrid),
            "{units:?}"
        );
        assert_eq!(
            (units[0].block_start, units[1].block_start),
            (0, units[0].block_end)
        );
        assert!(!units[0].separator && units[1].separator, "{units:?}");

        // Hand-built mixed-info run: one fallback unit for the run.
        let cell = |start: usize, text: &str, info: Option<tide_document::TableCellInfo>| {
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
            block.table_cell = info;
            block
        };
        let info = tide_document::TableCellInfo {
            header: false,
            align: tide_document::TableAlign::None,
            column: 0,
            table_id: 0,
            row: 0,
        };
        let doc = Document {
            revision: Revision::INITIAL,
            blocks: vec![cell(0, "A", Some(info)), cell(2, "B", None)],
        };
        let units = layout_units(&doc, &HashSet::new(), None, false);
        assert_eq!(units.len(), 1, "{units:?}");
        assert_eq!(units[0].kind, UnitKind::TableFallback);
        assert_eq!((units[0].block_start, units[0].block_end), (0, 2));
        assert!(units[0].emits && !units[0].separator, "{units:?}");
    }

    #[test]
    fn units_mark_summary_less_open_as_synthetic() {
        let doc = parse("<details>\nBody.\n</details>\n");
        let units = layout_units(&doc, &HashSet::new(), None, false);
        let synthetic = units
            .iter()
            .find(|unit| unit.kind == UnitKind::DetailsSynthetic)
            .expect("synthetic unit");
        assert!(synthetic.emits && !synthetic.hidden, "{synthetic:?}");
    }

    #[test]
    fn base_units_are_cursor_free_and_effective_applies_reveal() {
        // Slice-1 split: the base decomposition never sees the
        // cursor (hidden flag stays set for a collapsed body);
        // the effective decomposition unhides exactly the block
        // under a revealed cursor, at materialization time.
        let source = "<details>\n<summary>T</summary>\n\nBody text.\n\n</details>\n\nAfter.\n";
        let doc = parse(source);
        let collapsed: HashSet<u64> = [1].into_iter().collect();
        let base = layout_units_base(&doc, &collapsed);
        let body = base
            .iter()
            .find(|unit| unit.base_hidden)
            .expect("hidden body unit in base");
        assert!(
            body.hidden && !body.emits,
            "base keeps body hidden: {body:?}"
        );

        // No cursor / no reveal: effective == base exactly.
        assert_eq!(effective_units(&base, &doc, None, false), base);
        assert_eq!(layout_units(&doc, &collapsed, None, false), base);

        // Cursor inside the hidden body with reveal on: that unit
        // unhides and emits as a plain Block, while `base_hidden`
        // still records the cursor-free flag the index keys on.
        let cursor = ByteOffset(source.find("Body").expect("body byte"));
        let effective = effective_units(&base, &doc, Some(cursor), true);
        let revealed = effective
            .iter()
            .find(|unit| unit.base_hidden)
            .expect("base-hidden unit in effective");
        assert!(
            !revealed.hidden && revealed.emits && revealed.kind == UnitKind::Block,
            "cursor unit unhidden at materialization: {revealed:?}"
        );
        // The public full-layout decomposition agrees.
        assert_eq!(
            layout_units(&doc, &collapsed, Some(cursor), true),
            effective
        );

        // Same cursor without reveal: the exception does not
        // apply (Normal mode renders the collapsed projection).
        let unrevealed = effective_units(&base, &doc, Some(cursor), false);
        assert_eq!(unrevealed, base, "no reveal, no exception: {unrevealed:?}");
    }

    #[test]
    fn plain_row_units_split_crlf_and_trailing_newline() {
        let rows = plain_row_units("a\r\nbb\n");
        assert_eq!(
            rows.iter()
                .map(|row| (row.index, row.start, row.text))
                .collect::<Vec<_>>(),
            vec![(0, 0, "a"), (1, 3, "bb")]
        );
        assert_eq!(plain_row_units("").len(), 1, "empty source is one row");
        assert_eq!(
            plain_row_units("a\n\n").len(),
            2,
            "blank row before final newline"
        );
    }
}
