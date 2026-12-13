//! Leaf blocks and their inline spans.

use tide_text::{grapheme_count, grapheme_to_byte};
use tide_types::{ByteOffset, GraphemeIndex, SourceRange};

/// Kind of a blockquote, from a GFM alert marker (`[!NOTE]` and friends)
/// when the parser provides one; [`QuoteKind::Plain`] otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QuoteKind {
    #[default]
    Plain,
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

/// The structural kind of a leaf block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    /// `# Heading` … `###### Heading`; level is 1–6.
    Heading { level: u8 },
    /// A paragraph of prose.
    Paragraph,
    /// A blockquote's inner paragraph (rendered with a `>` gutter); level >= 1.
    BlockQuote { level: u8, kind: QuoteKind },
    /// A list item; `prefix` is the rendered marker (`- `, `1. `, ...).
    ListItem { prefix: String },
    /// A fenced or indented code block.
    CodeBlock {
        language: Option<String>,
        fenced: bool,
    },
    /// A single table cell.
    TableCell,
    /// A horizontal rule.
    ThematicBreak,
    /// Raw HTML block, kept verbatim.
    HtmlBlock,
    /// Anything else, kept as plain text.
    Other,
}

impl BlockKind {
    fn normalized(self) -> Self {
        match self {
            BlockKind::Heading { level } => BlockKind::Heading {
                level: level.clamp(1, 6),
            },
            BlockKind::BlockQuote { level, kind } => BlockKind::BlockQuote {
                level: level.max(1),
                kind,
            },
            other => other,
        }
    }
}

/// Role of a block inside a `<details>` element, from the safe
/// block-HTML subset: the opening `<details>` tag, its `<summary>`
/// header, body content shown only when expanded, or the closing
/// `</details>` tag. A block outside any details element carries
/// `details_part: None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailsPart {
    /// The `<details>` opening tag itself.
    Open,
    /// The `<summary>...</summary>` header element.
    Summary,
    /// Body content between the summary/open and the close; hidden by
    /// the collapsed projection, still fully editable in source.
    Body,
    /// The `</details>` closing tag.
    Close,
}

/// The kind of an inline span within a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineKind {
    /// `*emphasis*`
    Emphasis,
    /// `**strong**`
    Strong,
    /// `~~strikethrough~~`
    Strikethrough,
    /// `` `code` ``
    Code,
    /// `[text](url)`
    Link,
    /// `![alt](src)`
    Image,
    /// `[^label]` footnote reference in prose.
    FootnoteReference,
    /// `<u>underlined</u>` from the safe inline-HTML subset.
    Underline,
    /// `<kbd>key</kbd>` from the safe inline-HTML subset.
    Kbd,
    /// A shields-style badge image (`![alt](badge-url)`, optionally
    /// wrapped in a link). Appended last so existing discriminants
    /// (hashed by `tide-markdown-api` fingerprints) stay stable.
    ///
    /// The badge is *parse-local* state, not a resolved spec: this
    /// core crate deliberately does not depend on the markdown-layer
    /// `tide-badge` crate. The span carries everything layout needs
    /// to resolve one later through the app-owned badge resolver:
    /// [`InlineSpan::label`] holds the badge URL itself (the opaque
    /// resolver key), [`InlineSpan::destination`] holds the wrapping
    /// link's destination when the badge is linked (`None` when
    /// unlinked), and [`InlineSpan::text`] keeps the image alt text.
    Badge,
    /// A `<picture>` element from the HTML subset (Phase A2). Appended
    /// last so existing discriminants stay stable.
    ///
    /// Theme-free like every parse-local span: the parser records
    /// *all* candidates and layout picks one by colour scheme
    /// (`tide-layout`'s `ColorScheme`). Field encoding:
    /// [`InlineSpan::destination`] is the fallback `<img src>`,
    /// [`InlineSpan::text`] is the fallback `<img alt>`,
    /// [`InlineSpan::title`] is the fallback `<img title>`, and
    /// [`InlineSpan::label`] holds the scheme candidates the parser
    /// saw, `\u{1f}`-separated `dark=<url>` / `light=<url>` /
    /// `any=<url>` segments (from `<source media="(prefers-color-
    /// scheme: …)">` / media-less `<source>` `srcset`/`src`, first
    /// URL of each list) plus an optional `link=<url>` segment for an
    /// enclosing `<a href>`. Layout resolves the span to a `Badge`
    /// (badge URL) or an `Image` (any other URL) before rendering.
    Picture,
}

/// Horizontal alignment of a block's rendered lines within the
/// content width.
///
/// Only HTML-derived blocks carry non-`Left` values (from an
/// `align` attribute or the `<center>` element; see the pulldown
/// adapter's HTML subset): Markdown-native syntax has no alignment,
/// so every block the Markdown parser produces is `Left`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BlockAlign {
    /// Lines start at the content edge (the default everywhere).
    #[default]
    Left,
    /// Lines are centred within the content width.
    Center,
    /// Lines end at the content edge (right-padded on the left).
    Right,
}

/// Checked state of a GFM task-list item (`- [ ]` / `- [x]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskState {
    Checked,
    Unchecked,
}

/// Horizontal alignment of a table column, from the table separator row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TableAlign {
    /// No explicit alignment (`---`).
    #[default]
    None,
    Left,
    Center,
    Right,
}

/// Table position/metadata for a [`BlockKind::TableCell`] block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TableCellInfo {
    pub header: bool,
    pub align: TableAlign,
    pub column: usize,
    /// Ordinal of the table within one parse (0 for the first table,
    /// incrementing per table). Parse-local and non-persistent: it
    /// exists only so layout/query grouping can tell tables apart,
    /// not as a stable identity across edits or saves.
    pub table_id: u32,
    /// Row within the table: `0` is the header row, then body rows in
    /// document order (`1`, `2`, ...). Parse-local, like `table_id`.
    pub row: u32,
}

/// A styled run inside a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineSpan {
    pub kind: InlineKind,
    /// Source range including any markup delimiters.
    pub source: SourceRange,
    /// Plain text content (markup removed).
    pub text: String,
    /// Link URL or image source; `Some` only for Link/Image spans the
    /// parser resolved a destination for, `None` for every other kind
    /// — except `Badge` spans, whose destination is the *wrapping
    /// link's* destination when the badge is linked (`None` when
    /// unlinked; the badge URL itself lives in `label`, see `Badge`).
    pub destination: Option<String>,
    /// Link/image title if present; the parser's absent-title empty
    /// string maps to `None`, so `Some("")` never occurs from the adapter.
    pub title: Option<String>,
    /// Reference/footnote label identity, if any. For `Badge` spans
    /// this instead carries the badge URL: the opaque key the layout
    /// badge resolver looks the current spec up by (usually equal to
    /// the span's image source, kept as a plain string so this core
    /// crate stays free of markdown-layer badge types). For
    /// `Picture` spans it carries the encoded scheme candidates
    /// (see [`InlineKind::Picture`]).
    pub label: Option<String>,
}

/// Why a [`Block`] metadata combination is incoherent.
///
/// [`Block::new`] normalises what it can (heading/blockquote levels);
/// this error surfaces combinations reachable only by mutating the
/// public fields directly, which [`Block::validate`] catches.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BlockInvariantError {
    #[error("heading level {level} outside 1..=6")]
    HeadingLevel { level: u8 },
    #[error("blockquote level {level} must be at least 1")]
    BlockQuoteLevel { level: u8 },
    #[error(
        "list_depth {list_depth} incoherent with kind {kind:?}: list items need depth >= 1, other blocks need 0"
    )]
    ListDepth { kind: BlockKind, list_depth: u8 },
    #[error("task state is only valid on list items")]
    TaskOnNonListItem,
    #[error("table_cell metadata is only valid on table cells")]
    TableCellOnNonTableCell,
    #[error("table cell block is missing table_cell metadata")]
    MissingTableCellInfo,
    #[error("footnote_label is only valid on Other (footnote definition) blocks")]
    FootnoteLabelOnWrongKind,
    #[error(
        "quote_level {quote_level} / quote_kind {quote_kind:?} incoherent with kind {kind:?}: \
         blockquote blocks mirror their kind, other blocks need Plain when quote_level is 0"
    )]
    QuoteContext {
        kind: BlockKind,
        quote_level: u8,
        quote_kind: QuoteKind,
    },
    #[error("grapheme_sources has {actual} entries for {expected} graphemes of text")]
    GraphemeSourcesMismatch { expected: usize, actual: usize },
    #[error("details_part is Body but details_id is None")]
    BodyWithoutDetailsId,
}

/// A leaf block of the semantic document.
///
/// Metadata coherence (enforced by the `set_*` methods and checked by
/// [`validate`](Block::validate)): `list_depth` is 0 except on list
/// items (where it is 1-based); `task` is `Some` only on list items;
/// `table_cell` is `Some` exactly on table cells; `footnote_label` is
/// `Some` only on [`BlockKind::Other`] footnote definitions; heading
/// levels are 1–6 and blockquote levels >= 1. `quote_level`/`quote_kind`
/// record blockquote ancestry for *every* block kind (0/`Plain` when not
/// quoted): on [`BlockKind::BlockQuote`] blocks they mirror the kind's
/// level/kind, and on other blocks a non-`Plain` kind requires a
/// non-zero level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: BlockKind,
    /// Source range of the whole block, markup included.
    pub source: SourceRange,
    /// Plain text content with markup removed.
    pub text: String,
    /// Source range for each grapheme of `text`, in order. Length equals
    /// `grapheme_count(text)` in a coherent block (see [`validate`](Block::validate)).
    pub grapheme_sources: Vec<SourceRange>,
    pub inlines: Vec<InlineSpan>,
    /// List nesting depth: `0` for non-list blocks; 1-based for list items.
    pub list_depth: u8,
    /// Task-list state if this block is a GFM task item, else `None`.
    pub task: Option<TaskState>,
    /// Table position/metadata if this block is a table cell, else `None`.
    pub table_cell: Option<TableCellInfo>,
    /// Footnote label if this block is a footnote definition, else `None`.
    pub footnote_label: Option<String>,
    /// Blockquote nesting depth enclosing this block: `0` when not
    /// quoted, 1-based otherwise. Mirrors the level of
    /// [`BlockKind::BlockQuote`] on blockquote-paragraph blocks; on
    /// other kinds (a heading, list item, code block, or table cell
    /// inside a quote) it records the ancestry the kind cannot.
    pub quote_level: u8,
    /// GFM alert kind of the innermost enclosing blockquote, or
    /// [`QuoteKind::Plain`] when there is none (or it is a plain
    /// quote). Mirrors the kind of [`BlockKind::BlockQuote`] on
    /// blockquote-paragraph blocks.
    pub quote_kind: QuoteKind,
    /// Parse-local ordinal of the enclosing `<details>` element
    /// (1 for the first `<details>` open in a parse, incrementing
    /// per open; deterministic per parse, not persistent across
    /// edits or saves). `Some` exactly when `details_part` is
    /// `Some` for parser-stamped blocks; orphan summary/close
    /// blocks outside any open details may carry `None`.
    pub details_id: Option<u64>,
    /// Horizontal alignment of rendered lines (see [`BlockAlign`]):
    /// `Left` everywhere except HTML-derived blocks carrying an
    /// `align` attribute (or `<center>`).
    pub align: BlockAlign,
    /// Role of this block within its `<details>` element, or `None`
    /// when the block is not part of one. [`DetailsPart::Body`]
    /// requires `details_id.is_some()` (see [`Block::validate`]).
    pub details_part: Option<DetailsPart>,
}

impl Block {
    /// Creates an empty block, normalising the kind: heading levels
    /// clamp to 1–6 and blockquote levels raise to at least 1.
    /// All optional metadata starts empty/`None`, coherent with any kind.
    #[must_use]
    pub fn new(kind: BlockKind, source: SourceRange) -> Self {
        let kind = kind.normalized();
        // Quote fields default to 0/`Plain`, except on blockquote
        // blocks where they mirror the (normalised) kind from birth.
        let (quote_level, quote_kind) = match &kind {
            BlockKind::BlockQuote { level, kind } => (*level, *kind),
            _ => (0, QuoteKind::Plain),
        };
        Self {
            kind,
            source,
            text: String::new(),
            grapheme_sources: Vec::new(),
            inlines: Vec::new(),
            list_depth: 0,
            task: None,
            table_cell: None,
            footnote_label: None,
            quote_level,
            quote_kind,
            details_id: None,
            align: BlockAlign::default(),
            details_part: None,
        }
    }

    /// Checks every metadata/kind coherence invariant. Adapters that
    /// mutate public fields directly should call this before publishing.
    pub fn validate(&self) -> Result<(), BlockInvariantError> {
        match &self.kind {
            BlockKind::Heading { level } if !(1..=6).contains(level) => {
                return Err(BlockInvariantError::HeadingLevel { level: *level });
            }
            BlockKind::BlockQuote { level, .. } if *level == 0 => {
                return Err(BlockInvariantError::BlockQuoteLevel { level: *level });
            }
            _ => {}
        }
        let is_list = matches!(self.kind, BlockKind::ListItem { .. });
        if (is_list && self.list_depth == 0) || (!is_list && self.list_depth != 0) {
            return Err(BlockInvariantError::ListDepth {
                kind: self.kind.clone(),
                list_depth: self.list_depth,
            });
        }
        if self.task.is_some() && !is_list {
            return Err(BlockInvariantError::TaskOnNonListItem);
        }
        let is_cell = matches!(self.kind, BlockKind::TableCell);
        if self.table_cell.is_some() && !is_cell {
            return Err(BlockInvariantError::TableCellOnNonTableCell);
        }
        if is_cell && self.table_cell.is_none() {
            return Err(BlockInvariantError::MissingTableCellInfo);
        }
        if self.footnote_label.is_some() && !matches!(self.kind, BlockKind::Other) {
            return Err(BlockInvariantError::FootnoteLabelOnWrongKind);
        }
        let quote_incoherent = match &self.kind {
            BlockKind::BlockQuote { level, kind } => {
                self.quote_level != *level || self.quote_kind != *kind
            }
            _ => self.quote_level == 0 && self.quote_kind != QuoteKind::Plain,
        };
        if quote_incoherent {
            return Err(BlockInvariantError::QuoteContext {
                kind: self.kind.clone(),
                quote_level: self.quote_level,
                quote_kind: self.quote_kind,
            });
        }
        if self.details_part == Some(DetailsPart::Body) && self.details_id.is_none() {
            return Err(BlockInvariantError::BodyWithoutDetailsId);
        }
        let expected = self.grapheme_count();
        if self.grapheme_sources.len() != expected {
            return Err(BlockInvariantError::GraphemeSourcesMismatch {
                expected,
                actual: self.grapheme_sources.len(),
            });
        }
        Ok(())
    }

    /// Sets task state. Only list items may carry one; `None` always
    /// clears. Returns `false` (unchanged) for `Some` on a non-list block.
    pub fn set_task(&mut self, task: Option<TaskState>) -> bool {
        if task.is_some() && !matches!(self.kind, BlockKind::ListItem { .. }) {
            return false;
        }
        self.task = task;
        true
    }

    /// Sets table-cell metadata. `Some` only on table cells; `None`
    /// always clears. Returns `false` (unchanged) for `Some` elsewhere.
    pub fn set_table_cell(&mut self, info: Option<TableCellInfo>) -> bool {
        if info.is_some() && !matches!(self.kind, BlockKind::TableCell) {
            return false;
        }
        self.table_cell = info;
        true
    }

    /// Sets list depth: list items store `max(1, depth)`; other blocks
    /// store `0` and reject non-zero depths (`false`, unchanged).
    pub fn set_list_depth(&mut self, depth: u8) -> bool {
        if matches!(self.kind, BlockKind::ListItem { .. }) {
            self.list_depth = depth.max(1);
            true
        } else if depth == 0 {
            self.list_depth = 0;
            true
        } else {
            false
        }
    }

    /// Sets the footnote label. Only [`BlockKind::Other`] blocks may
    /// carry one; `None` always clears. Returns `false` (unchanged)
    /// for `Some` on any other kind.
    pub fn set_footnote_label(&mut self, label: Option<String>) -> bool {
        if label.is_some() && !matches!(self.kind, BlockKind::Other) {
            return false;
        }
        self.footnote_label = label;
        true
    }

    /// Sets blockquote ancestry (`quote_level`/`quote_kind`). On a
    /// [`BlockKind::BlockQuote`] block the kind is rewritten to mirror
    /// the new values (level raised to at least 1), keeping the fields
    /// and the kind in lockstep. On other blocks any level is allowed
    /// with any kind, except that level `0` requires
    /// [`QuoteKind::Plain`] (returns `false`, unchanged, otherwise).
    pub fn set_quote_context(&mut self, level: u8, kind: QuoteKind) -> bool {
        match &mut self.kind {
            BlockKind::BlockQuote {
                level: kind_level,
                kind: kind_kind,
            } => {
                *kind_level = level.max(1);
                *kind_kind = kind;
                self.quote_level = *kind_level;
                self.quote_kind = *kind_kind;
                true
            }
            _ => {
                if level == 0 && kind != QuoteKind::Plain {
                    return false;
                }
                self.quote_level = level;
                self.quote_kind = kind;
                true
            }
        }
    }

    /// Sets horizontal alignment (see [`BlockAlign`]). Always
    /// accepted; alignment carries no kind coherence constraint.
    pub fn set_align(&mut self, align: BlockAlign) -> bool {
        self.align = align;
        true
    }

    /// Sets `<details>` membership (`details_id` + `details_part`).
    /// [`DetailsPart::Body`] requires a `Some` id (returns `false`,
    /// unchanged, otherwise); every other combination is stored
    /// verbatim, including an orphan summary/close with no id.
    /// `(None, None)` clears the stamp.
    pub fn set_details(&mut self, id: Option<u64>, part: Option<DetailsPart>) -> bool {
        if part == Some(DetailsPart::Body) && id.is_none() {
            return false;
        }
        self.details_id = id;
        self.details_part = part;
        true
    }

    /// Number of graphemes in the block's plain text (a count).
    #[must_use]
    pub fn grapheme_count(&self) -> usize {
        grapheme_count(&self.text)
    }

    /// Source range of the grapheme at `grapheme_index`, if any.
    #[must_use]
    pub fn grapheme_source(&self, grapheme_index: GraphemeIndex) -> Option<SourceRange> {
        self.grapheme_sources.get(grapheme_index.get()).copied()
    }

    /// Source byte offset where grapheme `grapheme_index` starts.
    ///
    /// Past-the-end indexes map to the end of the last grapheme's range (or
    /// the block's source end for an empty block).
    #[must_use]
    pub fn byte_of_grapheme(&self, grapheme_index: GraphemeIndex) -> ByteOffset {
        if let Some(range) = self.grapheme_sources.get(grapheme_index.get()) {
            return range.start;
        }
        match self.grapheme_sources.last() {
            Some(last) => last.end,
            None => self.source.end,
        }
    }

    /// Grapheme index whose source range contains `byte`, if any.
    #[must_use]
    pub fn grapheme_at_byte(&self, byte: ByteOffset) -> Option<GraphemeIndex> {
        self.grapheme_sources
            .iter()
            .position(|range| range.contains(byte) && !(range.is_empty() && byte != range.start))
            .map(GraphemeIndex)
    }

    /// Byte offset of grapheme `grapheme_index` within `text`.
    #[must_use]
    pub fn text_byte_of_grapheme(&self, grapheme_index: GraphemeIndex) -> ByteOffset {
        grapheme_to_byte(&self.text, grapheme_index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grapheme_mapping_helpers() {
        let mut block = Block::new(
            BlockKind::Paragraph,
            SourceRange {
                start: ByteOffset(10),
                end: ByteOffset(20),
            },
        );
        block.text = "aé".to_owned(); // a: 1 byte, é: 2 bytes in source terms below
        block.grapheme_sources = vec![
            SourceRange {
                start: ByteOffset(11),
                end: ByteOffset(12),
            },
            SourceRange {
                start: ByteOffset(13),
                end: ByteOffset(15),
            },
        ];
        assert_eq!(block.grapheme_count(), 2);
        assert_eq!(block.byte_of_grapheme(GraphemeIndex(0)), ByteOffset(11));
        assert_eq!(block.byte_of_grapheme(GraphemeIndex(1)), ByteOffset(13));
        assert_eq!(
            block.byte_of_grapheme(GraphemeIndex(2)),
            ByteOffset(15),
            "past end rests after last grapheme"
        );
        assert_eq!(block.byte_of_grapheme(GraphemeIndex(99)), ByteOffset(15));
        assert_eq!(
            block.grapheme_at_byte(ByteOffset(13)),
            Some(GraphemeIndex(1))
        );
        assert_eq!(block.grapheme_at_byte(ByteOffset(0)), None);
    }

    #[test]
    fn block_new_defaults_rich_metadata() {
        let block = Block::new(
            BlockKind::Paragraph,
            SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(1),
            },
        );
        assert_eq!(block.list_depth, 0);
        assert_eq!(block.task, None);
        assert_eq!(block.table_cell, None);
        assert_eq!(block.footnote_label, None);
        assert_eq!(block.align, BlockAlign::Left, "alignment defaults to Left");
        assert_eq!(block.quote_level, 0, "unquoted blocks start at level 0");
        assert_eq!(block.quote_kind, QuoteKind::Plain);
        assert_eq!(TableAlign::default(), TableAlign::None);
        assert_eq!(QuoteKind::default(), QuoteKind::Plain);
        let info = TableCellInfo {
            header: true,
            align: TableAlign::Center,
            column: 2,
            table_id: 3,
            row: 4,
        };
        assert!(info.header && info.column == 2 && info.table_id == 3 && info.row == 4);
    }
    #[test]
    fn empty_block_grapheme_helpers_rest_at_source_end() {
        let block = Block::new(
            BlockKind::Paragraph,
            SourceRange {
                start: ByteOffset(7),
                end: ByteOffset(9),
            },
        );
        assert_eq!(block.grapheme_count(), 0);
        assert_eq!(block.grapheme_source(GraphemeIndex(0)), None);
        assert_eq!(
            block.byte_of_grapheme(GraphemeIndex(0)),
            ByteOffset(9),
            "empty block rests at its source end"
        );
        assert_eq!(block.byte_of_grapheme(GraphemeIndex(99)), ByteOffset(9));
        assert_eq!(block.grapheme_at_byte(ByteOffset(7)), None);
        assert_eq!(block.grapheme_at_byte(ByteOffset(9)), None);
        assert_eq!(block.text_byte_of_grapheme(GraphemeIndex(0)), ByteOffset(0));
    }

    #[test]
    fn block_new_normalizes_levels_and_setters_gate_metadata() {
        let h = Block::new(
            BlockKind::Heading { level: 9 },
            SourceRange::point(ByteOffset(0)),
        );
        assert_eq!(h.kind, BlockKind::Heading { level: 6 });
        let h0 = Block::new(
            BlockKind::Heading { level: 0 },
            SourceRange::point(ByteOffset(0)),
        );
        assert_eq!(h0.kind, BlockKind::Heading { level: 1 });
        let q = Block::new(
            BlockKind::BlockQuote {
                level: 0,
                kind: QuoteKind::Plain,
            },
            SourceRange::point(ByteOffset(0)),
        );
        assert_eq!(
            q.kind,
            BlockKind::BlockQuote {
                level: 1,
                kind: QuoteKind::Plain
            }
        );
        assert_eq!(q.quote_level, 1, "blockquote fields mirror the kind");
        assert_eq!(q.quote_kind, QuoteKind::Plain);
        // The setter keeps a blockquote's fields and kind in lockstep,
        // and records ancestry on other kinds (a quoted heading).
        let mut q2 = q.clone();
        assert!(q2.set_quote_context(3, QuoteKind::Warning));
        assert_eq!(
            q2.kind,
            BlockKind::BlockQuote {
                level: 3,
                kind: QuoteKind::Warning
            }
        );
        assert_eq!((q2.quote_level, q2.quote_kind), (3, QuoteKind::Warning));
        assert!(q2.validate().is_ok());
        let mut quoted_heading = h.clone();
        assert!(quoted_heading.set_quote_context(2, QuoteKind::Note));
        assert_eq!(
            quoted_heading.kind,
            BlockKind::Heading { level: 6 },
            "non-blockquote kinds are untouched by quote stamping"
        );
        assert_eq!(
            (quoted_heading.quote_level, quoted_heading.quote_kind),
            (2, QuoteKind::Note)
        );
        assert!(quoted_heading.validate().is_ok());
        assert!(
            !quoted_heading.set_quote_context(0, QuoteKind::Note),
            "level 0 with an alert kind is incoherent"
        );
        assert_eq!(
            quoted_heading.quote_level, 2,
            "rejected stamp leaves fields unchanged"
        );

        let mut p = Block::new(BlockKind::Paragraph, SourceRange::point(ByteOffset(0)));
        assert!(!p.set_task(Some(TaskState::Checked)));
        assert_eq!(p.task, None);
        assert!(!p.set_list_depth(2));
        assert!(!p.set_table_cell(Some(TableCellInfo {
            header: false,
            align: TableAlign::None,
            column: 0,
            table_id: 0,
            row: 0
        })));
        assert!(!p.set_footnote_label(Some("n".to_owned())));
        assert!(p.validate().is_ok());

        let mut item = Block::new(
            BlockKind::ListItem {
                prefix: "- ".to_owned(),
            },
            SourceRange::point(ByteOffset(0)),
        );
        assert!(item.set_task(Some(TaskState::Unchecked)));
        assert!(item.set_list_depth(0));
        assert_eq!(item.list_depth, 1, "list depth raises to 1-based minimum");
        assert!(item.validate().is_ok());

        // Direct field mutation that breaks coherence is caught.
        let mut bad = Block::new(BlockKind::Paragraph, SourceRange::point(ByteOffset(0)));
        bad.task = Some(TaskState::Checked);
        assert_eq!(bad.validate(), Err(BlockInvariantError::TaskOnNonListItem));
        let mut bad2 = Block::new(
            BlockKind::Heading { level: 3 },
            SourceRange::point(ByteOffset(0)),
        );
        bad2.kind = BlockKind::Heading { level: 9 };
        assert_eq!(
            bad2.validate(),
            Err(BlockInvariantError::HeadingLevel { level: 9 })
        );
        let mut bad3 = Block::new(BlockKind::TableCell, SourceRange::point(ByteOffset(0)));
        assert_eq!(
            bad3.validate(),
            Err(BlockInvariantError::MissingTableCellInfo)
        );
        bad3.grapheme_sources
            .push(SourceRange::point(ByteOffset(0)));
        assert!(matches!(
            bad3.validate(),
            Err(BlockInvariantError::MissingTableCellInfo)
        ));

        // Direct field mutation desynchronising quote context from the
        // kind (or pairing an alert kind with level 0) is caught.
        let mut bad_quote = Block::new(
            BlockKind::BlockQuote {
                level: 1,
                kind: QuoteKind::Plain,
            },
            SourceRange::point(ByteOffset(0)),
        );
        bad_quote.quote_level = 2;
        assert!(matches!(
            bad_quote.validate(),
            Err(BlockInvariantError::QuoteContext { quote_level: 2, .. })
        ));
        let mut bad_quote2 = Block::new(BlockKind::Paragraph, SourceRange::point(ByteOffset(0)));
        bad_quote2.quote_kind = QuoteKind::Tip;
        assert!(matches!(
            bad_quote2.validate(),
            Err(BlockInvariantError::QuoteContext { .. })
        ));
    }

    #[test]
    fn details_defaults_setter_and_validate() {
        let mut block = Block::new(BlockKind::Paragraph, SourceRange::point(ByteOffset(0)));
        assert_eq!(block.details_id, None, "details fields default to None");
        assert_eq!(block.details_part, None);
        assert!(block.validate().is_ok());

        // Body requires an id, via the setter and via direct mutation.
        assert!(!block.set_details(None, Some(DetailsPart::Body)));
        assert_eq!(
            (block.details_id, block.details_part),
            (None, None),
            "rejected stamp leaves fields unchanged"
        );
        assert!(block.set_details(Some(1), Some(DetailsPart::Body)));
        assert!(block.validate().is_ok());

        // Orphan summary/close may carry no id and still validate.
        assert!(block.set_details(None, Some(DetailsPart::Summary)));
        assert!(block.validate().is_ok());
        assert!(block.set_details(None, Some(DetailsPart::Close)));
        assert!(block.validate().is_ok());
        assert!(block.set_details(Some(2), Some(DetailsPart::Open)));
        assert!(block.validate().is_ok());
        assert!(block.set_details(None, None), "clearing always works");

        block.details_part = Some(DetailsPart::Body);
        assert_eq!(
            block.validate(),
            Err(BlockInvariantError::BodyWithoutDetailsId)
        );
    }
}
