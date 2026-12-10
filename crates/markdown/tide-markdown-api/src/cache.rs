//! [`CachingParser`]: a small FIFO cache over any [`MarkdownParser`].
//!
//! The cache state lives behind a [`Mutex`] so `CachingParser` itself
//! implements [`MarkdownParser`] (`parse(&self)`) in addition to the
//! `&mut self` [`parse_cached`](CachingParser::parse_cached) fast path
//! the app's `refresh(&mut self)` already uses. Parses are serialized
//! through the lock; the inner parser is still called without the lock
//! held on the miss path lookup only (see implementation note below).

use std::sync::Mutex;

use tide_document::Document;
use tide_types::Revision;

use crate::fingerprint::SourceFingerprint;
use crate::parser::{MarkdownParser, ParseError, ParserCapabilities};

/// Default number of parse results a [`CachingParser`] retains.
///
/// Two entries cover the single-document app's common bounces — a
/// repeated `refresh` at the current revision and a step back to the
/// previous revision (e.g. undo/redo) — without retaining many full
/// [`Document`] clones, whose cost scales with document size.
pub const DEFAULT_PARSE_CACHE_CAPACITY: usize = 2;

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
}

#[derive(Debug, Default)]
struct ParseCacheState {
    /// Front is oldest-inserted (next eviction), back is newest.
    entries: Vec<ParseCacheEntry>,
    hits: u64,
    misses: u64,
}

/// Small FIFO cache over any [`MarkdownParser`], with counters.
///
/// Retains up to a fixed number of recent documents (default
/// [`DEFAULT_PARSE_CACHE_CAPACITY`]). A call whose key — source
/// fingerprint (revision, source hash, source length) plus the inner
/// parser's [`ParserCapabilities`] — matches entirely is a hit; any
/// mismatch re-parses (a miss). Hits do not promote their entry:
/// inserting past capacity evicts the oldest-inserted entry first (FIFO).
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
    /// `inner`. `capacity == 0` disables retention.
    #[must_use]
    pub fn with_capacity(inner: P, capacity: usize) -> Self {
        Self {
            inner,
            capacity,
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

    /// Drops every retained entry and resets the counters to zero.
    /// The capacity (and the inner parser) is preserved.
    pub fn clear(&mut self) {
        // `&mut self` guarantees no concurrent holder through this handle,
        // but take the lock anyway so the `&self` trait path stays sound.
        let mut state = self.lock_state();
        state.entries.clear();
        state.hits = 0;
        state.misses = 0;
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
        if self.capacity > 0 {
            let mut state = self.lock_state();
            if !state.entries.iter().any(|e| e.key == key) {
                state.entries.push(ParseCacheEntry {
                    key,
                    document: document.clone(),
                });
                while state.entries.len() > self.capacity {
                    state.entries.remove(0);
                }
            }
        }
        Ok(document)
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
}

impl<P: MarkdownParser> MarkdownParser for CachingParser<P> {
    fn parse(&self, source: &str, revision: Revision) -> Result<Document, ParseError> {
        self.parse_inner(source, revision)
    }

    fn capabilities(&self) -> ParserCapabilities {
        self.inner.capabilities()
    }
}
