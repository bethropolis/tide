//! GFM Markdown parser adapter backed by `pulldown-cmark`.
//!
//! Converts pulldown-cmark's offset-tagged event stream into Tide's semantic
//! [`tide_document::Document`]. Every grapheme of a block's plain text is
//! mapped back to the source byte range it was parsed from, which is what
//! makes rendered-view editing lossless: edits always target source ranges
//! in the canonical buffer, never reconstructed text.

use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use tide_document::{
    Block, BlockKind, InlineKind, InlineSpan, TableAlign, TableCellInfo, TaskState,
};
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

/// One open inline span on a leaf frame's inline stack.
struct OpenInline {
    kind: InlineKind,
    start: usize,
    text: String,
    destination: Option<String>,
    title: Option<String>,
    label: Option<String>,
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
    /// Open inline spans, innermost last.
    inline_stack: Vec<OpenInline>,
    /// 1-based list depth for list-item leaves; `0` otherwise.
    list_depth: u8,
    /// Task state set by `Event::TaskListMarker` inside this leaf.
    task: Option<TaskState>,
    /// Table cell metadata for table-cell leaves.
    table_cell: Option<TableCellInfo>,
    /// Footnote label for footnote-definition leaves (`[^label]: ...`).
    footnote_label: Option<String>,
}

/// Open table context: column alignments from `Tag::Table`, plus the
/// running column index and whether the head row is currently open.
struct TableCtx {
    alignments: Vec<TableAlign>,
    in_head: bool,
    column: usize,
}

fn to_table_align(align: Alignment) -> TableAlign {
    match align {
        Alignment::None => TableAlign::None,
        Alignment::Left => TableAlign::Left,
        Alignment::Center => TableAlign::Center,
        Alignment::Right => TableAlign::Right,
    }
}

/// pulldown reports an absent link/image title (and reference id) as an
/// empty string; empty maps to `None`, anything else is kept verbatim.
fn non_empty(value: &str) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value.to_owned())
    }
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
        let mut tables: Vec<TableCtx> = Vec::new();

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
                                let level =
                                    u8::try_from(stack.iter().filter(|f| f.in_blockquote).count())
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
                            // Nesting depth is encoded as indentation in the
                            // rendered prefix ("  - " for a second-level
                            // item); layout renders the prefix verbatim and
                            // indents wrapped continuation lines to match.
                            // `list_depth` is the same depth machine-readably:
                            // 1-based (`lists.len()`), 0 only when no list is
                            // open (defensive; pulldown always opens one).
                            let indent = "  ".repeat(lists.len().saturating_sub(1));
                            let list_depth = u8::try_from(lists.len()).unwrap_or(u8::MAX);
                            let prefix = match lists.last_mut() {
                                Some(ctx) if ctx.ordered => {
                                    let p = format!("{}. ", ctx.next_number);
                                    ctx.next_number += 1;
                                    format!("{indent}{p}")
                                }
                                Some(_) => format!("{indent}- "),
                                None => "- ".to_owned(),
                            };
                            let mut frame = leaf(BlockKind::ListItem { prefix }, range.start);
                            frame.list_depth = list_depth;
                            stack.push(frame);
                        }
                        Tag::FootnoteDefinition(label) => {
                            // Tide has no footnote-definition block kind; the
                            // definition is kept as an `Other` leaf so its
                            // paragraphs merge into it (see Tag::Paragraph)
                            // instead of being dropped. The bare label is
                            // carried machine-readably in `footnote_label`.
                            let mut frame = leaf(BlockKind::Other, range.start);
                            frame.footnote_label = non_empty(&label);
                            stack.push(frame);
                        }
                        Tag::Table(alignments) => {
                            // pulldown 0.13: `Tag::Table(Vec<Alignment>)`
                            // carries one alignment per column, in order.
                            tables.push(TableCtx {
                                alignments: alignments.into_iter().map(to_table_align).collect(),
                                in_head: false,
                                column: 0,
                            });
                            stack.push(structural(range.start));
                        }
                        Tag::TableHead => {
                            // The head row's cells sit directly under
                            // `TableHead` (pulldown converts the header
                            // `TableRow` node into `TableHead`); body rows
                            // arrive as `TableRow`s. Either way the next
                            // cell is column 0.
                            if let Some(ctx) = tables.last_mut() {
                                ctx.in_head = true;
                                ctx.column = 0;
                            }
                            stack.push(structural(range.start));
                        }
                        Tag::TableRow => {
                            if let Some(ctx) = tables.last_mut() {
                                ctx.column = 0;
                            }
                            stack.push(structural(range.start));
                        }
                        Tag::TableCell => {
                            let mut frame = leaf(BlockKind::TableCell, range.start);
                            if let Some(ctx) = tables.last_mut() {
                                let column = ctx.column;
                                ctx.column += 1;
                                frame.table_cell = Some(TableCellInfo {
                                    header: ctx.in_head,
                                    align: ctx.alignments.get(column).copied().unwrap_or_default(),
                                    column,
                                });
                            } else {
                                // Cell outside any `Tag::Table` (should not
                                // happen): still a table cell, at column 0
                                // with no declared alignment.
                                frame.table_cell = Some(TableCellInfo {
                                    header: false,
                                    align: TableAlign::None,
                                    column: 0,
                                });
                            }
                            stack.push(frame);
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
                            list_depth: 0,
                            task: None,
                            table_cell: None,
                            footnote_label: None,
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
                            // pulldown 0.13 `Tag::Link`/`Tag::Image` carry
                            // `{ link_type, dest_url, title, id }`; `title`
                            // and `id` are empty when absent (see
                            // `non_empty`). Emphasis-like tags carry none.
                            let (kind, destination, title, label) = match tag {
                                Tag::Emphasis => (InlineKind::Emphasis, None, None, None),
                                Tag::Strong => (InlineKind::Strong, None, None, None),
                                Tag::Strikethrough => (InlineKind::Strikethrough, None, None, None),
                                Tag::Link {
                                    dest_url,
                                    title,
                                    id,
                                    ..
                                } => (
                                    InlineKind::Link,
                                    Some(dest_url.to_string()),
                                    non_empty(&title),
                                    non_empty(&id),
                                ),
                                Tag::Image {
                                    dest_url,
                                    title,
                                    id,
                                    ..
                                } => (
                                    InlineKind::Image,
                                    Some(dest_url.to_string()),
                                    non_empty(&title),
                                    non_empty(&id),
                                ),
                                // Unreachable: this arm only matches the
                                // five tags above.
                                _ => (InlineKind::Image, None, None, None),
                            };
                            if let Some(frame) = nearest_leaf(&mut stack) {
                                frame.inline_stack.push(OpenInline {
                                    kind,
                                    start: range.start,
                                    text: String::new(),
                                    destination,
                                    title,
                                    label,
                                });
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
                    TagEnd::Table => {
                        tables.pop();
                        stack.pop();
                    }
                    TagEnd::TableHead => {
                        if let Some(ctx) = tables.last_mut() {
                            ctx.in_head = false;
                        }
                        stack.pop();
                    }
                    TagEnd::TableRow => {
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
                                list_depth: frame.list_depth,
                                task: frame.task,
                                table_cell: frame.table_cell,
                                footnote_label: frame.footnote_label,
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
                            destination: None,
                            title: None,
                            label: None,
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
                    // The mapped range is the whole `[^label]` reference.
                    // The bare label is available in the event, so it is
                    // stored in both `text` and `label` on a
                    // FootnoteReference span with no destination/title —
                    // see `InlineSpan::label`. Destination-requiring
                    // queries (`links_in_block`) exclude it.
                    append_mapped(&mut stack, source, &label, range.clone());
                    if let Some(frame) = nearest_leaf(&mut stack) {
                        frame.inlines.push(InlineSpan {
                            kind: InlineKind::FootnoteReference,
                            source: SourceRange {
                                start: range.start,
                                end: range.end,
                            },
                            text: label.to_string(),
                            destination: None,
                            title: None,
                            label: Some(label.to_string()),
                        });
                    }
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
                    // pulldown 0.13 emits `TaskListMarker(bool)` (true =
                    // checked) under ENABLE_TASKLISTS. The rendered text
                    // marker (`[x] ` / `[ ] `) is kept verbatim for layout
                    // compatibility, and the same event sets the
                    // machine-readable `task` field on the enclosing leaf
                    // (see `append_task_marker`).
                    let marker = if checked { "[x] " } else { "[ ] " };
                    let task = if checked {
                        TaskState::Checked
                    } else {
                        TaskState::Unchecked
                    };
                    append_task_marker(&mut stack, source, marker, task, range.clone());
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
        list_depth: 0,
        task: None,
        table_cell: None,
        footnote_label: None,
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
        list_depth: 0,
        task: None,
        table_cell: None,
        footnote_label: None,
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
    task: TaskState,
    range: std::ops::Range<usize>,
) {
    let Some(frame) = nearest_leaf(stack) else {
        return;
    };
    // Keep the field consistent with the rendered text marker.
    frame.task = Some(task);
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
        for open in &mut frame.inline_stack {
            open.text.push_str(grapheme);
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
        for open in &mut frame.inline_stack {
            open.text.push_str(grapheme);
        }
    }
}

/// Closes the innermost open inline span in the nearest leaf frame.
fn finish_inline(stack: &mut [Frame], end_byte: usize) {
    let Some(frame) = nearest_leaf(stack) else {
        return;
    };
    if let Some(open) = frame.inline_stack.pop() {
        frame.inlines.push(InlineSpan {
            kind: open.kind,
            source: SourceRange {
                start: open.start,
                end: end_byte,
            },
            text: open.text,
            destination: open.destination,
            title: open.title,
            label: open.label,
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
                    column: 0
                },
                TableCellInfo {
                    header: true,
                    align: TableAlign::Center,
                    column: 1
                },
                TableCellInfo {
                    header: true,
                    align: TableAlign::Right,
                    column: 2
                },
                TableCellInfo {
                    header: true,
                    align: TableAlign::None,
                    column: 3
                },
                TableCellInfo {
                    header: false,
                    align: TableAlign::Left,
                    column: 0
                },
                TableCellInfo {
                    header: false,
                    align: TableAlign::Center,
                    column: 1
                },
                TableCellInfo {
                    header: false,
                    align: TableAlign::Right,
                    column: 2
                },
                TableCellInfo {
                    header: false,
                    align: TableAlign::None,
                    column: 3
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
                BlockKind::BlockQuote { level } => Some((*level, b.text.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(quotes, [(1, "shallow"), (2, "deep")]);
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
        assert_eq!(&source[span.source.start..span.source.end], "[^n]");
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
    fn heading_inside_blockquote_loses_quote_context() {
        // Pinned current behaviour: the Heading tag handling does not
        // consult blockquote ancestry, so a quoted heading is emitted
        // as a plain Heading block (no BlockQuote block at any depth).
        let doc = parse("> # Quoted\n\n> > # Deep\n");
        assert_eq!(doc.blocks.len(), 2, "blocks: {:?}", doc.blocks);
        for (heading, want_text) in doc.blocks.iter().zip(["Quoted", "Deep"]) {
            assert_eq!(heading.kind, BlockKind::Heading { level: 1 });
            assert_eq!(heading.text, want_text);
        }
        assert!(
            doc.blocks
                .iter()
                .all(|b| !matches!(b.kind, BlockKind::BlockQuote { .. })),
            "no blockquote blocks: {:?}",
            doc.blocks
        );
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
            &source[strong.source.start..strong.source.end],
            "**bold *italic* bold**"
        );
        assert!(strong.source.start < emphasis.source.start);
        assert!(emphasis.source.end < strong.source.end);
        assert_eq!(
            &source[emphasis.source.start..emphasis.source.end],
            "*italic*"
        );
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
                let mut previous_start = 0usize;
                for range in &block.grapheme_sources {
                    assert!(
                        range.start <= range.end && range.end <= source.len(),
                        "range {range:?} out of bounds in {source:?}"
                    );
                    assert!(
                        source.is_char_boundary(range.start) && source.is_char_boundary(range.end),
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
