//! Canonical cache fingerprints shared by the parse cache and layout cache.
//!
//! Both caches validate entries against the same two fingerprints so a
//! document/source identity means one thing across the pipeline:
//! [`SourceFingerprint`] identifies a `(revision, source text)` pair and
//! [`document_fingerprint`] identifies the parsed [`Document`] contents
//! layout reads. Hashing is cache-validation only (in-memory, never
//! persisted): a collision would serve a stale entry, which the length and
//! field coverage narrow but cannot eliminate.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use tide_document::{BlockKind, Document};
use tide_types::Revision;

/// Identity of one source snapshot: buffer revision plus a digest of the
/// text and its length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourceFingerprint {
    revision: Revision,
    source_hash: u64,
    source_len: usize,
}

impl SourceFingerprint {
    /// Fingerprints `source` as seen at `revision`.
    #[must_use]
    pub fn new(source: &str, revision: Revision) -> Self {
        let mut hasher = DefaultHasher::new();
        source.hash(&mut hasher);
        Self {
            revision,
            source_hash: hasher.finish(),
            source_len: source.len(),
        }
    }

    /// Buffer revision this fingerprint was taken at.
    #[must_use]
    pub const fn revision(self) -> Revision {
        self.revision
    }

    /// Digest of the source text.
    #[must_use]
    pub const fn source_hash(self) -> u64 {
        self.source_hash
    }

    /// Source length in UTF-8 bytes.
    #[must_use]
    pub const fn source_len(self) -> usize {
        self.source_len
    }
}

/// Digest over every [`Document`] field layout and query helpers read:
/// block kind/fields, source ranges, text, grapheme sources, inline spans
/// (kind, source, text, destination, title, label), and the list/task/
/// table/footnote/quote metadata. Kinds are hashed field-wise rather than via
/// `Debug` formatting so restyles (e.g. a changed link destination) miss.
#[must_use]
pub fn document_fingerprint(document: &Document) -> u64 {
    let mut hasher = DefaultHasher::new();
    document.revision.hash(&mut hasher);
    document.blocks.len().hash(&mut hasher);
    for block in &document.blocks {
        block.source.hash(&mut hasher);
        match &block.kind {
            BlockKind::Heading { level } => {
                0u8.hash(&mut hasher);
                level.hash(&mut hasher);
            }
            BlockKind::Paragraph => 1u8.hash(&mut hasher),
            BlockKind::BlockQuote { level, kind } => {
                2u8.hash(&mut hasher);
                level.hash(&mut hasher);
                (*kind as u8).hash(&mut hasher);
            }
            BlockKind::ListItem { prefix } => {
                3u8.hash(&mut hasher);
                prefix.hash(&mut hasher);
            }
            BlockKind::CodeBlock { language, fenced } => {
                4u8.hash(&mut hasher);
                language.hash(&mut hasher);
                fenced.hash(&mut hasher);
            }
            BlockKind::TableCell => 5u8.hash(&mut hasher),
            BlockKind::ThematicBreak => 6u8.hash(&mut hasher),
            BlockKind::HtmlBlock => 7u8.hash(&mut hasher),
            BlockKind::Other => 8u8.hash(&mut hasher),
        }
        block.text.hash(&mut hasher);
        // Layout-visible via `apply_block_align`: a document that
        // differs only in alignment must miss the layout cache.
        (block.align as u8).hash(&mut hasher);
        block.list_depth.hash(&mut hasher);
        block.task.hash(&mut hasher);
        block.table_cell.hash(&mut hasher);
        block.footnote_label.hash(&mut hasher);
        // Quote ancestry drives layout prefixes (bars/alerts) even on
        // kinds whose `BlockKind` carries no quote fields, so a
        // same-text block moving in/out of a quote must miss.
        block.quote_level.hash(&mut hasher);
        (block.quote_kind as u8).hash(&mut hasher);
        // Details identity/role drive layout skipping + summary rendering.
        block.details_id.hash(&mut hasher);
        block
            .details_part
            .map_or(0u8, |p| p as u8 + 1)
            .hash(&mut hasher);
        block.inlines.len().hash(&mut hasher);
        for span in &block.inlines {
            (span.kind as u8).hash(&mut hasher);
            span.source.hash(&mut hasher);
            span.text.hash(&mut hasher);
            span.destination.hash(&mut hasher);
            span.title.hash(&mut hasher);
            span.label.hash(&mut hasher);
        }
        block.grapheme_sources.len().hash(&mut hasher);
        for range in &block.grapheme_sources {
            range.hash(&mut hasher);
        }
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tide_document::{Block, BlockKind};
    use tide_types::{ByteOffset, SourceRange};

    #[test]
    fn source_fingerprint_covers_revision_hash_and_len() {
        let a = SourceFingerprint::new("hello", Revision::INITIAL);
        assert_eq!(a, SourceFingerprint::new("hello", Revision::INITIAL));
        assert_ne!(a, SourceFingerprint::new("hellp", Revision::INITIAL));
        assert_ne!(a, SourceFingerprint::new("hello", Revision(9)));
        assert_eq!(a.revision(), Revision::INITIAL);
        assert_eq!(a.source_len(), 5);
    }

    #[test]
    fn document_fingerprint_changes_on_inline_restyle() {
        let make = |dest: Option<&str>| {
            let mut doc = Document::new(Revision::INITIAL);
            doc.blocks.push(Block::new(
                BlockKind::Paragraph,
                SourceRange {
                    start: ByteOffset(0),
                    end: ByteOffset(3),
                },
            ));
            doc.blocks[0].text = "abc".to_owned();
            doc.blocks[0].inlines.push(tide_document::InlineSpan {
                kind: tide_document::InlineKind::Link,
                source: SourceRange {
                    start: ByteOffset(0),
                    end: ByteOffset(3),
                },
                text: "abc".to_owned(),
                destination: dest.map(ToOwned::to_owned),
                title: None,
                label: None,
            });
            doc
        };
        assert_eq!(
            document_fingerprint(&make(Some("x"))),
            document_fingerprint(&make(Some("x")))
        );
        assert_ne!(
            document_fingerprint(&make(Some("x"))),
            document_fingerprint(&make(Some("y")))
        );
        assert_ne!(
            document_fingerprint(&make(Some("x"))),
            document_fingerprint(&make(None))
        );

        // Quote ancestry is layout-visible (bars/alert prefixes), so
        // stamping it must change the fingerprint.
        let mut quoted = make(Some("x"));
        assert!(quoted.blocks[0].set_quote_context(1, tide_document::QuoteKind::Note));
        assert_ne!(
            document_fingerprint(&quoted),
            document_fingerprint(&make(Some("x")))
        );

        // Block alignment is layout-visible; changing it alone must
        // change the fingerprint.
        let mut centered = make(Some("x"));
        centered.blocks[0].align = tide_document::BlockAlign::Center;
        assert_ne!(
            document_fingerprint(&centered),
            document_fingerprint(&make(Some("x")))
        );
    }
}
