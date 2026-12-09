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
                        Tag::Paragraph => stack.push(Frame {
                            leaf_kind: Some(if in_quote {
                                BlockKind::BlockQuote { level: 1 }
                            } else {
                                BlockKind::Paragraph
                            }),
                            start: range.start,
                            in_blockquote: false,
                            text: String::new(),
                            grapheme_sources: Vec::new(),
                            inlines: Vec::new(),
                            inline_stack: Vec::new(),
                        }),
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
                            let prefix = match lists.last_mut() {
                                Some(ctx) if ctx.ordered => {
                                    let p = format!("{}. ", ctx.next_number);
                                    ctx.next_number += 1;
                                    p
                                }
                                Some(_) => "- ".to_owned(),
                                None => "- ".to_owned(),
                            };
                            stack.push(leaf(BlockKind::ListItem { prefix }, range.start));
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
                        if let Some(frame) = stack.pop() {
                            if let Some(kind) = frame.leaf_kind {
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
                Event::InlineHtml(_) | Event::FootnoteReference(_) => {}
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
                    append_mapped(&mut stack, source, marker, range.clone());
                }
            }
        }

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
}
