//! Open-tag stack frames: leaf blocks under construction, structural
//! context frames, and the inline spans open inside a leaf.

use tide_document::{BlockKind, InlineKind, InlineSpan, QuoteKind, TableCellInfo, TaskState};
use tide_markdown_api::{ByteOffset, SourceRange};

/// One open inline span on a leaf frame's inline stack.
pub(crate) struct OpenInline {
    pub(crate) kind: InlineKind,
    pub(crate) start: ByteOffset,
    pub(crate) text: String,
    pub(crate) destination: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) label: Option<String>,
}

/// One open tag on the adapter's stack.
pub(crate) struct Frame {
    /// Semantic kind if this frame becomes a leaf block; `None` for purely
    /// structural tags (lists, blockquotes, table rows) that only provide
    /// context to their children.
    pub(crate) leaf_kind: Option<BlockKind>,
    /// Start byte of the tag's source range.
    pub(crate) start: ByteOffset,
    /// Whether this frame is a blockquote ancestor (for `>` gutter).
    pub(crate) in_blockquote: bool,
    /// GFM alert kind for blockquote frames (`[!NOTE]` etc.);
    /// `Plain` for every other frame. On leaf frames this instead
    /// holds the *stamped* innermost enclosing quote kind (see
    /// `quote_level`), copied from the ancestor blockquote frames at
    /// leaf creation.
    pub(crate) quote_kind: QuoteKind,
    /// Innermost enclosing-blockquote depth stamped onto a leaf frame at
    /// creation (count of `in_blockquote` ancestors in the stack when
    /// the leaf opened); `0` on structural frames and unquoted leaves.
    /// [`Block::quote_level`](tide_document::Block::quote_level) at emit.
    pub(crate) quote_level: u8,
    pub(crate) text: String,
    pub(crate) grapheme_sources: Vec<SourceRange>,
    pub(crate) inlines: Vec<InlineSpan>,
    /// Open inline spans, innermost last.
    pub(crate) inline_stack: Vec<OpenInline>,
    /// 1-based list depth for list-item leaves; `0` otherwise.
    pub(crate) list_depth: u8,
    /// Task state set by `Event::TaskListMarker` inside this leaf.
    pub(crate) task: Option<TaskState>,
    /// Table cell metadata for table-cell leaves.
    pub(crate) table_cell: Option<TableCellInfo>,
    /// Footnote label for footnote-definition leaves (`[^label]: ...`).
    pub(crate) footnote_label: Option<String>,
}

impl Frame {
    fn new(leaf_kind: Option<BlockKind>, start: ByteOffset) -> Self {
        Self {
            leaf_kind,
            start,
            in_blockquote: false,
            quote_kind: QuoteKind::Plain,
            quote_level: 0,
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

    /// A frame that will become a leaf block of `kind`.
    pub(crate) fn leaf(kind: BlockKind, start: ByteOffset) -> Self {
        Self::new(Some(kind), start)
    }

    /// A purely structural frame (context only, emits no block).
    pub(crate) fn structural(start: ByteOffset) -> Self {
        Self::new(None, start)
    }

    /// A blockquote context frame.
    pub(crate) fn blockquote(start: ByteOffset, kind: QuoteKind) -> Self {
        Self {
            in_blockquote: true,
            quote_kind: kind,
            ..Self::new(None, start)
        }
    }
}

/// The nearest enclosing leaf frame, if any.
pub(crate) fn nearest_leaf(stack: &mut [Frame]) -> Option<&mut Frame> {
    stack.iter_mut().rev().find(|f| f.leaf_kind.is_some())
}

/// Whether the nearest enclosing leaf is a container whose paragraph
/// children merge into it: a list item (loose lists) or a footnote
/// definition (modelled as `BlockKind::Other`).
pub(crate) fn enclosing_container(stack: &[Frame]) -> bool {
    match stack.iter().rev().find(|f| f.leaf_kind.is_some()) {
        Some(frame) => matches!(
            frame.leaf_kind,
            Some(BlockKind::ListItem { .. } | BlockKind::Other)
        ),
        None => false,
    }
}
