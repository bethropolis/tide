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
mod html;
mod inline;
mod window;

use pulldown_cmark::Options;
use tide_document::Document;
use tide_markdown_api::{MarkdownParser, ParseError, Revision, WindowedParseRequest};

/// A GFM parser backed by `pulldown-cmark`.
#[derive(Debug, Clone)]
pub struct PulldownParser {
    /// Host under which badge URLs are recognised at parse time
    /// (normalised bare hostname; see [`Self::with_endpoint_host`]).
    /// Recognition outside this host is host-independent only for
    /// the hosts `tide_badge::parse_badge_url` always recognises
    /// (`badgen.net`, `github.com` workflow `badge.svg`).
    endpoint_host: String,
}

impl Default for PulldownParser {
    fn default() -> Self {
        Self {
            endpoint_host: tide_badge::DEFAULT_ENDPOINT_HOST.to_owned(),
        }
    }
}

impl PulldownParser {
    /// Creates a parser with GitHub Flavored Markdown enabled,
    /// recognising badges under the default endpoint host
    /// (`img.shields.io`).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// This parser recognising badge URLs under `host` instead of
    /// the default endpoint (builder style). Accepts a bare host or
    /// an `https://<host>[/path]` spelling; the value is normalised
    /// the way `tide_badge::parse_badge_url` normalises its endpoint
    /// argument (trim, scheme strip, host extraction, lowercase),
    /// and an empty result falls back to the default host, so
    /// equivalent spellings yield equal parsers and equal cache
    /// fingerprints (see `MarkdownParser::capabilities`).
    #[must_use]
    pub fn with_endpoint_host(mut self, host: impl Into<String>) -> Self {
        self.endpoint_host = normalise_endpoint_host(&host.into());
        self
    }

    /// The badge-endpoint host this parser recognises badges under.
    #[must_use]
    pub fn endpoint_host(&self) -> &str {
        &self.endpoint_host
    }

    fn options() -> Options {
        Options::ENABLE_GFM
            | Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_FOOTNOTES
    }
}

/// Normalises a configured badge-endpoint host the way
/// `tide_badge::parse_badge_url` normalises its endpoint argument:
/// trim, strip an `https://`/`http://` scheme, take everything up
/// to the first `/`, `?`, or `#`, lowercase it, and fall back to
/// the default host when nothing remains.
fn normalise_endpoint_host(endpoint_host: &str) -> String {
    let mut s = endpoint_host.trim();
    for prefix in ["https://", "http://"] {
        if let Some(rest) = s
            .get(..prefix.len())
            .filter(|p| p.eq_ignore_ascii_case(prefix))
            .map(|_| &s[prefix.len()..])
        {
            s = rest;
            break;
        }
    }
    let host = s.split(['/', '?', '#']).next().unwrap_or(s);
    let host = host.trim().to_ascii_lowercase();
    if host.is_empty() {
        tide_badge::DEFAULT_ENDPOINT_HOST.to_owned()
    } else {
        host
    }
}

impl MarkdownParser for PulldownParser {
    fn capabilities(&self) -> tide_markdown_api::ParserCapabilities {
        tide_markdown_api::ParserCapabilities::gfm_full()
            .with_badge_endpoint_host(self.endpoint_host.clone())
    }

    fn parse(&self, source: &str, revision: Revision) -> Result<Document, ParseError> {
        Ok(events::run(
            source,
            revision,
            Self::options(),
            events::WindowSeed::default(),
            &self.endpoint_host,
        ))
    }

    fn parse_windowed(
        &self,
        req: WindowedParseRequest<'_>,
    ) -> Result<Option<Document>, ParseError> {
        window::parse_windowed(req, Self::options(), &self.endpoint_host)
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

    /// Blocks must be in source order and never overlap: each
    /// block's source ends at or before the next block's source
    /// starts (whitespace/tag gaps between blocks are fine).
    fn assert_blocks_sorted_non_overlapping(doc: &Document, source: &str) {
        for block in &doc.blocks {
            assert!(
                block.source.start <= block.source.end
                    && block.source.end <= ByteOffset(source.len()),
                "block source out of bounds in {source:?}: {block:?}"
            );
        }
        for pair in doc.blocks.windows(2) {
            assert!(
                pair[0].source.end <= pair[1].source.start,
                "blocks overlap / out of order in {source:?}: {:?} then {:?}",
                pair[0],
                pair[1]
            );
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
    fn static_badge_image_becomes_badge_inline() {
        let url = "https://img.shields.io/badge/build-passing-brightgreen";
        let source = format!("![x]({url})\n");
        let doc = parse(&source);
        let block = &doc.blocks[0];
        let badge = block
            .inlines
            .iter()
            .find(|span| span.kind == InlineKind::Badge)
            .unwrap_or_else(|| panic!("badge span in {:?}", block.inlines));
        // Key is the badge URL in `label`; unlinked: no destination.
        // Alt text retained in `text`.
        assert_eq!(badge.label.as_deref(), Some(url));
        assert_eq!(badge.destination, None);
        assert_eq!(badge.text, "x");
        assert_eq!(&source[badge.source.to_std_range()], format!("![x]({url})"));
        assert_lossless(&doc, &source);
    }

    #[test]
    fn linked_badge_carries_destination_and_keeps_link_span() {
        let url = "https://img.shields.io/badge/build-passing-brightgreen";
        let source = format!("[![x]({url})](https://example.com/)\n");
        let doc = parse(&source);
        let block = &doc.blocks[0];
        let badge = block
            .inlines
            .iter()
            .find(|span| span.kind == InlineKind::Badge)
            .unwrap_or_else(|| panic!("badge span in {:?}", block.inlines));
        assert_eq!(badge.label.as_deref(), Some(url));
        assert_eq!(badge.destination.as_deref(), Some("https://example.com/"));
        // The enclosing Link span is still emitted (link queries and
        // Enter activation find it, as for linked images today).
        let link = block
            .inlines
            .iter()
            .find(|span| span.kind == InlineKind::Link)
            .unwrap_or_else(|| panic!("link span in {:?}", block.inlines));
        assert_eq!(link.destination.as_deref(), Some("https://example.com/"));
        assert_eq!(
            &source[link.source.to_std_range()],
            format!("[![x]({url})](https://example.com/)")
        );
        assert_lossless(&doc, &source);
    }

    #[test]
    fn non_badge_images_are_unchanged() {
        // Local, remote non-badge, and data: images stay Image
        // spans with the destination as written.
        for dest in [
            "img.png",
            "https://example.com/pic.png",
            "data:image/png;base64,iVBORw0KGgo=",
        ] {
            let source = format!("![alt]({dest})\n");
            let doc = parse(&source);
            let image = &doc.blocks[0].inlines[0];
            assert_eq!(image.kind, InlineKind::Image, "{dest}");
            assert_eq!(image.destination.as_deref(), Some(dest));
            assert_eq!(image.label, None);
            assert_eq!(image.text, "alt");
        }
    }

    #[test]
    fn badges_in_prose_and_badgen_and_dynamic_url() {
        // Podbox-style: a dynamic workflow badge inside prose.
        let source = "CI ![build](https://img.shields.io/github/actions/workflow/status/bethropolis/podbox/.github/workflows/ci.yml) ok\n";
        let doc = parse(source);
        let block = &doc.blocks[0];
        let badge = block
            .inlines
            .iter()
            .find(|span| span.kind == InlineKind::Badge)
            .unwrap_or_else(|| panic!("dynamic badge span in {:?}", block.inlines));
        assert!(
            badge
                .label
                .as_deref()
                .unwrap_or("")
                .contains("actions/workflow/status")
        );
        assert_eq!(block.text, "CI build ok");
        assert_lossless(&doc, source);

        // badgen.net simple form is recognised too.
        let source = "![x](https://badgen.net/badge/build/passing/green)\n";
        let doc = parse(source);
        assert!(
            doc.blocks[0]
                .inlines
                .iter()
                .any(|span| span.kind == InlineKind::Badge),
            "badgen badge: {:?}",
            doc.blocks[0].inlines
        );
    }

    #[test]
    fn custom_endpoint_badge_recognition_matrix() {
        let custom_url = "https://badges.example.com/badge/build-passing-green";
        let custom = || PulldownParser::new().with_endpoint_host("badges.example.com");
        let parse_custom = |source: &str| {
            custom()
                .parse(source, Revision::INITIAL)
                .expect("custom-endpoint parse")
        };
        fn find_badge(doc: &Document) -> Option<&tide_document::InlineSpan> {
            doc.blocks
                .iter()
                .flat_map(|block| &block.inlines)
                .find(|span| span.kind == InlineKind::Badge)
        }

        // Markdown inline: custom host is a Badge under the custom
        // parser, and stays a plain Image under the default parser.
        let source = format!("![x]({custom_url})\n");
        let doc = parse_custom(&source);
        let badge = find_badge(&doc).unwrap_or_else(|| panic!("custom badge: {:?}", doc.blocks));
        assert_eq!(badge.label.as_deref(), Some(custom_url));
        assert_eq!(badge.destination, None);
        assert_eq!(badge.text, "x");
        assert_lossless(&doc, &source);

        let doc = parse(&source);
        let image = &doc.blocks[0].inlines[0];
        assert_eq!(image.kind, InlineKind::Image, "default parser: {image:?}");
        assert_eq!(image.destination.as_deref(), Some(custom_url));
        assert_eq!(image.label, None);

        // Linked markdown badge under the custom endpoint keeps the
        // enclosing link destination on the Badge span.
        let source = format!("[![x]({custom_url})](https://example.com/)\n");
        let doc = parse_custom(&source);
        let badge =
            find_badge(&doc).unwrap_or_else(|| panic!("linked custom badge: {:?}", doc.blocks));
        assert_eq!(badge.label.as_deref(), Some(custom_url));
        assert_eq!(badge.destination.as_deref(), Some("https://example.com/"));

        // Structured HTML `<p><a><img></a></p>` (html structurizer).
        let source = format!(
            "<p><a href=\"https://example.com/\"><img src=\"{custom_url}\" alt=\"x\"></a></p>\n"
        );
        let doc = parse_custom(&source);
        let badge = find_badge(&doc)
            .unwrap_or_else(|| panic!("structured html custom badge: {:?}", doc.blocks));
        assert_eq!(badge.label.as_deref(), Some(custom_url));
        assert_eq!(badge.destination.as_deref(), Some("https://example.com/"));

        // Sole-`<img>` HTML block (emit standalone-image path).
        let source = format!("<img src=\"{custom_url}\" alt=\"x\">\n");
        let doc = parse_custom(&source);
        let badge =
            find_badge(&doc).unwrap_or_else(|| panic!("sole img custom badge: {:?}", doc.blocks));
        assert_eq!(badge.label.as_deref(), Some(custom_url));
        assert_eq!(badge.text, "x");

        // Inline HTML `<img>` in prose (apply_inline_html path).
        let source = format!("before <img src=\"{custom_url}\" alt=\"x\"> after\n");
        let doc = parse_custom(&source);
        let badge = find_badge(&doc)
            .unwrap_or_else(|| panic!("inline html custom badge: {:?}", doc.blocks));
        assert_eq!(badge.label.as_deref(), Some(custom_url));

        // `github.com/.../badge.svg` recognition is host-independent
        // (Phase B item 4): still a Badge under the custom parser.
        let source = "![ci](https://github.com/o/r/actions/workflows/ci.yml/badge.svg)\n";
        let doc = parse_custom(source);
        assert!(
            find_badge(&doc).is_some(),
            "github badge.svg under custom endpoint: {:?}",
            doc.blocks
        );

        // The default shields host is no longer the endpoint under
        // the custom parser, so its badge URL stays an Image there
        // (endpoint replacement, not addition).
        let source = "![x](https://img.shields.io/badge/build-passing-brightgreen)\n";
        let doc = parse_custom(source);
        assert!(
            find_badge(&doc).is_none(),
            "shields url under custom endpoint must not badge: {:?}",
            doc.blocks
        );
    }

    #[test]
    fn endpoint_host_is_part_of_capabilities_and_cache_key() {
        use tide_markdown_api::{CachingParser, MarkdownParser as _};

        let default = PulldownParser::new();
        let custom = PulldownParser::new().with_endpoint_host("badges.example.com");
        assert_ne!(default.capabilities(), custom.capabilities());
        assert_eq!(
            default.capabilities().badge_endpoint_host.as_deref(),
            Some(tide_badge::DEFAULT_ENDPOINT_HOST)
        );
        assert_eq!(
            custom.capabilities().badge_endpoint_host.as_deref(),
            Some("badges.example.com")
        );
        // Equivalent spellings normalise to the same fingerprint;
        // empty falls back to the default host.
        assert_eq!(
            PulldownParser::new()
                .with_endpoint_host("https://Badges.Example.com/some/path")
                .capabilities(),
            custom.capabilities()
        );
        assert_eq!(
            PulldownParser::new().with_endpoint_host("").capabilities(),
            default.capabilities()
        );
        assert_eq!(
            PulldownParser::default().capabilities(),
            default.capabilities()
        );
        assert_eq!(custom.endpoint_host(), "badges.example.com");

        // Cache correctness: a document parsed under the default
        // endpoint must not be served after the endpoint changes.
        let source = "![x](https://badges.example.com/badge/build-passing-green)\n";
        let mut caching = CachingParser::new(PulldownParser::new());
        let first = caching
            .parse_cached(source, Revision::INITIAL)
            .expect("first parse");
        assert_eq!(first.blocks[0].inlines[0].kind, InlineKind::Image);
        *caching.inner_mut() = custom;
        let second = caching
            .parse_cached(source, Revision::INITIAL)
            .expect("second parse");
        assert_eq!(second.blocks[0].inlines[0].kind, InlineKind::Badge);
        assert_eq!(
            second.blocks[0].inlines[0].label.as_deref(),
            Some("https://badges.example.com/badge/build-passing-green")
        );
        let stats = caching.stats();
        assert_eq!(stats.hits, 0, "endpoint flip must miss, not hit: {stats:?}");
        assert_eq!(stats.misses, 2, "{stats:?}");
    }

    // -- Phase A2 HTML-subset structuring ---------------------------

    /// Podbox-style README header (inline fixture only): centered
    /// `<p>` blocks holding a `<picture>`, `<a><img></a>` badge
    /// rows, and `<em>` text.
    const PODBOX_SNIPPET: &str = "<p align=\"center\">\n  <picture>\n    \
        <source media=\"(prefers-color-scheme: dark)\" srcset=\"https://example.com/logo-dark.svg\">\n    \
        <source media=\"(prefers-color-scheme: light)\" srcset=\"https://example.com/logo-light.svg\">\n    \
        <img src=\"https://example.com/logo.svg\" alt=\"Podbox logo\">\n  </picture>\n</p>\n\n\
        <p align=\"center\">\n  \
        <a href=\"https://example.com/license\"><img src=\"https://img.shields.io/badge/License-MIT-blue\" alt=\"License\"></a>\n  \
        <a href=\"https://example.com/releases\"><img src=\"https://img.shields.io/github/v/tag/o/r\" alt=\"Version\"></a>\n  \
        <a href=\"https://example.com/ci\"><img alt=\"CI\" src=\"https://img.shields.io/github/actions/workflow/status/o/r/.github/workflows/ci.yml\"></a>\n</p>\n\n\
        <p align=\"center\"><em>A tiny terminal markdown workspace</em></p>\n";

    #[test]
    fn html_podbox_header_structures_centered_blocks_and_badges() {
        let doc = parse(PODBOX_SNIPPET);
        assert_lossless(&doc, PODBOX_SNIPPET);
        assert_eq!(doc.blocks.len(), 3, "blocks: {:?}", doc.blocks);
        for block in &doc.blocks {
            assert_eq!(block.kind, BlockKind::Paragraph, "{block:?}");
            assert_eq!(block.align, tide_document::BlockAlign::Center, "{block:?}");
            block.validate().expect("coherent");
        }
        // Picture block: one theme-free Picture span carrying both
        // scheme candidates plus the fallback img.
        let picture_block = &doc.blocks[0];
        assert_eq!(picture_block.text, "Podbox logo");
        let picture = picture_block
            .inlines
            .iter()
            .find(|span| span.kind == InlineKind::Picture)
            .unwrap_or_else(|| panic!("picture span: {:?}", picture_block.inlines));
        assert_eq!(
            picture.destination.as_deref(),
            Some("https://example.com/logo.svg")
        );
        assert_eq!(picture.text, "Podbox logo");
        let label = picture.label.as_deref().expect("candidates encoded");
        assert!(
            label.contains("dark=https://example.com/logo-dark.svg"),
            "{label}"
        );
        assert!(
            label.contains("light=https://example.com/logo-light.svg"),
            "{label}"
        );
        let source_text = &PODBOX_SNIPPET[picture.source.to_std_range()];
        assert!(source_text.starts_with("<picture>"), "{source_text}");
        assert!(source_text.contains("</picture>"), "{source_text}");
        // The block source covers the whole `<p>` element, so
        // Insert-mode reveal shows the original HTML.
        assert_eq!(
            &PODBOX_SNIPPET[picture_block.source.to_std_range()],
            PODBOX_SNIPPET.split("\n\n").next().expect("first element")
        );

        // Badge row: three Badge spans, destinations from `<a>`,
        // flowing inline with ordinary spaces between them.
        let badge_block = &doc.blocks[1];
        assert_eq!(badge_block.text, "License Version CI", "{badge_block:?}");
        let badges: Vec<_> = badge_block
            .inlines
            .iter()
            .filter(|span| span.kind == InlineKind::Badge)
            .collect();
        assert_eq!(badges.len(), 3, "inlines: {:?}", badge_block.inlines);
        assert_eq!(
            badges[0].label.as_deref(),
            Some("https://img.shields.io/badge/License-MIT-blue")
        );
        assert_eq!(
            badges[0].destination.as_deref(),
            Some("https://example.com/license")
        );
        assert_eq!(badges[0].text, "License");
        assert_eq!(
            badges[1].label.as_deref(),
            Some("https://img.shields.io/github/v/tag/o/r")
        );
        assert_eq!(
            badges[1].destination.as_deref(),
            Some("https://example.com/releases")
        );
        assert_eq!(
            badges[2].destination.as_deref(),
            Some("https://example.com/ci")
        );
        // Enclosing Link spans are kept too (link queries work).
        assert!(
            badge_block
                .inlines
                .iter()
                .any(|s| s.kind == InlineKind::Link && s.text == "License"),
            "link spans: {:?}",
            badge_block.inlines
        );

        // `<em>` tagline becomes an Emphasis inline.
        let tagline = &doc.blocks[2];
        assert_eq!(tagline.text, "A tiny terminal markdown workspace");
        span_of(
            tagline,
            InlineKind::Emphasis,
            "A tiny terminal markdown workspace",
        );
    }

    #[test]
    fn html_unknown_inline_tags_keep_text_s_underline_styles() {
        let source = "<p>a <span class=\"c\">hi</span> <font color=\"red\">red</font> \
                      <mark>m</mark> <u>u</u> <s>s</s> <sub>2</sub></p>\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_eq!(doc.blocks.len(), 1, "{:?}", doc.blocks);
        let block = &doc.blocks[0];
        assert_eq!(block.text, "a hi red m u s 2", "{block:?}");
        span_of(block, InlineKind::Underline, "u");
        span_of(block, InlineKind::Strikethrough, "s");
        assert!(
            block.inlines.iter().all(|span| span.text != "m"),
            "mark has no style/kind (plain text): {:?}",
            block.inlines
        );
    }

    #[test]
    fn html_unknown_block_containers_break_paragraphs() {
        let source = "<section><p>one</p><p>two</p></section>\n\n<article>three</article>\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        let texts: Vec<&str> = doc.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["one", "two", "three"], "{:?}", doc.blocks);
        assert!(
            doc.blocks.iter().all(|b| b.kind == BlockKind::Paragraph),
            "{:?}",
            doc.blocks
        );
    }

    #[test]
    fn html_nested_block_containers_do_not_overlap_trailing_text() {
        // Minimal Phase D repros: the outer container's pre-text is
        // whitespace-only (dropped before any builder exists), so a
        // nested block is emitted first. Trailing text resumed in
        // the outer container must not inherit its whole-element
        // start — that produced an overlapping block emitted after
        // the nested one.
        let source = "<p>\n<div>x</div>\ntail\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_blocks_sorted_non_overlapping(&doc, source);
        let texts: Vec<&str> = doc.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["x", "tail"], "{:?}", doc.blocks);
        assert_eq!(
            &source[doc.blocks[0].source.to_std_range()],
            "<div>x</div>",
            "{:?}",
            doc.blocks
        );
        assert!(
            &source[doc.blocks[1].source.to_std_range()].contains("tail"),
            "{:?}",
            doc.blocks
        );

        let source = "<div><p>one</p>tail</div>\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_blocks_sorted_non_overlapping(&doc, source);
        let texts: Vec<&str> = doc.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["one", "tail"], "{:?}", doc.blocks);
        assert_eq!(
            &source[doc.blocks[0].source.to_std_range()],
            "<p>one</p>",
            "{:?}",
            doc.blocks
        );
        assert_eq!(
            &source[doc.blocks[1].source.to_std_range()],
            "tail</div>",
            "{:?}",
            doc.blocks
        );

        // Non-whitespace pre-text: outer pre-text, nested leaf, and
        // outer trailing text are three consecutive blocks whose
        // ranges exactly cover their slices.
        let source = "<p>before<div>mid</div>after</p>";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_blocks_sorted_non_overlapping(&doc, source);
        let texts: Vec<&str> = doc.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["before", "mid", "after"], "{:?}", doc.blocks);
        let slices: Vec<&str> = doc
            .blocks
            .iter()
            .map(|b| &source[b.source.to_std_range()])
            .collect();
        assert_eq!(
            slices,
            ["<p>before", "<div>mid</div>", "after</p>"],
            "{:?}",
            doc.blocks
        );
    }

    #[test]
    fn html_unknown_and_deep_nesting_blocks_stay_ordered() {
        let source = "<section><p>x</p>y</section>\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_blocks_sorted_non_overlapping(&doc, source);
        let texts: Vec<&str> = doc.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["x", "y"], "{:?}", doc.blocks);

        let source = "<div><div><div>deep</div></div></div>\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_blocks_sorted_non_overlapping(&doc, source);
        assert_eq!(doc.blocks.len(), 1, "{:?}", doc.blocks);
        assert_eq!(doc.blocks[0].text, "deep", "{:?}", doc.blocks);
        assert_eq!(
            &source[doc.blocks[0].source.to_std_range()],
            "<div>deep</div>",
            "{:?}",
            doc.blocks
        );
    }

    #[test]
    fn html_podbox_p_with_nested_picture_and_div_tiles_ranges() {
        // Podbox-shaped header: a centered `<p>` holding a picture
        // and a nested `<div>`, with trailing text after the div.
        let source = concat!(
            "<p align=\"center\">",
            "<picture>",
            "<source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png\">",
            "<img src=\"logo.png\" alt=\"Logo\">",
            "</picture>",
            "<div>mid</div>tail</p>\n"
        );
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_blocks_sorted_non_overlapping(&doc, source);
        let texts: Vec<&str> = doc.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["Logo", "mid", "tail"], "{:?}", doc.blocks);
        assert_eq!(
            doc.blocks[0].align,
            tide_document::BlockAlign::Center,
            "{:?}",
            doc.blocks
        );
        assert_eq!(
            &source[doc.blocks[1].source.to_std_range()],
            "<div>mid</div>",
            "{:?}",
            doc.blocks
        );
        assert_eq!(
            doc.blocks[2].align,
            tide_document::BlockAlign::Center,
            "{:?}",
            doc.blocks
        );

        // Picture after the nested div: emitting it must not
        // resurrect the outer `<p>` start either.
        let source = concat!(
            "<p align=\"center\">\n<div>mid</div>\n",
            "<picture>",
            "<source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png\">",
            "<img src=\"logo.png\" alt=\"Logo\">",
            "</picture>\n</p>\n"
        );
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_blocks_sorted_non_overlapping(&doc, source);
        let texts: Vec<&str> = doc.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["mid", "Logo"], "{:?}", doc.blocks);
    }

    #[test]
    fn html_lists_quote_pre_and_hr_mapping() {
        let doc = parse("<ul><li>one</li><li>two</li></ul>\n");
        let items: Vec<(&str, &str, u8)> = doc
            .blocks
            .iter()
            .filter_map(|b| match &b.kind {
                BlockKind::ListItem { prefix } => {
                    Some((prefix.as_str(), b.text.as_str(), b.list_depth))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            items,
            [("- ", "one", 1), ("- ", "two", 1)],
            "{:?}",
            doc.blocks
        );

        let doc = parse("<ol start=\"3\"><li>a</li><li>b</li></ol>\n");
        let prefixes: Vec<String> = doc
            .blocks
            .iter()
            .filter_map(|b| match &b.kind {
                BlockKind::ListItem { prefix } => Some(prefix.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(prefixes, ["3. ", "4. "], "{:?}", doc.blocks);

        let doc = parse("<blockquote><p>quoted</p></blockquote>\n");
        assert_eq!(doc.blocks.len(), 1, "{:?}", doc.blocks);
        assert_eq!(
            doc.blocks[0].kind,
            BlockKind::BlockQuote {
                level: 1,
                kind: QuoteKind::Plain
            }
        );
        assert_eq!(doc.blocks[0].text, "quoted");

        let doc = parse("<pre><code>fn x() {}\nlet y = 2;\n</code></pre>\n");
        assert_eq!(doc.blocks.len(), 1, "{:?}", doc.blocks);
        assert!(matches!(doc.blocks[0].kind, BlockKind::CodeBlock { .. }));
        assert_eq!(doc.blocks[0].text, "fn x() {}\nlet y = 2;\n");

        let doc = parse("<div>a<hr>b</div>\n");
        let kinds: Vec<&BlockKind> = doc.blocks.iter().map(|b| &b.kind).collect();
        assert_eq!(
            kinds,
            [
                &BlockKind::Paragraph,
                &BlockKind::ThematicBreak,
                &BlockKind::Paragraph
            ],
            "{:?}",
            doc.blocks
        );
        assert_eq!(doc.blocks[0].text, "a");
        assert_eq!(doc.blocks[2].text, "b");
    }

    #[test]
    fn html_rectangular_and_nonrectangular_tables() {
        // Rectangular: existing table-cell layout, th = header,
        // table_id allocated after the preceding Markdown table's.
        let source = "| M |\n|---|\n| m |\n\n\
                      <table><tr><th align=\"center\">A</th><th>B</th></tr>\
                      <tr><td>1</td><td>2</td></tr></table>\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        let html_cells: Vec<_> = doc
            .blocks
            .iter()
            .filter(|b| b.kind == BlockKind::TableCell && b.text != "M" && b.text != "m")
            .collect();
        assert_eq!(html_cells.len(), 4, "{:?}", doc.blocks);
        let texts: Vec<&str> = html_cells.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["A", "B", "1", "2"]);
        let infos: Vec<TableCellInfo> = html_cells
            .iter()
            .map(|b| b.table_cell.expect("cell info"))
            .collect();
        assert!(infos.iter().all(|info| info.table_id == 1), "{infos:?}");
        assert_eq!(
            (infos[0].header, infos[0].row, infos[0].column),
            (true, 0, 0)
        );
        assert_eq!(infos[0].align, TableAlign::Center);
        assert_eq!(
            (infos[3].header, infos[3].row, infos[3].column),
            (false, 1, 1)
        );

        // Non-rectangular rows degrade to `a | b` paragraph lines.
        let source = "<table><tr><td>a</td><td>b</td></tr><tr><td>c</td></tr></table>\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        let texts: Vec<&str> = doc.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["a | b", "c"], "{:?}", doc.blocks);
    }

    #[test]
    fn html_hidden_content_and_placeholders() {
        let source = "<div>shown<script>evil()</script><style>.x{color:red}</style>\
                      <!-- secret --> tail</div>\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_eq!(doc.blocks.len(), 1, "{:?}", doc.blocks);
        assert_eq!(doc.blocks[0].text, "shown tail", "{:?}", doc.blocks);
        assert!(
            !doc.blocks[0].text.contains("evil") && !doc.blocks[0].text.contains("secret"),
            "hidden content never shown"
        );

        // A leaf of solely hidden content emits no blocks.
        let doc = parse("<script>evil()</script>\n");
        assert!(doc.blocks.is_empty(), "{:?}", doc.blocks);

        let source = "<div><iframe src=\"https://example.com/embed\"></iframe> \
                      <video src=\"v.mp4\"></video> <svg><path d=\"M0\"/></svg></div>\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_eq!(doc.blocks.len(), 1, "{:?}", doc.blocks);
        let block = &doc.blocks[0];
        assert!(
            block.text.contains("[iframe: https://example.com/embed]"),
            "{:?}",
            block.text
        );
        assert!(block.text.contains("[video]"), "{:?}", block.text);
        assert!(block.text.contains("[svg]"), "{:?}", block.text);
        assert!(
            !block.text.contains("M0"),
            "svg content hidden: {:?}",
            block.text
        );
        // Placeholder graphemes map to the whole element range.
        let at = block.text.find("[video]").expect("placeholder");
        let gi = block.text[..at].graphemes(true).count();
        let range = block.grapheme_source(GraphemeIndex(gi)).expect("source");
        assert_eq!(
            &source[range.to_std_range()],
            "<video src=\"v.mp4\"></video>",
            "whole-tag synthetic source"
        );
    }

    #[test]
    fn html_misnested_unbalanced_never_panics_or_drops_text() {
        let source = "<div><p>one <b>two <i>three</p><p>four</div> stray </b> end\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        let all: String = doc
            .blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        for word in ["one", "two", "three", "four", "stray", "end"] {
            assert!(
                all.contains(word),
                "{word} visible in {all:?}: {:?}",
                doc.blocks
            );
        }
    }

    #[test]
    fn html_entities_decoded_with_full_source_ranges() {
        let source = "<p>fish &amp; chips &lt;3 &#65;&#x42; caf&#233; a&nbsp;b</p>\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        let block = &doc.blocks[0];
        assert_eq!(
            block.text, "fish & chips <3 AB caf\u{e9} a\u{a0}b",
            "{block:?}"
        );
        let amp_at = block.text.find('&').expect("amp");
        let range = block
            .grapheme_source(GraphemeIndex(block.text[..amp_at].graphemes(true).count()))
            .expect("amp source");
        assert_eq!(&source[range.to_std_range()], "&amp;");
        let e_at = block.text.find('\u{e9}').expect("é");
        let range = block
            .grapheme_source(GraphemeIndex(block.text[..e_at].graphemes(true).count()))
            .expect("é source");
        assert_eq!(&source[range.to_std_range()], "&#233;");
    }

    #[test]
    fn crlf_html_block_grapheme_sources_are_exact() {
        // pulldown normalizes CRLF to LF inside `Event::Html`, so
        // offsets into the normalized leaf text are NOT source
        // offsets after a CRLF. `é` starts at byte 7 and `世` at 9
        // in the true source (the `\r\n` after `<div>` occupies
        // bytes 5..7); a structurizer that adds normalized offsets
        // to the base reports 6..8 / 8..11 instead.
        let source = "<div>\r\né世\r\n</div>\r\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_blocks_sorted_non_overlapping(&doc, source);
        assert_eq!(doc.blocks.len(), 1, "{:?}", doc.blocks);
        let block = &doc.blocks[0];
        assert_eq!(block.text, "é世", "{block:?}");
        let ranges: Vec<(usize, usize)> = block
            .grapheme_sources
            .iter()
            .map(|r| (r.start.get(), r.end.get()))
            .collect();
        assert_eq!(ranges, [(7, 9), (9, 12)], "{block:?}");
        assert_eq!(
            &source[block.source.to_std_range()],
            "<div>\r\né世\r\n</div>",
            "{block:?}"
        );
    }

    #[test]
    fn crlf_html_block_combining_grapheme_source_is_exact() {
        // Same normalization shift through a nested `<p>`: the
        // `e` + combining acute cluster occupies bytes 10..13
        // (after `<div>\r\n<p>`), not 9..12.
        let source = "<div>\r\n<p>e\u{301} tail</p>\r\n</div>\r\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_blocks_sorted_non_overlapping(&doc, source);
        assert_eq!(doc.blocks.len(), 1, "{:?}", doc.blocks);
        let block = &doc.blocks[0];
        assert_eq!(block.text, "e\u{301} tail", "{block:?}");
        let ranges: Vec<(usize, usize)> = block
            .grapheme_sources
            .iter()
            .map(|r| (r.start.get(), r.end.get()))
            .collect();
        assert_eq!(ranges[0], (10, 13), "{block:?}");
        assert_eq!(&source[ranges[0].0..ranges[0].1], "e\u{301}");
    }

    #[test]
    fn crlf_inline_html_in_paragraph_sources_are_exact() {
        // Audit: inline HTML inside a paragraph after CRLF line
        // endings. `Event::InlineHtml` text is verbatim (not
        // normalized) and span ranges come from the event range,
        // so these must already be exact — this test proves the
        // inline path clean (no structurizer involvement).
        let source = "a\r\n<b>bold</b> <img src=\"i.png\" alt=\"A\"> end\r\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_eq!(doc.blocks.len(), 1, "{:?}", doc.blocks);
        let block = &doc.blocks[0];
        let strong = span_of(block, InlineKind::Strong, "bold");
        assert_eq!(&source[strong.source.to_std_range()], "<b>bold</b>");
        let image = span_of(block, InlineKind::Image, "A");
        assert_eq!(
            &source[image.source.to_std_range()],
            "<img src=\"i.png\" alt=\"A\">"
        );
        let b_at = block.text.find("bold").expect("bold text");
        let range = block
            .grapheme_source(GraphemeIndex(block.text[..b_at].graphemes(true).count()))
            .expect("b source");
        assert_eq!(&source[range.to_std_range()], "b");
    }

    #[test]
    fn crlf_details_segments_do_not_overlap() {
        // Audit: `<details>` segmentation consumes
        // `frame.grapheme_sources` built by `append_mapped` from
        // the normalized Html text. With CRLF the mapped ranges
        // must stay exact per grapheme, or segment sources
        // (first/last grapheme of each slice) collapse onto the
        // whole event range and overlap.
        let source =
            "<details>\r\n<summary>Title</summary>\r\n\r\nBody text.\r\n\r\n</details>\r\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_blocks_sorted_non_overlapping(&doc, source);
        assert_eq!(doc.blocks.len(), 4, "{:?}", doc.blocks);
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
            (Some(DetailsPart::Body), Some(1)),
            "body paragraph: {:?}",
            doc.blocks
        );
        assert_eq!(
            details_of(&doc.blocks[3]),
            (Some(DetailsPart::Close), Some(1))
        );
        // Segment sources include the trailing line ending
        // (whitespace attaches to the preceding segment, exactly
        // as the LF form keeps its `\n`).
        assert_eq!(
            &source[doc.blocks[1].source.to_std_range()],
            "<summary>Title</summary>\r\n",
            "{:?}",
            doc.blocks
        );
    }

    #[test]
    fn crlf_mixed_line_endings_shift_cumulatively_exact() {
        // Mixed CRLF/LF: each CRLF before a token shifts it by
        // one more byte; block and grapheme slices must stay
        // exact after the second and third line endings.
        let source = "<div>\r\n<p>a</p>\n<p>b</p>\r\n<p>c</p>\r\n</div>\r\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_blocks_sorted_non_overlapping(&doc, source);
        let texts: Vec<&str> = doc.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["a", "b", "c"], "{:?}", doc.blocks);
        for (block, want) in doc.blocks.iter().zip(["<p>a</p>", "<p>b</p>", "<p>c</p>"]) {
            assert_eq!(&source[block.source.to_std_range()], want, "{block:?}");
            assert_eq!(block.grapheme_sources.len(), 1, "{block:?}");
            let r = block.grapheme_sources[0];
            assert_eq!(&source[r.to_std_range()], block.text.as_str(), "{block:?}");
        }
    }

    #[test]
    fn crlf_inside_tag_attributes_exact() {
        // CRLF inside the tag itself: attribute parsing (align)
        // and every range after the folded CRLF stay exact.
        let source = "<p\r\nalign=\"center\">body</p>\r\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_eq!(doc.blocks.len(), 1, "{:?}", doc.blocks);
        let block = &doc.blocks[0];
        assert_eq!(block.align, tide_document::BlockAlign::Center, "{block:?}");
        assert_eq!(block.text, "body", "{block:?}");
        assert_eq!(
            &source[block.source.to_std_range()],
            "<p\r\nalign=\"center\">body</p>",
            "{block:?}"
        );
        let r = block.grapheme_sources[0];
        assert_eq!(&source[r.to_std_range()], "b", "{block:?}");
    }

    #[test]
    fn crlf_indented_html_block_exact() {
        // Bug-1 indent (≤3 leading spaces) composes with CRLF:
        // the text base backs up over the indent and the raw
        // slice starts at that same base, so the map stays exact.
        let source = "x\r\n\r\n  <div>\r\né\r\n</div>\r\n\r\nz\r\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_blocks_sorted_non_overlapping(&doc, source);
        let texts: Vec<&str> = doc.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["x", "é", "z"], "{:?}", doc.blocks);
        assert_eq!(
            &source[doc.blocks[1].source.to_std_range()],
            "<div>\r\né\r\n</div>",
            "{:?}",
            doc.blocks
        );
        let r = doc.blocks[1].grapheme_sources[0];
        assert_eq!(&source[r.to_std_range()], "é", "{:?}", doc.blocks);
    }

    #[test]
    fn crlf_entity_after_crlf_exact() {
        // Entities after CRLF: the decoded grapheme keeps the
        // entity's full source range, shifted by the CRLF map.
        let source = "<div>\r\n<p>&amp;&#233;</p>\r\n</div>\r\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_eq!(doc.blocks.len(), 1, "{:?}", doc.blocks);
        let block = &doc.blocks[0];
        assert_eq!(block.text, "&é", "{block:?}");
        let amp = block.grapheme_sources[0];
        assert_eq!(&source[amp.to_std_range()], "&amp;", "{block:?}");
        let e = block.grapheme_sources[1];
        assert_eq!(&source[e.to_std_range()], "&#233;", "{block:?}");
    }

    #[test]
    fn crlf_structured_inline_spans_exact() {
        // Inline spans inside structured CRLF HTML (strong, img)
        // map to their exact tag-delimited source slices.
        let source = "<div>\r\n<p>a <b>bold</b> <img src=\"i.png\" alt=\"A\"></p>\r\n</div>\r\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_eq!(doc.blocks.len(), 1, "{:?}", doc.blocks);
        let block = &doc.blocks[0];
        assert_eq!(block.text, "a bold A", "{block:?}");
        let strong = span_of(block, InlineKind::Strong, "bold");
        assert_eq!(&source[strong.source.to_std_range()], "<b>bold</b>");
        let image = span_of(block, InlineKind::Image, "A");
        assert_eq!(
            &source[image.source.to_std_range()],
            "<img src=\"i.png\" alt=\"A\">"
        );
        let b_at = block.text.find("bold").expect("bold");
        let r = block.grapheme_sources[block.text[..b_at].graphemes(true).count()];
        assert_eq!(&source[r.to_std_range()], "b");
    }

    #[test]
    fn crlf_podbox_header_battery_exact() {
        // Lossless battery over the podbox header with every line
        // ending CRLF: whole-element block/picture/badge/img span
        // slices are the exact raw slices, and non-synthetic
        // (tagline) graphemes slice back to their own text.
        let source = PODBOX_SNIPPET.replace('\n', "\r\n");
        let doc = parse(&source);
        assert_lossless(&doc, &source);
        assert_blocks_sorted_non_overlapping(&doc, &source);
        assert_eq!(doc.blocks.len(), 3, "{:?}", doc.blocks);

        let first_element = PODBOX_SNIPPET
            .split("\n\n")
            .next()
            .expect("first element")
            .replace('\n', "\r\n");
        assert_eq!(
            &source[doc.blocks[0].source.to_std_range()],
            first_element.as_str(),
            "{:?}",
            doc.blocks
        );

        let picture = doc.blocks[0]
            .inlines
            .iter()
            .find(|s| s.kind == InlineKind::Picture)
            .expect("picture span");
        let picture_slice = &source[picture.source.to_std_range()];
        assert!(picture_slice.starts_with("<picture>"), "{picture_slice}");
        assert!(picture_slice.ends_with("</picture>"), "{picture_slice}");
        assert!(picture_slice.contains("\r\n"), "{picture_slice}");

        let badges: Vec<_> = doc.blocks[1]
            .inlines
            .iter()
            .filter(|s| s.kind == InlineKind::Badge)
            .collect();
        assert_eq!(badges.len(), 3, "{:?}", doc.blocks[1].inlines);
        for badge in badges {
            let slice = &source[badge.source.to_std_range()];
            assert!(slice.starts_with("<img"), "{slice}");
            assert!(slice.ends_with('>'), "{slice}");
            assert!(
                slice.contains(&format!("alt=\"{}\"", badge.text)),
                "{slice} for {badge:?}"
            );
        }

        let tagline = &doc.blocks[2];
        for (grapheme, range) in tagline.text.graphemes(true).zip(&tagline.grapheme_sources) {
            if grapheme != " " {
                assert_eq!(
                    &source[range.to_std_range()],
                    grapheme,
                    "tagline grapheme {grapheme:?} in {tagline:?}"
                );
            }
        }
    }

    #[test]
    fn html_align_heading_center_br_and_local_img() {
        let doc = parse("<h2 align=\"right\">Head</h2>\n\n<center>mid</center>\n");
        assert_eq!(doc.blocks.len(), 2, "{:?}", doc.blocks);
        assert_eq!(doc.blocks[0].kind, BlockKind::Heading { level: 2 });
        assert_eq!(doc.blocks[0].align, tide_document::BlockAlign::Right);
        assert_eq!(doc.blocks[1].align, tide_document::BlockAlign::Center);
        assert_eq!(doc.blocks[1].text, "mid");

        let source = "<p>one<br>two</p>\n";
        let doc = parse(source);
        assert_eq!(doc.blocks[0].text, "one\ntwo", "{:?}", doc.blocks);

        // Local `<img>` in a centered `<p>`: sole-image paragraph
        // semantics (layout slots it; see tide-layout tests).
        let source = "<p align=\"center\"><img src=\"logo.png\" alt=\"Logo\"></p>\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        let block = &doc.blocks[0];
        assert_eq!(block.align, tide_document::BlockAlign::Center);
        let image = span_of(block, InlineKind::Image, "Logo");
        assert_eq!(image.destination.as_deref(), Some("logo.png"));

        // Markdown-native blocks never carry alignment.
        let doc = parse("# Title\n\nplain\n");
        assert!(
            doc.blocks
                .iter()
                .all(|b| b.align == tide_document::BlockAlign::Left),
            "{:?}",
            doc.blocks
        );
    }

    #[test]
    fn html_indented_html_block_ranges_align_with_source() {
        // An HTML leaf indented by up to three spaces: the tag
        // offset (`frame.start`) skips the indent that the leaf
        // text still carries, so structurizer ranges must be based
        // on the text start — otherwise every range shifts by the
        // indent width and the last block overlaps the next one.
        for (source, y_slice) in [
            ("x\n\n  <p>y</p>\n\nz\n", "<p>y</p>"),
            ("x\n\n  <div>y</div>\n\nz\n", "<div>y</div>"),
            ("x\n\n   <section><p>y</p></section>\n\nz\n", "<p>y</p>"),
        ] {
            let doc = parse(source);
            assert_lossless(&doc, source);
            assert_blocks_sorted_non_overlapping(&doc, source);
            let texts: Vec<&str> = doc.blocks.iter().map(|b| b.text.as_str()).collect();
            assert_eq!(texts, ["x", "y", "z"], "{source:?}: {:?}", doc.blocks);
            assert_eq!(
                &source[doc.blocks[1].source.to_std_range()],
                y_slice,
                "{source:?}: {:?}",
                doc.blocks
            );
        }

        // Type-7 leaf (`<picture>` alone on its line), indented:
        // its block must end before the following paragraph.
        let source = "x\n\n  <picture>\n    <img src=\"i.png\" alt=\"A\">\n  </picture>\n\nz\n";
        let doc = parse(source);
        assert_lossless(&doc, source);
        assert_blocks_sorted_non_overlapping(&doc, source);
        let texts: Vec<&str> = doc.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["x", "A", "z"], "{:?}", doc.blocks);
        assert!(
            &source[doc.blocks[1].source.to_std_range()].starts_with("<picture>"),
            "{:?}",
            doc.blocks
        );
    }

    /// Property-style battery: inserting HTML fragments at every
    /// char boundary of template documents (podbox header included)
    /// must never produce overlapping or out-of-order blocks.
    #[test]
    fn html_fragment_insertions_keep_blocks_ordered() {
        let fragments = [
            "<div>x</div>",
            "\r\n<div>é世</div>\r\n",
            "<hr>",
            "<ul><li>item</li></ul>",
            "<table><tr><td>c</td><td>d</td></tr><tr><td>e</td></tr></table>",
            "<picture><img src=\"i.png\" alt=\"A\"></picture>",
            "<blockquote><p>q</p></blockquote>",
            "<pre>code</pre>",
            "<section>s</section>",
            "- [ ] t\n",
            "<p>mid</p>",
            "</div>tail<div>",
        ];
        let templates: [&str; 3] = [
            PODBOX_SNIPPET,
            "<p>before</p>\n\ntext\n",
            "<div><p>one</p><p>two</p></div>\n",
        ];
        for template in templates {
            for fragment in fragments {
                let mut at = 0usize;
                while at <= template.len() {
                    if template.is_char_boundary(at) {
                        let mut source = String::with_capacity(template.len() + fragment.len());
                        source.push_str(&template[..at]);
                        source.push_str(fragment);
                        source.push_str(&template[at..]);
                        let doc = parse(&source);
                        for pair in doc.blocks.windows(2) {
                            assert!(
                                pair[0].source.end <= pair[1].source.start,
                                "overlap insert {fragment:?} at {at} in {template:?}:\n\
                                 {source:?}\nprev={:?} slice={:?}\nnext={:?} slice={:?}",
                                pair[0],
                                &source[pair[0].source.to_std_range()],
                                pair[1],
                                &source[pair[1].source.to_std_range()],
                            );
                        }
                    }
                    at += 1;
                }
            }
        }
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
