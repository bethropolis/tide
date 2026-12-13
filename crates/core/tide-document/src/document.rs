//! A parsed document: derived data tagged with its source revision.

use std::collections::{HashMap, HashSet};

use tide_types::{ByteOffset, Revision, SourceRange};

use crate::block::{Block, BlockInvariantError, DetailsPart};

/// A parsed document: derived data tagged with the buffer [`Revision`] it
/// was computed from. Stale documents (older revision than the buffer) must
/// be discarded by the application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    /// Buffer revision this document was parsed from.
    pub revision: Revision,
    /// Leaf blocks in document order.
    pub blocks: Vec<Block>,
}

/// The first incoherent block in a [`Document`] (see [`Document::validate`]).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("block {block_index} is incoherent: {error}")]
pub struct DocumentInvariantError {
    pub block_index: usize,
    pub error: BlockInvariantError,
}

/// Outcome of a successful [`Document::splice_window`] (design §7
/// contract with windowed layout): everything `refresh` needs to
/// maintain derived indexes in the same call as the splice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpliceInfo {
    /// Index of the first block that changed (the `start` passed to
    /// [`Document::splice_window`]): blocks before it are
    /// element-identical to the pre-edit document.
    pub first_changed_block: usize,
    /// Net byte-length change applied to every suffix offset.
    pub len_delta: isize,
    /// Old `details_id` → new `details_id` remap for applying a
    /// collapsed-details set across the splice (design §3.3):
    /// prefix ids map to themselves, window ids match by ordinal
    /// among `Open` blocks (nth old ↔ nth new; surplus old ids are
    /// absent and must be dropped), and suffix ids shift by the
    /// change in distinct `Open` count. `None` means the mapping is
    /// ambiguous (duplicate `Open` ids, or a shifted id colliding
    /// with another element): the caller must clear its collapsed
    /// set rather than risk folding the wrong element. The splice
    /// itself still succeeded in that case.
    pub details_remap: Option<HashMap<u64, u64>>,
}

/// Shifts a byte offset by `len_delta`, or `None` when the result
/// would be negative (incoherent edit/suffix pair).
fn shifted_offset(offset: usize, len_delta: isize) -> Option<usize> {
    let shifted = offset as i64 + len_delta as i64;
    usize::try_from(shifted).ok()
}

/// Shifts one range by `len_delta`; callers pre-validate with
/// [`shifted_offset`] so every endpoint stays non-negative.
fn shift_range(range: &mut SourceRange, len_delta: isize) {
    range.start = ByteOffset(shifted_offset(range.start.get(), len_delta).unwrap_or(0));
    range.end = ByteOffset(shifted_offset(range.end.get(), len_delta).unwrap_or(0));
}

/// Distinct `table_id`s carried by `blocks`.
fn distinct_table_ids(blocks: &[Block]) -> HashSet<u32> {
    blocks
        .iter()
        .filter_map(|block| block.table_cell.map(|cell| cell.table_id))
        .collect()
}

/// Distinct `details_id`s carried by `blocks`, in first-appearance order.
fn distinct_details_ids(blocks: &[Block]) -> Vec<u64> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for block in blocks {
        if let Some(id) = block.details_id
            && seen.insert(id)
        {
            ids.push(id);
        }
    }
    ids
}

/// Distinct `details_id`s on `Open` blocks, in first-appearance
/// order, plus whether any id repeats across two `Open` blocks
/// (incoherent — ordinal matching would be ambiguous).
fn open_details_ids(blocks: &[Block]) -> (Vec<u64>, bool) {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    let mut duplicate = false;
    for block in blocks {
        if block.details_part == Some(DetailsPart::Open)
            && let Some(id) = block.details_id
        {
            if seen.insert(id) {
                ids.push(id);
            } else {
                duplicate = true;
            }
        }
    }
    (ids, duplicate)
}

impl Document {
    /// Creates an empty document for `revision`.
    #[must_use]
    pub fn new(revision: Revision) -> Self {
        Self {
            revision,
            blocks: Vec::new(),
        }
    }

    /// The block whose source range contains `byte`, if any.
    #[must_use]
    pub fn block_at_byte(&self, byte: ByteOffset) -> Option<&Block> {
        self.blocks.iter().find(|block| block.source.contains(byte))
    }

    /// Index of the block whose source range contains `byte`, if any.
    #[must_use]
    pub fn block_index_at_byte(&self, byte: ByteOffset) -> Option<usize> {
        self.blocks
            .iter()
            .position(|block| block.source.contains(byte))
    }

    /// Blocks whose source ranges overlap `range` (half-open).
    pub fn blocks_overlapping(&self, range: SourceRange) -> impl Iterator<Item = &Block> {
        self.blocks
            .iter()
            .filter(move |block| block.source.overlaps(range))
    }

    /// Splices a reparsed window into this document in place
    /// (design §3.3): blocks `[start, end)` (pre-edit indexing) are
    /// replaced by `new_blocks` (post-edit coordinates, with
    /// table/details ids already seeded from the unchanged prefix
    /// by the parser), suffix blocks shift by `len_delta` — every
    /// byte range (`source`, `grapheme_sources`, inline sources) —
    /// and suffix `table_id`s shift by Δ = distinct table ids in
    /// `new_blocks` − distinct in the replaced window, `details_id`s
    /// likewise over `Open` blocks. The constant shifts are sound
    /// only when the window boundaries sit at parser-safe reset
    /// points (empty container stack on both sides), which the
    /// caller/windowed parser must have established; prefix blocks
    /// are left element-identical.
    ///
    /// Returns [`SpliceInfo`] on success, including the collapsed-
    /// details remap (see [`SpliceInfo::details_remap`]). Returns
    /// `None` — leaving `self` unchanged — when the range is out of
    /// bounds (`start > end` or `end > len`) or a shifted suffix
    /// offset/id would go negative or overflow: the caller must
    /// fall back to a whole-document parse. `revision` is stored
    /// only on success.
    pub fn splice_window(
        &mut self,
        start: usize,
        end: usize,
        new_blocks: Vec<Block>,
        len_delta: isize,
        revision: Revision,
    ) -> Option<SpliceInfo> {
        if start > end || end > self.blocks.len() {
            return None;
        }
        let (head, suffix) = self.blocks.split_at(end);
        let (prefix, old_window) = head.split_at(start);

        let table_delta = distinct_table_ids(&new_blocks).len() as i64
            - distinct_table_ids(old_window).len() as i64;
        let (old_opens, old_dup) = open_details_ids(old_window);
        let (new_opens, new_dup) = open_details_ids(&new_blocks);
        let details_delta = new_opens.len() as i64 - old_opens.len() as i64;

        // Pre-validate every suffix shift before mutating anything,
        // so an incoherent (len_delta, suffix) pair fails cleanly.
        for block in suffix {
            let ranges = std::iter::once(&block.source)
                .chain(block.grapheme_sources.iter())
                .chain(block.inlines.iter().map(|span| &span.source));
            for range in ranges {
                if shifted_offset(range.start.get(), len_delta).is_none()
                    || shifted_offset(range.end.get(), len_delta).is_none()
                {
                    return None;
                }
            }
            if let Some(cell) = &block.table_cell
                && !(0..=i64::from(u32::MAX)).contains(&(i64::from(cell.table_id) + table_delta))
            {
                return None;
            }
            if let Some(id) = block.details_id
                && !(0..=i128::from(u64::MAX))
                    .contains(&(i128::from(id) + i128::from(details_delta)))
            {
                return None;
            }
        }

        // Collapsed-details remap (§3.3): prefix identity, window by
        // ordinal among Open blocks, suffix shifted by Δ. Ambiguous
        // (duplicate Open ids, an Open id shared across the prefix/
        // window boundary, or two old ids landing on one new id)
        // ⇒ None; the caller clears its collapsed set.
        let (prefix_opens, _) = open_details_ids(prefix);
        let ambiguous = old_dup
            || new_dup
            || prefix_opens
                .iter()
                .any(|id| old_opens.contains(id) || new_opens.contains(id));
        let details_remap = if ambiguous {
            None
        } else {
            let mut remap: HashMap<u64, u64> = HashMap::new();
            for id in distinct_details_ids(prefix) {
                remap.insert(id, id);
            }
            for (old, new) in old_opens.iter().zip(new_opens.iter()) {
                remap.insert(*old, *new);
            }
            let mut collision = false;
            for id in distinct_details_ids(suffix) {
                let shifted = (i128::from(id) + i128::from(details_delta)) as u64;
                if remap.insert(id, shifted).is_some() {
                    collision = true;
                }
            }
            let mut values = remap.values().copied().collect::<Vec<_>>();
            values.sort_unstable();
            if collision || values.windows(2).any(|pair| pair[0] == pair[1]) {
                None
            } else {
                Some(remap)
            }
        };

        // Shift the suffix in place, then splice. `Vec::splice`
        // keeps the prefix elements untouched and moves no suffix
        // block (§7a: windowed layout may retain prefix heights).
        for block in &mut self.blocks[end..] {
            shift_range(&mut block.source, len_delta);
            for grapheme in &mut block.grapheme_sources {
                shift_range(grapheme, len_delta);
            }
            for span in &mut block.inlines {
                shift_range(&mut span.source, len_delta);
            }
            if let Some(cell) = &mut block.table_cell {
                cell.table_id = (i64::from(cell.table_id) + table_delta) as u32;
            }
            if let Some(id) = block.details_id {
                block.details_id = Some((i128::from(id) + i128::from(details_delta)) as u64);
            }
        }
        self.blocks.splice(start..end, new_blocks);
        self.revision = revision;

        Some(SpliceInfo {
            first_changed_block: start,
            len_delta,
            details_remap,
        })
    }

    /// Whether this document was computed from a different revision
    /// than `current`, i.e. its derived data is stale and must be discarded.
    #[must_use]
    pub fn is_stale(&self, current: Revision) -> bool {
        self.revision != current
    }

    /// Whether every block's `grapheme_sources` length matches its
    /// plain-text grapheme count (the mapping invariant layout relies on).
    #[must_use]
    pub fn grapheme_sources_consistent(&self) -> bool {
        self.blocks
            .iter()
            .all(|block| block.grapheme_sources.len() == block.grapheme_count())
    }

    /// Checks every block's coherence invariants; reports the first failure.
    pub fn validate(&self) -> Result<(), DocumentInvariantError> {
        for (block_index, block) in self.blocks.iter().enumerate() {
            block
                .validate()
                .map_err(|error| DocumentInvariantError { block_index, error })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{BlockKind, DetailsPart, InlineKind, InlineSpan, TableAlign, TableCellInfo};
    use tide_types::ByteOffset;
    fn sample_document() -> Document {
        let mut doc = Document::new(Revision(3));
        let mut first = Block::new(
            BlockKind::Paragraph,
            SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(4),
            },
        );
        first.text = "ab".to_owned();
        first.grapheme_sources = vec![
            SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(1),
            },
            SourceRange {
                start: ByteOffset(1),
                end: ByteOffset(2),
            },
        ];
        let mut second = Block::new(
            BlockKind::Heading { level: 1 },
            SourceRange {
                start: ByteOffset(5),
                end: ByteOffset(9),
            },
        );
        second.text = "cd".to_owned();
        second.grapheme_sources = vec![
            SourceRange {
                start: ByteOffset(6),
                end: ByteOffset(7),
            },
            SourceRange {
                start: ByteOffset(7),
                end: ByteOffset(8),
            },
        ];
        doc.blocks = vec![first, second];
        doc
    }

    #[test]
    fn document_queries_and_staleness() {
        let doc = sample_document();
        assert!(!doc.is_stale(Revision(3)));
        assert!(doc.is_stale(Revision(4)));
        assert_eq!(doc.block_index_at_byte(ByteOffset(6)), Some(1));
        assert_eq!(
            doc.block_index_at_byte(ByteOffset(4)),
            Some(0),
            "end-inclusive containment"
        );
        assert_eq!(doc.block_at_byte(ByteOffset(50)), None);
        let overlapping: Vec<_> = doc
            .blocks_overlapping(SourceRange {
                start: ByteOffset(3),
                end: ByteOffset(6),
            })
            .map(|b| b.source)
            .collect();
        assert_eq!(overlapping.len(), 2);
        let none: Vec<_> = doc
            .blocks_overlapping(SourceRange {
                start: ByteOffset(4),
                end: ByteOffset(5),
            })
            .collect();
        assert!(none.is_empty(), "the gap between blocks overlaps neither");
        assert!(doc.grapheme_sources_consistent());

        let mut broken = sample_document();
        broken.blocks[0].grapheme_sources.pop();
        assert!(!broken.grapheme_sources_consistent());
    }
    #[test]
    fn blocks_overlapping_excludes_touching_and_empty_ranges() {
        let doc = sample_document(); // blocks [0,4] and [5,9]
        let sources = |range: SourceRange| {
            doc.blocks_overlapping(range)
                .map(|block| block.source)
                .collect::<Vec<_>>()
        };
        // Ends exactly at the second block's start: first only.
        assert_eq!(
            sources(SourceRange {
                start: ByteOffset(3),
                end: ByteOffset(5)
            }),
            [SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(4)
            }]
        );
        // Starts exactly at the first block's end: second only.
        assert_eq!(
            sources(SourceRange {
                start: ByteOffset(4),
                end: ByteOffset(6)
            }),
            [SourceRange {
                start: ByteOffset(5),
                end: ByteOffset(9)
            }]
        );
        // Touches the second block's end exactly: nothing.
        assert!(
            sources(SourceRange {
                start: ByteOffset(9),
                end: ByteOffset(20)
            })
            .is_empty()
        );
        // A range covering both blocks (and the gap) returns both.
        assert_eq!(
            sources(SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(9)
            })
            .len(),
            2
        );
        // Empty ranges overlap nothing, even strictly inside a block
        // (half-open `overlaps` semantics, unlike containment queries).
        assert!(
            sources(SourceRange {
                start: ByteOffset(1),
                end: ByteOffset(1)
            })
            .is_empty()
        );
        assert!(sources(SourceRange::point(ByteOffset(0))).is_empty());
        assert!(sources(SourceRange::point(ByteOffset(7))).is_empty());
    }
    #[test]
    fn block_index_at_byte_gaps_and_inclusive_ends() {
        let mut doc = Document::new(Revision::INITIAL);
        doc.blocks = vec![
            Block::new(
                BlockKind::Paragraph,
                SourceRange {
                    start: ByteOffset(0),
                    end: ByteOffset(2),
                },
            ),
            Block::new(
                BlockKind::Paragraph,
                SourceRange {
                    start: ByteOffset(10),
                    end: ByteOffset(12),
                },
            ),
        ];
        // Interior of the 3..10 gap belongs to neither block.
        assert_eq!(doc.block_index_at_byte(ByteOffset(3)), None);
        assert_eq!(doc.block_index_at_byte(ByteOffset(9)), None);
        assert_eq!(doc.block_at_byte(ByteOffset(5)), None);
        // Starts and (inclusive) ends belong to their block.
        assert_eq!(doc.block_index_at_byte(ByteOffset(0)), Some(0));
        assert_eq!(
            doc.block_index_at_byte(ByteOffset(2)),
            Some(0),
            "end-inclusive"
        );
        assert_eq!(doc.block_index_at_byte(ByteOffset(10)), Some(1));
        assert_eq!(
            doc.block_index_at_byte(ByteOffset(12)),
            Some(1),
            "end-inclusive"
        );
        assert_eq!(doc.block_index_at_byte(ByteOffset(13)), None);

        let empty = Document::new(Revision::INITIAL);
        assert_eq!(empty.block_index_at_byte(ByteOffset(0)), None);
        assert_eq!(empty.block_at_byte(ByteOffset(0)), None);
        assert!(
            empty
                .blocks_overlapping(SourceRange {
                    start: ByteOffset(0),
                    end: ByteOffset(10)
                })
                .next()
                .is_none()
        );
    }
    #[test]
    fn grapheme_sources_consistent_empty_and_too_many_sources() {
        // An empty document is trivially consistent.
        assert!(Document::new(Revision::INITIAL).grapheme_sources_consistent());

        // Empty text with a stray source range is inconsistent.
        let mut doc = Document::new(Revision::INITIAL);
        let mut block = Block::new(
            BlockKind::Paragraph,
            SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(2),
            },
        );
        block.grapheme_sources = vec![SourceRange::point(ByteOffset(0))];
        doc.blocks = vec![block];
        assert!(!doc.grapheme_sources_consistent());

        // More sources than graphemes is inconsistent in the other
        // direction from the popped-source case above.
        let mut doc = sample_document();
        doc.blocks[0]
            .grapheme_sources
            .push(SourceRange::point(ByteOffset(2)));
        assert!(!doc.grapheme_sources_consistent());
    }

    // --- splice_window (design §3.3/§4.1) ---

    /// Paragraph with a 1:1 grapheme map over ASCII `text`.
    fn para_at(start: usize, end: usize, text: &str) -> Block {
        let mut block = Block::new(
            BlockKind::Paragraph,
            SourceRange {
                start: ByteOffset(start),
                end: ByteOffset(end),
            },
        );
        block.text = text.to_owned();
        block.grapheme_sources = text
            .char_indices()
            .map(|(offset, ch)| SourceRange {
                start: ByteOffset(start + offset),
                end: ByteOffset(start + offset + ch.len_utf8()),
            })
            .collect();
        block
    }

    fn cell_at(
        start: usize,
        end: usize,
        text: &str,
        table_id: u32,
        row: u32,
        header: bool,
    ) -> Block {
        let mut block = para_at(start, end, text);
        block.kind = BlockKind::TableCell;
        assert!(block.set_table_cell(Some(TableCellInfo {
            header,
            align: TableAlign::default(),
            column: 0,
            table_id,
            row,
        })));
        block
    }

    fn details_at(start: usize, end: usize, text: &str, id: u64, part: DetailsPart) -> Block {
        let mut block = para_at(start, end, text);
        assert!(block.set_details(Some(id), Some(part)));
        block
    }

    fn doc_with(blocks: Vec<Block>) -> Document {
        let mut document = Document::new(Revision::INITIAL);
        document.blocks = blocks;
        document
    }

    #[test]
    fn splice_shifts_suffix_ranges_by_positive_and_negative_delta() {
        for len_delta in [3isize, -2] {
            let mut suffix = para_at(12, 16, "dddd");
            suffix.inlines.push(InlineSpan {
                kind: InlineKind::Emphasis,
                source: SourceRange {
                    start: ByteOffset(13),
                    end: ByteOffset(15),
                },
                text: "dd".to_owned(),
                destination: None,
                title: None,
                label: None,
            });
            suffix.grapheme_sources[0].start = ByteOffset(12);
            let mut doc = doc_with(vec![para_at(0, 4, "aaaa"), para_at(6, 10, "bbbb"), suffix]);
            let prefix_before = doc.blocks[0].clone();
            let new_middle_end = (10 + len_delta) as usize;
            let info = doc
                .splice_window(
                    1,
                    2,
                    vec![para_at(6, new_middle_end, "bbbbbb")],
                    len_delta,
                    Revision(5),
                )
                .expect("splice applies");
            assert_eq!(info.first_changed_block, 1);
            assert_eq!(info.len_delta, len_delta);
            assert_eq!(
                info.details_remap,
                Some(HashMap::new()),
                "no details anywhere: empty identity remap"
            );
            assert_eq!(doc.revision, Revision(5));
            assert_eq!(doc.blocks.len(), 3);
            assert_eq!(doc.blocks[0], prefix_before, "prefix is element-identical");
            let shifted = &doc.blocks[2];
            assert_eq!(shifted.source.start.get(), (12 + len_delta) as usize);
            assert_eq!(shifted.source.end.get(), (16 + len_delta) as usize);
            assert_eq!(
                shifted.grapheme_sources[0].start.get(),
                (12 + len_delta) as usize
            );
            assert_eq!(
                shifted.inlines[0].source.start.get(),
                (13 + len_delta) as usize
            );
            assert_eq!(
                shifted.inlines[0].source.end.get(),
                (15 + len_delta) as usize
            );
            doc.validate().expect("spliced document is coherent");
            assert!(doc.grapheme_sources_consistent());
        }
    }

    #[test]
    fn splice_table_delta_renumbers_suffix_ids() {
        // Add a table inside the window: suffix shifts up by one.
        let mut doc = doc_with(vec![
            cell_at(0, 3, "A", 0, 0, true),
            para_at(5, 9, "word"),
            cell_at(11, 14, "B", 1, 0, true),
        ]);
        // Window replaces the paragraph with two tables (ids seeded
        // 1 and 2 after the prefix's table 0); post-edit the old
        // suffix table sat at id 1 and must become 3.
        let info = doc
            .splice_window(
                1,
                2,
                vec![
                    cell_at(5, 8, "C", 1, 0, true),
                    cell_at(10, 13, "D", 2, 0, true),
                ],
                4,
                Revision(2),
            )
            .expect("splice applies");
        assert_eq!(info.first_changed_block, 1);
        let ids: Vec<u32> = doc
            .blocks
            .iter()
            .map(|block| block.table_cell.expect("cell").table_id)
            .collect();
        assert_eq!(ids, [0, 1, 2, 3], "suffix table_id shifted by Δ=+1");
        doc.validate().expect("coherent");

        // Remove the window's table: suffix shifts down by one.
        let mut doc = doc_with(vec![
            cell_at(0, 3, "A", 0, 0, true),
            cell_at(5, 8, "B", 1, 0, true),
            cell_at(10, 13, "C", 2, 0, true),
        ]);
        doc.splice_window(1, 2, vec![para_at(5, 9, "word")], 1, Revision(2))
            .expect("splice applies");
        let ids: Vec<u32> = doc
            .blocks
            .iter()
            .filter_map(|block| block.table_cell.map(|cell| cell.table_id))
            .collect();
        assert_eq!(ids, [0, 1], "suffix table_id shifted by Δ=-1");
        doc.validate().expect("coherent");
    }

    #[test]
    fn splice_details_remap_prefix_window_suffix() {
        // Three details elements (ids 1,2,3); the window replaces
        // element 2. Prefix ids keep identity, the window matches by
        // Open ordinal, suffix ids shift by Δ.
        let build = || {
            doc_with(vec![
                details_at(0, 3, "open", 1, DetailsPart::Open),
                details_at(4, 8, "body", 1, DetailsPart::Body),
                details_at(10, 13, "open", 2, DetailsPart::Open),
                details_at(15, 18, "open", 3, DetailsPart::Open),
                details_at(19, 23, "body", 3, DetailsPart::Body),
            ])
        };

        // Same count: ordinal match, Δ=0, collapsed set unchanged.
        let mut doc = build();
        let info = doc
            .splice_window(
                2,
                3,
                vec![details_at(10, 14, "open", 2, DetailsPart::Open)],
                1,
                Revision(2),
            )
            .expect("splice applies");
        assert_eq!(
            info.details_remap,
            Some(HashMap::from([(1, 1), (2, 2), (3, 3)]))
        );

        // Add an Open inside the window (seeded id 3): suffix 3→4.
        let mut doc = build();
        let info = doc
            .splice_window(
                2,
                3,
                vec![
                    details_at(10, 13, "open", 2, DetailsPart::Open),
                    details_at(14, 17, "open", 3, DetailsPart::Open),
                ],
                4,
                Revision(2),
            )
            .expect("splice applies");
        assert_eq!(
            info.details_remap,
            Some(HashMap::from([(1, 1), (2, 2), (3, 4)])),
            "prefix identity, window ordinal, suffix shifted by Δ=+1"
        );
        let suffix_ids: Vec<Option<u64>> = doc.blocks.iter().map(|b| b.details_id).collect();
        assert_eq!(
            suffix_ids,
            [Some(1), Some(1), Some(2), Some(3), Some(4), Some(4)],
            "window blocks keep seeded ids; suffix blocks shifted"
        );
        doc.validate().expect("coherent");

        // Remove the window's element: suffix 3→2; old id 2 is
        // absent from the remap, so a collapsed set {1,2,3} applied
        // through it keeps {1,2} (the shifted old 3) and drops 2.
        let mut doc = build();
        let info = doc
            .splice_window(2, 3, vec![para_at(10, 14, "word")], 1, Revision(2))
            .expect("splice applies");
        let remap = info.details_remap.expect("unambiguous remap");
        assert_eq!(remap, HashMap::from([(1, 1), (3, 2)]));
        let collapsed: std::collections::HashSet<u64> = [1, 2, 3]
            .iter()
            .filter_map(|id| remap.get(id).copied())
            .collect();
        assert_eq!(collapsed, [1, 2].into_iter().collect());
        doc.validate().expect("coherent");
    }

    #[test]
    fn splice_ambiguous_details_remap_is_none_but_splice_applies() {
        // Two new Open blocks sharing one id: ordinal matching
        // cannot be unambiguous, so the remap is None (caller
        // clears its collapsed set) while the splice still lands.
        let mut doc = doc_with(vec![
            details_at(0, 3, "open", 1, DetailsPart::Open),
            para_at(5, 9, "word"),
        ]);
        let info = doc
            .splice_window(
                1,
                2,
                vec![
                    details_at(5, 8, "one", 1, DetailsPart::Open),
                    details_at(9, 12, "two", 1, DetailsPart::Open),
                ],
                3,
                Revision(2),
            )
            .expect("splice applies despite ambiguous remap");
        assert_eq!(info.details_remap, None);
        assert_eq!(doc.blocks.len(), 3);
        assert_eq!(doc.revision, Revision(2));
    }

    #[test]
    fn splice_delete_all_window_at_zero_and_append_at_eof() {
        // Delete-all: empty window over an empty result.
        let mut doc = doc_with(vec![para_at(0, 4, "aaaa"), para_at(6, 10, "bbbb")]);
        let info = doc
            .splice_window(0, 2, Vec::new(), -10, Revision(9))
            .expect("delete-all splice");
        assert_eq!(info.first_changed_block, 0);
        assert!(doc.blocks.is_empty());
        assert_eq!(doc.revision, Revision(9));

        // Window at 0: the result starts with exactly the new blocks.
        let mut doc = doc_with(vec![para_at(0, 4, "aaaa"), para_at(6, 10, "bbbb")]);
        let new_first = vec![para_at(0, 6, "newone")];
        doc.splice_window(0, 1, new_first.clone(), 2, Revision(9))
            .expect("window-at-0 splice");
        assert_eq!(doc.blocks[0], new_first[0]);
        assert_eq!(
            doc.blocks[1].source,
            SourceRange {
                start: ByteOffset(8),
                end: ByteOffset(12),
            },
            "suffix shifted by len_delta"
        );

        // Insert at EOF: start == end == len appends.
        let mut doc = doc_with(vec![para_at(0, 4, "aaaa")]);
        doc.splice_window(1, 1, vec![para_at(6, 10, "bbbb")], 6, Revision(9))
            .expect("append splice");
        assert_eq!(doc.blocks.len(), 2);
        assert_eq!(doc.blocks[1].text, "bbbb");
        doc.validate().expect("coherent");
    }

    #[test]
    fn splice_invalid_range_or_underflow_leaves_document_unchanged() {
        let mut doc = doc_with(vec![para_at(0, 4, "aaaa"), para_at(6, 10, "bbbb")]);
        let before = doc.clone();
        assert_eq!(
            doc.splice_window(2, 1, Vec::new(), 0, Revision(9)),
            None,
            "start > end"
        );
        assert_eq!(doc, before);
        assert_eq!(
            doc.splice_window(0, 3, Vec::new(), 0, Revision(9)),
            None,
            "end past the last block"
        );
        assert_eq!(doc, before);
        assert_eq!(
            doc.splice_window(0, 1, Vec::new(), -100, Revision(9)),
            None,
            "suffix byte offsets would go negative"
        );
        assert_eq!(doc, before, "failed splice must not mutate");
    }

    // --- splice_window grapheme alignment with combining/CRLF fixtures ---
    //
    // Regression coverage for the grapheme-source invariant behind the
    // Phase D fuzz failure (`fuzz_mixed_html_crlf_unicode`): after a
    // splice, every suffix grapheme source must still partition its
    // block's (shifted) source range on grapheme boundaries of the
    // post-edit text — a combining cluster (`e` + U+0301, 3 bytes) and
    // a CRLF pair (2 bytes, one grapheme) must never be split by the
    // shift. Fixtures are built with `tide_text` grapheme boundaries,
    // and the post-edit assertion recomputes the expected partition
    // from the post-edit block text via `tide_text` independently of
    // the splice arithmetic.

    /// Paragraph whose text is its own source slice, with per-grapheme
    /// sources computed from `tide_text` cluster boundaries (so
    /// combining sequences and CRLF pairs each get exactly one entry
    /// spanning the whole cluster).
    fn para_graphemes_at(start: usize, text: &str) -> Block {
        let mut block = Block::new(
            BlockKind::Paragraph,
            SourceRange {
                start: ByteOffset(start),
                end: ByteOffset(start + text.len()),
            },
        );
        block.text = text.to_owned();
        block.grapheme_sources = (0..tide_text::grapheme_count(text))
            .map(|i| {
                let rel = tide_text::byte_range_of_graphemes(
                    text,
                    tide_text::GraphemeIndex(i),
                    tide_text::GraphemeIndex(i + 1),
                );
                SourceRange {
                    start: ByteOffset(start + rel.start.get()),
                    end: ByteOffset(start + rel.end.get()),
                }
            })
            .collect();
        block
    }

    /// Asserts `block`'s grapheme sources are exactly the grapheme
    /// partition of its text offset by the first source's start, and
    /// lie within the block's own source range.
    fn assert_grapheme_partition(block: &Block) {
        let count = tide_text::grapheme_count(&block.text);
        assert_eq!(
            block.grapheme_sources.len(),
            count,
            "grapheme source count for {:?}",
            block.text
        );
        if count == 0 {
            return;
        }
        let base = block.grapheme_sources[0].start.get();
        for (i, source) in block.grapheme_sources.iter().enumerate() {
            let rel = tide_text::byte_range_of_graphemes(
                &block.text,
                tide_text::GraphemeIndex(i),
                tide_text::GraphemeIndex(i + 1),
            );
            assert_eq!(
                *source,
                SourceRange {
                    start: ByteOffset(base + rel.start.get()),
                    end: ByteOffset(base + rel.end.get()),
                },
                "grapheme {i} of {:?} must not split a cluster",
                block.text
            );
            assert!(
                source.start >= block.source.start && source.end <= block.source.end,
                "grapheme {i} source {source:?} outside block source {:?}",
                block.source
            );
        }
    }

    #[test]
    fn splice_shifts_combining_and_crlf_grapheme_sources_intact() {
        // Suffix block: `e`+U+0301 (one 3-byte grapheme), a CRLF pair
        // (one 2-byte grapheme), then `x`. Pre-edit it sits at 6..12.
        let suffix_text = "e\u{301}\r\nx";
        assert_eq!(tide_text::grapheme_count(suffix_text), 3);

        // Edit BEFORE the cluster, positive delta (+3): the window
        // block grows from 4 to 7 bytes; suffix shifts intact.
        let mut doc = doc_with(vec![
            para_graphemes_at(0, "aaaa"),
            para_graphemes_at(6, suffix_text),
        ]);
        doc.splice_window(0, 1, vec![para_graphemes_at(0, "aaaaaaa")], 3, Revision(2))
            .expect("splice applies");
        let shifted = &doc.blocks[1];
        assert_eq!(
            shifted.grapheme_sources,
            vec![
                SourceRange {
                    start: ByteOffset(9),
                    end: ByteOffset(12),
                },
                SourceRange {
                    start: ByteOffset(12),
                    end: ByteOffset(14),
                },
                SourceRange {
                    start: ByteOffset(14),
                    end: ByteOffset(15),
                },
            ],
            "combining cluster and CRLF grapheme shifted whole by +3"
        );
        assert_grapheme_partition(shifted);
        doc.validate().expect("coherent");

        // Edit before the cluster, negative delta (-2): suffix shifts
        // back intact, including the CRLF grapheme's 2-byte range.
        let mut doc = doc_with(vec![
            para_graphemes_at(0, "aaaa"),
            para_graphemes_at(6, suffix_text),
        ]);
        doc.splice_window(0, 1, vec![para_graphemes_at(0, "aa")], -2, Revision(2))
            .expect("splice applies");
        let shifted = &doc.blocks[1];
        assert_eq!(shifted.source.start.get(), 4);
        assert_eq!(
            shifted.grapheme_sources[0],
            SourceRange {
                start: ByteOffset(4),
                end: ByteOffset(7),
            },
            "combining cluster shifted whole by -2, never split"
        );
        assert_eq!(
            shifted.grapheme_sources[1],
            SourceRange {
                start: ByteOffset(7),
                end: ByteOffset(9),
            },
            "CRLF grapheme keeps its exact 2-byte range"
        );
        assert_grapheme_partition(shifted);
        doc.validate().expect("coherent");
    }

    #[test]
    fn splice_replace_and_delete_cluster_blocks_keep_suffix_aligned() {
        // Replacing the cluster block itself (window block carries
        // post-edit sources from the caller) leaves the following
        // suffix block's partition intact at delta 0.
        let mut doc = doc_with(vec![
            para_graphemes_at(0, "p"),
            para_graphemes_at(3, "e\u{301}\r\nx"),
            para_graphemes_at(11, "zz"),
        ]);
        doc.splice_window(
            1,
            2,
            vec![para_graphemes_at(3, "e\u{301}e\u{301}")],
            0,
            Revision(2),
        )
        .expect("splice applies");
        assert_eq!(
            doc.blocks[1].grapheme_sources,
            vec![
                SourceRange {
                    start: ByteOffset(3),
                    end: ByteOffset(6),
                },
                SourceRange {
                    start: ByteOffset(6),
                    end: ByteOffset(9),
                },
            ],
            "replacement clusters map whole, never per-char"
        );
        assert_grapheme_partition(&doc.blocks[1]);
        assert_grapheme_partition(&doc.blocks[2]);
        doc.validate().expect("coherent");

        // Deleting the cluster block (negative delta): the suffix
        // after it shifts back by the deleted byte length and its
        // graphemes still partition on cluster boundaries.
        let mut doc = doc_with(vec![
            para_graphemes_at(0, "p"),
            para_graphemes_at(3, "e\u{301}\r\nx"),
            para_graphemes_at(11, "e\u{301}z"),
        ]);
        doc.splice_window(1, 2, vec![para_graphemes_at(3, "x")], -5, Revision(2))
            .expect("splice applies");
        let tail = &doc.blocks[2];
        assert_eq!(
            tail.grapheme_sources[0],
            SourceRange {
                start: ByteOffset(6),
                end: ByteOffset(9),
            },
            "tail combining cluster shifted whole by -5"
        );
        assert_grapheme_partition(tail);
        assert_grapheme_partition(&doc.blocks[1]);
        doc.validate().expect("coherent");
    }
}
