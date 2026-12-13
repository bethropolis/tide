//! Provider-independent Markdown parser contract.
//!
//! Implementations turn canonical source text into a Tide semantic
//! [`tide_document::Document`]. Parser-specific types (pulldown-cmark events,
//! ranges, options) never appear in this API.

mod cache;
mod fingerprint;
mod parser;
mod query;
mod window;

pub use cache::{
    CachingParser, DEFAULT_PARSE_CACHE_BYTE_BUDGET, DEFAULT_PARSE_CACHE_CAPACITY,
    PARSE_CACHE_LARGE_SOURCE_BYTES, ParseCacheStats, WindowedCacheStats,
};
pub use fingerprint::{SourceFingerprint, document_fingerprint};
pub use parser::{MarkdownParser, ParseError, ParserCapabilities, WindowedParseRequest};
pub use query::{
    blocks_in_range, heading_level, inlines_of_kind, links_in_block, table_rows, tasks,
};
pub use tide_document::{
    Block, BlockKind, Document, InlineKind, InlineSpan, QuoteKind, SpliceInfo, TableAlign,
    TableCellInfo, TaskState,
};
pub use tide_types::{ByteOffset, GraphemeIndex, Revision, SourceRange};
pub use window::{
    EditSpan, expand_dirty_window, gap_has_blank_line, gap_has_blank_line_between, is_line_start,
    is_safe_start_block, text_has_ref_definition_line, window_has_global_trigger,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn block(kind: BlockKind, start: usize, end: usize) -> Block {
        Block::new(
            kind,
            SourceRange {
                start: ByteOffset(start),
                end: ByteOffset(end),
            },
        )
    }

    #[test]
    fn capabilities_default_is_commonmark_and_gfm_full_enables_all() {
        let caps = ParserCapabilities::default();
        assert!(!caps.gfm && !caps.tables && !caps.task_lists && !caps.footnotes);
        let gfm = ParserCapabilities::gfm_full();
        assert!(gfm.gfm && gfm.tables && gfm.strikethrough && gfm.task_lists && gfm.footnotes);
    }

    #[test]
    fn heading_level_clamps_and_rejects_non_headings() {
        assert_eq!(
            heading_level(&block(BlockKind::Heading { level: 3 }, 0, 5)),
            Some(3)
        );
        assert_eq!(
            heading_level(&block(BlockKind::Heading { level: 9 }, 0, 5)),
            Some(6)
        );
        assert_eq!(heading_level(&block(BlockKind::Paragraph, 0, 5)), None);
    }

    #[test]
    fn blocks_in_range_uses_half_open_intersection() {
        let mut doc = Document::new(Revision::INITIAL);
        doc.blocks.push(block(BlockKind::Paragraph, 0, 10));
        doc.blocks.push(block(BlockKind::Paragraph, 20, 30));

        let range = SourceRange {
            start: ByteOffset(5),
            end: ByteOffset(20),
        };
        let found = blocks_in_range(&doc, range);
        // First overlaps; second starts exactly at range.end and is excluded.
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].source.start, ByteOffset(0));

        let empty = SourceRange {
            start: ByteOffset(25),
            end: ByteOffset(25),
        };
        assert_eq!(blocks_in_range(&doc, empty).len(), 1);
    }

    #[test]
    fn inlines_of_kind_filters_by_kind() {
        let mut span_block = block(BlockKind::Paragraph, 0, 20);
        span_block.inlines = vec![
            InlineSpan {
                kind: InlineKind::Strong,
                source: SourceRange {
                    start: ByteOffset(0),
                    end: ByteOffset(5),
                },
                text: "a".to_owned(),
                destination: None,
                title: None,
                label: None,
            },
            InlineSpan {
                kind: InlineKind::Code,
                source: SourceRange {
                    start: ByteOffset(6),
                    end: ByteOffset(9),
                },
                text: "b".to_owned(),
                destination: None,
                title: None,
                label: None,
            },
            InlineSpan {
                kind: InlineKind::Strong,
                source: SourceRange {
                    start: ByteOffset(10),
                    end: ByteOffset(15),
                },
                text: "c".to_owned(),
                destination: None,
                title: None,
                label: None,
            },
        ];
        assert_eq!(inlines_of_kind(&span_block, InlineKind::Strong).len(), 2);
        assert_eq!(inlines_of_kind(&span_block, InlineKind::Emphasis).len(), 0);
    }

    fn span(kind: InlineKind, destination: Option<&str>) -> InlineSpan {
        InlineSpan {
            kind,
            source: SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(1),
            },
            text: "x".to_owned(),
            destination: destination.map(ToOwned::to_owned),
            title: None,
            label: None,
        }
    }

    #[test]
    fn links_in_block_keeps_only_destined_links_and_images() {
        let mut b = block(BlockKind::Paragraph, 0, 20);
        // defaults for the new Block fields
        assert_eq!(b.list_depth, 0);
        assert_eq!(b.task, None);
        assert_eq!(b.table_cell, None);
        assert_eq!(b.footnote_label, None);
        assert_eq!(b.quote_level, 0);
        assert_eq!(b.quote_kind, QuoteKind::Plain);
        b.inlines = vec![
            span(InlineKind::Link, Some("https://example.com")),
            span(InlineKind::Image, Some("img.png")),
            span(InlineKind::Link, None), // unresolved link: no destination
            span(InlineKind::FootnoteReference, None),
            span(InlineKind::Strong, Some("not-a-link")),
        ];
        let links = links_in_block(&b);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].destination.as_deref(), Some("https://example.com"));
        assert_eq!(links[1].kind, InlineKind::Image);
    }

    #[test]
    fn tasks_and_table_rows_group_by_metadata() {
        let mut doc = Document::new(Revision::INITIAL);
        let mut task_b = block(
            BlockKind::ListItem {
                prefix: "- ".to_owned(),
            },
            0,
            5,
        );
        assert!(task_b.set_task(Some(TaskState::Checked)));
        assert!(task_b.set_list_depth(1));
        doc.blocks.push(task_b);
        doc.blocks.push(block(BlockKind::Paragraph, 6, 9));
        for (header, align, column, table_id, row) in [
            (true, TableAlign::Left, 0, 0, 0),
            (true, TableAlign::Right, 1, 0, 0),
            (false, TableAlign::Left, 0, 0, 1),
            (false, TableAlign::Right, 1, 0, 1),
            // A second table immediately after the first (no
            // intervening block): grouping by (table_id, row) must
            // keep its header row separate from table 0's last row.
            (true, TableAlign::Left, 0, 1, 0),
            (true, TableAlign::Right, 1, 1, 0),
        ] {
            let mut cell = block(BlockKind::TableCell, 10, 12);
            assert!(cell.set_table_cell(Some(TableCellInfo {
                header,
                align,
                column,
                table_id,
                row,
            })));
            doc.blocks.push(cell);
        }
        doc.blocks.push(block(BlockKind::Paragraph, 20, 23));

        let found = tasks(&doc);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, TaskState::Checked);
        assert_eq!(found[0].0.list_depth, 1);

        let rows = table_rows(&doc);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].len(), 2);
        assert_eq!(rows[1].len(), 2);
        assert_eq!(rows[2].len(), 2);
        assert!(
            rows[0][0]
                .table_cell
                .is_some_and(|c| c.header && c.column == 0 && c.table_id == 0 && c.row == 0)
        );
        assert_eq!(rows[0][1].table_cell.unwrap().align, TableAlign::Right);
        assert!(!rows[1][0].table_cell.unwrap().header);
        assert!(
            rows[2][0]
                .table_cell
                .is_some_and(|c| c.header && c.table_id == 1 && c.row == 0)
        );
    }

    /// Deterministic stub parser: its document is the source verbatim
    /// in a single paragraph block, and every call is counted so cache
    /// hits provably skip the inner parser.
    #[derive(Debug, Default)]
    struct CountingParser {
        calls: std::sync::atomic::AtomicUsize,
        fail: std::sync::atomic::AtomicBool,
    }

    impl CountingParser {
        fn calls(&self) -> usize {
            self.calls.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl MarkdownParser for CountingParser {
        fn parse(&self, source: &str, revision: Revision) -> Result<Document, ParseError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(ParseError::Failed("stub failure".to_owned()));
            }
            let mut document = Document::new(revision);
            let mut paragraph = block(BlockKind::Paragraph, 0, source.len());
            paragraph.text = source.to_owned();
            document.blocks.push(paragraph);
            Ok(document)
        }
    }

    fn assert_counters(
        parser: &CachingParser<CountingParser>,
        hits: u64,
        misses: u64,
        entries: usize,
    ) {
        assert_eq!(
            parser.stats(),
            ParseCacheStats {
                hits,
                misses,
                entries,
            }
        );
    }

    #[test]
    fn caching_parser_identical_inputs_hit_and_match_direct_parse() {
        let source = "# Title\n\nHello";
        let direct = CountingParser::default()
            .parse(source, Revision::INITIAL)
            .expect("direct parse");
        let mut parser = CachingParser::new(CountingParser::default());
        assert_eq!(parser.capacity(), DEFAULT_PARSE_CACHE_CAPACITY);
        assert_counters(&parser, 0, 0, 0);

        let first = parser
            .parse_cached(source, Revision::INITIAL)
            .expect("first parse");
        assert_eq!(first, direct);
        assert_eq!(parser.inner().calls(), 1);
        assert_counters(&parser, 0, 1, 1);

        let second = parser
            .parse_cached(source, Revision::INITIAL)
            .expect("cached parse");
        assert_eq!(second, direct);
        assert_eq!(parser.inner().calls(), 1, "a hit must not re-parse");
        assert_counters(&parser, 1, 1, 1);
    }

    #[test]
    fn caching_parser_changed_source_same_revision_misses() {
        let mut parser = CachingParser::new(CountingParser::default());

        let _ = parser
            .parse_cached("alpha", Revision::INITIAL)
            .expect("first parse");
        let changed = parser
            .parse_cached("beta!", Revision::INITIAL)
            .expect("changed parse");
        assert_eq!(changed.blocks[0].text, "beta!");
        assert_eq!(parser.inner().calls(), 2);
        assert_counters(&parser, 0, 2, 2);

        // The original entry is still retained and hits.
        let _ = parser
            .parse_cached("alpha", Revision::INITIAL)
            .expect("cached parse");
        assert_eq!(parser.inner().calls(), 2);
        assert_counters(&parser, 1, 2, 2);
    }

    #[test]
    fn caching_parser_same_source_new_revision_misses() {
        let mut parser = CachingParser::new(CountingParser::default());

        let _ = parser
            .parse_cached("alpha", Revision::INITIAL)
            .expect("first parse");
        let revised = parser
            .parse_cached("alpha", Revision(9))
            .expect("revised parse");
        assert_eq!(revised.revision, Revision(9));
        assert_eq!(parser.inner().calls(), 2);
        assert_counters(&parser, 0, 2, 2);
    }

    #[test]
    fn caching_parser_evicts_oldest_inserted_first() {
        let mut parser = CachingParser::with_capacity(CountingParser::default(), 2);
        assert_eq!(parser.capacity(), 2);

        let _ = parser.parse_cached("a", Revision::INITIAL).expect("a");
        let _ = parser.parse_cached("b", Revision::INITIAL).expect("b");
        // FIFO: a hit does not promote "a"; it remains the oldest entry.
        let _ = parser.parse_cached("a", Revision::INITIAL).expect("a hit");
        assert_counters(&parser, 1, 2, 2);

        // Inserting "c" therefore evicts "a", not "b".
        let _ = parser.parse_cached("c", Revision::INITIAL).expect("c");
        assert_counters(&parser, 1, 3, 2);
        let _ = parser.parse_cached("b", Revision::INITIAL).expect("b hit");
        assert_counters(&parser, 2, 3, 2);
        let _ = parser
            .parse_cached("a", Revision::INITIAL)
            .expect("a again");
        assert_eq!(parser.inner().calls(), 4, "evicted a must re-parse");
        assert_counters(&parser, 2, 4, 2);
    }

    #[test]
    fn caching_parser_clear_resets_entries_and_counters() {
        let mut parser = CachingParser::new(CountingParser::default());

        let _ = parser
            .parse_cached("alpha", Revision::INITIAL)
            .expect("first parse");
        let _ = parser
            .parse_cached("alpha", Revision::INITIAL)
            .expect("cached parse");
        assert_counters(&parser, 1, 1, 1);

        parser.clear();
        assert_counters(&parser, 0, 0, 0);
        assert_eq!(parser.capacity(), DEFAULT_PARSE_CACHE_CAPACITY);

        let _ = parser
            .parse_cached("alpha", Revision::INITIAL)
            .expect("parse after clear");
        assert_eq!(parser.inner().calls(), 2);
        assert_counters(&parser, 0, 1, 1);
    }

    #[test]
    fn caching_parser_zero_capacity_never_stores() {
        let mut parser = CachingParser::with_capacity(CountingParser::default(), 0);

        let _ = parser
            .parse_cached("alpha", Revision::INITIAL)
            .expect("first parse");
        let _ = parser
            .parse_cached("alpha", Revision::INITIAL)
            .expect("second parse");
        assert_eq!(parser.inner().calls(), 2);
        assert_counters(&parser, 0, 2, 0);
    }

    #[test]
    fn caching_parser_errors_miss_and_are_not_cached() {
        let stub = CountingParser::default();
        stub.fail.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut parser = CachingParser::new(stub);

        assert!(parser.parse_cached("alpha", Revision::INITIAL).is_err());
        assert!(parser.parse_cached("alpha", Revision::INITIAL).is_err());
        assert_eq!(parser.inner().calls(), 2, "failures must be retried");
        assert_counters(&parser, 0, 2, 0);
    }

    #[test]
    fn heading_level_low_clamp_and_non_heading_kinds() {
        assert_eq!(
            heading_level(&block(BlockKind::Heading { level: 0 }, 0, 5)),
            Some(1),
            "level 0 clamps up to 1"
        );
        assert_eq!(
            heading_level(&block(BlockKind::Heading { level: 6 }, 0, 5)),
            Some(6)
        );
        assert_eq!(
            heading_level(&block(
                BlockKind::BlockQuote {
                    level: 1,
                    kind: QuoteKind::Plain
                },
                0,
                5
            )),
            None,
            "a blockquote carrying a heading-like level is not a heading"
        );
        assert_eq!(
            heading_level(&block(
                BlockKind::CodeBlock {
                    language: Some("rust".to_owned()),
                    fenced: true,
                },
                0,
                5,
            )),
            None
        );
        assert_eq!(heading_level(&block(BlockKind::ThematicBreak, 0, 5)), None);
    }

    #[test]
    fn blocks_in_range_empty_doc_gap_and_boundary_points() {
        let empty = Document::new(Revision::INITIAL);
        assert!(
            blocks_in_range(
                &empty,
                SourceRange {
                    start: ByteOffset(0),
                    end: ByteOffset(10),
                }
            )
            .is_empty()
        );
        assert!(blocks_in_range(&empty, SourceRange::point(ByteOffset(0))).is_empty());
        assert!(tasks(&empty).is_empty());
        assert!(table_rows(&empty).is_empty());

        let mut doc = Document::new(Revision::INITIAL);
        doc.blocks.push(block(BlockKind::Paragraph, 0, 10));
        doc.blocks.push(block(BlockKind::Paragraph, 20, 30));

        // A range covering only the gap between blocks matches neither.
        assert!(
            blocks_in_range(
                &doc,
                SourceRange {
                    start: ByteOffset(10),
                    end: ByteOffset(20),
                }
            )
            .is_empty()
        );
        assert!(
            blocks_in_range(
                &doc,
                SourceRange {
                    start: ByteOffset(12),
                    end: ByteOffset(18),
                }
            )
            .is_empty()
        );
        // Empty ranges at block boundaries strictly contain nothing:
        // point 0 is the first block's start, point 10/20 are ends/starts.
        assert!(blocks_in_range(&doc, SourceRange::point(ByteOffset(0))).is_empty());
        assert!(blocks_in_range(&doc, SourceRange::point(ByteOffset(10))).is_empty());
        assert!(blocks_in_range(&doc, SourceRange::point(ByteOffset(20))).is_empty());
        // Points strictly inside a block match exactly that block.
        let inside = blocks_in_range(&doc, SourceRange::point(ByteOffset(5)));
        assert_eq!(inside.len(), 1);
        assert_eq!(
            inside[0].source,
            SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(10),
            }
        );
        // A range spanning both blocks returns them in document order.
        let both = blocks_in_range(
            &doc,
            SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(30),
            },
        );
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].source.start, ByteOffset(0));
        assert_eq!(both[1].source.start, ByteOffset(20));
    }

    #[test]
    fn inlines_of_kind_on_code_block_and_preserves_order() {
        // A code block carries no inline spans of any kind.
        let code = block(
            BlockKind::CodeBlock {
                language: Some("rust".to_owned()),
                fenced: true,
            },
            0,
            20,
        );
        for kind in [
            InlineKind::Code,
            InlineKind::Emphasis,
            InlineKind::Strong,
            InlineKind::Strikethrough,
            InlineKind::Link,
            InlineKind::Image,
            InlineKind::FootnoteReference,
        ] {
            assert!(
                inlines_of_kind(&code, kind).is_empty(),
                "code block must have no {kind:?} inlines"
            );
        }
        assert!(links_in_block(&code).is_empty());

        // Matching spans come back in document order.
        let mut para = block(BlockKind::Paragraph, 0, 30);
        para.inlines = vec![
            span(InlineKind::Code, None),
            span(InlineKind::Strong, None),
            span(InlineKind::Code, None),
        ];
        // `span` uses identical text, so distinguish by source instead.
        para.inlines[0].text = "a".to_owned();
        para.inlines[2].text = "c".to_owned();
        let codes = inlines_of_kind(&para, InlineKind::Code);
        assert_eq!(codes.len(), 2);
        assert_eq!(codes[0].text, "a");
        assert_eq!(codes[1].text, "c");
    }

    #[test]
    fn stub_parser_uses_default_capabilities_unless_overridden() {
        // CountingParser does not override `capabilities`, so the
        // trait default (plain CommonMark) applies.
        let caps = CountingParser::default().capabilities();
        assert_eq!(caps, ParserCapabilities::default());
        assert!(!caps.gfm && !caps.tables && !caps.strikethrough && !caps.footnotes);

        struct GfmStub;
        impl MarkdownParser for GfmStub {
            fn parse(&self, _source: &str, revision: Revision) -> Result<Document, ParseError> {
                Ok(Document::new(revision))
            }

            fn capabilities(&self) -> ParserCapabilities {
                ParserCapabilities::gfm_full()
            }
        }
        assert_eq!(GfmStub.capabilities(), ParserCapabilities::gfm_full());
    }

    #[test]
    fn caching_parser_trait_impl_and_capabilities_key() {
        // The cache now implements MarkdownParser itself and keys on
        // capabilities: flipping the inner parser's reported
        // capabilities misses without a manual clear.
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        struct MutableCaps {
            calls: AtomicUsize,
            gfm: AtomicBool,
        }
        impl MarkdownParser for MutableCaps {
            fn parse(&self, source: &str, revision: Revision) -> Result<Document, ParseError> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                let mut document = Document::new(revision);
                let mut paragraph = block(BlockKind::Paragraph, 0, source.len());
                paragraph.text = source.to_owned();
                document.blocks.push(paragraph);
                Ok(document)
            }
            fn capabilities(&self) -> ParserCapabilities {
                if self.gfm.load(Ordering::SeqCst) {
                    ParserCapabilities::gfm_full()
                } else {
                    ParserCapabilities::default()
                }
            }
        }
        let mut parser = CachingParser::new(MutableCaps {
            calls: AtomicUsize::new(0),
            gfm: AtomicBool::new(false),
        });
        // Through the trait (shared reference) it parses and hits.
        let as_trait: &dyn MarkdownParser = &parser;
        let _ = as_trait
            .parse("alpha", Revision::INITIAL)
            .expect("trait parse");
        let _ = as_trait
            .parse("alpha", Revision::INITIAL)
            .expect("trait hit");
        assert_eq!(parser.inner().calls.load(Ordering::SeqCst), 1);
        assert_eq!(as_trait.capabilities(), ParserCapabilities::default());
        // Flip capabilities: next parse must miss despite identical input.
        parser.inner().gfm.store(true, Ordering::SeqCst);
        let _ = parser
            .parse_cached("alpha", Revision::INITIAL)
            .expect("caps change");
        assert_eq!(parser.inner().calls.load(Ordering::SeqCst), 2);
        assert_eq!(parser.capabilities(), ParserCapabilities::gfm_full());
        assert_eq!(
            parser.stats(),
            ParseCacheStats {
                hits: 1,
                misses: 2,
                entries: 2
            }
        );
    }
}
