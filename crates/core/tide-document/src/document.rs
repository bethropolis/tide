//! A parsed document: derived data tagged with its source revision.

use tide_types::{ByteOffset, Revision, SourceRange};

use crate::block::{Block, BlockInvariantError};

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
    use crate::block::BlockKind;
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
}
