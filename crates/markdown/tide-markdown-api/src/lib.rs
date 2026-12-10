//! Provider-independent Markdown parser contract.
//!
//! Implementations turn canonical source text into a Tide semantic
//! [`tide_document::Document`]. Parser-specific types (pulldown-cmark events,
//! ranges, options) never appear in this API.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

pub use tide_document::{
    Block, BlockKind, Document, InlineKind, InlineSpan, TableAlign, TableCellInfo, TaskState,
};
pub use tide_types::{Revision, SourceRange};

/// Errors returned by Markdown parsing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// The parser failed with a provider-specific message.
    #[error("markdown parse failed: {0}")]
    Failed(String),
}

/// Provider-independent feature set reported by a [`MarkdownParser`].
///
/// All flags default to `false` (CommonMark only); implementations that
/// enable GitHub Flavored Markdown extensions override
/// [`MarkdownParser::capabilities`] to say so. Callers must not assume a
/// feature (tables, task lists, ...) is present in the produced
/// [`Document`] unless the parser reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ParserCapabilities {
    /// GitHub Flavored Markdown is enabled.
    pub gfm: bool,
    /// GFM tables are parsed into `BlockKind::TableCell` blocks.
    pub tables: bool,
    /// Strikethrough (`~~text~~`) is parsed into `InlineKind::Strikethrough`.
    pub strikethrough: bool,
    /// Task-list markers (`- [ ]`, `- [x]`) are recognised, kept in the
    /// item's plain text as `[ ] ` / `[x] `, and mirrored in
    /// [`Block::task`].
    pub task_lists: bool,
    /// Footnotes (references and definitions) are parsed rather than dropped.
    pub footnotes: bool,
}

impl ParserCapabilities {
    /// The full GFM feature set (as enabled by the pulldown-cmark adapter).
    #[must_use]
    pub const fn gfm_full() -> Self {
        Self {
            gfm: true,
            tables: true,
            strikethrough: true,
            task_lists: true,
            footnotes: true,
        }
    }
}

/// Parses Markdown source at a known buffer revision into a semantic document.
pub trait MarkdownParser: Send + Sync {
    /// Parses `source` (the full buffer contents at `revision`).
    fn parse(&self, source: &str, revision: Revision) -> Result<Document, ParseError>;

    /// Feature set this parser was configured with. Defaults to plain
    /// CommonMark (no extensions).
    fn capabilities(&self) -> ParserCapabilities {
        ParserCapabilities::default()
    }
}

/// Default number of parse results a [`CachingParser`] retains.
///
/// Two entries cover the single-document app's common bounces — a
/// repeated `refresh` at the current revision and a step back to the
/// previous revision (e.g. undo/redo) — without retaining many full
/// [`Document`] clones, whose cost scales with document size.
pub const DEFAULT_PARSE_CACHE_CAPACITY: usize = 2;

/// Hit/miss evidence counters for a [`CachingParser`].
///
/// `hits` and `misses` are cumulative since creation or the last
/// [`CachingParser::clear`]; `entries` is the number of results
/// currently retained (never more than the cache capacity). A failed
/// parse counts as a miss and is never retained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ParseCacheStats {
    /// Calls served by cloning a retained document without re-parsing.
    pub hits: u64,
    /// Calls recomputed via the inner parser.
    pub misses: u64,
    /// Results currently retained.
    pub entries: usize,
}

/// Everything a retained parse is validated against.
///
/// A hit requires *every* field to match; any mismatch on any field is
/// a miss and re-parses, so different inputs never receive a stale
/// document.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParseCacheKey {
    revision: Revision,
    /// `DefaultHasher` digest of the source text.
    ///
    /// The hash is cache-validation only: two different sources that
    /// collide under it (and share `source_len` and `revision`) would
    /// be treated as the same source. That is a deliberate, documented
    /// trade-off of keying on a hash instead of retaining a source
    /// copy; `source_len` narrows the collision space but does not
    /// remove it. `DefaultHasher` stability across releases does not
    /// matter here: the cache is in-memory only and never persisted.
    source_hash: u64,
    source_len: usize,
}

impl ParseCacheKey {
    fn new(source: &str, revision: Revision) -> Self {
        let mut hasher = DefaultHasher::new();
        source.hash(&mut hasher);
        Self {
            revision,
            source_hash: hasher.finish(),
            source_len: source.len(),
        }
    }
}

/// One retained parse result and the key it was computed for.
#[derive(Debug, Clone)]
struct ParseCacheEntry {
    key: ParseCacheKey,
    document: Document,
}

/// Small FIFO cache over any [`MarkdownParser`], with counters.
///
/// Retains up to a fixed number of recent documents (default
/// [`DEFAULT_PARSE_CACHE_CAPACITY`]). [`parse_cached`](Self::parse_cached)
/// returns a clone of a retained document when its key — revision,
/// source hash, and source length — matches entirely (a hit); any
/// mismatch re-parses via the inner parser (a miss). Hits do not
/// promote their entry: inserting past capacity evicts the
/// oldest-inserted entry first (FIFO).
///
/// Staleness contract: the same revision, source hash, and source
/// length are assumed to be the same content. Callers must not reuse
/// a revision for different content (each edit produces a new
/// revision), and the hash-collision caveat on the key applies.
/// The inner parser's identity/configuration is assumed fixed for
/// the cache's lifetime: after changing it through
/// [`inner_mut`](Self::inner_mut), call [`clear`](Self::clear).
///
/// [`parse_cached`](Self::parse_cached) takes `&mut self`: the
/// intended owner (the app's `refresh(&mut self)` path) already holds
/// the parser mutably, so no interior mutability is needed. This
/// type deliberately does not implement [`MarkdownParser`] itself,
/// whose `parse(&self, ..)` cannot update the cache.
#[derive(Debug)]
pub struct CachingParser<P: MarkdownParser> {
    inner: P,
    capacity: usize,
    /// Front is oldest-inserted (next eviction), back is newest.
    entries: Vec<ParseCacheEntry>,
    hits: u64,
    misses: u64,
}

impl<P: MarkdownParser> CachingParser<P> {
    /// Creates an empty cache retaining up to
    /// [`DEFAULT_PARSE_CACHE_CAPACITY`] results over `inner`.
    #[must_use]
    pub fn new(inner: P) -> Self {
        Self::with_capacity(inner, DEFAULT_PARSE_CACHE_CAPACITY)
    }

    /// Creates an empty cache retaining up to `capacity` results
    /// over `inner`.
    ///
    /// `capacity == 0` disables retention: every call is a miss and
    /// no entry is ever stored.
    #[must_use]
    pub fn with_capacity(inner: P, capacity: usize) -> Self {
        Self {
            inner,
            capacity,
            entries: Vec::new(),
            hits: 0,
            misses: 0,
        }
    }

    /// The wrapped parser.
    #[must_use]
    pub fn inner(&self) -> &P {
        &self.inner
    }

    /// The wrapped parser, mutably.
    ///
    /// Changing the parser's configuration or replacing its behaviour
    /// invalidates retained entries: call [`clear`](Self::clear)
    /// afterwards so stale documents are not served.
    #[must_use]
    pub fn inner_mut(&mut self) -> &mut P {
        &mut self.inner
    }

    /// Maximum number of retained results.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Cumulative hit/miss counters and current entry count.
    #[must_use]
    pub fn stats(&self) -> ParseCacheStats {
        ParseCacheStats {
            hits: self.hits,
            misses: self.misses,
            entries: self.entries.len(),
        }
    }

    /// Drops every retained entry and resets the counters to zero.
    ///
    /// The capacity (and the inner parser) is preserved.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.hits = 0;
        self.misses = 0;
    }

    /// Parses like the inner parser, consulting this cache first.
    ///
    /// On a key hit (revision, source hash, and source length all
    /// matching a retained entry) a clone of the retained document
    /// is returned without re-parsing. On any mismatch the document
    /// is recomputed via the inner parser, retained (evicting the
    /// oldest-inserted entry past capacity), and returned. A parse
    /// error is propagated, counts as a miss, and is not retained.
    ///
    /// # Errors
    ///
    /// Returns the inner parser's [`ParseError`] unchanged.
    pub fn parse_cached(
        &mut self,
        source: &str,
        revision: Revision,
    ) -> Result<Document, ParseError> {
        let key = ParseCacheKey::new(source, revision);
        if let Some(entry) = self.entries.iter().find(|entry| entry.key == key) {
            self.hits = self.hits.saturating_add(1);
            return Ok(entry.document.clone());
        }

        self.misses = self.misses.saturating_add(1);
        let document = self.inner.parse(source, revision)?;
        if self.capacity > 0 {
            self.entries.push(ParseCacheEntry {
                key,
                document: document.clone(),
            });
            while self.entries.len() > self.capacity {
                self.entries.remove(0);
            }
        }
        Ok(document)
    }
}

/// Heading level (1–6) of `block`, if it is a heading.
#[must_use]
pub fn heading_level(block: &Block) -> Option<u8> {
    match block.kind {
        BlockKind::Heading { level } => Some(level.clamp(1, 6)),
        _ => None,
    }
}

/// Blocks whose source range intersects `range`, in document order.
///
/// Intersection is half-open (`start < range.end && range.start < end`),
/// matching the selection semantics used by layout: a block ending exactly
/// at `range.start` (or starting exactly at `range.end`) does not count.
/// An empty `range` intersects blocks strictly containing its byte offset.
#[must_use]
pub fn blocks_in_range(document: &Document, range: SourceRange) -> Vec<&Block> {
    document
        .blocks
        .iter()
        .filter(|block| block.source.start < range.end && range.start < block.source.end)
        .collect()
}

/// Inline spans of `kind` inside `block`, in document order.
#[must_use]
pub fn inlines_of_kind(block: &Block, kind: InlineKind) -> Vec<&InlineSpan> {
    block
        .inlines
        .iter()
        .filter(|span| span.kind == kind)
        .collect()
}

/// Link and image spans inside `block` that carry a destination, in
/// document order.
///
/// Footnote-reference spans (see [`InlineSpan::label`]) are
/// [`InlineKind::FootnoteReference`] spans with `destination: None` and
/// are therefore excluded, as are link-kind spans a parser could not
/// resolve.
#[must_use]
pub fn links_in_block(block: &Block) -> Vec<&InlineSpan> {
    block
        .inlines
        .iter()
        .filter(|span| {
            matches!(span.kind, InlineKind::Link | InlineKind::Image) && span.destination.is_some()
        })
        .collect()
}

/// Task-list blocks in `document` with their [`TaskState`], in document order.
#[must_use]
pub fn tasks(document: &Document) -> Vec<(&Block, TaskState)> {
    document
        .blocks
        .iter()
        .filter_map(|block| block.task.map(|task| (block, task)))
        .collect()
}

/// Table rows in `document`: consecutive table-cell blocks grouped by row.
///
/// A cell whose [`TableCellInfo::column`] is `0` starts a new row; a cell
/// with a greater column appends to the current row. A non-table block
/// closes the current row. Hand-built cells without [`TableCellInfo`]
/// (`table_cell: None`, e.g. via [`Block::new`]) append to the current
/// row, starting one if needed. The header row, when present, is the
/// first row of a table (its cells have `header: true`).
#[must_use]
pub fn table_rows(document: &Document) -> Vec<Vec<&Block>> {
    let mut rows: Vec<Vec<&Block>> = Vec::new();
    let mut current: Vec<&Block> = Vec::new();
    for block in &document.blocks {
        let is_cell = block.kind == BlockKind::TableCell || block.table_cell.is_some();
        if !is_cell {
            if !current.is_empty() {
                rows.push(std::mem::take(&mut current));
            }
            continue;
        }
        if block.table_cell.is_some_and(|info| info.column == 0) && !current.is_empty() {
            rows.push(std::mem::take(&mut current));
        }
        current.push(block);
    }
    if !current.is_empty() {
        rows.push(current);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(kind: BlockKind, start: usize, end: usize) -> Block {
        Block::new(kind, SourceRange { start, end })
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

        let range = SourceRange { start: 5, end: 20 };
        let found = blocks_in_range(&doc, range);
        // First overlaps; second starts exactly at range.end and is excluded.
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].source.start, 0);

        let empty = SourceRange { start: 25, end: 25 };
        assert_eq!(blocks_in_range(&doc, empty).len(), 1);
    }

    #[test]
    fn inlines_of_kind_filters_by_kind() {
        let mut span_block = block(BlockKind::Paragraph, 0, 20);
        span_block.inlines = vec![
            InlineSpan {
                kind: InlineKind::Strong,
                source: SourceRange { start: 0, end: 5 },
                text: "a".to_owned(),
                destination: None,
                title: None,
                label: None,
            },
            InlineSpan {
                kind: InlineKind::Code,
                source: SourceRange { start: 6, end: 9 },
                text: "b".to_owned(),
                destination: None,
                title: None,
                label: None,
            },
            InlineSpan {
                kind: InlineKind::Strong,
                source: SourceRange { start: 10, end: 15 },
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
            source: SourceRange { start: 0, end: 1 },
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
        task_b.task = Some(TaskState::Checked);
        task_b.list_depth = 1;
        doc.blocks.push(task_b);
        doc.blocks.push(block(BlockKind::Paragraph, 6, 9));
        for (header, align, column) in [
            (true, TableAlign::Left, 0),
            (true, TableAlign::Right, 1),
            (false, TableAlign::Left, 0),
            (false, TableAlign::Right, 1),
        ] {
            let mut cell = block(BlockKind::TableCell, 10, 12);
            cell.table_cell = Some(TableCellInfo {
                header,
                align,
                column,
            });
            doc.blocks.push(cell);
        }
        doc.blocks.push(block(BlockKind::Paragraph, 20, 23));

        let found = tasks(&doc);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, TaskState::Checked);
        assert_eq!(found[0].0.list_depth, 1);

        let rows = table_rows(&doc);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].len(), 2);
        assert_eq!(rows[1].len(), 2);
        assert!(
            rows[0][0]
                .table_cell
                .is_some_and(|c| c.header && c.column == 0)
        );
        assert_eq!(rows[0][1].table_cell.unwrap().align, TableAlign::Right);
        assert!(!rows[1][0].table_cell.unwrap().header);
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
            heading_level(&block(BlockKind::BlockQuote { level: 1 }, 0, 5)),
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
        assert!(blocks_in_range(&empty, SourceRange { start: 0, end: 10 }).is_empty());
        assert!(blocks_in_range(&empty, SourceRange::point(0)).is_empty());
        assert!(tasks(&empty).is_empty());
        assert!(table_rows(&empty).is_empty());

        let mut doc = Document::new(Revision::INITIAL);
        doc.blocks.push(block(BlockKind::Paragraph, 0, 10));
        doc.blocks.push(block(BlockKind::Paragraph, 20, 30));

        // A range covering only the gap between blocks matches neither.
        assert!(blocks_in_range(&doc, SourceRange { start: 10, end: 20 }).is_empty());
        assert!(blocks_in_range(&doc, SourceRange { start: 12, end: 18 }).is_empty());
        // Empty ranges at block boundaries strictly contain nothing:
        // point 0 is the first block's start, point 10/20 are ends/starts.
        assert!(blocks_in_range(&doc, SourceRange::point(0)).is_empty());
        assert!(blocks_in_range(&doc, SourceRange::point(10)).is_empty());
        assert!(blocks_in_range(&doc, SourceRange::point(20)).is_empty());
        // Points strictly inside a block match exactly that block.
        let inside = blocks_in_range(&doc, SourceRange::point(5));
        assert_eq!(inside.len(), 1);
        assert_eq!(inside[0].source, SourceRange { start: 0, end: 10 });
        // A range spanning both blocks returns them in document order.
        let both = blocks_in_range(&doc, SourceRange { start: 0, end: 30 });
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].source.start, 0);
        assert_eq!(both[1].source.start, 20);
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
}
