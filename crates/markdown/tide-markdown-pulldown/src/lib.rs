//! GFM Markdown parser adapter backed by `pulldown-cmark`.
//!
//! Converts pulldown-cmark's offset-tagged event stream into Tide's semantic
//! [`tide_document::Document`]. Every grapheme of a block's plain text is
//! mapped back to the source byte range it was parsed from, which is what
//! makes rendered-view editing lossless: edits always target source ranges
//! in the canonical buffer, never reconstructed text.

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use tide_document::{Block, BlockKind, InlineKind, InlineSpan};
use tide_markdown_api::{Document, MarkdownParser, ParseError, Revision, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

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

/// One open tag on the adapter's stack.
struct Frame {
    /// Semantic kind if this frame becomes a leaf block; `None` for purely
    /// structural tags (lists, blockquotes, table rows) that only provide
    /// context to their children.
    leaf_kind: Option<BlockKind>,
    /// Start byte of the tag's source range.
    start: usize,
    /// Whether this frame is a blockquote ancestor (for `>` gutter).
    in_blockquote: bool,
    text: String,
    grapheme_sources: Vec<SourceRange>,
    inlines: Vec<InlineSpan>,
    /// Open inline spans: (kind, source start byte, accumulated text).
    inline_stack: Vec<(InlineKind, usize, String)>,
}

/// Ordered-list context while inside a `Tag::List`.
struct ListCtx {
    ordered: bool,
    next_number: u64,
}

impl MarkdownParser for PulldownParser {
    fn capabilities(&self) -> tide_markdown_api::ParserCapabilities {
        tide_markdown_api::ParserCapabilities::gfm_full()
    }

    fn parse(&self, source: &str, revision: Revision) -> Result<Document, ParseError> {
        let parser = Parser::new_ext(source, Self::options());
        let mut document = Document::new(revision);
        let mut stack: Vec<Frame> = Vec::new();
        let mut lists: Vec<ListCtx> = Vec::new();

        for (event, range) in parser.into_offset_iter() {
            match event {
                Event::Start(tag) => {
                    let in_quote = stack.iter().any(|f| f.in_blockquote);
                    match tag {
                        Tag::Paragraph => {
                            // A paragraph directly inside a list item (loose
                            // list) or a footnote definition carries no block
                            // of its own in Tide's flat model: its text flows
                            // into the enclosing item/definition block via
                            // append_mapped's nearest-leaf rule. A blockquote
                            // paragraph instead keeps its own block (with
                            // nesting depth); `in_quote` is checked first, so
                            // a quoted paragraph inside a list item stays a
                            // blockquote block.
                            if in_quote {
                                let level = u8::try_from(
                                    stack.iter().filter(|f| f.in_blockquote).count() + 1,
                                )
                                .unwrap_or(u8::MAX);
                                stack.push(leaf(BlockKind::BlockQuote { level }, range.start));
                            } else if enclosing_container(&stack) {
                                if let Some(frame) = nearest_leaf(&mut stack)
                                    && !frame.text.is_empty()
                                    && !frame.text.ends_with([' ', '\n'])
                                {
                                    frame.text.push(' ');
                                    frame.grapheme_sources.push(SourceRange {
                                        start: range.start,
                                        end: range.start,
                                    });
                                }
                                stack.push(structural(range.start));
                            } else {
                                stack.push(leaf(BlockKind::Paragraph, range.start));
                            }
                        }
                        Tag::Heading { level, .. } => {
                            stack.push(leaf(BlockKind::Heading { level: level as u8 }, range.start))
                        }
                        Tag::CodeBlock(kind) => {
                            let (language, fenced) = match kind {
                                CodeBlockKind::Fenced(info) => {
                                    let lang = info
                                        .split_whitespace()
                                        .next()
                                        .map(ToOwned::to_owned)
                                        .filter(|s| !s.is_empty());
                                    (lang, true)
                                }
                                CodeBlockKind::Indented => (None, false),
                            };
                            stack
                                .push(leaf(BlockKind::CodeBlock { language, fenced }, range.start));
                        }
                        Tag::Item => {
                            // Tide's flat model has no list-depth field, so
                            // nesting depth is encoded as indentation in the
                            // rendered prefix ("  - " for a second-level
                            // item). Layout renders the prefix verbatim and
                            // indents wrapped continuation lines to match.
                            let indent = "  ".repeat(lists.len().saturating_sub(1));
                            let prefix = match lists.last_mut() {
                                Some(ctx) if ctx.ordered => {
                                    let p = format!("{}. ", ctx.next_number);
                                    ctx.next_number += 1;
                                    format!("{indent}{p}")
                                }
                                Some(_) => format!("{indent}- "),
                                None => "- ".to_owned(),
                            };
                            stack.push(leaf(BlockKind::ListItem { prefix }, range.start));
                        }
                        Tag::FootnoteDefinition(_) => {
                            // Tide has no footnote-definition block kind; the
                            // definition is kept as an `Other` leaf so its
                            // paragraphs merge into it (see Tag::Paragraph)
                            // instead of being dropped.
                            stack.push(leaf(BlockKind::Other, range.start));
                        }
                        Tag::TableCell => {
                            stack.push(leaf(BlockKind::TableCell, range.start));
                        }
                        Tag::HtmlBlock => {
                            stack.push(leaf(BlockKind::HtmlBlock, range.start));
                        }
                        Tag::BlockQuote(_) => stack.push(Frame {
                            leaf_kind: None,
                            start: range.start,
                            in_blockquote: true,
                            text: String::new(),
                            grapheme_sources: Vec::new(),
                            inlines: Vec::new(),
                            inline_stack: Vec::new(),
                        }),
                        Tag::List(start) => {
                            lists.push(ListCtx {
                                ordered: start.is_some(),
                                next_number: start.unwrap_or(1),
                            });
                            stack.push(structural(range.start));
                        }
                        Tag::Emphasis
                        | Tag::Strong
                        | Tag::Strikethrough
                        | Tag::Link { .. }
                        | Tag::Image { .. } => {
                            let kind = match tag {
                                Tag::Emphasis => InlineKind::Emphasis,
                                Tag::Strong => InlineKind::Strong,
                                Tag::Strikethrough => InlineKind::Strikethrough,
                                Tag::Link { .. } => InlineKind::Link,
                                _ => InlineKind::Image,
                            };
                            if let Some(frame) = nearest_leaf(&mut stack) {
                                frame.inline_stack.push((kind, range.start, String::new()));
                            }
                            stack.push(structural(range.start));
                        }
                        // Structural tags we don't model as blocks in v1
                        // (table/head/row, footnote definitions, metadata).
                        _ => stack.push(structural(range.start)),
                    }
                }
                Event::End(tag_end) => match tag_end {
                    TagEnd::Emphasis
                    | TagEnd::Strong
                    | TagEnd::Strikethrough
                    | TagEnd::Link
                    | TagEnd::Image => {
                        finish_inline(&mut stack, range.end);
                        stack.pop();
                    }
                    TagEnd::List(_) => {
                        lists.pop();
                        stack.pop();
                    }
                    _ => {
                        if let Some(frame) = stack.pop()
                            && let Some(kind) = frame.leaf_kind
                        {
                            document.blocks.push(Block {
                                kind,
                                source: SourceRange {
                                    start: frame.start,
                                    end: range.end,
                                },
                                text: frame.text,
                                grapheme_sources: frame.grapheme_sources,
                                inlines: frame.inlines,
                            });
                        }
                    }
                },
                Event::Code(text) => {
                    append_mapped(&mut stack, source, &text, range.clone());
                    if let Some(frame) = nearest_leaf(&mut stack) {
                        frame.inlines.push(InlineSpan {
                            kind: InlineKind::Code,
                            source: SourceRange {
                                start: range.start,
                                end: range.end,
                            },
                            text: text.to_string(),
                        });
                    }
                }
                Event::Text(text) | Event::InlineMath(text) | Event::DisplayMath(text) => {
                    append_mapped(&mut stack, source, &text, range.clone());
                }
                Event::Html(text) => {
                    append_mapped(&mut stack, source, &text, range.clone());
                }
                Event::SoftBreak => {
                    append_mapped(&mut stack, source, " ", range.clone());
                }
                Event::HardBreak => {
                    append_mapped(&mut stack, source, "\n", range.clone());
                }
                Event::InlineHtml(_) => {}
                Event::FootnoteReference(label) => {
                    // Keep the reference visible in the plain text (as its
                    // label) instead of gluing surrounding words together.
                    // Tide has no footnote inline kind; the mapped range is
                    // the whole `[^label]` reference in the source.
                    append_mapped(&mut stack, source, &label, range.clone());
                }
                Event::Rule => {
                    document.blocks.push(Block::new(
                        BlockKind::ThematicBreak,
                        SourceRange {
                            start: range.start,
                            end: range.end,
                        },
                    ));
                }
                Event::TaskListMarker(checked) => {
                    let marker = if checked { "[x] " } else { "[ ] " };
                    append_task_marker(&mut stack, source, marker, range.clone());
                }
            }
        }

        // Container blocks (list items, footnote definitions) end *after*
        // blocks nested inside them, so emission order is not document
        // order for nested lists. A stable sort by source start restores
        // it; sibling blocks are already ascending and unaffected.
        document.blocks.sort_by_key(|block| block.source.start);

        Ok(document)
    }
}

fn leaf(kind: BlockKind, start: usize) -> Frame {
    Frame {
        leaf_kind: Some(kind),
        start,
        in_blockquote: false,
        text: String::new(),
        grapheme_sources: Vec::new(),
        inlines: Vec::new(),
        inline_stack: Vec::new(),
    }
}

fn structural(start: usize) -> Frame {
    Frame {
        leaf_kind: None,
        start,
        in_blockquote: false,
        text: String::new(),
        grapheme_sources: Vec::new(),
        inlines: Vec::new(),
        inline_stack: Vec::new(),
    }
}

/// The nearest enclosing leaf frame, if any.
fn nearest_leaf(stack: &mut [Frame]) -> Option<&mut Frame> {
    stack.iter_mut().rev().find(|f| f.leaf_kind.is_some())
}

/// Whether the nearest enclosing leaf is a container whose paragraph
/// children merge into it: a list item (loose lists) or a footnote
/// definition (modelled as `BlockKind::Other`).
fn enclosing_container(stack: &[Frame]) -> bool {
    match stack.iter().rev().find(|f| f.leaf_kind.is_some()) {
        Some(frame) => matches!(
            frame.leaf_kind,
            Some(BlockKind::ListItem { .. } | BlockKind::Other)
        ),
        None => false,
    }
}

/// Appends a rendered task-list marker (`"[x] "` / `"[ ] "`) with a
/// per-grapheme source map.
///
/// The event range covers the source marker (`[x]` / `[ ]`, possibly with
/// the trailing space). When the range is exactly the text, mapping is
/// exact; otherwise the first graphemes map onto the corresponding source
/// bytes (`[`, the checkbox character, `]`) and a trailing rendered space
/// beyond the source maps to a point at the range end — finer-grained
/// than `append_mapped`'s whole-range fallback, so hit-testing a checkbox
/// cell lands on the checkbox byte, not the `[`.
fn append_task_marker(
    stack: &mut [Frame],
    source: &str,
    text: &str,
    range: std::ops::Range<usize>,
) {
    let Some(frame) = nearest_leaf(stack) else {
        return;
    };
    let source_slice = source.get(range.clone()).unwrap_or("");
    // Byte offset of each source char, in order.
    let source_chars: Vec<usize> = source_slice
        .char_indices()
        .map(|(off, _)| range.start + off)
        .collect();
    for (i, grapheme) in text.graphemes(true).enumerate() {
        // Graphemes beyond the source marker (the rendered trailing space
        // when the range excludes it) rest as a point at the range end.
        let grapheme_range = match source_chars.get(i) {
            Some(&start) => {
                let end = source_chars.get(i + 1).copied().unwrap_or(range.end);
                SourceRange { start, end }
            }
            None => SourceRange {
                start: range.end,
                end: range.end,
            },
        };
        frame.text.push_str(grapheme);
        frame.grapheme_sources.push(grapheme_range);
        for (_, _, inline_text) in &mut frame.inline_stack {
            inline_text.push_str(grapheme);
        }
    }
}

/// Appends plain `text` (from source `range`) to the nearest leaf frame,
/// recording a source range per grapheme.
fn append_mapped(stack: &mut [Frame], source: &str, text: &str, range: std::ops::Range<usize>) {
    let Some(frame) = nearest_leaf(stack) else {
        return;
    };
    let source_slice = source.get(range.clone()).unwrap_or("");
    let exact = source_slice == text;
    let mut byte_cursor = range.start;
    for grapheme in text.graphemes(true) {
        let grapheme_range = if exact {
            let r = SourceRange {
                start: byte_cursor,
                end: byte_cursor + grapheme.len(),
            };
            byte_cursor += grapheme.len();
            r
        } else {
            SourceRange {
                start: range.start,
                end: range.end,
            }
        };
        frame.text.push_str(grapheme);
        frame.grapheme_sources.push(grapheme_range);
        for (_, _, inline_text) in &mut frame.inline_stack {
            inline_text.push_str(grapheme);
        }
    }
}

/// Closes the innermost open inline span in the nearest leaf frame.
fn finish_inline(stack: &mut [Frame], end_byte: usize) {
    let Some(frame) = nearest_leaf(stack) else {
        return;
    };
    if let Some((kind, start, text)) = frame.inline_stack.pop() {
        frame.inlines.push(InlineSpan {
            kind,
            source: SourceRange {
                start,
                end: end_byte,
            },
            text,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let range = block.grapheme_source(gi).expect("grapheme source");
        assert_eq!(&source[range.start..range.end], "b");
        assert!(range.start > source.find("**").expect("markers"));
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
    }

    #[test]
    fn blockquote_level_tracks_nesting() {
        let doc = parse("> shallow\n\n> > deep\n");
        let quotes: Vec<_> = doc
            .blocks
            .iter()
            .filter_map(|b| match &b.kind {
                BlockKind::BlockQuote { level } => Some((*level, b.text.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(quotes, [(1, "shallow"), (2, "deep")]);
    }

    #[test]
    fn task_list_marker_maps_per_grapheme() {
        let source = "- [x] done\n";
        let doc = parse(source);
        let item = &doc.blocks[0];
        assert_eq!(item.text, "[x] done");
        // 'x' (grapheme 1) maps onto the checkbox byte, not the whole
        // marker range; '[' (grapheme 0) maps onto '['.
        for (gi, want) in [(0usize, "["), (1, "x"), (2, "]")] {
            let range = item.grapheme_source(gi).expect("marker grapheme");
            assert_eq!(&source[range.start..range.end], want, "grapheme {gi}");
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
        let range = block.grapheme_source(gi).expect("l source");
        assert_eq!(&source[range.start..range.end], "l");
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
    fn capabilities_report_gfm() {
        use tide_markdown_api::MarkdownParser as _;
        let caps = PulldownParser::new().capabilities();
        assert!(caps.gfm && caps.tables && caps.task_lists && caps.footnotes);
    }
}
