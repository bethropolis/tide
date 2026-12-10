//! Width-aware layout of semantic document content.
//!
//! Layout turns a [`tide_document::Document`] into a framework-independent
//! [`tide_render_model::RenderModel`] for a specific terminal width. It is
//! independent of Ratatui: it produces spans, styles, and per-grapheme
//! source mappings only.
//!
//! Hybrid editing rule: a block containing the cursor is laid out from its
//! **source** (syntax visible, mapping exact); other blocks are laid out
//! from their plain text (syntax hidden, wrapping applied). Code blocks
//! always show their literal contents; fences appear only while the cursor
//! is inside the block.

use std::hash::{Hash, Hasher};

use tide_document::{Block, BlockKind, Document, InlineKind, TableAlign};
use tide_render_model::{Line, RenderModel, Span};
use tide_syntax_api::{HighlightedSpan, SyntaxHighlighter};
use tide_text::char_display_width;
use tide_types::{Revision, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

/// Options controlling layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutOptions {
    /// Available terminal width in cells.
    pub width: usize,
    /// Columns a tab character expands to.
    pub tab_width: usize,
    /// Selected source range (`[start, end)` UTF-8 byte offsets), if any.
    ///
    /// Graphemes whose source range intersects this range are laid out
    /// with the `"selection"` style, overriding their usual style.
    /// `None` (the default) leaves styles unchanged.
    pub selection: Option<SourceRange>,
}

impl LayoutOptions {
    /// Options for a terminal of the given width (tab width 4, no selection).
    #[must_use]
    pub fn new(width: usize) -> Self {
        Self {
            width: width.max(1),
            tab_width: 4,
            selection: None,
        }
    }
}

/// Lays out `document` (parsed from `source` at its revision) for `opts`.
///
/// `cursor` is the current source byte offset of the cursor, used for
/// contextual source reveal. `source` must be the buffer text the document
/// was parsed from; ranges are clamped defensively if it is not.
#[must_use]
pub fn layout(
    document: &Document,
    source: &str,
    cursor: Option<usize>,
    opts: LayoutOptions,
) -> RenderModel {
    layout_with_syntax(document, source, cursor, opts, None)
}

/// Lays out `document` like [`layout`], additionally syntax-highlighting
/// code-block contents through `highlighter` when it is `Some`.
///
/// Highlight spans partition `block.text` by byte offset; each content
/// grapheme takes the style of the span covering its byte offset in
/// `block.text`, while its recorded source range still points into the
/// original document `source`. This applies both to rendered code
/// blocks and to revealed (cursor inside, fenced) code blocks, where
/// the fence lines keep the `"source"` style. With `None` the plain
/// `"code"` style is used, exactly as [`layout`] does.
///
/// When `opts.selection` is `Some`, every generated visual line —
/// rendered or revealed — has its spans split at the selection
/// boundaries: graphemes intersecting the selection get the
/// `"selection"` style.
#[must_use]
pub fn layout_with_syntax(
    document: &Document,
    source: &str,
    cursor: Option<usize>,
    opts: LayoutOptions,
    highlighter: Option<&dyn tide_syntax_api::SyntaxHighlighter>,
) -> RenderModel {
    let width = opts.width.max(1);
    let mut model = RenderModel::new(document.revision, width);
    let table_widths = table_column_widths(document);
    for (i, block) in document.blocks.iter().enumerate() {
        if i > 0 {
            model.lines.push(Line::new());
        }
        let mut lines = block_lines(block, source, cursor, opts, highlighter, table_widths[i]);
        if let Some(selection) = opts.selection {
            for line in &mut lines {
                apply_selection(line, selection);
            }
        }
        model.lines.extend(lines);
    }
    model
}

/// Default number of recent layout results a [`LayoutCache`] retains.
pub const DEFAULT_LAYOUT_CACHE_CAPACITY: usize = 4;

/// Hit/miss evidence counters for a [`LayoutCache`].
///
/// `hits` and `misses` are cumulative since creation or the last
/// [`LayoutCache::clear`]; `entries` is the number of results currently
/// retained (never more than the cache capacity).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CacheStats {
    /// Calls served by cloning a retained model without recomputing.
    pub hits: u64,
    /// Calls recomputed via [`layout_with_syntax`].
    pub misses: u64,
    /// Results currently retained.
    pub entries: usize,
}

/// Everything a cached entry's key is validated against.
///
/// A hit requires *every* field to match; any mismatch on any field is a
/// miss and recomputes, so different inputs never receive stale output.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LayoutCacheKey {
    revision: Revision,
    /// `DefaultHasher` digest of the source text.
    ///
    /// The hash is cache-validation only: two different sources that
    /// collide under it (and share `source_len`, revision, etc.) would
    /// be treated as the same source. That is a deliberate, documented
    /// trade-off of keying on a hash instead of retaining a source copy;
    /// `source_len` and `block_count` narrow the collision space but do
    /// not remove it.
    source_hash: u64,
    source_len: usize,
    block_count: usize,
    /// `DefaultHasher` digest over the fields of every block that
    /// layout reads (kind, source range, text, grapheme sources).
    ///
    /// This complements `revision`/`block_count`: the same source and
    /// revision paired with a differently-built document (e.g. a
    /// changed parser) must not reuse a model laid out from other
    /// blocks. Same collision caveat as `source_hash`.
    document_fingerprint: u64,
    cursor: Option<usize>,
    /// Width normalized with `max(1)`, matching layout's own clamping.
    width: usize,
    /// Tab width normalized with `max(1)`, matching layout's expansion.
    tab_width: usize,
    selection: Option<SourceRange>,
    syntax_present: bool,
    syntax_epoch: u64,
}

impl LayoutCacheKey {
    fn new(
        document: &Document,
        source: &str,
        cursor: Option<usize>,
        opts: LayoutOptions,
        syntax_present: bool,
        syntax_epoch: u64,
    ) -> Self {
        let mut source_hasher = std::collections::hash_map::DefaultHasher::new();
        source.hash(&mut source_hasher);

        let mut document_hasher = std::collections::hash_map::DefaultHasher::new();
        document.blocks.len().hash(&mut document_hasher);
        for block in &document.blocks {
            block.source.start.hash(&mut document_hasher);
            block.source.end.hash(&mut document_hasher);
            format!("{:?}", block.kind).hash(&mut document_hasher);
            block.text.hash(&mut document_hasher);
            // Layout also reads the rich metadata (inline spans drive
            // link/footnote styles, task/table fields drive marker and
            // padding styles, list_depth drives continuation indent), so
            // the fingerprint must cover them or a same-text restyle
            // would be served stale from the cache.
            block.list_depth.hash(&mut document_hasher);
            block.task.hash(&mut document_hasher);
            block.table_cell.hash(&mut document_hasher);
            block.footnote_label.hash(&mut document_hasher);
            block.inlines.len().hash(&mut document_hasher);
            for span in &block.inlines {
                format!("{:?}", span.kind).hash(&mut document_hasher);
                span.source.start.hash(&mut document_hasher);
                span.source.end.hash(&mut document_hasher);
                span.text.hash(&mut document_hasher);
                span.destination.hash(&mut document_hasher);
                span.title.hash(&mut document_hasher);
                span.label.hash(&mut document_hasher);
            }
            block.grapheme_sources.len().hash(&mut document_hasher);
            for range in &block.grapheme_sources {
                range.start.hash(&mut document_hasher);
                range.end.hash(&mut document_hasher);
            }
        }

        Self {
            revision: document.revision,
            source_hash: source_hasher.finish(),
            source_len: source.len(),
            block_count: document.blocks.len(),
            document_fingerprint: document_hasher.finish(),
            cursor,
            width: opts.width.max(1),
            tab_width: opts.tab_width.max(1),
            selection: opts.selection,
            syntax_present,
            syntax_epoch,
        }
    }
}

/// One retained layout result and the key it was computed for.
#[derive(Debug, Clone)]
struct LayoutCacheEntry {
    key: LayoutCacheKey,
    model: RenderModel,
}

/// Small LRU cache over [`layout_with_syntax`] results, with counters.
///
/// Retains up to a fixed number of recent models (default
/// [`DEFAULT_LAYOUT_CACHE_CAPACITY`]). A call whose key — document
/// revision, source hash/length, block count and document fingerprint,
/// cursor, [`LayoutOptions`] (width, tab width, selection), syntax
/// presence, and caller-supplied syntax epoch — matches a retained
/// entry returns a clone of its model (a hit); any mismatch recomputes
/// via [`layout_with_syntax`] (a miss). Hits promote their entry to
/// most-recently-used; inserting past capacity evicts the
/// least-recently-used entry.
///
/// Staleness contract: a highlighter is an opaque `&dyn`; it cannot be
/// hashed, so callers MUST bump `syntax_epoch` whenever the effective
/// highlighter or language state changes (different highlighter
/// instance with different output, changed syntax definitions/theme,
/// toggled highlighting implementation) — and a cached model is only
/// guaranteed current for inputs whose full key matches. Keying on
/// source/document hashes additionally carries the small, documented
/// hash-collision risk described on [`LayoutCacheKey`].
///
/// Cost note: computing the key hashes the source and the block texts
/// (O(source + document text)), and a hit clones the whole
/// [`RenderModel`]; a miss clones once to retain the entry. This cache
/// therefore trades layout work, not allocation, for a hit.
#[derive(Debug, Clone)]
pub struct LayoutCache {
    capacity: usize,
    /// Front is least-recently-used, back is most-recently-used.
    entries: Vec<LayoutCacheEntry>,
    hits: u64,
    misses: u64,
}

impl Default for LayoutCache {
    fn default() -> Self {
        Self::new()
    }
}

impl LayoutCache {
    /// Creates an empty cache retaining up to
    /// [`DEFAULT_LAYOUT_CACHE_CAPACITY`] results.
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_LAYOUT_CACHE_CAPACITY)
    }

    /// Creates an empty cache retaining up to `capacity` results.
    ///
    /// `capacity == 0` disables retention: every call is a miss and no
    /// entry is ever stored.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity,
            entries: Vec::new(),
            hits: 0,
            misses: 0,
        }
    }

    /// Maximum number of retained results.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Cumulative hit/miss counters and current entry count.
    #[must_use]
    pub fn stats(&self) -> CacheStats {
        CacheStats {
            hits: self.hits,
            misses: self.misses,
            entries: self.entries.len(),
        }
    }

    /// Drops every retained entry and resets the counters to zero.
    ///
    /// The capacity is preserved.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.hits = 0;
        self.misses = 0;
    }

    /// Lays out like [`layout_with_syntax`], consulting this cache first.
    ///
    /// On a key hit the retained model is cloned and returned without
    /// recomputation; on any key mismatch the model is recomputed via
    /// [`layout_with_syntax`], retained (evicting the
    /// least-recently-used entry past capacity), and returned.
    ///
    /// `syntax_epoch` identifies the effective syntax state: callers
    /// MUST bump it whenever the highlighter or its language state
    /// changes in a way that could alter output for otherwise identical
    /// inputs. `0` is a fine constant value while highlighting never
    /// changes (see [`LayoutCache::layout_cached_without_syntax`]).
    #[must_use]
    pub fn layout_cached(
        &mut self,
        document: &Document,
        source: &str,
        cursor: Option<usize>,
        opts: LayoutOptions,
        highlighter: Option<&dyn SyntaxHighlighter>,
        syntax_epoch: u64,
    ) -> RenderModel {
        let key = LayoutCacheKey::new(
            document,
            source,
            cursor,
            opts,
            highlighter.is_some(),
            syntax_epoch,
        );
        if let Some(index) = self.entries.iter().position(|entry| entry.key == key) {
            self.hits = self.hits.saturating_add(1);
            let entry = self.entries.remove(index);
            let model = entry.model.clone();
            self.entries.push(entry);
            return model;
        }

        self.misses = self.misses.saturating_add(1);
        let model = layout_with_syntax(document, source, cursor, opts, highlighter);
        if self.capacity > 0 {
            self.entries.push(LayoutCacheEntry {
                key,
                model: model.clone(),
            });
            while self.entries.len() > self.capacity {
                self.entries.remove(0);
            }
        }
        model
    }

    /// [`LayoutCache::layout_cached`] with no highlighter and a constant
    /// `syntax_epoch` of `0`.
    #[must_use]
    pub fn layout_cached_without_syntax(
        &mut self,
        document: &Document,
        source: &str,
        cursor: Option<usize>,
        opts: LayoutOptions,
    ) -> RenderModel {
        self.layout_cached(document, source, cursor, opts, None, 0)
    }
}

/// Splits each span of `line` at the selection boundaries.
///
/// A grapheme whose source range intersects `selection` (half-open
/// overlap: `grapheme.start < selection.end && selection.start <
/// grapheme.end`, so a zero-length synthetic source strictly inside
/// the selection also counts) is restyled `"selection"`. Consecutive
/// graphemes sharing a style within a span are grouped into one span,
/// preserving per-grapheme sources and order.
fn apply_selection(line: &mut Line, selection: SourceRange) {
    if selection.is_empty() {
        return;
    }
    let mut new_spans: Vec<Span> = Vec::with_capacity(line.spans.len());
    for span in std::mem::take(&mut line.spans) {
        if span.text.is_empty() {
            new_spans.push(span);
            continue;
        }
        let mut run: Option<Span> = None;
        let mut flush = |run: &mut Option<Span>| {
            if let Some(done) = run.take() {
                new_spans.push(done);
            }
        };
        for (i, grapheme) in span.text.graphemes(true).enumerate() {
            let source = span.grapheme_sources.get(i).copied();
            let selected = source
                .is_some_and(|range| range.start < selection.end && selection.start < range.end);
            let style = if selected {
                "selection"
            } else {
                span.style.as_str()
            };
            let matches = run.as_ref().is_some_and(|r| r.style == style);
            if !matches {
                flush(&mut run);
                run = Some(Span {
                    text: String::new(),
                    style: style.to_owned(),
                    grapheme_sources: Vec::new(),
                });
            }
            let current = run.as_mut().expect("run just created or matched");
            current.text.push_str(grapheme);
            if let Some(source) = source {
                current.grapheme_sources.push(source);
            }
        }
        flush(&mut run);
    }
    line.spans = new_spans;
}

fn block_lines(
    block: &Block,
    source: &str,
    cursor: Option<usize>,
    opts: LayoutOptions,
    highlighter: Option<&dyn SyntaxHighlighter>,
    table_column_width: Option<usize>,
) -> Vec<Line> {
    let inside = cursor.is_some_and(|c| block.source.contains(c));
    match &block.kind {
        BlockKind::ThematicBreak => {
            let text = "─".repeat(opts.width.max(1));
            let sources =
                vec![SourceRange::point(block.source.start); text.graphemes(true).count()];
            vec![Line::with_spans(vec![Span {
                text,
                style: "rule".to_owned(),
                grapheme_sources: sources,
            }])]
        }
        BlockKind::CodeBlock {
            fenced, language, ..
        } => {
            // Highlight spans partition `block.text` by byte offset.
            let syntax = highlighter.map(|h| h.highlight(&block.text, language.as_deref()));
            if inside && *fenced {
                // Reveal the fences too: layout straight from source.
                // Fence lines keep "source"; content lines get syntax
                // styles when a highlighter is present.
                match &syntax {
                    Some(spans) => revealed_code_lines(block, source, spans, opts.tab_width),
                    None => source_lines(block, source, "source", opts.tab_width),
                }
            } else {
                // Literal code contents, one visual line per source line.
                code_lines(block, opts.tab_width, syntax.as_deref())
            }
        }
        BlockKind::HtmlBlock => source_lines(block, source, "source", opts.tab_width),
        _ if inside => source_lines(block, source, &style_name(&block.kind), opts.tab_width),
        _ => rendered_lines(block, opts, table_column_width),
    }
}

/// Whether `block` participates in a table group (a table cell by kind or
/// by carrying cell metadata).
fn is_table_cell(block: &Block) -> bool {
    matches!(block.kind, BlockKind::TableCell) || block.table_cell.is_some()
}

/// Display width of a block's rendered (whitespace-collapsed) text: words
/// joined by single spaces, as [`rendered_lines`] emits them.
fn rendered_text_width(block: &Block) -> usize {
    let mut width = 0usize;
    let mut in_word = false;
    for grapheme in block.text.graphemes(true) {
        if matches!(grapheme, " " | "\n" | "\r\n" | "\r" | "\t") {
            in_word = false;
            continue;
        }
        if !in_word {
            if width > 0 {
                width += 1; // the single joining space
            }
            in_word = true;
        }
        width += grapheme_width(grapheme);
    }
    width
}

/// Per-block table column widths, parallel to `document.blocks` (`None`
/// for non-cells).
///
/// Consecutive table-cell blocks form one group; within a group each
/// column's width is the maximum rendered display width over its cells.
/// The existing block-per-cell line model is kept: each cell still gets
/// its own visual line(s), padded to its column width in
/// [`rendered_lines`].
fn table_column_widths(document: &Document) -> Vec<Option<usize>> {
    let mut widths: Vec<Option<usize>> = vec![None; document.blocks.len()];
    let mut index = 0usize;
    while index < document.blocks.len() {
        if !is_table_cell(&document.blocks[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while index < document.blocks.len() && is_table_cell(&document.blocks[index]) {
            index += 1;
        }
        // Group is blocks[start..index].
        let mut by_column: std::collections::BTreeMap<usize, usize> =
            std::collections::BTreeMap::new();
        for block in &document.blocks[start..index] {
            let column = block.table_cell.map_or(0, |info| info.column);
            let entry = by_column.entry(column).or_insert(0);
            *entry = (*entry).max(rendered_text_width(block));
        }
        for (i, block) in document.blocks[start..index].iter().enumerate() {
            let column = block.table_cell.map_or(0, |info| info.column);
            widths[start + i] = by_column.get(&column).copied();
        }
    }
    widths
}

/// Style name for a block kind in rendered (syntax-hidden) mode.
fn style_name(kind: &BlockKind) -> String {
    match kind {
        BlockKind::Heading { level } => format!("heading{}", (*level).clamp(1, 6)),
        BlockKind::BlockQuote { .. } => "blockquote".to_owned(),
        BlockKind::CodeBlock { .. } => "code".to_owned(),
        BlockKind::TableCell => "table".to_owned(),
        BlockKind::ThematicBreak => "rule".to_owned(),
        BlockKind::HtmlBlock => "source".to_owned(),
        BlockKind::ListItem { .. } | BlockKind::Paragraph | BlockKind::Other => "text".to_owned(),
    }
}

/// Lays out a block verbatim from its source slice (syntax revealed).
fn source_lines(block: &Block, source: &str, style: &str, tab_width: usize) -> Vec<Line> {
    let start = block.source.start.min(source.len());
    let end = block.source.end.min(source.len());
    let slice = &source[start..end];
    let mut lines = Vec::new();
    let mut offset = start;
    for chunk in slice.split_inclusive('\n') {
        // Advance by the raw chunk length (including '\n' and any '\r'),
        // so CRLF sources do not drift by one byte per line.
        let raw_len = chunk.len();
        let chunk = chunk.strip_suffix('\n').unwrap_or(chunk);
        let chunk = chunk.strip_suffix('\r').unwrap_or(chunk);
        let mut sources = Vec::new();
        let mut cursor = offset;
        for grapheme in chunk.graphemes(true) {
            sources.push(SourceRange {
                start: cursor,
                end: cursor + grapheme.len(),
            });
            cursor += grapheme.len();
        }
        let (text, sources) = expand_tabs(chunk, &sources, tab_width);
        lines.push(Line::with_spans(vec![make_span(text, style, sources)]));
        offset = (offset + raw_len).min(end);
    }
    if lines.is_empty() {
        lines.push(Line::new());
    }
    lines
}

/// One grapheme with its resolved style and original source range.
struct StyledGrapheme {
    text: String,
    style: String,
    source: SourceRange,
}

/// Style of the highlighted span covering byte offset `offset` in
/// `block.text`, if any span covers it. Spans are in ascending order
/// and partition the text, so binary search applies.
fn syntax_style_at(spans: &[HighlightedSpan], offset: usize) -> Option<&str> {
    let idx = spans.partition_point(|span| span.range.end <= offset);
    spans
        .get(idx)
        .filter(|span| span.range.start <= offset && offset < span.range.end)
        .map(|span| span.style.as_str())
}

/// Groups styled graphemes into spans of consecutive equal style,
/// expanding tabs to `tab_width` spaces (each expansion keeps the
/// tab's style and source). An empty line yields a single empty span
/// in `empty_style`, matching the previous single-span behaviour.
fn spans_from_styled(
    graphemes: Vec<StyledGrapheme>,
    tab_width: usize,
    empty_style: &str,
) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    let push_grapheme = |spans: &mut Vec<Span>, text: &str, style: &str, source: SourceRange| {
        match spans.last_mut() {
            Some(last) if last.style == style => {
                last.text.push_str(text);
                last.grapheme_sources.push(source);
            }
            _ => spans.push(Span {
                text: text.to_owned(),
                style: style.to_owned(),
                grapheme_sources: vec![source],
            }),
        }
    };
    for entry in graphemes {
        if entry.text == "\t" {
            for _ in 0..tab_width.max(1) {
                push_grapheme(&mut spans, " ", &entry.style, entry.source);
            }
        } else {
            push_grapheme(&mut spans, &entry.text, &entry.style, entry.source);
        }
    }
    if spans.is_empty() {
        spans.push(make_span(String::new(), empty_style, Vec::new()));
    }
    spans
}

/// Lays out literal code-block contents, one visual line per source
/// line (splitting `block.text` at `'\n'` graphemes). With syntax
/// spans, each grapheme is styled by the span covering its cumulative
/// byte offset in `block.text`; without, every grapheme is `"code"`,
/// exactly as before.
fn code_lines(block: &Block, tab_width: usize, syntax: Option<&[HighlightedSpan]>) -> Vec<Line> {
    let fallback = if syntax.is_some() { "plain" } else { "code" };
    let mut lines: Vec<Line> = Vec::new();
    let mut current: Vec<StyledGrapheme> = Vec::new();
    let mut byte_offset = 0usize;
    for (i, grapheme) in block.text.graphemes(true).enumerate() {
        let offset = byte_offset;
        byte_offset += grapheme.len();
        if grapheme == "\n" || grapheme == "\r\n" || grapheme == "\r" {
            lines.push(Line::with_spans(spans_from_styled(
                std::mem::take(&mut current),
                tab_width,
                fallback,
            )));
            continue;
        }
        let style = match syntax {
            Some(spans) => syntax_style_at(spans, offset).unwrap_or(fallback),
            None => "code",
        };
        current.push(StyledGrapheme {
            text: grapheme.to_owned(),
            style: style.to_owned(),
            source: block
                .grapheme_sources
                .get(i)
                .copied()
                .unwrap_or(SourceRange::point(0)),
        });
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(Line::with_spans(spans_from_styled(
            current, tab_width, fallback,
        )));
    }
    lines
}

/// Lays out a revealed fenced code block straight from its source
/// slice (like [`source_lines`]), but styles content graphemes with
/// the syntax style of the corresponding `block.text` grapheme.
/// Fence graphemes have no `block.text` counterpart and keep
/// `"source"`.
///
/// The source-offset → `block.text`-offset map is built from
/// `block.grapheme_sources` (sorted by source start for code blocks)
/// paired with cumulative grapheme byte offsets in `block.text`.
fn revealed_code_lines(
    block: &Block,
    source: &str,
    syntax: &[HighlightedSpan],
    tab_width: usize,
) -> Vec<Line> {
    let mut source_to_text: Vec<(usize, usize)> = Vec::with_capacity(block.grapheme_sources.len());
    let mut text_offset = 0usize;
    for (i, grapheme) in block.text.graphemes(true).enumerate() {
        if let Some(src) = block.grapheme_sources.get(i) {
            source_to_text.push((src.start, text_offset));
        }
        text_offset += grapheme.len();
    }
    // Defensive: `grapheme_sources` are in document order for code
    // blocks; sorting keeps the binary search valid regardless.
    source_to_text.sort_unstable();

    let start = block.source.start.min(source.len());
    let end = block.source.end.min(source.len());
    let slice = &source[start..end];
    let mut lines = Vec::new();
    let mut offset = start;
    for chunk in slice.split_inclusive('\n') {
        let raw_len = chunk.len();
        let chunk = chunk.strip_suffix('\n').unwrap_or(chunk);
        let chunk = chunk.strip_suffix('\r').unwrap_or(chunk);
        let mut entries: Vec<StyledGrapheme> = Vec::new();
        let mut cursor = offset;
        for grapheme in chunk.graphemes(true) {
            let source_range = SourceRange {
                start: cursor,
                end: cursor + grapheme.len(),
            };
            let style = source_to_text
                .binary_search_by_key(&cursor, |(src_start, _)| *src_start)
                .ok()
                .and_then(|idx| syntax_style_at(syntax, source_to_text[idx].1))
                .unwrap_or("source");
            entries.push(StyledGrapheme {
                text: grapheme.to_owned(),
                style: style.to_owned(),
                source: source_range,
            });
            cursor += grapheme.len();
        }
        lines.push(Line::with_spans(spans_from_styled(
            entries, tab_width, "source",
        )));
        offset = (offset + raw_len).min(end);
    }
    if lines.is_empty() {
        lines.push(Line::new());
    }
    lines
}

/// Expands tabs to `tab_width` spaces, duplicating the tab's source range.
fn expand_tabs(
    text: &str,
    grapheme_sources: &[SourceRange],
    tab_width: usize,
) -> (String, Vec<SourceRange>) {
    if !text.contains('\t') {
        return (text.to_owned(), grapheme_sources.to_vec());
    }
    let mut out = String::new();
    let mut sources = Vec::new();
    for (i, grapheme) in text.graphemes(true).enumerate() {
        let source = grapheme_sources
            .get(i)
            .copied()
            .unwrap_or(SourceRange::point(0));
        if grapheme == "\t" {
            for _ in 0..tab_width.max(1) {
                out.push(' ');
                sources.push(source);
            }
        } else {
            out.push_str(grapheme);
            sources.push(source);
        }
    }
    (out, sources)
}

fn make_span(text: String, style: &str, grapheme_sources: Vec<SourceRange>) -> Span {
    Span {
        text,
        style: style.to_owned(),
        grapheme_sources,
    }
}

fn point_span(text: &str, style: &str, at: usize) -> Span {
    let count = text.graphemes(true).count();
    make_span(text.to_owned(), style, vec![SourceRange::point(at); count])
}

fn grapheme_width(grapheme: &str) -> usize {
    grapheme.chars().map(char_display_width).sum()
}

/// A whitespace-delimited word of plain text with its grapheme sources.
#[derive(Default)]
struct Word {
    text: String,
    width: usize,
    sources: Vec<SourceRange>,
    /// Render style per grapheme, parallel to `sources`.
    styles: Vec<String>,
    /// Style of the single joining space emitted before this word (the
    /// style of the source whitespace grapheme preceding it), if any.
    leading_space_style: Option<String>,
}

/// Task-marker style for `block`, if it is a task item whose text still
/// carries the rendered `[x] ` / `[ ] ` marker.
fn task_marker_style(block: &Block) -> Option<&'static str> {
    if !(block.text.starts_with("[x]") || block.text.starts_with("[ ]")) {
        return None;
    }
    match block.task {
        Some(tide_document::TaskState::Checked) => Some("task_checked"),
        Some(tide_document::TaskState::Unchecked) => Some("task_unchecked"),
        None => None,
    }
}

/// Whether grapheme `index` (text `grapheme`) of `block` is part of its
/// leading task marker (`[x]` / `[ ]` plus a trailing space).
fn is_task_marker_grapheme(
    block: &Block,
    index: usize,
    grapheme: &str,
    task_style: Option<&str>,
) -> bool {
    task_style.is_some()
        && (index < 3 || (index == 3 && grapheme == " " && block.text.starts_with("[x] ")))
        || (task_style.is_some() && index == 3 && grapheme == " " && block.text.starts_with("[ ] "))
}

/// Render style for one grapheme of a rendered block: task markers,
/// footnote references and destined links/images override the block's
/// body style; header table cells use `"table_header"`.
fn grapheme_render_style(
    block: &Block,
    index: usize,
    grapheme: &str,
    source: Option<SourceRange>,
    body_style: &str,
    task_style: Option<&str>,
) -> String {
    if is_task_marker_grapheme(block, index, grapheme, task_style) {
        return task_style
            .expect("checked by is_task_marker_grapheme")
            .to_owned();
    }
    if let Some(source) = source {
        for span in &block.inlines {
            if span.source.start <= source.start && source.end <= span.source.end {
                match span.kind {
                    InlineKind::FootnoteReference => return "footnote".to_owned(),
                    InlineKind::Link | InlineKind::Image if span.destination.is_some() => {
                        return "link".to_owned();
                    }
                    _ => {}
                }
            }
        }
    }
    if block.table_cell.is_some_and(|info| info.header) {
        return "table_header".to_owned();
    }
    body_style.to_owned()
}

/// Padding applied to a rendered table-cell line to reach its column width.
#[derive(Debug, Clone, Copy)]
struct TablePad {
    width: usize,
    align: TableAlign,
}

/// Pads a single-line rendered table cell to its column width.
///
/// Synthetic padding spaces get zero-length sources at the cell's source
/// start, following the prefix/synthetic-space convention elsewhere in
/// layout. Multi-line (wrapped) cells and columns wider than the
/// terminal keep their unpadded lines.
fn pad_table_lines(
    mut lines: Vec<Line>,
    block: &Block,
    pad: TablePad,
    body_style: &str,
    terminal_width: usize,
) -> Vec<Line> {
    if lines.len() != 1 || pad.width > terminal_width {
        return lines;
    }
    let display_width: usize = lines[0].text().graphemes(true).map(grapheme_width).sum();
    let Some(amount) = pad.width.checked_sub(display_width) else {
        return lines;
    };
    if amount == 0 {
        return lines;
    }
    let (left, right) = match pad.align {
        TableAlign::Right => (amount, 0),
        TableAlign::Center => (amount / 2, amount - amount / 2),
        TableAlign::Left | TableAlign::None => (0, amount),
    };
    let line = &mut lines[0];
    if right > 0 {
        line.spans.push(point_span(
            &" ".repeat(right),
            body_style,
            block.source.start,
        ));
    }
    if left > 0 {
        line.spans.insert(
            0,
            point_span(&" ".repeat(left), body_style, block.source.start),
        );
    }
    lines
}

fn rendered_lines(
    block: &Block,
    opts: LayoutOptions,
    table_column_width: Option<usize>,
) -> Vec<Line> {
    let width = opts.width.max(1);
    let (prefix, style) = match &block.kind {
        BlockKind::Heading { level } => (
            "#".repeat((*level).clamp(1, 6) as usize) + " ",
            style_name(&block.kind),
        ),
        BlockKind::BlockQuote { .. } => ("> ".to_owned(), style_name(&block.kind)),
        BlockKind::ListItem { prefix } => (prefix.clone(), "list_marker".to_owned()),
        kind => (String::new(), style_name(kind)),
    };
    // Header table cells render with "table_header" (revealed source
    // lines keep the plain "table" style via `style_name`).
    let header_style;
    let body_style = if block.table_cell.is_some_and(|info| info.header) {
        header_style = "table_header".to_owned();
        &header_style
    } else if matches!(block.kind, BlockKind::ListItem { .. }) {
        "text"
    } else {
        &style
    };
    let task_style = task_marker_style(block);
    let table_pad = table_column_width.map(|width| TablePad {
        width,
        align: block.table_cell.map(|info| info.align).unwrap_or_default(),
    });
    let prefix_width: usize = prefix.graphemes(true).map(grapheme_width).sum();
    // Continuation-line indent: derived from `list_depth` (two cells per
    // nesting level beyond the first, plus the marker width) rather than
    // by measuring the prefix string's indentation. For pulldown-built
    // prefixes (`"  ".repeat(depth-1)` + marker) this is exactly the
    // old `prefix_width`, so existing outputs are unchanged; blocks
    // without a recorded depth (headings, hand-built items) keep the
    // measured prefix width.
    let continuation_width =
        if matches!(block.kind, BlockKind::ListItem { .. }) && block.list_depth >= 1 {
            let marker_width: usize = prefix
                .trim_start_matches(' ')
                .graphemes(true)
                .map(grapheme_width)
                .sum();
            2 * usize::from(block.list_depth - 1) + marker_width
        } else {
            prefix_width
        };

    // Tokenize into words with their per-grapheme sources and styles.
    // Whitespace graphemes are dropped (words are rejoined with single
    // spaces exactly as before), but the style of the first whitespace
    // grapheme after a word is kept as the joining space's style so a
    // styled run crossing a space (link text, the `[ ]` task marker)
    // stays styled across the rejoined space.
    let mut words: Vec<Word> = Vec::new();
    let mut current = Word::default();
    let mut pending_sep_style: Option<String> = None;
    let mut current_leading: Option<String> = None;
    for (i, grapheme) in block.text.graphemes(true).enumerate() {
        let source = block.grapheme_sources.get(i).copied();
        let grapheme_style =
            grapheme_render_style(block, i, grapheme, source, body_style, task_style);
        if grapheme == " "
            || grapheme == "\n"
            || grapheme == "\r\n"
            || grapheme == "\r"
            || grapheme == "\t"
        {
            if !current.text.is_empty() {
                current.leading_space_style = current_leading.take();
                words.push(std::mem::take(&mut current));
                pending_sep_style = Some(grapheme_style);
            }
            continue;
        }
        if current.text.is_empty() {
            current_leading = pending_sep_style.take();
        }
        current.width += grapheme_width(grapheme);
        current.text.push_str(grapheme);
        current.styles.push(grapheme_style);
        if let Some(source) = source {
            current.sources.push(source);
        }
    }
    if !current.text.is_empty() {
        current.leading_space_style = current_leading.take();
        words.push(current);
    }

    if words.is_empty() {
        let lines = vec![Line::with_spans(vec![point_span(
            &prefix,
            &style,
            block.source.start,
        )])];
        return match table_pad {
            Some(pad) => pad_table_lines(lines, block, pad, body_style, width),
            None => lines,
        };
    }

    let mut lines: Vec<Line> = Vec::new();
    let mut line_words: Vec<&Word> = Vec::new();
    let mut line_width = prefix_width;
    let mut first_line = true;

    let flush = |lines: &mut Vec<Line>,
                 line_words: &[&Word],
                 first: bool,
                 block_start: usize,
                 prefix: &str,
                 style: &str,
                 body_style: &str,
                 continuation_width: usize,
                 tab_width: usize| {
        let mut spans = Vec::new();
        if first {
            if !prefix.is_empty() {
                spans.push(point_span(prefix, style, block_start));
            }
        } else if continuation_width > 0 {
            spans.push(point_span(
                &" ".repeat(continuation_width),
                style,
                block_start,
            ));
        }
        // Group consecutive graphemes of equal style; for unstyled body
        // text this reproduces the previous single body span exactly
        // (same text, same per-grapheme sources, same synthetic joining
        // spaces pointing at the following word's first source).
        let mut styled: Vec<StyledGrapheme> = Vec::new();
        for (i, word) in line_words.iter().enumerate() {
            if i > 0 {
                let at = word.sources.first().map_or(block_start, |s| s.start);
                styled.push(StyledGrapheme {
                    text: " ".to_owned(),
                    style: word
                        .leading_space_style
                        .clone()
                        .unwrap_or_else(|| body_style.to_owned()),
                    source: SourceRange::point(at),
                });
            }
            for (gi, grapheme) in word.text.graphemes(true).enumerate() {
                styled.push(StyledGrapheme {
                    text: grapheme.to_owned(),
                    style: word
                        .styles
                        .get(gi)
                        .cloned()
                        .unwrap_or_else(|| body_style.to_owned()),
                    source: word
                        .sources
                        .get(gi)
                        .copied()
                        .unwrap_or(SourceRange::point(block_start)),
                });
            }
        }
        spans.extend(spans_from_styled(styled, tab_width, body_style));
        lines.push(Line::with_spans(spans));
    };

    // Pre-split words wider than a full line into grapheme chunks so the
    // greedy pass below never needs hard-wrapping mid-line.
    let avail_full = width
        .saturating_sub(prefix_width.max(continuation_width))
        .max(1);
    let mut chunks: Vec<Word> = Vec::new();
    for word in words {
        if word.width <= avail_full {
            chunks.push(word);
            continue;
        }
        let graphemes: Vec<&str> = word.text.graphemes(true).collect();
        // Only the first chunk carries the word's joining-space style.
        let mut chunk = Word {
            leading_space_style: word.leading_space_style.clone(),
            ..Default::default()
        };
        for (i, grapheme) in graphemes.iter().enumerate() {
            let gw = grapheme_width(grapheme);
            if chunk.width + gw > avail_full && !chunk.text.is_empty() {
                chunk.leading_space_style = None;
                chunks.push(std::mem::take(&mut chunk));
            }
            chunk.width += gw;
            chunk.text.push_str(grapheme);
            if let Some(style) = word.styles.get(i) {
                chunk.styles.push(style.clone());
            }
            if let Some(source) = word.sources.get(i) {
                chunk.sources.push(*source);
            }
        }
        if !chunk.text.is_empty() {
            chunks.push(chunk);
        }
    }

    for word in &chunks {
        let needed = if line_words.is_empty() {
            word.width
        } else {
            word.width + 1
        };
        if !line_words.is_empty() && line_width + needed > width {
            flush(
                &mut lines,
                &line_words,
                first_line,
                block.source.start,
                &prefix,
                &style,
                body_style,
                continuation_width,
                opts.tab_width,
            );
            first_line = false;
            line_words.clear();
            line_width = continuation_width;
        }
        line_width += needed;
        line_words.push(word);
    }
    flush(
        &mut lines,
        &line_words,
        first_line,
        block.source.start,
        &prefix,
        &style,
        body_style,
        continuation_width,
        opts.tab_width,
    );
    match table_pad {
        Some(pad) => pad_table_lines(lines, block, pad, body_style, width),
        None => lines,
    }
}

/// Lays out `document` for `width` columns with no cursor reveal.
#[must_use]
pub fn layout_simple(document: &Document, source: &str, width: usize) -> RenderModel {
    layout(document, source, None, LayoutOptions::new(width))
}

/// Revision of a freshly laid-out model (convenience for callers/tests).
#[must_use]
pub fn model_revision(model: &RenderModel) -> Revision {
    model.revision
}

#[cfg(test)]
mod tests {
    use super::*;
    use tide_buffer_api::TextBuffer;
    use tide_buffer_crop::CropBuffer;
    use tide_markdown_api::MarkdownParser;
    use tide_markdown_pulldown::PulldownParser;
    use tide_types::Revision;

    fn lay(source: &str, cursor: Option<usize>, width: usize) -> RenderModel {
        lay_with(source, cursor, width, None, None)
    }

    fn lay_with(
        source: &str,
        cursor: Option<usize>,
        width: usize,
        selection: Option<SourceRange>,
        highlighter: Option<&dyn SyntaxHighlighter>,
    ) -> RenderModel {
        let buf = CropBuffer::from_text(source);
        let text = buf.text();
        let doc = PulldownParser::new()
            .parse(&text, buf.revision())
            .expect("parse");
        let mut opts = LayoutOptions::new(width);
        opts.selection = selection;
        layout_with_syntax(&doc, &text, cursor, opts, highlighter)
    }

    fn lay_with_tab(
        source: &str,
        cursor: Option<usize>,
        width: usize,
        tab_width: usize,
    ) -> RenderModel {
        let buf = CropBuffer::from_text(source);
        let text = buf.text();
        let doc = PulldownParser::new()
            .parse(&text, buf.revision())
            .expect("parse");
        let mut opts = LayoutOptions::new(width);
        opts.tab_width = tab_width;
        layout_with_syntax(&doc, &text, cursor, opts, None)
    }

    fn spans_with_style<'a>(model: &'a RenderModel, style: &str) -> Vec<&'a Span> {
        model
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .filter(|span| span.style == style)
            .collect()
    }

    fn byte_ranges(start: usize, text: &str) -> Vec<SourceRange> {
        let mut ranges = Vec::new();
        let mut offset = start;
        for grapheme in text.graphemes(true) {
            ranges.push(SourceRange {
                start: offset,
                end: offset + grapheme.len(),
            });
            offset += grapheme.len();
        }
        ranges
    }

    #[test]
    fn rendered_hides_markup_and_wraps() {
        let model = lay("Hello **brave** new world of markdown", None, 12);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert!(texts.iter().all(|t| !t.contains("**")), "{texts:?}");
        assert!(texts.iter().all(|t| t.chars().count() <= 12), "{texts:?}");
        assert!(texts.concat().contains("brave"));
    }

    #[test]
    fn cursor_reveals_source() {
        let source = "Hello **brave** world";
        let model = lay(source, Some(8), 40); // cursor inside the bold span
        let joined = model
            .lines
            .iter()
            .map(|l| l.text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("**brave**"), "revealed: {joined:?}");
    }

    #[test]
    fn heading_prefix_and_code_fence() {
        let src = "## Head\n\n```rust\nlet x = 1;\n```";
        let model = lay(src, None, 40);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert!(texts.iter().any(|t| t == "## Head"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "let x = 1;"), "{texts:?}");
        assert!(texts.iter().all(|t| !t.starts_with("```")), "{texts:?}");

        let revealed = lay(src, Some(src.find("let x").expect("code offset")), 40);
        let rtexts: Vec<String> = revealed.lines.iter().map(|l| l.text()).collect();
        assert!(rtexts.iter().any(|t| t == "```rust"), "{rtexts:?}");
    }

    #[test]
    fn selection_splits_span_with_exact_text_and_sources() {
        assert_eq!(LayoutOptions::new(40).selection, None);

        let source = "Hello brave world";
        let start = source.find("brave").expect("brave offset");
        let selection = SourceRange {
            start,
            end: start + "brave".len(),
        };
        let model = lay_with(source, None, 40, Some(selection), None);

        // Display text is unchanged; only styles split.
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert_eq!(texts, vec!["Hello brave world".to_owned()]);

        let selected = spans_with_style(&model, "selection");
        assert_eq!(selected.len(), 1, "model: {model:?}");
        assert_eq!(selected[0].text, "brave");
        assert_eq!(
            selected[0].grapheme_sources,
            byte_ranges(start, "brave"),
            "selection span must keep per-grapheme sources"
        );

        // Neighbouring graphemes keep the paragraph style.
        let line_texts: Vec<&str> = model.lines[0]
            .spans
            .iter()
            .map(|s| s.text.as_str())
            .collect();
        assert_eq!(line_texts, ["Hello ", "brave", " world"]);
    }

    #[test]
    fn selection_applies_to_revealed_source_lines() {
        let source = "Hello **brave** world";
        let start = source.find("brave").expect("brave offset");
        let selection = SourceRange {
            start,
            end: start + "brave".len(),
        };
        // Cursor inside the bold span reveals the raw source line.
        let model = lay_with(source, Some(start + 1), 40, Some(selection), None);
        let joined = model
            .lines
            .iter()
            .map(|l| l.text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("**brave**"), "revealed: {joined:?}");

        let selected = spans_with_style(&model, "selection");
        assert_eq!(selected.len(), 1, "model: {model:?}");
        assert_eq!(selected[0].text, "brave");
        assert_eq!(selected[0].grapheme_sources, byte_ranges(start, "brave"));
    }

    const CODE_SOURCE: &str = "```rust\nfn main() {}\n```";

    #[test]
    fn syntax_keyword_span_covers_exact_graphemes() {
        let highlighter = tide_syntax_syntect::SyntectHighlighter::new();
        let model = lay_with(CODE_SOURCE, None, 40, None, Some(&highlighter));
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert!(texts.iter().any(|t| t == "fn main() {}"), "{texts:?}");
        assert!(
            spans_with_style(&model, "code").is_empty(),
            "highlighted code must not keep the plain code style: {model:?}"
        );

        let start = CODE_SOURCE.find("fn main").expect("fn offset");
        let keywords: Vec<&Span> = spans_with_style(&model, "keyword")
            .into_iter()
            .filter(|span| span.text == "fn")
            .collect();
        assert_eq!(keywords.len(), 1, "model: {model:?}");
        assert_eq!(keywords[0].grapheme_sources, byte_ranges(start, "fn"));
    }

    #[test]
    fn no_highlighter_falls_back_to_code_style() {
        let model = lay_with(CODE_SOURCE, None, 40, None, None);
        let code_spans = spans_with_style(&model, "code");
        assert_eq!(code_spans.len(), 1, "model: {model:?}");
        assert_eq!(code_spans[0].text, "fn main() {}");
        let start = CODE_SOURCE.find("fn main").expect("fn offset");
        assert_eq!(
            code_spans[0].grapheme_sources,
            byte_ranges(start, "fn main() {}")
        );
        assert!(spans_with_style(&model, "keyword").is_empty());
    }

    #[test]
    fn revealed_fence_stays_source_while_content_is_highlighted() {
        let highlighter = tide_syntax_syntect::SyntectHighlighter::new();
        let fn_start = CODE_SOURCE.find("fn main").expect("fn offset");
        let model = lay_with(
            CODE_SOURCE,
            Some(fn_start + 1),
            40,
            None,
            Some(&highlighter),
        );
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert!(texts.iter().any(|t| t == "```rust"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "```"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "fn main() {}"), "{texts:?}");

        for fence in ["```rust", "```"] {
            let line = model
                .lines
                .iter()
                .find(|l| l.text() == fence)
                .unwrap_or_else(|| panic!("fence line {fence:?} in {texts:?}"));
            assert!(
                line.spans.iter().all(|s| s.style == "source"),
                "fence {fence:?} must stay source-styled: {line:?}"
            );
        }

        let keywords: Vec<&Span> = spans_with_style(&model, "keyword")
            .into_iter()
            .filter(|span| span.text == "fn")
            .collect();
        assert_eq!(keywords.len(), 1, "model: {model:?}");
        assert_eq!(keywords[0].grapheme_sources, byte_ranges(fn_start, "fn"));
    }

    #[test]
    fn selection_overrides_syntax_style() {
        let highlighter = tide_syntax_syntect::SyntectHighlighter::new();
        let start = CODE_SOURCE.find("fn main").expect("fn offset");
        let selection = SourceRange {
            start,
            end: start + 2,
        };
        let model = lay_with(CODE_SOURCE, None, 40, Some(selection), Some(&highlighter));

        let selected = spans_with_style(&model, "selection");
        assert_eq!(selected.len(), 1, "model: {model:?}");
        assert_eq!(selected[0].text, "fn");
        assert_eq!(selected[0].grapheme_sources, byte_ranges(start, "fn"));
        assert!(
            spans_with_style(&model, "keyword")
                .iter()
                .all(|span| span.text != "fn"),
            "selected keyword graphemes must not keep the keyword style: {model:?}"
        );
    }

    #[test]
    fn crlf_revealed_source_lines_keep_exact_offsets() {
        let source = "Hello **brave**\r\nsecond line";
        let model = lay(source, Some(8), 40);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert_eq!(texts, vec!["Hello **brave**", "second line"], "{texts:?}");
        let second_start = source.find("second").expect("second offset");
        let first_source = model.lines[1].spans[0].grapheme_sources[0];
        assert_eq!(
            first_source,
            SourceRange {
                start: second_start,
                end: second_start + 1,
            },
            "second visual line must not drift by the CR byte"
        );
    }

    #[test]
    fn crlf_code_block_lines_drop_cr() {
        let source = "```\r\nlet x = 1;\r\n```";
        let model = lay(source, None, 40);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert!(texts.iter().any(|t| t == "let x = 1;"), "{texts:?}");
        assert!(texts.iter().all(|t| !t.contains('\r')), "{texts:?}");
    }

    fn parse_doc(source: &str, revision: Revision) -> tide_document::Document {
        PulldownParser::new()
            .parse(source, revision)
            .expect("parse")
    }

    /// Asserts a cached call equals the direct `layout_with_syntax`
    /// result for the same inputs, and returns the cached model.
    fn cached_model(
        cache: &mut LayoutCache,
        document: &tide_document::Document,
        source: &str,
        cursor: Option<usize>,
        opts: LayoutOptions,
        highlighter: Option<&dyn SyntaxHighlighter>,
        syntax_epoch: u64,
    ) -> RenderModel {
        let cached = cache.layout_cached(document, source, cursor, opts, highlighter, syntax_epoch);
        let direct = layout_with_syntax(document, source, cursor, opts, highlighter);
        assert_eq!(cached, direct);
        cached
    }

    fn assert_counters(cache: &LayoutCache, hits: u64, misses: u64, entries: usize) {
        assert_eq!(
            cache.stats(),
            CacheStats {
                hits,
                misses,
                entries,
            }
        );
    }

    #[test]
    fn cache_identical_inputs_hit_and_match_direct_layout() {
        let source = "Hello **brave** world";
        let doc = parse_doc(source, Revision::INITIAL);
        let opts = LayoutOptions::new(40);
        let mut cache = LayoutCache::new();
        assert_eq!(cache.capacity(), DEFAULT_LAYOUT_CACHE_CAPACITY);
        assert_counters(&cache, 0, 0, 0);

        let _ = cached_model(&mut cache, &doc, source, Some(8), opts, None, 0);
        assert_counters(&cache, 0, 1, 1);
        let _ = cached_model(&mut cache, &doc, source, Some(8), opts, None, 0);
        assert_counters(&cache, 1, 1, 1);

        // The no-syntax convenience (epoch 0) hits the same entry.
        let via_helper = cache.layout_cached_without_syntax(&doc, source, Some(8), opts);
        assert_eq!(via_helper, layout(&doc, source, Some(8), opts));
        assert_counters(&cache, 2, 1, 1);
    }

    #[test]
    fn cache_any_key_change_misses_and_recomputes() {
        let source = "Hello **brave** world\n\n```rust\nfn main() {}\n```";
        let doc = parse_doc(source, Revision::INITIAL);
        let base = LayoutOptions::new(40);
        let brave = source.find("brave").expect("brave offset");
        let selection = SourceRange {
            start: brave,
            end: brave + "brave".len(),
        };
        let highlighter = tide_syntax_syntect::SyntectHighlighter::new();
        let mut cache = LayoutCache::new();

        // Base inputs: miss, then hit.
        let _ = cached_model(&mut cache, &doc, source, None, base, None, 0);
        assert_counters(&cache, 0, 1, 1);
        let _ = cached_model(&mut cache, &doc, source, None, base, None, 0);
        assert_counters(&cache, 1, 1, 1);

        // Width change.
        let _ = cached_model(
            &mut cache,
            &doc,
            source,
            None,
            LayoutOptions::new(20),
            None,
            0,
        );
        assert_counters(&cache, 1, 2, 2);

        // Cursor change (reveals the bold source, changing output).
        let _ = cached_model(&mut cache, &doc, source, Some(8), base, None, 0);
        assert_counters(&cache, 1, 3, 3);

        // Selection change.
        let mut with_selection = base;
        with_selection.selection = Some(selection);
        let _ = cached_model(&mut cache, &doc, source, None, with_selection, None, 0);
        assert_counters(&cache, 1, 4, 4);

        // Tab-width change.
        let mut wide_tabs = base;
        wide_tabs.tab_width = 8;
        let _ = cached_model(&mut cache, &doc, source, None, wide_tabs, None, 0);
        assert_counters(&cache, 1, 5, 4);

        // Source change (and its document), everything else at base.
        let other_source = "Hello brave new world";
        let other_doc = parse_doc(other_source, Revision::INITIAL);
        let _ = cached_model(&mut cache, &other_doc, other_source, None, base, None, 0);
        assert_counters(&cache, 1, 6, 4);

        // Revision change only: same source, same blocks.
        let rev_doc = parse_doc(source, Revision(9));
        let revised = cached_model(&mut cache, &rev_doc, source, None, base, None, 0);
        assert_eq!(revised.revision, Revision(9));
        assert_counters(&cache, 1, 7, 4);

        // Syntax presence + epoch: highlighting the code block.
        let _ = cached_model(&mut cache, &doc, source, None, base, Some(&highlighter), 1);
        assert_counters(&cache, 1, 8, 4);

        // Epoch bump alone must miss even though output is unchanged.
        let _ = cached_model(&mut cache, &doc, source, None, base, Some(&highlighter), 2);
        assert_counters(&cache, 1, 9, 4);

        // Presence toggle at the same epoch must also miss.
        let _ = cached_model(&mut cache, &doc, source, None, base, None, 2);
        assert_counters(&cache, 1, 10, 4);
    }

    #[test]
    fn cache_changed_document_with_same_source_and_revision_misses() {
        let source = "Hello world";
        let mut doc = parse_doc(source, Revision::INITIAL);
        doc.blocks[0].text = "Hello wurld".to_owned();
        let opts = LayoutOptions::new(40);
        let mut cache = LayoutCache::new();

        let _ = cached_model(&mut cache, &doc, source, None, opts, None, 0);
        let _ = cached_model(&mut cache, &doc, source, None, opts, None, 0);
        assert_counters(&cache, 1, 1, 1);

        // Same source/revision/block count, different block text:
        // the document fingerprint must force a recompute.
        let original = parse_doc(source, Revision::INITIAL);
        let restored = cached_model(&mut cache, &original, source, None, opts, None, 0);
        assert_counters(&cache, 1, 2, 2);
        let joined = restored
            .lines
            .iter()
            .map(|line| line.text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("Hello world"), "restored: {joined:?}");
    }

    #[test]
    fn cache_evicts_least_recently_used_past_capacity() {
        let source = "Hello brave world";
        let doc = parse_doc(source, Revision::INITIAL);
        let mut cache = LayoutCache::with_capacity(2);
        assert_eq!(cache.capacity(), 2);
        let at = |width: usize| LayoutOptions::new(width);

        let _ = cached_model(&mut cache, &doc, source, None, at(40), None, 0);
        let _ = cached_model(&mut cache, &doc, source, None, at(41), None, 0);
        // Touching width 40 makes width 41 the LRU entry.
        let _ = cached_model(&mut cache, &doc, source, None, at(40), None, 0);
        assert_counters(&cache, 1, 2, 2);

        // Inserting width 42 evicts width 41, not the just-touched 40.
        let _ = cached_model(&mut cache, &doc, source, None, at(42), None, 0);
        assert_counters(&cache, 1, 3, 2);
        let _ = cached_model(&mut cache, &doc, source, None, at(40), None, 0);
        assert_counters(&cache, 2, 3, 2);
        let _ = cached_model(&mut cache, &doc, source, None, at(41), None, 0);
        assert_counters(&cache, 2, 4, 2);
    }

    #[test]
    fn cache_clear_resets_entries_and_counters() {
        let source = "Hello world";
        let doc = parse_doc(source, Revision::INITIAL);
        let opts = LayoutOptions::new(40);
        let mut cache = LayoutCache::new();

        let _ = cached_model(&mut cache, &doc, source, None, opts, None, 0);
        let _ = cached_model(&mut cache, &doc, source, None, opts, None, 0);
        assert_counters(&cache, 1, 1, 1);

        cache.clear();
        assert_counters(&cache, 0, 0, 0);
        assert_eq!(cache.capacity(), DEFAULT_LAYOUT_CACHE_CAPACITY);

        let _ = cached_model(&mut cache, &doc, source, None, opts, None, 0);
        assert_counters(&cache, 0, 1, 1);
    }

    #[test]
    fn cache_with_zero_capacity_never_stores() {
        let source = "Hello world";
        let doc = parse_doc(source, Revision::INITIAL);
        let opts = LayoutOptions::new(40);
        let mut cache = LayoutCache::with_capacity(0);

        let _ = cached_model(&mut cache, &doc, source, None, opts, None, 0);
        let _ = cached_model(&mut cache, &doc, source, None, opts, None, 0);
        assert_counters(&cache, 0, 2, 0);
    }

    #[test]
    fn revision_is_tagged() {
        let model = lay("# T", None, 10);
        assert_eq!(model.revision, Revision::INITIAL);
    }

    #[test]
    fn link_and_image_spans_use_link_style() {
        let source = "See [example](https://example.com) and ![alt](img.png) end";
        let model = lay(source, None, 80);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert_eq!(texts, vec!["See example and alt end".to_owned()]);

        let links = spans_with_style(&model, "link");
        let link_texts: Vec<&str> = links.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(link_texts, ["example", "alt"]);
        let example = source.find("example").expect("example offset");
        assert_eq!(links[0].grapheme_sources, byte_ranges(example, "example"));

        // Unrelated body text keeps the paragraph style.
        assert!(!spans_with_style(&model, "text").is_empty());
    }

    #[test]
    fn footnote_reference_kind_style_and_definition_label() {
        let source = "Text[^n].\n\n[^n]: note\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let span = doc.blocks[0]
            .inlines
            .iter()
            .find(|span| span.kind == InlineKind::FootnoteReference)
            .unwrap_or_else(|| panic!("spans: {:?}", doc.blocks[0].inlines));
        assert_eq!(span.text, "n");
        assert_eq!(span.label.as_deref(), Some("n"));
        assert_eq!(span.destination, None);
        let ref_start = source.find("[^n]").expect("reference offset");
        assert_eq!(
            span.source,
            SourceRange {
                start: ref_start,
                end: ref_start + "[^n]".len(),
            }
        );
        let definition = doc
            .blocks
            .iter()
            .find(|block| block.text.contains("note"))
            .unwrap_or_else(|| panic!("blocks: {:?}", doc.blocks));
        assert_eq!(definition.footnote_label.as_deref(), Some("n"));
        assert_eq!(doc.blocks[0].footnote_label, None);

        let model = layout(&doc, source, None, LayoutOptions::new(80));
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert_eq!(texts[0], "Textn.");
        let footnotes = spans_with_style(&model, "footnote");
        assert_eq!(footnotes.len(), 1, "model: {model:?}");
        assert_eq!(footnotes[0].text, "n");
        // The label grapheme keeps the whole `[^n]` source range.
        assert_eq!(
            footnotes[0].grapheme_sources,
            vec![SourceRange {
                start: ref_start,
                end: ref_start + "[^n]".len(),
            }]
        );
    }

    #[test]
    fn task_marker_styles_checked_and_unchecked() {
        let source = "- [x] done\n- [ ] todo\n- plain\n";
        let model = lay(source, None, 80);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert_eq!(
            texts,
            vec![
                "- [x] done".to_owned(),
                String::new(),
                "- [ ] todo".to_owned(),
                String::new(),
                "- plain".to_owned(),
            ]
        );

        let checked = spans_with_style(&model, "task_checked");
        assert_eq!(checked.len(), 1, "model: {model:?}");
        assert_eq!(checked[0].text, "[x] ");
        assert_eq!(checked[0].grapheme_sources.len(), 4);
        // Marker graphemes keep their per-grapheme checkbox sources.
        let x_range = checked[0].grapheme_sources[1];
        assert_eq!(&source[x_range.start..x_range.end], "x");
        let bracket_range = checked[0].grapheme_sources[0];
        assert_eq!(&source[bracket_range.start..bracket_range.end], "[");

        let unchecked = spans_with_style(&model, "task_unchecked");
        assert_eq!(unchecked.len(), 1, "model: {model:?}");
        assert_eq!(unchecked[0].text, "[ ] ");
        assert_eq!(unchecked[0].grapheme_sources.len(), 4);
    }

    #[test]
    fn table_header_style_and_alignment_padding_preserve_sources() {
        let source = "| Name | Age |\n|:-----|----:|\n| Bo | 7 |\n| Alexander | 123 |\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let model = layout(&doc, source, None, LayoutOptions::new(80));
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        // Column 0 width 9 ("Alexander"), column 1 width 3 ("Age"/"123");
        // blocks keep the existing blank separator lines.
        assert_eq!(
            texts,
            vec![
                "Name     ".to_owned(),
                String::new(),
                "Age".to_owned(),
                String::new(),
                "Bo       ".to_owned(),
                String::new(),
                "  7".to_owned(),
                String::new(),
                "Alexander".to_owned(),
                String::new(),
                "123".to_owned(),
            ]
        );

        // Header cells (only) carry the table_header style.
        let header_texts: Vec<String> = spans_with_style(&model, "table_header")
            .iter()
            .map(|span| span.text.clone())
            .collect();
        assert!(
            header_texts.iter().any(|t| t.trim() == "Name"),
            "{header_texts:?}"
        );
        assert!(
            header_texts.iter().any(|t| t.trim() == "Age"),
            "{header_texts:?}"
        );
        assert!(
            header_texts
                .iter()
                .all(|t| !t.contains("Bo") && !t.contains("123")),
            "{header_texts:?}"
        );

        // Right-aligned "7": synthetic left padding points (zero-length)
        // at the cell's source start; the digit keeps its exact source.
        let seven_block = doc
            .blocks
            .iter()
            .find(|block| {
                block.text == "7"
                    && block
                        .table_cell
                        .is_some_and(|info| info.column == 1 && !info.header)
            })
            .expect("seven cell");
        let seven_line = model
            .lines
            .iter()
            .find(|line| line.text() == "  7")
            .expect("seven line");
        assert_eq!(seven_line.spans.len(), 2, "{seven_line:?}");
        assert_eq!(seven_line.spans[0].text, "  ");
        assert_eq!(
            seven_line.spans[0].grapheme_sources,
            vec![
                SourceRange::point(seven_block.source.start),
                SourceRange::point(seven_block.source.start),
            ]
        );
        assert_eq!(seven_line.spans[1].text, "7");
        let seven_pos = source.find('7').expect("seven offset");
        assert_eq!(
            seven_line.spans[1].grapheme_sources,
            byte_ranges(seven_pos, "7")
        );
    }

    #[test]
    fn table_center_alignment_splits_padding() {
        let source = "| H |\n|:-:|\n| a |\n| abcd |\n";
        let model = lay(source, None, 80);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        // Column width 4 ("abcd"); centering splits padding
        // left = amount / 2, right = the remainder.
        assert_eq!(
            texts,
            vec![
                " H  ".to_owned(),
                String::new(),
                " a  ".to_owned(),
                String::new(),
                "abcd".to_owned(),
            ]
        );
    }

    #[test]
    fn list_depth_continuation_indent_matches_nested_fixture() {
        let source = "- aaaa bbbb cccc\n  - dddd eeee ffff\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let depths: Vec<u8> = doc.blocks.iter().map(|b| b.list_depth).collect();
        assert_eq!(depths, [1, 2]);

        let model = layout(&doc, source, None, LayoutOptions::new(10));
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        // Depth-1 continuation is the marker width (2), depth-2 is the
        // marker plus one nesting level (4) — exactly the pre-existing
        // prefix-measured indents for this fixture.
        assert_eq!(
            texts,
            vec![
                "- aaaa".to_owned(),
                "  bbbb".to_owned(),
                "  cccc".to_owned(),
                String::new(),
                "  - dddd".to_owned(),
                "    eeee".to_owned(),
                "    ffff".to_owned(),
            ]
        );
    }

    #[test]
    fn tab_width_one_and_eight_expand_code_lines() {
        let source = "```\n\tlet x;\n```";
        let tab_at = source.find('\t').expect("tab offset");
        let tab_range = SourceRange {
            start: tab_at,
            end: tab_at + 1,
        };

        // Rendered code lines (no cursor): tabs expand to tab_width
        // spaces, every space keeping the tab's own source range.
        for (tab_width, expected) in [(1_usize, " let x;"), (8, "        let x;")] {
            let model = lay_with_tab(source, None, 40, tab_width);
            let line = model
                .lines
                .iter()
                .find(|l| l.text() == expected)
                .unwrap_or_else(|| panic!("tab_width {tab_width}: {model:?}"));
            assert_eq!(line.spans.len(), 1, "tab_width {tab_width}: {line:?}");
            assert_eq!(line.spans[0].grapheme_sources.len(), expected.len());
            for source_range in &line.spans[0].grapheme_sources[..tab_width] {
                assert_eq!(
                    *source_range, tab_range,
                    "expanded spaces keep the tab source"
                );
            }
            let let_at = source.find("let").expect("let offset");
            assert_eq!(
                line.spans[0].grapheme_sources[tab_width],
                SourceRange {
                    start: let_at,
                    end: let_at + 1
                }
            );
        }

        // Revealed (cursor inside the fence) uses the same expansion.
        let let_at = source.find("let").expect("let offset");
        let revealed = lay_with_tab(source, Some(let_at), 40, 8);
        let texts: Vec<String> = revealed.lines.iter().map(|l| l.text()).collect();
        assert!(texts.iter().any(|t| t == "        let x;"), "{texts:?}");
        let line = revealed
            .lines
            .iter()
            .find(|l| l.text() == "        let x;")
            .expect("revealed tab line");
        assert!(
            line.spans[0].grapheme_sources[..8]
                .iter()
                .all(|r| *r == tab_range),
            "revealed expansion duplicates the tab source: {line:?}"
        );
    }

    #[test]
    fn cursor_at_block_boundaries_reveals_only_that_block() {
        let source = "one **a**\n\ntwo **b**";
        let joined = |model: &RenderModel| {
            model
                .lines
                .iter()
                .map(|l| l.text())
                .collect::<Vec<_>>()
                .join("\n")
        };

        // Cursor at the first byte of the document reveals block one only.
        let model = lay(source, Some(0), 40);
        let text = joined(&model);
        assert!(text.contains("**a**"), "first block revealed: {text:?}");
        assert!(
            !text.contains("**b**"),
            "second block stays rendered: {text:?}"
        );

        // Cursor exactly at the first byte of the second block reveals
        // only that block; its grapheme sources stay exact.
        let two_start = source.find("two").expect("second block start");
        let model = lay(source, Some(two_start), 40);
        let text = joined(&model);
        assert!(text.contains("**b**"), "second block revealed: {text:?}");
        assert!(
            !text.contains("**a**"),
            "first block stays rendered: {text:?}"
        );
        assert!(
            model.lines.iter().any(|l| l.text() == "one a"),
            "rendered first block"
        );
        let revealed_line = model
            .lines
            .iter()
            .find(|l| l.text() == "two **b**")
            .expect("revealed second block line");
        assert_eq!(
            revealed_line
                .spans
                .iter()
                .flat_map(|s| s.grapheme_sources.iter())
                .copied()
                .collect::<Vec<_>>(),
            byte_ranges(two_start, "two **b**"),
            "revealed sources must not drift at the block boundary"
        );

        // Cursor at EOF (the exclusive end of the last block) still
        // counts as inside that block (SourceRange::contains is
        // end-inclusive), so the last block stays revealed.
        let model = lay(source, Some(source.len()), 40);
        let text = joined(&model);
        assert!(
            text.contains("**b**"),
            "EOF cursor reveals last block: {text:?}"
        );
        assert!(!text.contains("**a**"));
    }

    #[test]
    fn selection_splits_inside_syntax_span() {
        let highlighter = tide_syntax_syntect::SyntectHighlighter::new();
        let start = CODE_SOURCE.find("fn main").expect("fn offset");

        // Selecting only the first grapheme of the keyword span splits
        // it: "f" is selection-styled, the remaining "n" keeps keyword.
        let selection = SourceRange {
            start,
            end: start + 1,
        };
        let model = lay_with(CODE_SOURCE, None, 40, Some(selection), Some(&highlighter));
        let selected = spans_with_style(&model, "selection");
        assert_eq!(selected.len(), 1, "{model:?}");
        assert_eq!(selected[0].text, "f");
        assert_eq!(selected[0].grapheme_sources, byte_ranges(start, "f"));
        let keywords: Vec<&Span> = spans_with_style(&model, "keyword")
            .into_iter()
            .filter(|span| span.text == "n")
            .collect();
        assert_eq!(keywords.len(), 1, "{model:?}");
        assert_eq!(keywords[0].grapheme_sources, byte_ranges(start + 1, "n"));

        // Selecting across several syntax spans yields selection text
        // covering exactly the selected bytes, with exact sources.
        let selection = SourceRange {
            start,
            end: start + "fn main".len(),
        };
        let model = lay_with(CODE_SOURCE, None, 40, Some(selection), Some(&highlighter));
        let selected_text: String = spans_with_style(&model, "selection")
            .iter()
            .map(|s| s.text.as_str())
            .collect();
        assert_eq!(selected_text, "fn main");
        let selected_sources: Vec<SourceRange> = spans_with_style(&model, "selection")
            .iter()
            .flat_map(|s| s.grapheme_sources.iter().copied())
            .collect();
        assert_eq!(selected_sources, byte_ranges(start, "fn main"));
    }

    #[test]
    fn empty_selection_is_a_noop() {
        let highlighter = tide_syntax_syntect::SyntectHighlighter::new();
        let start = CODE_SOURCE.find("fn main").expect("fn offset");
        let with_empty = lay_with(
            CODE_SOURCE,
            None,
            40,
            Some(SourceRange::point(start + 1)),
            Some(&highlighter),
        );
        let without = lay_with(CODE_SOURCE, None, 40, None, Some(&highlighter));
        assert_eq!(
            with_empty, without,
            "an empty selection must not split any span"
        );
        assert!(spans_with_style(&with_empty, "selection").is_empty());
    }

    #[test]
    fn crlf_revealed_code_block_keeps_exact_offsets() {
        let source = "```rust\r\nlet x = 1;\r\n```";
        let let_start = source.find("let x").expect("code offset");
        let model = lay(source, Some(let_start), 40);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert_eq!(texts, vec!["```rust", "let x = 1;", "```"], "{texts:?}");
        assert!(texts.iter().all(|t| !t.contains('\r')), "{texts:?}");

        let code_line = model
            .lines
            .iter()
            .find(|l| l.text() == "let x = 1;")
            .expect("code line");
        assert_eq!(
            code_line.spans[0].grapheme_sources[0],
            SourceRange {
                start: let_start,
                end: let_start + 1
            },
            "code offsets must not drift by the CR byte in revealed mode"
        );
        assert_eq!(
            code_line.spans[0].grapheme_sources,
            byte_ranges(let_start, "let x = 1;")
        );

        let closing = source.rfind("```").expect("closing fence");
        let fence_line = model.lines.last().expect("closing fence line");
        assert_eq!(fence_line.text(), "```");
        assert_eq!(
            fence_line.spans[0].grapheme_sources[0],
            SourceRange {
                start: closing,
                end: closing + 1
            }
        );
    }
}
