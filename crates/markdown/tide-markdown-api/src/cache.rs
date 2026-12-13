//! [`CachingParser`]: a small FIFO cache over any [`MarkdownParser`].
//!
//! The cache state lives behind a [`Mutex`] so `CachingParser` itself
//! implements [`MarkdownParser`] (`parse(&self)`) in addition to the
//! `&mut self` [`parse_cached`](CachingParser::parse_cached) fast path
//! the app's `refresh(&mut self)` already uses. Parses are serialized
//! through the lock; the inner parser is still called without the lock
//! held on the miss path lookup only (see implementation note below).

use std::sync::Mutex;

use tide_document::{Block, Document, InlineSpan};
use tide_types::{Revision, SourceRange};

use crate::fingerprint::SourceFingerprint;
use crate::parser::{MarkdownParser, ParseError, ParserCapabilities, WindowedParseRequest};

/// Default number of parse results a [`CachingParser`] retains.
///
/// Two entries cover the single-document app's common bounces — a
/// repeated `refresh` at the current revision and a step back to the
/// previous revision (e.g. undo/redo) — without retaining many full
/// [`Document`] clones, whose cost scales with document size.
pub const DEFAULT_PARSE_CACHE_CAPACITY: usize = 2;

/// Default budget, in estimated bytes, for the documents a
/// [`CachingParser`] retains (see the size estimator below).
///
/// Entry-count capacity alone is a poor bound on memory: a retained
/// [`Document`] clone scales with its source (block texts plus a
/// per-grapheme `SourceRange` map), so two entries can mean ~2x a
/// multi-megabyte document. This budget caps the *total* estimated
/// retained bytes instead. 32 MiB is sized so the common case the
/// default capacity of 2 exists for — bouncing between the current
/// revision and the previous one (undo/redo) on a small-to-medium
/// document — is unaffected, while several large parses (or two
/// large-ish ones) cannot stack up: inserting past the budget evicts
/// oldest-inserted entries first. A single entry larger than the
/// budget is still retained alone (the most-recent entry is never
/// evicted by the budget), because re-parsing the active document on
/// every refresh is far costlier than retaining one clone of it.
/// `0` disables retention entirely.
pub const DEFAULT_PARSE_CACHE_BYTE_BUDGET: usize = 32 * 1024 * 1024;

/// Source length at or above which a parse counts as "large" for the
/// parse cache: inserting a large entry evicts every other retained
/// entry, so the cache holds at most the one most-recent large parse.
///
/// Rationale: a retained [`Document`] stores a per-grapheme
/// [`SourceRange`] (16 bytes) per grapheme of text, so a 1 MiB ASCII
/// source already implies a clone on the order of 16 MiB for the
/// grapheme map alone, before block texts. Retaining two such clones
/// side by side (the default capacity) would double that for no
/// benefit in the common single-document flow: the active document
/// is the one being refreshed, and a step back to a previous large
/// revision simply re-parses. Smaller documents keep the full
/// entry-count capacity.
pub const PARSE_CACHE_LARGE_SOURCE_BYTES: usize = 1024 * 1024;

/// Estimated retained bytes of one parsed `document` whose source was
/// `source_len` bytes long.
///
/// This is an insert-time estimate, computed once when an entry is
/// stored (the hit path never recounts) from O(1) lengths/capacities
/// plus one walk over blocks and inline spans — cheap relative to
/// the parse that produced the document, and with no per-character
/// scanning. Components:
///
/// - `source_len` (from the entry's [`SourceFingerprint`], O(1)): the
///   cache itself retains only the fingerprint and the document, but
///   an entry is only usable alongside the caller's source buffer,
///   so counting it keeps the budget a conservative bound on the
///   pipeline footprint one retained parse represents.
/// - `size_of` slots for the `blocks`/`inlines`/`grapheme_sources`
///   vectors (charged at *capacity*: that is the allocator footprint
///   actually held) and for each retained string's heap capacity
///   (block text, kind payloads such as a list prefix or code
///   language, footnote labels, and each inline span's
///   text/destination/title/label).
///
/// It is deliberately an estimate, not an exact allocation audit:
/// capacities are allocator-truthful lower bounds for the strings
/// and vectors counted, and small fixed overheads (the `Document`
/// and entry structs themselves) are excluded as negligible next to
/// the counted payloads.
fn estimate_document_bytes(document: &Document, source_len: usize) -> usize {
    let mut total = source_len;
    total = total.saturating_add(
        document
            .blocks
            .capacity()
            .saturating_mul(std::mem::size_of::<Block>()),
    );
    for block in &document.blocks {
        total = total.saturating_add(block.text.capacity());
        total = total.saturating_add(
            block
                .grapheme_sources
                .capacity()
                .saturating_mul(std::mem::size_of::<SourceRange>()),
        );
        total = total.saturating_add(
            block
                .inlines
                .capacity()
                .saturating_mul(std::mem::size_of::<InlineSpan>()),
        );
        match &block.kind {
            tide_document::BlockKind::ListItem { prefix } => {
                total = total.saturating_add(prefix.capacity());
            }
            tide_document::BlockKind::CodeBlock {
                language: Some(language),
                ..
            } => {
                total = total.saturating_add(language.capacity());
            }
            _ => {}
        }
        if let Some(label) = &block.footnote_label {
            total = total.saturating_add(label.capacity());
        }
        for span in &block.inlines {
            total = total.saturating_add(span.text.capacity());
            if let Some(destination) = &span.destination {
                total = total.saturating_add(destination.capacity());
            }
            if let Some(title) = &span.title {
                total = total.saturating_add(title.capacity());
            }
            if let Some(label) = &span.label {
                total = total.saturating_add(label.capacity());
            }
        }
    }
    total
}

/// Hit/miss evidence counters for a [`CachingParser`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ParseCacheStats {
    /// Calls served by cloning a retained document without re-parsing.
    pub hits: u64,
    /// Calls recomputed via the inner parser.
    pub misses: u64,
    /// Results currently retained.
    pub entries: usize,
}

/// Windowed-reparse counters for a [`CachingParser`], kept separate
/// from [`ParseCacheStats`] so whole-parse literals stay exhaustive
/// (design Q7). `hits` counts windowed calls served from a retained
/// whole-document entry; `misses` counts calls delegated to the
/// inner parser's windowed path; `fallbacks` counts delegated calls
/// that returned `None` (the caller must whole-parse). A delegate
/// `Some` counts as a miss, not a fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowedCacheStats {
    /// Windowed calls served from a retained whole document.
    pub hits: u64,
    /// Windowed calls delegated to the inner parser.
    pub misses: u64,
    /// Delegated windowed calls that declined (`None`).
    pub fallbacks: u64,
}

/// Everything a retained parse is validated against: the canonical
/// [`SourceFingerprint`] plus the inner parser's reported
/// [`ParserCapabilities`], so flipping the inner parser's configuration
/// (via [`CachingParser::inner_mut`]) invalidates retained entries
/// automatically instead of requiring a manual `clear`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParseCacheKey {
    source: SourceFingerprint,
    capabilities: ParserCapabilities,
}

#[derive(Debug, Clone)]
struct ParseCacheEntry {
    key: ParseCacheKey,
    document: Document,
    /// Insert-time size estimate (see [`estimate_document_bytes`]),
    /// stored so the hit path and budget enforcement never recount.
    estimated_bytes: usize,
}

#[derive(Debug, Default)]
struct ParseCacheState {
    /// Front is oldest-inserted (next eviction), back is newest.
    entries: Vec<ParseCacheEntry>,
    /// Sum of the retained entries' estimates, maintained on
    /// insert/evict/clear so budget checks are O(1).
    retained_bytes: usize,
    hits: u64,
    misses: u64,
    windowed_hits: u64,
    windowed_misses: u64,
    windowed_fallbacks: u64,
}

/// Evicts the oldest-inserted entry (the front), keeping
/// `retained_bytes` in sync.
fn evict_oldest(state: &mut ParseCacheState) {
    if !state.entries.is_empty() {
        let evicted = state.entries.remove(0);
        state.retained_bytes = state.retained_bytes.saturating_sub(evicted.estimated_bytes);
    }
}

/// Small FIFO cache over any [`MarkdownParser`], with counters.
///
/// Retains up to a fixed number of recent documents (default
/// [`DEFAULT_PARSE_CACHE_CAPACITY`]), subject to a total estimated
/// -byte budget ([`DEFAULT_PARSE_CACHE_BYTE_BUDGET`]): a call whose
/// key — source fingerprint (revision, source hash, source length)
/// plus the inner parser's [`ParserCapabilities`] — matches entirely
/// is a hit; any mismatch re-parses (a miss). Hits do not promote
/// their entry: inserting past capacity, past the byte budget, or
/// inserting a large entry (source length at least
/// [`PARSE_CACHE_LARGE_SOURCE_BYTES`], which retains only itself —
/// see that constant) evicts the oldest-inserted entry first (FIFO).
/// A single entry larger than the byte budget is still retained
/// alone rather than evicting itself; a byte budget of `0` disables
/// retention.
///
/// Staleness contract: the same source fingerprint is assumed to be the
/// same content. Callers must not reuse a revision for different content
/// (each edit produces a new revision), and the hash-collision caveat on
/// [`SourceFingerprint`] applies.
///
/// Implements [`MarkdownParser`] itself, so it can be used anywhere a
/// plain parser is expected (including `&dyn MarkdownParser`); the
/// `&mut self` [`parse_cached`](Self::parse_cached) entry point is kept
/// for owners that already hold the parser mutably.
#[derive(Debug)]
pub struct CachingParser<P: MarkdownParser> {
    inner: P,
    capacity: usize,
    byte_budget: usize,
    state: Mutex<ParseCacheState>,
}

impl<P: MarkdownParser> CachingParser<P> {
    /// Creates an empty cache retaining up to
    /// [`DEFAULT_PARSE_CACHE_CAPACITY`] results over `inner`.
    #[must_use]
    pub fn new(inner: P) -> Self {
        Self::with_capacity(inner, DEFAULT_PARSE_CACHE_CAPACITY)
    }

    /// Creates an empty cache retaining up to `capacity` results over
    /// `inner`, under the default byte budget
    /// ([`DEFAULT_PARSE_CACHE_BYTE_BUDGET`]). `capacity == 0`
    /// disables retention.
    #[must_use]
    pub fn with_capacity(inner: P, capacity: usize) -> Self {
        Self::with_capacity_and_byte_budget(inner, capacity, DEFAULT_PARSE_CACHE_BYTE_BUDGET)
    }

    /// Creates an empty cache retaining up to `capacity` results over
    /// `inner`, with a total estimated-byte budget of `byte_budget`
    /// for retained documents (see [`DEFAULT_PARSE_CACHE_BYTE_BUDGET`]
    /// for how the budget interacts with entry capacity and the
    /// single-entry floor). `capacity == 0` or `byte_budget == 0`
    /// disables retention.
    #[must_use]
    pub fn with_capacity_and_byte_budget(inner: P, capacity: usize, byte_budget: usize) -> Self {
        Self {
            inner,
            capacity,
            byte_budget,
            state: Mutex::new(ParseCacheState::default()),
        }
    }

    /// The wrapped parser.
    #[must_use]
    pub fn inner(&self) -> &P {
        &self.inner
    }

    /// The wrapped parser, mutably.
    ///
    /// Entry keys include the parser's reported
    /// [`ParserCapabilities`], so a configuration change that changes
    /// capabilities invalidates retained entries without a manual clear.
    /// Behaviour changes that keep the same capabilities still require
    /// [`clear`](Self::clear).
    #[must_use]
    pub fn inner_mut(&mut self) -> &mut P {
        &mut self.inner
    }

    /// Maximum number of retained results.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Total estimated-byte budget for retained documents. `0`
    /// disables retention; a single retained entry may exceed a
    /// non-zero budget alone (see [`DEFAULT_PARSE_CACHE_BYTE_BUDGET`]).
    #[must_use]
    pub fn byte_budget(&self) -> usize {
        self.byte_budget
    }

    /// Estimated bytes currently retained, per this module's
    /// insert-time size estimator (see the budget constant's docs).
    /// Maintained incrementally; never recomputed on this call.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        self.lock_state().retained_bytes
    }

    /// Cumulative hit/miss counters and current entry count.
    #[must_use]
    pub fn stats(&self) -> ParseCacheStats {
        let state = self.lock_state();
        ParseCacheStats {
            hits: state.hits,
            misses: state.misses,
            entries: state.entries.len(),
        }
    }

    /// Cumulative windowed-reparse counters (see
    /// [`WindowedCacheStats`]).
    #[must_use]
    pub fn windowed_stats(&self) -> WindowedCacheStats {
        let state = self.lock_state();
        WindowedCacheStats {
            hits: state.windowed_hits,
            misses: state.windowed_misses,
            fallbacks: state.windowed_fallbacks,
        }
    }

    /// Drops every retained entry and resets the counters to zero.
    /// The capacity (and the inner parser) is preserved.
    pub fn clear(&mut self) {
        // `&mut self` guarantees no concurrent holder through this handle,
        // but take the lock anyway so the `&self` trait path stays sound.
        let mut state = self.lock_state();
        state.entries.clear();
        state.retained_bytes = 0;
        state.hits = 0;
        state.misses = 0;
        state.windowed_hits = 0;
        state.windowed_misses = 0;
        state.windowed_fallbacks = 0;
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ParseCacheState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn parse_inner(&self, source: &str, revision: Revision) -> Result<Document, ParseError> {
        let key = ParseCacheKey {
            source: SourceFingerprint::new(source, revision),
            capabilities: self.inner.capabilities(),
        };
        {
            let mut state = self.lock_state();
            if let Some(entry) = state.entries.iter().find(|e| e.key == key) {
                let document = entry.document.clone();
                state.hits = state.hits.saturating_add(1);
                return Ok(document);
            }
            state.misses = state.misses.saturating_add(1);
        }
        // Parse outside the lock so a slow parse does not block stats/clear
        // readers; a racing duplicate parse is harmless (same input).
        let document = self.inner.parse(source, revision)?;
        if self.capacity > 0 && self.byte_budget > 0 {
            let mut state = self.lock_state();
            self.store(&mut state, key, &document);
        }
        Ok(document)
    }

    /// Inserts a whole-document parse result under `key`, applying
    /// entry-count capacity, the large-entry rule, and the byte
    /// budget (oldest first, most-recent entry never evicted by the
    /// budget). The size estimate is computed once, here on the
    /// insert path; the hit path never recounts retained text.
    /// Windowed `Some` results (full spliced documents, design
    /// §3.2) are stored through this same helper under the same key.
    fn store(&self, state: &mut ParseCacheState, key: ParseCacheKey, document: &Document) {
        if state.entries.iter().any(|e| e.key == key) {
            return;
        }
        let source_len = key.source.source_len();
        let estimated_bytes = estimate_document_bytes(document, source_len);
        let is_large = source_len >= PARSE_CACHE_LARGE_SOURCE_BYTES;
        state.retained_bytes = state.retained_bytes.saturating_add(estimated_bytes);
        state.entries.push(ParseCacheEntry {
            key,
            document: document.clone(),
            estimated_bytes,
        });
        while state.entries.len() > self.capacity {
            evict_oldest(state);
        }
        // A large parse is retained alone: its clone is big enough
        // that keeping any other parse next to it costs more memory
        // than the occasional re-parse of the previous revision.
        if is_large {
            while state.entries.len() > 1 {
                evict_oldest(state);
            }
        }
        // Byte budget, oldest first. The `> 1` floor keeps the
        // most-recent entry even when it alone exceeds the budget
        // (see the budget constant's docs).
        while state.retained_bytes > self.byte_budget && state.entries.len() > 1 {
            evict_oldest(state);
        }
    }

    fn windowed_inner(
        &self,
        req: WindowedParseRequest<'_>,
    ) -> Result<Option<Document>, ParseError> {
        let key = ParseCacheKey {
            source: SourceFingerprint::new(req.source, req.revision),
            capabilities: self.inner.capabilities(),
        };
        {
            let mut state = self.lock_state();
            if let Some(entry) = state.entries.iter().find(|e| e.key == key) {
                // The retained entry is keyed by exactly this
                // (source, revision, capabilities) triple, so it
                // *is* the full document a windowed parse of this
                // request must return (design §3.2: `Some` ⇒ full
                // spliced document): the window itself is
                // irrelevant on a key hit.
                let document = entry.document.clone();
                state.windowed_hits = state.windowed_hits.saturating_add(1);
                return Ok(Some(document));
            }
            state.windowed_misses = state.windowed_misses.saturating_add(1);
        }
        // Delegate outside the lock (a slow parse must not block
        // stats/clear readers). A `Some` result is a full spliced
        // document (design §3.2/§3.4), so it is retained under the
        // same whole-parse key, budget, and eviction rules as a
        // whole parse: cache-key correctness is unaffected by how
        // the document was produced, and soundness rests on the
        // trait contract. Slice 2 bypassed retention only because
        // `Some` was then a window-only document.
        let outcome = self.inner.parse_windowed(req)?;
        match outcome {
            Some(document) => {
                if self.capacity > 0 && self.byte_budget > 0 {
                    let mut state = self.lock_state();
                    self.store(&mut state, key, &document);
                }
                Ok(Some(document))
            }
            None => {
                let mut state = self.lock_state();
                state.windowed_fallbacks = state.windowed_fallbacks.saturating_add(1);
                Ok(None)
            }
        }
    }

    /// Parses like the inner parser, consulting this cache first.
    ///
    /// # Errors
    ///
    /// Returns the inner parser's [`ParseError`] unchanged.
    pub fn parse_cached(
        &mut self,
        source: &str,
        revision: Revision,
    ) -> Result<Document, ParseError> {
        self.parse_inner(source, revision)
    }

    /// Attempts a windowed reparse (see
    /// [`MarkdownParser::parse_windowed`]), consulting the cache
    /// first under the exact whole-parse key (source fingerprint
    /// plus capabilities): a retained whole document for this
    /// source/revision is returned as-is; otherwise the call
    /// delegates to the inner parser and a `Some` (full spliced)
    /// result is retained under that same key, so later whole
    /// reads hit it. `Ok(None)` means the caller must fall back to
    /// [`parse_cached`](Self::parse_cached).
    ///
    /// # Errors
    ///
    /// Returns the inner parser's [`ParseError`] unchanged.
    pub fn parse_cached_windowed(
        &mut self,
        req: WindowedParseRequest<'_>,
    ) -> Result<Option<Document>, ParseError> {
        self.windowed_inner(req)
    }
}

impl<P: MarkdownParser> MarkdownParser for CachingParser<P> {
    fn parse(&self, source: &str, revision: Revision) -> Result<Document, ParseError> {
        self.parse_inner(source, revision)
    }

    fn parse_windowed(
        &self,
        req: WindowedParseRequest<'_>,
    ) -> Result<Option<Document>, ParseError> {
        self.windowed_inner(req)
    }

    fn capabilities(&self) -> ParserCapabilities {
        self.inner.capabilities()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tide_document::{Block, BlockKind, InlineKind, InlineSpan};
    use tide_types::{ByteOffset, SourceRange};

    use super::*;

    /// Stub parser: the source verbatim as one paragraph, calls counted.
    #[derive(Debug, Default)]
    struct StubParser {
        calls: AtomicUsize,
    }

    impl MarkdownParser for StubParser {
        fn parse(&self, source: &str, revision: Revision) -> Result<Document, ParseError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mut document = Document::new(revision);
            let mut paragraph = Block::new(
                BlockKind::Paragraph,
                SourceRange {
                    start: ByteOffset(0),
                    end: ByteOffset(source.len()),
                },
            );
            paragraph.text = source.to_owned();
            document.blocks.push(paragraph);
            Ok(document)
        }
    }

    fn assert_counters(parser: &CachingParser<StubParser>, hits: u64, misses: u64, entries: usize) {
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
    fn estimator_counts_grapheme_map_and_inline_text() {
        let make = |graphemes: Vec<SourceRange>, inline_text: &str| {
            let mut document = Document::new(Revision::INITIAL);
            let mut block = Block::new(
                BlockKind::Paragraph,
                SourceRange {
                    start: ByteOffset(0),
                    end: ByteOffset(4),
                },
            );
            block.text = "abcd".to_owned();
            block.grapheme_sources = graphemes;
            if !inline_text.is_empty() {
                block.inlines.push(InlineSpan {
                    kind: InlineKind::Strong,
                    source: SourceRange {
                        start: ByteOffset(0),
                        end: ByteOffset(4),
                    },
                    text: inline_text.to_owned(),
                    destination: None,
                    title: None,
                    label: None,
                });
            }
            document.blocks.push(block);
            document
        };
        let point = SourceRange::point(ByteOffset(0));
        let bare = estimate_document_bytes(&make(Vec::new(), ""), 4);
        let mapped = estimate_document_bytes(&make(vec![point; 4], ""), 4);
        assert_eq!(
            mapped - bare,
            4 * std::mem::size_of::<SourceRange>(),
            "the per-grapheme map is charged at capacity"
        );
        let with_inline = estimate_document_bytes(&make(vec![point; 4], "abcd"), 4);
        assert!(
            with_inline > mapped,
            "inline span text and slots must add to the estimate"
        );
        assert!(
            estimate_document_bytes(&make(Vec::new(), ""), 100) > bare,
            "source_len is part of the estimate"
        );
    }

    #[test]
    fn byte_budget_evicts_oldest_inserted_until_under_budget() {
        // Budget sized to fit exactly one entry: entry capacity (8)
        // must not be what evicts; the byte budget is.
        let direct = StubParser::default()
            .parse("alpha", Revision::INITIAL)
            .expect("direct parse");
        let one_entry = estimate_document_bytes(&direct, "alpha".len());
        assert!(one_entry > 0);
        let mut parser =
            CachingParser::with_capacity_and_byte_budget(StubParser::default(), 8, one_entry);
        assert_eq!(parser.capacity(), 8);
        assert_eq!(parser.byte_budget(), one_entry);

        let _ = parser.parse_cached("alpha", Revision::INITIAL).expect("a");
        assert_counters(&parser, 0, 1, 1);
        assert_eq!(parser.retained_bytes(), one_entry);

        // Same-length source => same estimate; retaining both would
        // double the budget, so "alpha" (oldest) is evicted.
        let _ = parser.parse_cached("bravo", Revision::INITIAL).expect("b");
        assert_counters(&parser, 0, 2, 1);
        assert!(parser.retained_bytes() <= parser.byte_budget());

        // The survivor still hits; the evicted entry re-parses (and
        // in turn evicts "bravo").
        let _ = parser
            .parse_cached("bravo", Revision::INITIAL)
            .expect("b hit");
        assert_eq!(parser.inner().calls.load(Ordering::SeqCst), 2);
        let _ = parser
            .parse_cached("alpha", Revision::INITIAL)
            .expect("a again");
        assert_eq!(parser.inner().calls.load(Ordering::SeqCst), 3);
        assert_counters(&parser, 1, 3, 1);
    }

    #[test]
    fn large_source_entry_is_retained_alone_but_still_cached() {
        // Two distinct sources just over the large threshold. Each
        // estimate (~2 MiB) fits the default byte budget twice over
        // and the default capacity is 2, so only the large-entry
        // rule can explain single retention.
        let huge_a = "a".repeat(PARSE_CACHE_LARGE_SOURCE_BYTES + 1);
        let huge_b = "b".repeat(PARSE_CACHE_LARGE_SOURCE_BYTES + 1);
        let mut parser = CachingParser::new(StubParser::default());
        assert_eq!(parser.byte_budget(), DEFAULT_PARSE_CACHE_BYTE_BUDGET);

        let _ = parser.parse_cached(&huge_a, Revision::INITIAL).expect("a");
        assert_counters(&parser, 0, 1, 1);
        // A single huge entry is still cached: the repeat hits.
        let _ = parser
            .parse_cached(&huge_a, Revision::INITIAL)
            .expect("a hit");
        assert_eq!(parser.inner().calls.load(Ordering::SeqCst), 1);

        // The second large parse evicts the first: at most one
        // large document is retained, and it is the most recent.
        let _ = parser.parse_cached(&huge_b, Revision::INITIAL).expect("b");
        assert_counters(&parser, 1, 2, 1);
        let _ = parser
            .parse_cached(&huge_b, Revision::INITIAL)
            .expect("b hit");
        assert_eq!(parser.inner().calls.load(Ordering::SeqCst), 2);

        // "a" was evicted by "b"'s large-entry insertion.
        let _ = parser
            .parse_cached(&huge_a, Revision::INITIAL)
            .expect("a again");
        assert_eq!(parser.inner().calls.load(Ordering::SeqCst), 3);
        assert_counters(&parser, 2, 3, 1);
    }

    #[test]
    fn under_budget_small_entries_behave_as_before() {
        let mut parser = CachingParser::new(StubParser::default());
        let _ = parser.parse_cached("alpha", Revision::INITIAL).expect("a");
        let _ = parser.parse_cached("bravo", Revision::INITIAL).expect("b");
        // Both entries retained (default capacity 2) and hitting,
        // exactly as before byte budgeting existed.
        assert_counters(&parser, 0, 2, 2);
        assert!(parser.retained_bytes() > 0);
        assert!(parser.retained_bytes() <= parser.byte_budget());
        let _ = parser
            .parse_cached("alpha", Revision::INITIAL)
            .expect("a hit");
        let _ = parser
            .parse_cached("bravo", Revision::INITIAL)
            .expect("b hit");
        assert_eq!(parser.inner().calls.load(Ordering::SeqCst), 2);
        assert_counters(&parser, 2, 2, 2);
    }

    /// Windowed stub: whole parse splits the source into one
    /// paragraph block per line; the windowed path returns the same
    /// full document (per the §3.2 contract, a `Some` is a full
    /// spliced document, not a window slice) or declines when
    /// configured, so a test can tell exactly which path produced
    /// a result by the call counters.
    #[derive(Debug, Default)]
    struct WindowedStub {
        parse_calls: AtomicUsize,
        windowed_calls: AtomicUsize,
        decline_windowed: bool,
    }

    fn line_document(source: &str, revision: Revision) -> Document {
        let mut document = Document::new(revision);
        let mut offset = 0usize;
        for line in source.split('\n') {
            if !line.is_empty() {
                let mut block = Block::new(
                    BlockKind::Paragraph,
                    SourceRange {
                        start: ByteOffset(offset),
                        end: ByteOffset(offset + line.len()),
                    },
                );
                block.text = line.to_owned();
                document.blocks.push(block);
            }
            offset += line.len() + 1;
        }
        document
    }

    impl MarkdownParser for WindowedStub {
        fn parse(&self, source: &str, revision: Revision) -> Result<Document, ParseError> {
            self.parse_calls.fetch_add(1, Ordering::SeqCst);
            Ok(line_document(source, revision))
        }

        fn parse_windowed(
            &self,
            req: crate::WindowedParseRequest<'_>,
        ) -> Result<Option<Document>, ParseError> {
            self.windowed_calls.fetch_add(1, Ordering::SeqCst);
            if self.decline_windowed {
                return Ok(None);
            }
            Ok(Some(line_document(req.source, req.revision)))
        }
    }

    fn windowed_req<'a>(
        source: &'a str,
        previous: &'a Document,
        window: SourceRange,
    ) -> crate::WindowedParseRequest<'a> {
        crate::WindowedParseRequest {
            source,
            revision: Revision(7),
            window,
            previous,
            len_delta: 0,
        }
    }

    #[test]
    fn windowed_results_are_retained_and_servable_as_whole_documents() {
        // Slice 3 migrates the slice-2 bypass-retention test: a
        // windowed `Some` is now a full spliced document (design
        // §3.2), so it is retained under the whole-parse key and a
        // later whole read for the same key hits it. Key isolation
        // (different source/revision ⇒ miss) is still proven here.
        let source = "alpha\nbravo\n";
        let previous = Document::new(Revision::INITIAL);
        let mut parser = CachingParser::new(WindowedStub::default());
        let req = windowed_req(
            source,
            &previous,
            SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(5),
            },
        );

        let windowed = parser
            .parse_cached_windowed(req)
            .expect("windowed parse")
            .expect("stub windowed result");
        assert_eq!(
            windowed.blocks.len(),
            2,
            "full document, not a window slice"
        );
        assert_eq!(windowed.blocks[0].text, "alpha");
        assert_eq!(windowed.blocks[1].text, "bravo");
        assert_eq!(
            parser.stats(),
            ParseCacheStats {
                hits: 0,
                misses: 0,
                entries: 1,
            },
            "the spliced full document is retained under the whole-source key"
        );
        assert_eq!(
            parser.windowed_stats(),
            WindowedCacheStats {
                hits: 0,
                misses: 1,
                fallbacks: 0,
            }
        );

        // The same (source, revision) whole read now hits the
        // retained windowed result instead of re-parsing.
        let whole = parser
            .parse_cached(source, Revision(7))
            .expect("whole parse");
        assert_eq!(whole, windowed);
        assert_eq!(
            parser.inner().parse_calls.load(Ordering::SeqCst),
            0,
            "served from the retained windowed result"
        );
        assert_eq!(
            parser.stats(),
            ParseCacheStats {
                hits: 1,
                misses: 0,
                entries: 1,
            }
        );

        // Key isolation: a different source (same revision) and a
        // different revision (same source) both miss and re-parse.
        let _ = parser
            .parse_cached("alpha\ncharlie\n", Revision(7))
            .expect("other source");
        assert_eq!(parser.inner().parse_calls.load(Ordering::SeqCst), 1);
        let _ = parser
            .parse_cached(source, Revision(8))
            .expect("other revision");
        assert_eq!(parser.inner().parse_calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn windowed_decline_counts_a_fallback() {
        let source = "alpha\n";
        let previous = Document::new(Revision::INITIAL);
        let mut parser = CachingParser::new(WindowedStub {
            decline_windowed: true,
            ..WindowedStub::default()
        });
        let req = windowed_req(
            source,
            &previous,
            SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(5),
            },
        );
        assert_eq!(
            parser.parse_cached_windowed(req).expect("windowed parse"),
            None,
            "a declined windowed parse signals whole-parse fallback"
        );
        assert_eq!(
            parser.windowed_stats(),
            WindowedCacheStats {
                hits: 0,
                misses: 1,
                fallbacks: 1,
            }
        );
        assert_eq!(parser.stats().entries, 0);
    }

    #[test]
    fn windowed_hit_returns_retained_full_document() {
        // Slice 3 migrates the slice-2 slicing test: a key hit
        // returns the retained full document (the window is
        // irrelevant on a hit), including for a window straddling
        // a block boundary, which slice 2 delegated.
        let source = "alpha\nbravo\ncharlie\n";
        let mut parser = CachingParser::new(WindowedStub::default());
        let whole = parser
            .parse_cached(source, Revision(7))
            .expect("whole parse");
        let previous = whole.clone();

        // Window exactly over the "bravo" line: served from the
        // retained whole document without delegating — as the
        // full document, not a slice.
        let req = windowed_req(
            source,
            &previous,
            SourceRange {
                start: ByteOffset(6),
                end: ByteOffset(11),
            },
        );
        let hit = parser
            .parse_cached_windowed(req)
            .expect("windowed hit")
            .expect("retained result");
        assert_eq!(hit, whole);
        assert_eq!(hit.revision, Revision(7));
        assert_eq!(hit.blocks.len(), 3);
        assert_eq!(parser.inner().windowed_calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            parser.windowed_stats(),
            WindowedCacheStats {
                hits: 1,
                misses: 0,
                fallbacks: 0,
            }
        );

        // A window straddling a block boundary is still a key hit:
        // the retained entry is keyed by this exact source/revision.
        let straddling = windowed_req(
            source,
            &previous,
            SourceRange {
                start: ByteOffset(8),
                end: ByteOffset(11),
            },
        );
        let still_hit = parser
            .parse_cached_windowed(straddling)
            .expect("windowed hit")
            .expect("retained result");
        assert_eq!(still_hit, whole);
        assert_eq!(parser.inner().windowed_calls.load(Ordering::SeqCst), 0);
        assert_eq!(parser.windowed_stats().hits, 2);
        assert_eq!(parser.windowed_stats().misses, 0);
    }

    #[test]
    fn zero_byte_budget_disables_retention() {
        let mut parser = CachingParser::with_capacity_and_byte_budget(StubParser::default(), 2, 0);
        let _ = parser.parse_cached("alpha", Revision::INITIAL).expect("a");
        let _ = parser
            .parse_cached("alpha", Revision::INITIAL)
            .expect("a again");
        assert_eq!(parser.inner().calls.load(Ordering::SeqCst), 2);
        assert_counters(&parser, 0, 2, 0);
        assert_eq!(parser.retained_bytes(), 0);
    }
}
