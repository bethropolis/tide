//! GFM Markdown parser adapter backed by `pulldown-cmark`.
//!
//! Converts pulldown-cmark's offset-tagged event stream into Tide's semantic
//! [`tide_document::Document`]. Every grapheme of a block's plain text is
//! mapped back to the source byte range it was parsed from, which is what
//! makes rendered-view editing lossless: edits always target source ranges
//! in the canonical buffer, never reconstructed text.
//!
//! Module map: [`events`] (event dispatch/`run`), [`frame`] (open-tag
//! frames), [`inline`] (per-grapheme text mapping), [`emit`] (block
//! emission and document ordering). pulldown types stay inside this crate;
//! none leak through `tide-markdown-api`.
//!
//! The dependency disables pulldown-cmark's default features: this
//! adapter only consumes the event parser, so the `getopts` CLI
//! feature and the `html` writers (`pulldown-cmark-escape`) stay out
//! of the build.

mod emit;
mod events;
mod frame;
mod inline;

use pulldown_cmark::Options;
use tide_document::Document;
use tide_markdown_api::{MarkdownParser, ParseError, Revision};

/// A GFM parser backed by `pulldown-cmark`.
#[derive(Debug, Default, Clone)]
pub struct PulldownParser;

impl PulldownParser {
    /// Creates a parser with GitHub Flavored Markdown enabled.
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    fn options() -> Options {
        Options::ENABLE_GFM
            | Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_FOOTNOTES
    }
}

impl MarkdownParser for PulldownParser {
    fn capabilities(&self) -> tide_markdown_api::ParserCapabilities {
        tide_markdown_api::ParserCapabilities::gfm_full()
    }

    fn parse(&self, source: &str, revision: Revision) -> Result<Document, ParseError> {
        Ok(events::run(source, revision, Self::options()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tide_document::{
        BlockKind, DetailsPart, InlineKind, QuoteKind, TableAlign, TableCellInfo, TaskState,
    };
    use tide_markdown_api::{ByteOffset, GraphemeIndex};
    use unicode_segmentation::UnicodeSegmentation;

    fn parse(source: &str) -> Document {
        PulldownParser::new()
            .parse(source, Revision::INITIAL)
            .expect("parse")
    }

    #[test]
    fn heading_and_paragraph() {
        let doc = parse("# Title\n\nHello **world** and `code`.\n");
        assert_eq!(doc.blocks.len(), 2);
        assert_eq!(doc.blocks[0].kind, BlockKind::Heading { level: 1 });
        assert_eq!(doc.blocks[0].text, "Title");
        assert_eq!(doc.blocks[1].kind, BlockKind::Paragraph);
        assert_eq!(doc.blocks[1].text, "Hello world and code.");
        let kinds: Vec<_> = doc.blocks[1].inlines.iter().map(|i| i.kind).collect();
        assert!(kinds.contains(&InlineKind::Strong), "inlines: {kinds:?}");
        assert!(kinds.contains(&InlineKind::Code), "inlines: {kinds:?}");
    }

    #[test]
    fn grapheme_sources_map_into_source() {
        let source = "café **bold**";
        let doc = parse(source);
        let block = &doc.blocks[0];
        // "café bold": the 'b' of bold must map inside the ** markers.
        let b = block.text.find('b').expect("b in plain text");
        let gi = block.text[..b].chars().count();
        let range = block
            .grapheme_source(GraphemeIndex(gi))
            .expect("grapheme source");
        assert_eq!(&source[range.to_std_range()], "b");
        assert!(range.start > ByteOffset(source.find("**").expect("markers")));
    }

    #[test]
    fn code_block_and_list() {
        let doc = parse("```rust\nfn main() {}\n```\n\n- one\n- two\n");
        assert_eq!(
            doc.blocks[0].kind,
            BlockKind::CodeBlock {
                language: Some("rust".to_owned()),
                fenced: true
            }
        );
        assert_eq!(doc.blocks[0].text, "fn main() {}\n");
        let items: Vec<_> = doc
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::ListItem { .. }))
            .collect();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].text, "one");
    }

    #[test]
    fn table_cells_and_gfm() {
        let doc = parse("| A | B |\n|---|---|\n| 1 | ~~x~~ |\n");
        let cells: Vec<_> = doc
            .blocks
            .iter()
            .filter(|b| b.kind == BlockKind::TableCell)
            .map(|b| b.text.as_str())
            .collect();
        assert_eq!(cells, ["A", "B", "1", "x"]);
    }

    #[test]
    fn table_cell_info_header_align_and_column() {
        let doc = parse("| A | B | C | D |\n|:--|:-:|--:|---|\n| 1 | 2 | 3 | 4 |\n");
        let cells: Vec<_> = doc
            .blocks
            .iter()
            .filter(|b| b.kind == BlockKind::TableCell)
            .collect();
        assert_eq!(cells.len(), 8, "blocks: {:?}", doc.blocks);
        let info: Vec<TableCellInfo> = cells
            .iter()
            .map(|b| b.table_cell.expect("every table cell carries info"))
            .collect();
        assert_eq!(
            info,
            [
                TableCellInfo {
                    header: true,
                    align: TableAlign::Left,
                    column: 0,
                    table_id: 0,
                    row: 0
                },
                TableCellInfo {
                    header: true,
                    align: TableAlign::Center,
                    column: 1,
                    table_id: 0,
                    row: 0
                },
                TableCellInfo {
                    header: true,
                    align: TableAlign::Right,
                    column: 2,
                    table_id: 0,
                    row: 0
                },
                TableCellInfo {
                    header: true,
                    align: TableAlign::None,
                    column: 3,
                    table_id: 0,
                    row: 0
                },
                TableCellInfo {
                    header: false,
                    align: TableAlign::Left,
                    column: 0,
                    table_id: 0,
                    row: 1
                },
                TableCellInfo {
                    header: false,
                    align: TableAlign::Center,
                    column: 1,
                    table_id: 0,
                    row: 1
                },
                TableCellInfo {
                    header: false,
                    align: TableAlign::Right,
                    column: 2,
                    table_id: 0,
                    row: 1
                },
                TableCellInfo {
                    header: false,
                    align: TableAlign::None,
                    column: 3,
                    table_id: 0,
                    row: 1
                },
            ]
        );
        // Non-table blocks carry no table info.
        let para = parse("hello\n");
        assert_eq!(para.blocks[0].table_cell, None);
    }

    #[test]
    fn link_and_image_destination_and_title() {
        let doc = parse(
            "[example](https://example.com \"Example title\") and \
             ![alt text](img.png \"Img title\") and [plain](https://plain.example)\n",
        );
        let block = &doc.blocks[0];
        let by_text = |text: &str| {
            block
                .inlines
                .iter()
                .find(|span| span.text == text)
                .unwrap_or_else(|| panic!("span {text:?} in {:?}", block.inlines))
        };
        let link = by_text("example");
        assert_eq!(link.kind, InlineKind::Link);
        assert_eq!(link.destination.as_deref(), Some("https://example.com"));
        assert_eq!(link.title.as_deref(), Some("Example title"));
        assert_eq!(link.label, None);

        let image = by_text("alt text");
        assert_eq!(image.kind, InlineKind::Image);
        assert_eq!(image.destination.as_deref(), Some("img.png"));
        assert_eq!(image.title.as_deref(), Some("Img title"));

        // No title in source: pulldown reports "" which maps to None.
        let plain = by_text("plain");
        assert_eq!(plain.destination.as_deref(), Some("https://plain.example"));
        assert_eq!(plain.title, None);
    }

    #[test]
    fn reference_link_label_is_the_reference_id() {
        let doc = parse("[hello][world]\n\n[world]: https://example.com\n");
        let span = doc.blocks[0]
            .inlines
            .iter()
            .find(|span| span.text == "hello")
            .unwrap_or_else(|| panic!("spans: {:?}", doc.blocks[0].inlines));
        assert_eq!(span.kind, InlineKind::Link);
        assert_eq!(span.destination.as_deref(), Some("https://example.com"));
        assert_eq!(span.label.as_deref(), Some("world"));
    }

    #[test]
    fn loose_list_items_merge_their_paragraphs() {
        let doc = parse("- one\n\n- two\n\n");
        let items: Vec<_> = doc
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::ListItem { .. }))
            .collect();
        assert_eq!(items.len(), 2, "blocks: {:?}", doc.blocks);
        assert_eq!(items[0].text, "one");
        assert_eq!(items[1].text, "two");
        assert!(
            doc.blocks.iter().all(|b| b.kind != BlockKind::Paragraph),
            "loose items must not leak Paragraph blocks: {:?}",
            doc.blocks
        );
    }

    #[test]
    fn multi_paragraph_list_item_joins_with_space() {
        let doc = parse("- one\n\n  two\n");
        assert_eq!(doc.blocks.len(), 1, "blocks: {:?}", doc.blocks);
        assert_eq!(doc.blocks[0].text, "one two");
    }

    #[test]
    fn nested_list_order_and_prefix_indent() {
        let doc = parse("- a\n  - b\n- c\n");
        let items: Vec<_> = doc
            .blocks
            .iter()
            .filter_map(|b| match &b.kind {
                BlockKind::ListItem { prefix } => Some((prefix.as_str(), b.text.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            items,
            [("- ", "a"), ("  - ", "b"), ("- ", "c")],
            "blocks must be in document order with depth in the prefix"
        );
        // list_depth (1-based) mirrors the prefix indent; the prefix
        // string itself is unchanged for layout compatibility.
        let depths: Vec<u8> = doc
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::ListItem { .. }))
            .map(|b| b.list_depth)
            .collect();
        assert_eq!(depths, [1, 2, 1]);
    }

    #[test]
    fn nested_list_depth_three_levels() {
        let doc = parse("- a\n  - b\n    - c\n- d\n\npara\n");
        let items: Vec<_> = doc
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::ListItem { .. }))
            .collect();
        let got: Vec<(&str, &str, u8)> = items
            .iter()
            .map(|b| match &b.kind {
                BlockKind::ListItem { prefix } => (prefix.as_str(), b.text.as_str(), b.list_depth),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            got,
            [
                ("- ", "a", 1),
                ("  - ", "b", 2),
                ("    - ", "c", 3),
                ("- ", "d", 1),
            ],
            "blocks: {:?}",
            doc.blocks
        );
        // Non-list blocks are depth 0.
        let para = doc
            .blocks
            .iter()
            .find(|b| b.kind == BlockKind::Paragraph)
            .expect("trailing paragraph");
        assert_eq!(para.list_depth, 0);
    }

    #[test]
    fn blockquote_level_tracks_nesting() {
        let doc = parse("> shallow\n\n> > deep\n");
        let quotes: Vec<_> = doc
            .blocks
            .iter()
            .filter_map(|b| match &b.kind {
                BlockKind::BlockQuote { level, kind } => Some((
                    (*level, *kind, b.text.as_str()),
                    (b.quote_level, b.quote_kind),
                )),
                _ => None,
            })
            .collect();
        // Quote fields mirror the BlockQuote kind exactly.
        assert_eq!(
            quotes,
            [
                ((1, QuoteKind::Plain, "shallow"), (1, QuoteKind::Plain)),
                ((2, QuoteKind::Plain, "deep"), (2, QuoteKind::Plain))
            ]
        );
    }

    #[test]
    fn gfm_alert_blockquote_kind_and_marker_suppression() {
        // `[!NOTE]` (and the other GFM kinds) must land in
        // `QuoteKind`, and the marker line itself must not appear
        // in the block's plain text: pulldown-cmark 0.13.6 consumes
        // it in firstpass (`scan_blockquote_tag`), and the
        // adapter's defensive strip in `emit` covers any path
        // where it surfaced as text. Grapheme sources stay a valid
        // monotonic subset pointing past the marker.
        for (marker, want_kind) in [
            ("NOTE", QuoteKind::Note),
            ("TIP", QuoteKind::Tip),
            ("IMPORTANT", QuoteKind::Important),
            ("WARNING", QuoteKind::Warning),
            ("CAUTION", QuoteKind::Caution),
        ] {
            let source = format!("> [!{marker}]\n> Heads up\n");
            let doc = parse(&source);
            assert_eq!(doc.blocks.len(), 1, "{marker}: {:?}", doc.blocks);
            let block = &doc.blocks[0];
            assert_eq!(
                block.kind,
                BlockKind::BlockQuote {
                    level: 1,
                    kind: want_kind
                },
                "{marker}: {:?}",
                doc.blocks
            );
            assert_eq!(
                (block.quote_level, block.quote_kind),
                (1, want_kind),
                "{marker}"
            );
            assert_eq!(block.text, "Heads up", "{marker}: {:?}", doc.blocks);
            assert!(
                !block.text.contains("[!"),
                "{marker} marker must be suppressed: {:?}",
                block.text
            );
            assert_eq!(
                block.grapheme_sources.len(),
                block.text.graphemes(true).count(),
                "{marker}: grapheme-source invariant"
            );
            assert!(
                block
                    .grapheme_sources
                    .windows(2)
                    .all(|w| w[0].start <= w[1].start),
                "{marker}: sources must stay monotonic: {:?}",
                block.grapheme_sources
            );
            let first = block.grapheme_sources.first().expect("first grapheme");
            assert_eq!(
                &source[first.to_std_range()],
                "H",
                "{marker}: first grapheme source points at the content, \
                 past the marker line"
            );
            assert!(
                first.start > ByteOffset(source.find(']').expect("marker end")),
                "{marker}: first source must lie after the marker"
            );
            block.validate().expect("alert block is coherent");
        }

        // A plain blockquote is unaffected by the strip.
        let plain = parse("> just a quote\n");
        assert_eq!(
            plain.blocks[0].kind,
            BlockKind::BlockQuote {
                level: 1,
                kind: QuoteKind::Plain
            }
        );
        assert_eq!(plain.blocks[0].text, "just a quote");
    }

    #[test]
    fn table_id_and_row_are_parse_local_ordinals() {
        // Two tables (the second immediately following a paragraph):
        // ids increment per table within one parse, rows are 0 for
        // the header then increment per body row.
        let doc = parse("| A |\n|---|\n| 1 |\n| 2 |\n\ntext\n\n| B |\n|---|\n| 3 |\n");
        let cells: Vec<TableCellInfo> = doc
            .blocks
            .iter()
            .filter(|b| b.kind == BlockKind::TableCell)
            .map(|b| b.table_cell.expect("cell info"))
            .collect();
        let identity: Vec<(u32, u32, bool)> = cells
            .iter()
            .map(|info| (info.table_id, info.row, info.header))
            .collect();
        assert_eq!(
            identity,
            [
                (0, 0, true),
                (0, 1, false),
                (0, 2, false),
                (1, 0, true),
                (1, 1, false),
            ],
            "cells: {cells:?}"
        );
    }

    #[test]
    fn task_checked_unchecked_fields_and_text() {
        let doc = parse("- [x] done\n- [ ] todo\n- plain\n");
        let items: Vec<_> = doc
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::ListItem { .. }))
            .collect();
        assert_eq!(items.len(), 3, "blocks: {:?}", doc.blocks);
        // Field is set from the TaskListMarker event *and* the rendered
        // text marker is kept (layout compatibility).
        assert_eq!(items[0].task, Some(TaskState::Checked));
        assert_eq!(items[0].text, "[x] done");
        assert_eq!(items[1].task, Some(TaskState::Unchecked));
        assert_eq!(items[1].text, "[ ] todo");
        assert_eq!(items[2].task, None);
        assert_eq!(items[2].text, "plain");
    }

    #[test]
    fn task_list_marker_maps_per_grapheme() {
        let source = "- [x] done\n";
        let doc = parse(source);
        let item = &doc.blocks[0];
        assert_eq!(item.task, Some(TaskState::Checked));
        assert_eq!(item.text, "[x] done");
        // 'x' (grapheme 1) maps onto the checkbox byte, not the whole
        // marker range; '[' (grapheme 0) maps onto '['.
        for (gi, want) in [(0usize, "["), (1, "x"), (2, "]")] {
            let range = item
                .grapheme_source(GraphemeIndex(gi))
                .expect("marker grapheme");
            assert_eq!(&source[range.to_std_range()], want, "grapheme {gi}");
        }
    }

    #[test]
    fn crlf_code_block_maps_content_bytes() {
        let source = "```\r\nlet x = 1;\r\n```\r\n";
        let doc = parse(source);
        let block = &doc.blocks[0];
        assert!(matches!(block.kind, BlockKind::CodeBlock { .. }));
        assert!(block.text.contains("let x = 1;"), "text: {:?}", block.text);
        let l = block.text.find('l').expect("l in code text");
        let gi = block.text[..l].graphemes(true).count();
        let range = block.grapheme_source(GraphemeIndex(gi)).expect("l source");
        assert_eq!(&source[range.to_std_range()], "l");
    }

    #[test]
    fn footnote_reference_and_definition_are_kept() {
        let doc = parse("Text[^n].\n\n[^n]: note\n");
        assert!(
            doc.blocks.iter().any(|b| b.text.contains("note")),
            "definition must survive as a block: {:?}",
            doc.blocks
        );
        assert!(
            doc.blocks.iter().any(|b| b.text.contains('n')),
            "reference label must be visible: {:?}",
            doc.blocks
        );
    }

    #[test]
    fn footnote_reference_label_stored_in_span_label() {
        // The reference is a FootnoteReference span with destination
        // None and the bare label in both `text` and `label` (see
        // InlineSpan::label docs); its source covers the whole
        // `[^n]` reference.
        let source = "Text[^n].\n\n[^n]: note\n";
        let doc = parse(source);
        let span = doc.blocks[0]
            .inlines
            .iter()
            .find(|span| span.label.as_deref() == Some("n"))
            .unwrap_or_else(|| panic!("spans: {:?}", doc.blocks[0].inlines));
        assert_eq!(span.kind, InlineKind::FootnoteReference);
        assert_eq!(span.text, "n");
        assert_eq!(span.destination, None);
        assert_eq!(span.title, None);
        assert_eq!(&source[span.source.to_std_range()], "[^n]");
        // ...and the label text still appears in the block's plain text.
        assert_eq!(doc.blocks[0].text, "Textn.");
    }

    #[test]
    fn footnote_definition_label_on_block() {
        let doc = parse("Text[^n].\n\n[^n]: note\n");
        // The definition stays an `Other` block carrying its label; the
        // referencing paragraph carries no definition label.
        assert_eq!(doc.blocks[0].footnote_label, None);
        let definition = doc
            .blocks
            .iter()
            .find(|block| block.text.contains("note"))
            .unwrap_or_else(|| panic!("blocks: {:?}", doc.blocks));
        assert_eq!(definition.kind, BlockKind::Other);
        assert_eq!(definition.footnote_label.as_deref(), Some("n"));
        // Non-definition blocks have no label.
        let para = parse("hello\n");
        assert_eq!(para.blocks[0].footnote_label, None);
    }

    #[test]
    fn capabilities_report_gfm() {
        use tide_markdown_api::MarkdownParser as _;
        let caps = PulldownParser::new().capabilities();
        assert!(caps.gfm && caps.tables && caps.task_lists && caps.footnotes);
    }

    #[test]
    fn parser_only_feature_set_still_parses_gfm_and_raw_html_events() {
        // Regression guard for the `default-features = false`
        // experiment: dropping pulldown-cmark's `getopts`/`html`
        // features must not change event parsing. One document
        // exercises a table, a GFM alert, and inline HTML together.
        let source = "# T\n\n| A |\n|---|\n| ~~x~~ |\n\n> [!NOTE]\n> careful <b>bold</b>\n";
        let doc = parse(source);
        let cells: Vec<_> = doc
            .blocks
            .iter()
            .filter(|b| b.kind == BlockKind::TableCell)
            .map(|b| b.text.as_str())
            .collect();
        assert_eq!(cells, ["A", "x"], "blocks: {:?}", doc.blocks);
        let alert = doc
            .blocks
            .iter()
            .find(|b| b.quote_kind == QuoteKind::Note)
            .unwrap_or_else(|| panic!("NOTE alert block: {:?}", doc.blocks));
        assert_eq!(alert.text, "careful bold");
        assert!(
            alert
                .inlines
                .iter()
                .any(|s| s.kind == InlineKind::Strong && s.text == "bold"),
            "inline <b> still maps to a Strong span: {:?}",
            alert.inlines
        );
        assert_lossless(&doc, source);
    }

    #[test]
    fn caching_parser_wrapping_pulldown_hits_and_matches_direct_parse() {
        use tide_markdown_api::{CachingParser, ParseCacheStats};

        let source = "# Title\n\nHello **world**\n";
        let direct = parse(source);
        let mut parser = CachingParser::new(PulldownParser::new());

        let first = parser
            .parse_cached(source, Revision::INITIAL)
            .expect("first parse");
        assert_eq!(first, direct);
        assert_eq!(
            parser.stats(),
            ParseCacheStats {
                hits: 0,
                misses: 1,
                entries: 1,
            }
        );

        let second = parser
            .parse_cached(source, Revision::INITIAL)
            .expect("cached parse");
        assert_eq!(second, direct);
        assert_eq!(
            parser.stats(),
            ParseCacheStats {
                hits: 1,
                misses: 1,
                entries: 1,
            }
        );
    }

    #[test]
    fn heading_inside_blockquote_carries_quote_context() {
        // Intentionally flipped from the old pinned behaviour
        // (`heading_inside_blockquote_loses_quote_context`): a quoted
        // heading is still a Heading block (no BlockQuote block at
        // any depth), but it now carries its blockquote ancestry in
        // `quote_level`/`quote_kind`, stamped from the frame stack.
        let doc = parse("> # Quoted\n\n> > # Deep\n");
        assert_eq!(doc.blocks.len(), 2, "blocks: {:?}", doc.blocks);
        for ((heading, want_text), want_level) in
            doc.blocks.iter().zip(["Quoted", "Deep"]).zip([1u8, 2u8])
        {
            assert_eq!(heading.kind, BlockKind::Heading { level: 1 });
            assert_eq!(heading.text, want_text);
            assert_eq!(heading.quote_level, want_level, "blocks: {:?}", doc.blocks);
            assert_eq!(heading.quote_kind, QuoteKind::Plain);
            heading.validate().expect("quoted heading is coherent");
        }
        assert!(
            doc.blocks
                .iter()
                .all(|b| !matches!(b.kind, BlockKind::BlockQuote { .. })),
            "no blockquote blocks: {:?}",
            doc.blocks
        );

        // Unquoted headings keep the 0/`Plain` defaults.
        let plain = parse("# Free\n");
        assert_eq!(plain.blocks[0].quote_level, 0);
        assert_eq!(plain.blocks[0].quote_kind, QuoteKind::Plain);
    }

    #[test]
    fn quote_context_stamped_on_code_and_list_leaves() {
        // Paragraphs in a quote keep `BlockKind::BlockQuote` and
        // mirror it into the quote fields.
        let doc = parse("> shallow\n\n> > deep\n");
        let mirrors: Vec<(u8, QuoteKind)> = doc
            .blocks
            .iter()
            .map(|b| (b.quote_level, b.quote_kind))
            .collect();
        assert_eq!(mirrors, [(1, QuoteKind::Plain), (2, QuoteKind::Plain)]);

        // A fenced code block inside a quote is stamped.
        let doc = parse("> ```rust\n> let x = 1;\n> ```\n");
        let code = doc
            .blocks
            .iter()
            .find(|b| matches!(b.kind, BlockKind::CodeBlock { .. }))
            .unwrap_or_else(|| panic!("code block expected: {:?}", doc.blocks));
        assert_eq!(code.quote_level, 1, "blocks: {:?}", doc.blocks);
        assert_eq!(code.quote_kind, QuoteKind::Plain);
        code.validate().expect("quoted code block is coherent");

        // A list item inside a quote is stamped (its paragraph stays
        // a separate blockquote block under the flat model).
        let doc = parse("> - item\n");
        let item = doc
            .blocks
            .iter()
            .find(|b| matches!(b.kind, BlockKind::ListItem { .. }))
            .unwrap_or_else(|| panic!("list item expected: {:?}", doc.blocks));
        assert_eq!(item.quote_level, 1, "blocks: {:?}", doc.blocks);
        assert_eq!(item.quote_kind, QuoteKind::Plain);
        item.validate().expect("quoted list item is coherent");

        // Inside a GFM alert, the innermost kind is stamped too.
        let doc = parse("> [!WARNING]\n> # Careful\n");
        let heading = doc
            .blocks
            .iter()
            .find(|b| matches!(b.kind, BlockKind::Heading { .. }))
            .unwrap_or_else(|| panic!("heading expected: {:?}", doc.blocks));
        assert_eq!(heading.quote_level, 1, "blocks: {:?}", doc.blocks);
        assert_eq!(heading.quote_kind, QuoteKind::Warning);
    }

    #[test]
    fn setext_headings_level_one_and_two() {
        let doc = parse("Title\n=====\n\nSub\n-----\n\nbody\n");
        let headings: Vec<_> = doc
            .blocks
            .iter()
            .filter_map(|b| match b.kind {
                BlockKind::Heading { level } => Some((level, b.text.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            headings,
            [(1, "Title"), (2, "Sub")],
            "blocks: {:?}",
            doc.blocks
        );
        assert_eq!(doc.blocks.len(), 3, "blocks: {:?}", doc.blocks);
        assert_eq!(doc.blocks[2].kind, BlockKind::Paragraph);
        assert_eq!(doc.blocks[2].text, "body");
    }

    #[test]
    fn link_reference_definitions_do_not_leak_as_blocks() {
        let doc = parse("[hello][world]\n\n[world]: https://example.com\n");
        assert_eq!(doc.blocks.len(), 1, "blocks: {:?}", doc.blocks);
        assert_eq!(doc.blocks[0].kind, BlockKind::Paragraph);
        assert!(
            doc.blocks
                .iter()
                .all(|b| !b.text.contains("https://example.com")),
            "the definition URL must not appear as block text: {:?}",
            doc.blocks
        );
        assert!(
            doc.blocks.iter().all(|b| !b.text.contains("[world]:")),
            "the definition label must not leak: {:?}",
            doc.blocks
        );
    }

    #[test]
    fn autolink_becomes_link_span_with_url_text_and_destination() {
        let doc = parse("Visit <https://example.com> now\n");
        let block = &doc.blocks[0];
        assert_eq!(block.text, "Visit https://example.com now");
        let span = block
            .inlines
            .iter()
            .find(|span| span.kind == InlineKind::Link)
            .unwrap_or_else(|| panic!("spans: {:?}", block.inlines));
        assert_eq!(span.text, "https://example.com");
        assert_eq!(span.destination.as_deref(), Some("https://example.com"));
        assert_eq!(span.label, None);
    }

    #[test]
    fn escaped_pipe_in_table_cell_stays_one_cell() {
        let doc = parse("| A | B |\n|---|---|\n| a \\| b | c |\n");
        let cells: Vec<_> = doc
            .blocks
            .iter()
            .filter(|b| b.kind == BlockKind::TableCell)
            .map(|b| b.text.as_str())
            .collect();
        assert_eq!(
            cells,
            ["A", "B", "a | b", "c"],
            "an escaped pipe must not split the cell: {:?}",
            doc.blocks
        );
    }

    #[test]
    fn nested_emphasis_source_mapping_sanity() {
        let source = "**bold *italic* bold**\n";
        let doc = parse(source);
        let block = &doc.blocks[0];
        assert_eq!(block.text, "bold italic bold");
        let strong = block
            .inlines
            .iter()
            .find(|span| span.kind == InlineKind::Strong)
            .unwrap_or_else(|| panic!("spans: {:?}", block.inlines));
        let emphasis = block
            .inlines
            .iter()
            .find(|span| span.kind == InlineKind::Emphasis)
            .unwrap_or_else(|| panic!("spans: {:?}", block.inlines));
        assert_eq!(strong.text, "bold italic bold");
        assert_eq!(emphasis.text, "italic");
        // The strong span's source covers the outer `**` markers and
        // strictly contains the emphasis span's source.
        assert_eq!(
            &source[strong.source.to_std_range()],
            "**bold *italic* bold**"
        );
        assert!(strong.source.start < emphasis.source.start);
        assert!(emphasis.source.end < strong.source.end);
        assert_eq!(&source[emphasis.source.to_std_range()], "*italic*");
    }

    /// Lossless invariant (battery style): every block validates,
    /// grapheme sources match the text count, stay monotonic and in
    /// bounds, and every inline span source lies within the source.
    fn assert_lossless(doc: &Document, source: &str) {
        assert!(
            doc.grapheme_sources_consistent(),
            "inconsistent grapheme sources for {source:?}: {:?}",
            doc.blocks
        );
        for block in &doc.blocks {
            block.validate().expect("block is coherent");
            assert_eq!(
                block.grapheme_sources.len(),
                block.grapheme_count(),
                "block {:?} in {source:?}",
                block.text
            );
            let mut previous_start = ByteOffset::ZERO;
            for range in &block.grapheme_sources {
                assert!(
                    range.start <= range.end
                        && range.end <= ByteOffset(source.len())
                        && range.start >= previous_start,
                    "grapheme range {range:?} out of bounds/non-monotonic in {source:?}"
                );
                previous_start = range.start;
            }
            for span in &block.inlines {
                assert!(
                    span.source.start <= span.source.end
                        && span.source.end <= ByteOffset(source.len()),
                    "span {span:?} out of bounds in {source:?} block {:?}",
                    block.text
                );
            }
        }
    }

    fn span_of<'a>(
        block: &'a tide_document::Block,
        kind: InlineKind,
        text: &str,
    ) -> &'a tide_document::InlineSpan {
        block
            .inlines
            .iter()
            .find(|s| s.kind == kind && s.text == text)
            .unwrap_or_else(|| panic!("{kind:?} span {text:?} in {:?}", block.inlines))
    }

    fn details_of(block: &tide_document::Block) -> (Option<DetailsPart>, Option<u64>) {
        (block.details_part, block.details_id)
    }

    #[test]
    fn inline_html_subset_styles() {
        let source = "a <b>bold</b> <u>under</u> <kbd>Key</kbd> <s>gone</s> \
                      <del>del</del> <code>c</code> <i>it</i> <em>em</em> \
                      <strong>st</strong>\n";
        let doc = parse(source);
        assert_eq!(doc.blocks.len(), 1, "blocks: {:?}", doc.blocks);
        let block = &doc.blocks[0];
        assert_eq!(block.text, "a bold under Key gone del c it em st");
        for (kind, text) in [
            (InlineKind::Strong, "bold"),
            (InlineKind::Strong, "st"),
            (InlineKind::Underline, "under"),
            (InlineKind::Kbd, "Key"),
            (InlineKind::Strikethrough, "gone"),
            (InlineKind::Strikethrough, "del"),
            (InlineKind::Code, "c"),
            (InlineKind::Emphasis, "it"),
            (InlineKind::Emphasis, "em"),
        ] {
            span_of(block, kind, text);
        }
        assert_lossless(&doc, source);
    }

    #[test]
    fn inline_html_link_image_and_br() {
        let source = "see <a href=\"https://e.test\" title='T'>link</a> \
                      <img src=\"i.png\" alt=\"A\"> <br>next\n";
        let doc = parse(source);
        let block = &doc.blocks[0];
        let link = span_of(block, InlineKind::Link, "link");
        assert_eq!(link.destination.as_deref(), Some("https://e.test"));
        assert_eq!(link.title.as_deref(), Some("T"));
        let image = span_of(block, InlineKind::Image, "A");
        assert_eq!(image.destination.as_deref(), Some("i.png"));
        assert!(
            block.text.contains("A") && block.text.contains('\n') && block.text.contains("next"),
            "alt text and <br> newline in plain text: {:?}",
            block.text
        );
        assert_lossless(&doc, source);
    }

    #[test]
    fn inline_html_unknown_tags_keep_inner_text_plain() {
        // Safe subset: script/style/span/sup/sub tags are ignored —
        // never executed — and their inner text stays plain.
        let source = "x <script>evil()</script> <span class=\"c\">hi</span> <sup>2</sup> y\n";
        let doc = parse(source);
        let block = &doc.blocks[0];
        assert_eq!(block.text, "x evil() hi 2 y");
        assert!(
            block.inlines.is_empty(),
            "unknown tags must not create spans: {:?}",
            block.inlines
        );
        assert_lossless(&doc, source);
    }

    #[test]
    fn inline_html_malformed_and_unclosed_do_not_panic() {
        let source = "a <a href= broken <b>bold\n";
        let doc = parse(source);
        let block = &doc.blocks[0];
        assert!(
            block.text.contains("broken") && block.text.contains("bold"),
            "following text preserved: {:?}",
            block.text
        );
        // Unclosed <b> closes at the leaf end with its text.
        let strong = span_of(block, InlineKind::Strong, "bold");
        assert_eq!(
            strong.source.end,
            ByteOffset(source.len()),
            "span ends at the leaf end"
        );
        assert_lossless(&doc, source);
    }

    #[test]
    fn inline_html_unmatched_close_ignored_and_mismatched_nesting_pops() {
        let source = "a </b> <b><i>x</b> y\n";
        let doc = parse(source);
        let block = &doc.blocks[0];
        span_of(block, InlineKind::Emphasis, "x");
        span_of(block, InlineKind::Strong, "x");
        assert_lossless(&doc, source);
    }

    #[test]
    fn details_with_blank_lines_open_summary_body_close() {
        // Segmentation (blank-line form): pulldown emits ONE HtmlBlock
        // leaf holding `<details>\n<summary>…</summary>\n`; the adapter
        // splits it into Open + Summary segments.
        let source = "<details>\n<summary>Title</summary>\n\nBody text.\n\n</details>\n\nAfter.\n";
        let doc = parse(source);
        assert_eq!(doc.blocks.len(), 5, "blocks: {:?}", doc.blocks);
        assert_eq!(doc.blocks[0].kind, BlockKind::HtmlBlock);
        assert_eq!(
            details_of(&doc.blocks[0]),
            (Some(DetailsPart::Open), Some(1))
        );
        assert_eq!(doc.blocks[0].text, "<details>\n");
        assert_eq!(
            details_of(&doc.blocks[1]),
            (Some(DetailsPart::Summary), Some(1))
        );
        assert_eq!(doc.blocks[1].text, "<summary>Title</summary>\n");
        assert_eq!(doc.blocks[2].kind, BlockKind::Paragraph);
        assert_eq!(
            details_of(&doc.blocks[2]),
            (Some(DetailsPart::Body), Some(1))
        );
        assert_eq!(doc.blocks[2].text, "Body text.");
        assert_eq!(
            details_of(&doc.blocks[3]),
            (Some(DetailsPart::Close), Some(1))
        );
        assert_eq!(doc.blocks[3].text, "</details>\n");
        assert_eq!(doc.blocks[4].text, "After.");
        assert_eq!(
            details_of(&doc.blocks[4]),
            (None, None),
            "after close: unstamped"
        );
        assert_lossless(&doc, source);
    }

    #[test]
    fn details_without_blank_lines_split_single_html_leaf() {
        // Segmentation (no blank lines): pulldown emits ONE HtmlBlock
        // leaf for the whole construct (details, summary, body line,
        // close, and the trailing line). The adapter splits it at
        // tag boundaries; the trailing line stays an unstamped
        // HtmlBlock segment.
        let source = "<details>\n<summary>Title</summary>\nBody text.\n</details>\nAfter.\n";
        let doc = parse(source);
        assert_eq!(doc.blocks.len(), 5, "blocks: {:?}", doc.blocks);
        assert_eq!(
            details_of(&doc.blocks[0]),
            (Some(DetailsPart::Open), Some(1))
        );
        assert_eq!(
            details_of(&doc.blocks[1]),
            (Some(DetailsPart::Summary), Some(1))
        );
        assert_eq!(
            details_of(&doc.blocks[2]),
            (Some(DetailsPart::Body), Some(1))
        );
        assert_eq!(doc.blocks[2].text, "Body text.\n");
        assert_eq!(
            details_of(&doc.blocks[3]),
            (Some(DetailsPart::Close), Some(1))
        );
        assert_eq!(details_of(&doc.blocks[4]), (None, None));
        assert_eq!(doc.blocks[4].text, "After.\n");
        assert_lossless(&doc, source);
    }

    #[test]
    fn details_nested_ids_and_outer_restoration() {
        let source = "<details>\n<summary>Outer</summary>\n\n<details>\n<summary>Inner</summary>\n\n\
                      Inner body.\n\n</details>\n\nOuter body.\n\n</details>\n\nAfter.\n";
        let doc = parse(source);
        let stamps: Vec<(Option<DetailsPart>, Option<u64>)> =
            doc.blocks.iter().map(details_of).collect();
        assert_eq!(
            stamps,
            [
                (Some(DetailsPart::Open), Some(1)),
                (Some(DetailsPart::Summary), Some(1)),
                (Some(DetailsPart::Open), Some(2)),
                (Some(DetailsPart::Summary), Some(2)),
                (Some(DetailsPart::Body), Some(2)),
                (Some(DetailsPart::Close), Some(2)),
                // Inner close restores the outer details.
                (Some(DetailsPart::Body), Some(1)),
                (Some(DetailsPart::Close), Some(1)),
                (None, None),
            ],
            "blocks: {:?}",
            doc.blocks
                .iter()
                .map(|b| (b.kind.clone(), b.text.clone()))
                .collect::<Vec<_>>()
        );
        assert_lossless(&doc, source);
    }

    #[test]
    fn details_attrs_unclosed_and_orphans() {
        // Attributes on the open tag are ignored; ids still assigned.
        let source = "<details open>\n<summary>T</summary>\n\nBody\n";
        let doc = parse(source);
        assert_eq!(
            details_of(&doc.blocks[0]),
            (Some(DetailsPart::Open), Some(1))
        );
        assert_eq!(
            details_of(doc.blocks.last().expect("body block")),
            (Some(DetailsPart::Body), Some(1)),
            "unclosed details: body stays Body-stamped to EOF: {:?}",
            doc.blocks
        );
        assert_lossless(&doc, source);

        // Orphan summary: Summary part with no id, still coherent.
        let doc = parse("<summary>Only</summary>\n");
        assert_eq!(doc.blocks.len(), 1, "blocks: {:?}", doc.blocks);
        assert_eq!(
            details_of(&doc.blocks[0]),
            (Some(DetailsPart::Summary), None)
        );
        doc.blocks[0].validate().expect("orphan summary validates");

        // Orphan close: Close part with no id, still coherent.
        let doc = parse("</details>\n");
        assert_eq!(details_of(&doc.blocks[0]), (Some(DetailsPart::Close), None));
        doc.blocks[0].validate().expect("orphan close validates");
    }

    #[test]
    fn hr_variants_become_thematic_break_and_stamp_inside_details() {
        for source in ["<hr>\n", "<hr/>\n", "<hr />\n", "<hr class=\"x\">\n"] {
            let doc = parse(source);
            assert_eq!(doc.blocks.len(), 1, "{source:?}: {:?}", doc.blocks);
            assert_eq!(doc.blocks[0].kind, BlockKind::ThematicBreak, "{source:?}");
            assert_eq!(details_of(&doc.blocks[0]), (None, None), "{source:?}");
            assert_lossless(&doc, source);
        }
        // Inside a details, the converted break is a Body leaf.
        let source = "<details>\n<summary>T</summary>\n\n<hr>\n\n</details>\n";
        let doc = parse(source);
        let hr = doc
            .blocks
            .iter()
            .find(|b| b.kind == BlockKind::ThematicBreak)
            .unwrap_or_else(|| panic!("hr block: {:?}", doc.blocks));
        assert_eq!(details_of(hr), (Some(DetailsPart::Body), Some(1)));
        assert_lossless(&doc, source);
    }

    #[test]
    fn standalone_img_html_block_becomes_image_paragraph() {
        let source = "<img src=\"i.png\" alt=\"A\">\n";
        let doc = parse(source);
        assert_eq!(doc.blocks.len(), 1, "blocks: {:?}", doc.blocks);
        let block = &doc.blocks[0];
        assert_eq!(block.kind, BlockKind::Paragraph);
        assert_eq!(block.text, "A");
        assert_eq!(block.inlines.len(), 1);
        let image = &block.inlines[0];
        assert_eq!(image.kind, InlineKind::Image);
        assert_eq!(image.destination.as_deref(), Some("i.png"));
        assert_eq!(image.text, "A");
        assert_lossless(&doc, source);
    }

    #[test]
    fn grapheme_source_invariant_battery() {
        // Property-style invariant over a fixture battery: for every
        // parsed block, `grapheme_sources` has exactly one entry per
        // grapheme of the plain text, every range lies inside the
        // source at char boundaries, and starts never go backwards.
        let samples = [
            "",
            "# Title\n\nHello **world** and `code`.\n",
            "café **bold *italic* end** plain\n",
            "> quoted *em* [x](https://e.example) end\n",
            "- [x] done ~~gone~~\n- [ ] todo\n",
            "| A | B |\n|---|---|\n| **1** | `x` |\n",
            "```rust\nlet café = 1;\n```\n",
            "Text[^n] and <https://example.com>.\n\n[^n]: note text\n",
            "Setext\n======\n\npara *[link](https://x.example)* end\n",
            "a  \nhard break and soft\nbreak *em*\n",
            "e\u{301} 😀 **bold** and plain\n",
            "# H1\n\n- a\n  - b\n- c\n\n> quote\n\n---\n",
        ];
        assert!(
            parse("").blocks.is_empty(),
            "empty source parses to no blocks"
        );
        for source in samples {
            let doc = parse(source);
            assert!(
                doc.grapheme_sources_consistent(),
                "inconsistent grapheme sources for {source:?}: {:?}",
                doc.blocks
            );
            for block in &doc.blocks {
                assert_eq!(
                    block.grapheme_sources.len(),
                    block.grapheme_count(),
                    "block {:?} in {source:?}",
                    block.text
                );
                let mut previous_start = ByteOffset::ZERO;
                for range in &block.grapheme_sources {
                    assert!(
                        range.start <= range.end && range.end <= ByteOffset(source.len()),
                        "range {range:?} out of bounds in {source:?}"
                    );
                    assert!(
                        source.is_char_boundary(range.start.get())
                            && source.is_char_boundary(range.end.get()),
                        "range {range:?} not char-boundary-aligned in {source:?}"
                    );
                    assert!(
                        range.start >= previous_start,
                        "grapheme source starts must be monotonic non-decreasing: \
                         {range:?} after {previous_start} in {source:?} block {:?}",
                        block.text
                    );
                    previous_start = range.start;
                }
            }
        }
    }
}
