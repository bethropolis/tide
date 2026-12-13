//! pulldown-cmark event handling: the [`run`] loop dispatching
//! `Start`/`End`/text events into the frame stack, list/table contexts,
//! and finished blocks.

use pulldown_cmark::{Alignment, BlockQuoteKind, CodeBlockKind, Event, Parser, Tag, TagEnd};
use tide_document::{
    BlockKind, DetailsPart, InlineKind, InlineSpan, QuoteKind, TableAlign, TableCellInfo, TaskState,
};
use tide_markdown_api::{ByteOffset, Document, Revision, SourceRange};

use crate::emit;
use crate::frame::{Frame, enclosing_container, nearest_leaf};
use crate::inline;

/// Open table context: column alignments from `Tag::Table`, plus the
/// running column index and whether the head row is currently open.
/// `table_id` is this table's ordinal within the parse; `row` is 0
/// for the header row and increments per body `Tag::TableRow`.
struct TableCtx {
    alignments: Vec<TableAlign>,
    in_head: bool,
    column: usize,
    table_id: u32,
    row: u32,
}

/// Maps pulldown's GFM alert kind onto Tide's [`QuoteKind`]
/// (`None` — no `[!KIND]` marker, or GFM off — is `Plain`).
fn to_quote_kind(kind: Option<BlockQuoteKind>) -> QuoteKind {
    match kind {
        Some(BlockQuoteKind::Note) => QuoteKind::Note,
        Some(BlockQuoteKind::Tip) => QuoteKind::Tip,
        Some(BlockQuoteKind::Important) => QuoteKind::Important,
        Some(BlockQuoteKind::Warning) => QuoteKind::Warning,
        Some(BlockQuoteKind::Caution) => QuoteKind::Caution,
        None => QuoteKind::Plain,
    }
}

/// Blockquote ancestry of the current stack: the count of enclosing
/// `in_blockquote` frames and the innermost such frame's kind
/// (`Plain` when unquoted). Stamped onto every leaf frame at creation
/// so headings, code blocks, list items, and table cells inside a
/// quote carry their context even though their `BlockKind` has no
/// quote fields of its own.
fn quote_context(stack: &[Frame]) -> (u8, QuoteKind) {
    let level = u8::try_from(stack.iter().filter(|f| f.in_blockquote).count()).unwrap_or(u8::MAX);
    let kind = stack
        .iter()
        .rev()
        .find(|f| f.in_blockquote)
        .map_or(QuoteKind::Plain, |f| f.quote_kind);
    (level, kind)
}

/// Stamps `frame` with the stack's current [`quote_context`].
fn stamp_quote(frame: &mut Frame, stack: &[Frame]) {
    let (level, kind) = quote_context(stack);
    frame.quote_level = level;
    frame.quote_kind = kind;
}

fn to_table_align(align: Alignment) -> TableAlign {
    match align {
        Alignment::None => TableAlign::None,
        Alignment::Left => TableAlign::Left,
        Alignment::Center => TableAlign::Center,
        Alignment::Right => TableAlign::Right,
    }
}

/// Ordered-list context while inside a `Tag::List`.
struct ListCtx {
    ordered: bool,
    next_number: u64,
}

/// Parse-local counters seeded before a (possibly windowed) run
/// (design §3.4 step 2). A whole-document parse uses the default;
/// a windowed parse seeds from the pre-edit document's prefix blocks
/// so table/details ordinals continue the sequence a whole parse
/// would have produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WindowSeed {
    /// Next `table_id` to assign (whole-parse ids start at 0).
    pub(crate) next_table_id: u32,
    /// Next `<details>` id to assign (whole-parse ids start at 1).
    pub(crate) details_next_id: u64,
}

impl Default for WindowSeed {
    fn default() -> Self {
        Self {
            next_table_id: 0,
            details_next_id: 1,
        }
    }
}

/// Runs the parser over `source`, producing the semantic [`Document`].
/// `badge_endpoint_host` is the parser's configured badge-endpoint
/// host, threaded to every badge-recognition site (inline finish,
/// inline HTML, HTML emission).
pub(crate) fn run(
    source: &str,
    revision: Revision,
    options: pulldown_cmark::Options,
    seed: WindowSeed,
    badge_endpoint_host: &str,
) -> Document {
    let parser = Parser::new_ext(source, options);
    let mut document = Document::new(revision);
    let mut stack: Vec<Frame> = Vec::new();
    let mut lists: Vec<ListCtx> = Vec::new();
    let mut tables: Vec<TableCtx> = Vec::new();
    // Open-`<details>` stack/id counter plus the shared next table
    // ordinal, advanced at leaf emission
    // (see `emit::blocks_from_frame`); both seeded for windowed
    // parses (see `WindowSeed`). The open stack starts empty
    // because a safe window start has nothing open.
    let mut details = emit::DetailsState {
        next_id: seed.details_next_id.max(1),
        next_table_id: seed.next_table_id,
        ..emit::DetailsState::default()
    };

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
                            // Level = in-quote frame count; kind = the
                            // innermost enclosing blockquote's kind.
                            // The leaf is also stamped (emit mirrors
                            // the kind into the block's quote fields).
                            let (level, kind) = quote_context(&stack);
                            let mut frame = Frame::leaf(
                                BlockKind::BlockQuote { level, kind },
                                ByteOffset(range.start),
                            );
                            frame.quote_level = level;
                            frame.quote_kind = kind;
                            stack.push(frame);
                        } else if enclosing_container(&stack) {
                            if let Some(frame) = nearest_leaf(&mut stack)
                                && !frame.text.is_empty()
                                && !frame.text.ends_with([' ', '\n'])
                            {
                                frame.text.push(' ');
                                frame
                                    .grapheme_sources
                                    .push(SourceRange::point(ByteOffset(range.start)));
                            }
                            stack.push(Frame::structural(ByteOffset(range.start)));
                        } else {
                            stack.push(Frame::leaf(BlockKind::Paragraph, ByteOffset(range.start)));
                        }
                    }
                    Tag::Heading { level, .. } => {
                        let mut frame = Frame::leaf(
                            BlockKind::Heading { level: level as u8 },
                            ByteOffset(range.start),
                        );
                        stamp_quote(&mut frame, &stack);
                        stack.push(frame);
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
                        let mut frame = Frame::leaf(
                            BlockKind::CodeBlock { language, fenced },
                            ByteOffset(range.start),
                        );
                        stamp_quote(&mut frame, &stack);
                        stack.push(frame);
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
                        let mut frame =
                            Frame::leaf(BlockKind::ListItem { prefix }, ByteOffset(range.start));
                        frame.list_depth = list_depth;
                        stamp_quote(&mut frame, &stack);
                        stack.push(frame);
                    }
                    Tag::FootnoteDefinition(label) => {
                        // Tide has no footnote-definition block kind; the
                        // definition is kept as an `Other` leaf so its
                        // paragraphs merge into it (see Tag::Paragraph)
                        // instead of being dropped. The bare label is
                        // carried machine-readably in `footnote_label`.
                        let mut frame = Frame::leaf(BlockKind::Other, ByteOffset(range.start));
                        frame.footnote_label = inline::non_empty(&label);
                        stamp_quote(&mut frame, &stack);
                        stack.push(frame);
                    }
                    Tag::Table(alignments) => {
                        // pulldown 0.13: `Tag::Table(Vec<Alignment>)`
                        // carries one alignment per column, in order.
                        let table_id = details.next_table_id;
                        details.next_table_id = details.next_table_id.saturating_add(1);
                        tables.push(TableCtx {
                            alignments: alignments.into_iter().map(to_table_align).collect(),
                            in_head: false,
                            column: 0,
                            table_id,
                            row: 0,
                        });
                        stack.push(Frame::structural(ByteOffset(range.start)));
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
                            ctx.row = 0;
                        }
                        stack.push(Frame::structural(ByteOffset(range.start)));
                    }
                    Tag::TableRow => {
                        if let Some(ctx) = tables.last_mut() {
                            ctx.column = 0;
                            ctx.row = ctx.row.saturating_add(1);
                        }
                        stack.push(Frame::structural(ByteOffset(range.start)));
                    }
                    Tag::TableCell => {
                        let mut frame = Frame::leaf(BlockKind::TableCell, ByteOffset(range.start));
                        stamp_quote(&mut frame, &stack);
                        if let Some(ctx) = tables.last_mut() {
                            let column = ctx.column;
                            ctx.column += 1;
                            frame.table_cell = Some(TableCellInfo {
                                header: ctx.in_head,
                                align: ctx.alignments.get(column).copied().unwrap_or_default(),
                                column,
                                table_id: ctx.table_id,
                                row: ctx.row,
                            });
                        } else {
                            // Cell outside any `Tag::Table` (should not
                            // happen): still a table cell, at column 0
                            // with no declared alignment and the
                            // defensive (0, 0) identity.
                            frame.table_cell = Some(TableCellInfo {
                                header: false,
                                align: TableAlign::None,
                                column: 0,
                                table_id: 0,
                                row: 0,
                            });
                        }
                        stack.push(frame);
                    }
                    Tag::HtmlBlock => {
                        let mut frame = Frame::leaf(BlockKind::HtmlBlock, ByteOffset(range.start));
                        stamp_quote(&mut frame, &stack);
                        stack.push(frame);
                    }
                    Tag::BlockQuote(kind) => stack.push(Frame::blockquote(
                        ByteOffset(range.start),
                        to_quote_kind(kind),
                    )),
                    Tag::List(start) => {
                        lists.push(ListCtx {
                            ordered: start.is_some(),
                            next_number: start.unwrap_or(1),
                        });
                        stack.push(Frame::structural(ByteOffset(range.start)));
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
                        if let Some(open) = inline::open_inline(&tag, ByteOffset(range.start))
                            && let Some(frame) = nearest_leaf(&mut stack)
                        {
                            frame.inline_stack.push(open);
                        }
                        stack.push(Frame::structural(ByteOffset(range.start)));
                    }
                    // Structural tags we don't model as blocks in v1
                    // (table/head/row, footnote definitions, metadata).
                    _ => stack.push(Frame::structural(ByteOffset(range.start))),
                }
            }
            Event::End(tag_end) => match tag_end {
                TagEnd::Emphasis
                | TagEnd::Strong
                | TagEnd::Strikethrough
                | TagEnd::Link
                | TagEnd::Image => {
                    inline::finish_inline(&mut stack, ByteOffset(range.end), badge_endpoint_host);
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
                    if let Some(frame) = stack.pop() {
                        let mut blocks = emit::blocks_from_frame(
                            frame,
                            ByteOffset(range.end),
                            &mut details,
                            source,
                            badge_endpoint_host,
                        );
                        document.blocks.append(&mut blocks);
                    }
                }
            },
            Event::Code(text) => {
                inline::append_mapped(&mut stack, source, &text, range.clone());
                if let Some(frame) = nearest_leaf(&mut stack) {
                    frame.inlines.push(InlineSpan {
                        kind: InlineKind::Code,
                        source: SourceRange {
                            start: ByteOffset(range.start),
                            end: ByteOffset(range.end),
                        },
                        text: text.to_string(),
                        destination: None,
                        title: None,
                        label: None,
                    });
                }
            }
            Event::Text(text) | Event::InlineMath(text) | Event::DisplayMath(text) => {
                inline::append_mapped(&mut stack, source, &text, range.clone());
            }
            Event::Html(text) => {
                inline::append_mapped(&mut stack, source, &text, range.clone());
            }
            Event::SoftBreak => {
                inline::append_mapped(&mut stack, source, " ", range.clone());
            }
            Event::HardBreak => {
                inline::append_mapped(&mut stack, source, "\n", range.clone());
            }
            Event::InlineHtml(raw) => {
                inline::apply_inline_html(
                    &mut stack,
                    source,
                    &raw,
                    range.clone(),
                    badge_endpoint_host,
                );
            }
            Event::FootnoteReference(label) => {
                // Keep the reference visible in the plain text (as its
                // label) instead of gluing surrounding words together.
                // The mapped range is the whole `[^label]` reference.
                // The bare label is available in the event, so it is
                // stored in both `text` and `label` on a
                // FootnoteReference span with no destination/title —
                // see `InlineSpan::label`. Destination-requiring
                // queries (`links_in_block`) exclude it.
                inline::append_mapped(&mut stack, source, &label, range.clone());
                if let Some(frame) = nearest_leaf(&mut stack) {
                    frame.inlines.push(InlineSpan {
                        kind: InlineKind::FootnoteReference,
                        source: SourceRange {
                            start: ByteOffset(range.start),
                            end: ByteOffset(range.end),
                        },
                        text: label.to_string(),
                        destination: None,
                        title: None,
                        label: Some(label.to_string()),
                    });
                }
            }
            Event::Rule => {
                let (quote_level, quote_kind) = quote_context(&stack);
                let mut block = emit::thematic_break(&range, quote_level, quote_kind);
                if let Some(id) = details.innermost() {
                    let _ = block.set_details(Some(id), Some(DetailsPart::Body));
                }
                document.blocks.push(block);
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
                inline::append_task_marker(&mut stack, source, marker, task, range.clone());
            }
        }
    }

    // Container blocks (list items, footnote definitions) end *after*
    // blocks nested inside them, so emission order is not document
    // order for nested lists. A stable sort by source start restores
    // it; sibling blocks are already ascending and unaffected.
    emit::sort_document_order(&mut document);

    document
}
