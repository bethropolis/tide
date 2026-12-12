//! [`LayoutCache`]: an LRU cache over [`crate::layout_with_syntax`].
//!
//! Keys reuse the canonical fingerprints from `tide-markdown-api`
//! ([`SourceFingerprint`] + [`document_fingerprint`]) — the same
//! identities the parse cache validates against — plus layout-only
//! inputs (the cursor's containing blocks under reveal,
//! [`LayoutOptions`], syntax presence/epoch). There is no second,
//! layout-local hashing scheme to drift from the parser's.

use tide_document::Document;
use tide_markdown_api::{SourceFingerprint, document_fingerprint};
use tide_render_model::{DecodedPixels, RenderModel};
use tide_syntax_api::SyntaxHighlighter;
use tide_types::{ByteOffset, SourceRange};

use crate::{LayoutImageMode, LayoutOptions, layout_with_syntax};

/// Default number of recent layout results a [`LayoutCache`] retains.
pub const DEFAULT_LAYOUT_CACHE_CAPACITY: usize = 4;

/// The `LayoutCacheKey::cursor_blocks` component for one call: the
/// indexes of blocks containing `cursor` when reveal is active, else
/// empty. See the field docs for why the exact byte carries no layout
/// information beyond containment.
fn cursor_blocks(
    document: &Document,
    cursor: Option<usize>,
    reveal_active_block: bool,
) -> Vec<usize> {
    if !reveal_active_block {
        return Vec::new();
    }
    let Some(cursor) = cursor.map(ByteOffset) else {
        return Vec::new();
    };
    document
        .blocks
        .iter()
        .enumerate()
        .filter_map(|(index, block)| block.source.contains(cursor).then_some(index))
        .collect()
}

/// Deterministic hash of a collapsed-details id set: the ids are
/// sorted ascending (so set iteration order cannot affect the
/// result) and fed, length-prefixed so `{1, 23}` and `{12, 3}`
/// cannot alias by concatenation, through FNV-1a 64 over their
/// little-endian bytes. This is deliberately not
/// `DefaultHasher`/SipHash, whose per-instance keys are not stable
/// across calls. Like every hash in the cache key, it carries the
/// documented collision risk (see [`LayoutCache`]'s staleness
/// contract); the set is tiny in practice, and a miss on a
/// collision-free change is always safe.
fn collapsed_details_hash(collapsed: &std::collections::HashSet<u64>) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut ids: Vec<u64> = collapsed.iter().copied().collect();
    ids.sort_unstable();
    let mut hash = FNV_OFFSET;
    let mut mix = |bytes: &[u8]| {
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    };
    mix(&(ids.len() as u64).to_le_bytes());
    for id in &ids {
        mix(&id.to_le_bytes());
    }
    hash
}

/// Deterministic hash of an image map: the `(key, width, height,
/// rgba)` entries are sorted by key (so map iteration/insertion
/// order cannot affect the result) and fed, length-prefixed,
/// through FNV-1a 64 over their bytes — keys, dimensions, buffer
/// length, then the full RGBA bytes (maps are few/small in
/// practice). Same stability contract as
/// [`collapsed_details_hash`]: not `DefaultHasher`/SipHash.
fn images_hash(images: &std::collections::HashMap<String, DecodedPixels>) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut entries: Vec<(&String, &DecodedPixels)> = images.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let mut hash = FNV_OFFSET;
    let mut mix = |bytes: &[u8]| {
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    };
    mix(&(entries.len() as u64).to_le_bytes());
    for (key, pixels) in entries {
        mix(&(key.len() as u64).to_le_bytes());
        mix(key.as_bytes());
        mix(&pixels.width.to_le_bytes());
        mix(&pixels.height.to_le_bytes());
        mix(&(pixels.rgba.len() as u64).to_le_bytes());
        mix(&pixels.rgba);
    }
    hash
}

/// Deterministic hash of the ordered find-bar match ranges: the range
/// count, then each range's start and end as little-endian bytes,
/// through FNV-1a 64. Unlike [`collapsed_details_hash`] the ranges are
/// *not* sorted: order is part of the identity (the app's match order
/// drives navigation and which range is current), so a reordered set
/// hashes differently even though it would restyle the same bytes.
/// Same stability contract as [`collapsed_details_hash`]: not
/// `DefaultHasher`/SipHash.
fn search_matches_hash(matches: &[SourceRange]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = FNV_OFFSET;
    let mut mix = |bytes: &[u8]| {
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    };
    mix(&(matches.len() as u64).to_le_bytes());
    for range in matches {
        let start = u64::try_from(range.start.get()).unwrap_or(u64::MAX);
        let end = u64::try_from(range.end.get()).unwrap_or(u64::MAX);
        mix(&start.to_le_bytes());
        mix(&end.to_le_bytes());
    }
    hash
}

/// Hit/miss evidence counters for a [`LayoutCache`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CacheStats {
    /// Calls served by cloning a retained model without recomputing.
    pub hits: u64,
    /// Calls recomputed via [`crate::layout_with_syntax`].
    pub misses: u64,
    /// Results currently retained.
    pub entries: usize,
}

/// Everything a cached entry's key is validated against. The document
/// half is exactly the parse cache's identity: [`SourceFingerprint`]
/// (revision + source digest/length) and [`document_fingerprint`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct LayoutCacheKey {
    source: SourceFingerprint,
    document_fingerprint: u64,
    /// Indexes of the blocks whose source contains the cursor, when
    /// reveal is active; empty otherwise (reveal off, no cursor, or a
    /// cursor in no block — all three lay out identically).
    ///
    /// The exact cursor byte is *not* a layout input: every cursor
    /// sink in layout (active-block reveal, collapsed-<details>
    /// unhiding, block-image slot suppression, code-fence reveal,
    /// table-cell reveal) tests only
    /// `reveal_active_block && block.source.contains(cursor)`, so the
    /// output depends on the cursor only through this containing-block
    /// set. Keying on the byte made every Normal-mode cursor move (and
    /// every within-block Insert-mode move) miss and re-laid-out the
    /// whole document for an identical model. `contains` is
    /// end-inclusive, so a cursor on a shared block boundary lists
    /// both blocks; the separate `reveal_active_block` field below
    /// keeps the reveal-off empty set distinct from reveal-on.
    cursor_blocks: Vec<usize>,
    /// Width normalized with `max(1)`, matching layout's own clamping.
    width: usize,
    /// Tab width normalized with `max(1)`, matching layout's expansion.
    tab_width: usize,
    /// Whether cursor-inside blocks reveal their raw source.
    reveal_active_block: bool,
    /// Deterministic hash of the sorted collapsed-details ids (see
    /// [`collapsed_details_hash`]).
    collapsed_details: u64,
    selection: Option<SourceRange>,
    /// Deterministic hash of the ordered find-bar match ranges (see
    /// [`search_matches_hash`]); any match change must miss because
    /// matches restyle spans.
    search_matches: u64,
    /// Current find-bar match, restyled `"search_current"` instead of
    /// `"search_match"`.
    search_current: Option<SourceRange>,
    syntax_present: bool,
    syntax_epoch: u64,
    /// Deterministic hash of the sorted image entries (see
    /// [`images_hash`]); any pixel/key change must miss because
    /// slot pixels are cloned into the model.
    images: u64,
    /// Whether block images slot as pixels or cards.
    image_mode: LayoutImageMode,
    /// Plain-text (code file) mode: changes the whole layout shape.
    plain_text: bool,
    /// Syntax hint used in plain-text mode; different hints can
    /// highlight differently, so it is part of the identity.
    plain_language: Option<String>,
    /// Blank cells before content (and before the plain-mode gutter).
    left_padding: usize,
    /// Blank cells reserved after content.
    right_padding: usize,
}

#[derive(Debug, Clone)]
struct LayoutCacheEntry {
    key: LayoutCacheKey,
    model: RenderModel,
}

/// Small LRU cache over [`crate::layout_with_syntax`] results, with
/// counters.
///
/// Retains up to a fixed number of recent models (default
/// [`DEFAULT_LAYOUT_CACHE_CAPACITY`]). A call whose key matches a
/// retained entry returns a clone of its model (a hit); any mismatch
/// recomputes (a miss). Hits promote their entry to
/// most-recently-used; inserting past capacity evicts the
/// least-recently-used entry.
///
/// Staleness contract: a highlighter is an opaque `&dyn`; it cannot be
/// hashed, so callers MUST bump `syntax_epoch` whenever the effective
/// highlighter or language state changes. Keying on hashes carries the
/// documented collision risk on [`SourceFingerprint`].
///
/// Cost note: computing the key hashes the source and the block texts
/// (O(source + document text)), and a hit clones the whole
/// [`RenderModel`]; a miss clones once to retain the entry.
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
    /// `capacity == 0` disables retention.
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
    /// The capacity is preserved.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.hits = 0;
        self.misses = 0;
    }

    /// Lays out like [`crate::layout_with_syntax`], consulting this
    /// cache first.
    ///
    /// `syntax_epoch` identifies the effective syntax state: callers
    /// MUST bump it whenever the highlighter or its language state
    /// changes in a way that could alter output for otherwise identical
    /// inputs. `0` is a fine constant while highlighting never changes
    /// (see [`LayoutCache::layout_cached_without_syntax`]).
    ///
    /// The cursor contributes only its containing-block set (see the
    /// `cursor_blocks` key field): moving it within a block —
    /// or anywhere, when reveal is off — hits the retained entry
    /// instead of re-laying out.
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
        let key = LayoutCacheKey {
            source: SourceFingerprint::new(source, document.revision),
            document_fingerprint: document_fingerprint(document),
            cursor_blocks: cursor_blocks(document, cursor, opts.reveal_active_block),
            width: opts.width.max(1),
            tab_width: opts.tab_width.max(1),
            reveal_active_block: opts.reveal_active_block,
            collapsed_details: collapsed_details_hash(&opts.collapsed_details),
            selection: opts.selection,
            search_matches: search_matches_hash(&opts.search_matches),
            search_current: opts.search_current,
            syntax_present: highlighter.is_some(),
            syntax_epoch,
            images: images_hash(&opts.images),
            image_mode: opts.image_mode,
            plain_text: opts.plain_text,
            plain_language: opts.plain_language.clone(),
            left_padding: opts.left_padding,
            right_padding: opts.right_padding,
        };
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
