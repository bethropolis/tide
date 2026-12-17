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
use tide_render_model::{DecodedPixels, ImageSlot, Line, RenderModel, Span};
use tide_syntax_api::SyntaxHighlighter;
use tide_types::{ByteOffset, SourceRange};

use crate::{ColorScheme, LayoutImageMode, LayoutOptions, layout_with_syntax};

/// Default number of recent layout results a [`LayoutCache`] retains.
pub const DEFAULT_LAYOUT_CACHE_CAPACITY: usize = 4;

/// Default budget, in estimated bytes, for the models a
/// [`LayoutCache`] retains (see the size estimator below).
///
/// Entry-count capacity alone is a poor bound on memory: a retained
/// [`RenderModel`] duplicates the document's text as span text and
/// carries a per-grapheme `SourceRange` map, so four entries can
/// mean several times a multi-megabyte document's size. This budget
/// caps the *total* estimated retained bytes instead: inserting past
/// it evicts least-recently-used entries first. 32 MiB keeps the
/// small-document behaviour (a handful of kilobyte-sized models)
/// untouched while stopping large models from stacking. A single
/// entry larger than the budget is still retained alone — the
/// most-recent entry is never evicted by the budget — because the
/// cursor-move hot path depends on hitting the retained model for
/// the active document, and re-laying-out a huge document per move
/// is far costlier than retaining one model. `0` disables retention.
pub const DEFAULT_LAYOUT_CACHE_BYTE_BUDGET: usize = 32 * 1024 * 1024;

/// Estimated retained bytes of one laid-out `model` produced from a
/// source of `source_len` bytes.
///
/// Computed once on the insert path — never on a hit — from O(1)
/// lengths/capacities plus one walk over lines, spans, and image
/// slots: cheap relative to the layout pass that produced the model
/// and with no per-character scanning. Components:
///
/// - `source_len` (from the entry key's [`SourceFingerprint`], O(1)):
///   a retained model is only usable alongside the caller's document
///   and source, so counting the source keeps the budget a
///   conservative bound on the pipeline footprint one retained model
///   represents.
/// - `size_of` slots for the `lines`/`spans`/`styles`/`images`
///   vectors, charged at *capacity* (the allocator footprint
///   actually held), plus each span's grapheme-source storage via
///   [`GraphemeSources::heap_bytes`](tide_render_model::GraphemeSources::heap_bytes)
///   (compact contiguous/repeated spans charge ~0; Mixed vectors
///   charge capacity × `size_of::<SourceRange>()` as before).
/// - Heap capacities of every retained string (span text/style/
///   styles/destination, slot destination/alt), the fixed
///   `ImageSlot`/`Span`/`Line` struct sizes via the vector slots
///   above, and each image slot's pixel `rgba` capacity.
///
/// Deliberately an estimate, not an exact allocation audit:
/// capacities are allocator-truthful lower bounds for the payloads
/// counted, and the cache's own small bookkeeping is excluded as
/// negligible next to them.
fn estimate_render_model_bytes(model: &RenderModel, source_len: usize) -> usize {
    let mut total = source_len;
    total = total.saturating_add(
        model
            .lines
            .capacity()
            .saturating_mul(std::mem::size_of::<Line>()),
    );
    for line in &model.lines {
        total = total.saturating_add(
            line.spans
                .capacity()
                .saturating_mul(std::mem::size_of::<Span>()),
        );
        for span in &line.spans {
            total = total.saturating_add(span.text.capacity());
            total = total.saturating_add(span.style.capacity());
            total = total.saturating_add(
                span.styles
                    .capacity()
                    .saturating_mul(std::mem::size_of::<String>()),
            );
            for style in &span.styles {
                total = total.saturating_add(style.capacity());
            }
            if let Some(destination) = &span.destination {
                total = total.saturating_add(destination.capacity());
            }
            total = total.saturating_add(span.grapheme_sources.heap_bytes());
        }
    }
    total = total.saturating_add(
        model
            .images
            .capacity()
            .saturating_mul(std::mem::size_of::<ImageSlot>()),
    );
    for slot in &model.images {
        total = total.saturating_add(slot.destination.capacity());
        total = total.saturating_add(slot.alt.capacity());
        if let Some(pixels) = &slot.pixels {
            total = total.saturating_add(pixels.rgba.capacity());
        }
    }
    total
}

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
    native_images: bool,
    /// Plain-text (code file) mode: changes the whole layout shape.
    plain_text: bool,
    /// Syntax hint used in plain-text mode; different hints can
    /// highlight differently, so it is part of the identity.
    plain_language: Option<String>,
    /// Blank cells before content (and before the plain-mode gutter).
    left_padding: usize,
    /// Blank cells reserved after content.
    right_padding: usize,
    /// Badge-state epoch from `LayoutOptions` (see its docs): the
    /// resolver is an opaque `&dyn` that cannot be hashed, so its
    /// effective specs are identified purely by this epoch plus
    /// presence/`file_icons` below — callers MUST bump the epoch
    /// when resolver answers change, exactly as for
    /// `syntax_epoch`.
    badge_epoch: u64,
    badge_resolver_present: bool,
    badge_file_icons: bool,
    /// Active colour scheme (see `LayoutOptions::color_scheme`):
    /// `<picture>` candidate choice is part of layout identity.
    color_scheme: ColorScheme,
}

#[derive(Debug, Clone)]
struct LayoutCacheEntry {
    key: LayoutCacheKey,
    model: RenderModel,
    /// Insert-time size estimate (see [`estimate_render_model_bytes`]),
    /// stored so the hit path and budget enforcement never recount.
    estimated_bytes: usize,
}

/// Small LRU cache over [`crate::layout_with_syntax`] results, with
/// counters.
///
/// Retains up to a fixed number of recent models (default
/// [`DEFAULT_LAYOUT_CACHE_CAPACITY`]), subject to a total
/// estimated-byte budget ([`DEFAULT_LAYOUT_CACHE_BYTE_BUDGET`]). A
/// call whose key matches a retained entry returns a clone of its
/// model (a hit); any mismatch recomputes (a miss). Hits promote
/// their entry to most-recently-used; inserting past capacity or
/// past the byte budget evicts the least-recently-used entry first.
/// The most-recent entry is never evicted by the budget alone (a
/// single oversized model is retained by itself), and a byte budget
/// of `0` disables retention.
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
    byte_budget: usize,
    /// Front is least-recently-used, back is most-recently-used.
    entries: Vec<LayoutCacheEntry>,
    /// Sum of the retained entries' estimates, maintained on
    /// insert/evict/clear so budget checks are O(1).
    retained_bytes: usize,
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

    /// Creates an empty cache retaining up to `capacity` results,
    /// under the default byte budget
    /// ([`DEFAULT_LAYOUT_CACHE_BYTE_BUDGET`]). `capacity == 0`
    /// disables retention.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self::with_capacity_and_byte_budget(capacity, DEFAULT_LAYOUT_CACHE_BYTE_BUDGET)
    }

    /// Creates an empty cache retaining up to `capacity` results
    /// with a total estimated-byte budget of `byte_budget` for
    /// retained models (see [`DEFAULT_LAYOUT_CACHE_BYTE_BUDGET`] for
    /// how the budget interacts with entry capacity and the
    /// single-entry floor). `capacity == 0` or `byte_budget == 0`
    /// disables retention.
    #[must_use]
    pub fn with_capacity_and_byte_budget(capacity: usize, byte_budget: usize) -> Self {
        Self {
            capacity,
            byte_budget,
            entries: Vec::new(),
            retained_bytes: 0,
            hits: 0,
            misses: 0,
        }
    }

    /// Maximum number of retained results.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Total estimated-byte budget for retained models. `0`
    /// disables retention; a single retained entry may exceed a
    /// non-zero budget alone (see
    /// [`DEFAULT_LAYOUT_CACHE_BYTE_BUDGET`]).
    #[must_use]
    pub fn byte_budget(&self) -> usize {
        self.byte_budget
    }

    /// Estimated bytes currently retained, per this module's
    /// insert-time size estimator (see the budget constant's docs).
    /// Maintained incrementally; never recomputed on this call.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        self.retained_bytes
    }

    /// Evicts the least-recently-used entry (the front), keeping
    /// `retained_bytes` in sync.
    fn evict_least_recent(&mut self) {
        if !self.entries.is_empty() {
            let evicted = self.entries.remove(0);
            self.retained_bytes = self.retained_bytes.saturating_sub(evicted.estimated_bytes);
        }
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
        self.retained_bytes = 0;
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
    /// (see [`LayoutCache::layout_cached_without_syntax`]). The same
    /// contract applies to `opts.badge_epoch` for the opaque badge
    /// resolver: bump it whenever resolver specs or its `file_icons`
    /// answer change.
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
            native_images: opts.native_images,
            plain_text: opts.plain_text,
            plain_language: opts.plain_language.clone(),
            left_padding: opts.left_padding,
            right_padding: opts.right_padding,
            badge_epoch: opts.badge_epoch,
            badge_resolver_present: opts.badge_resolver.is_some(),
            badge_file_icons: crate::badge::file_icons(opts.badge_resolver.as_deref()),
            color_scheme: opts.color_scheme,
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
        if self.capacity > 0 && self.byte_budget > 0 {
            // Size estimate is computed once, here on the insert
            // path; the hit path above never recounts retained
            // text or grapheme maps.
            let estimated_bytes = estimate_render_model_bytes(&model, key.source.source_len());
            self.retained_bytes = self.retained_bytes.saturating_add(estimated_bytes);
            self.entries.push(LayoutCacheEntry {
                key,
                model: model.clone(),
                estimated_bytes,
            });
            while self.entries.len() > self.capacity {
                self.evict_least_recent();
            }
            // Byte budget, least-recently-used first. The `> 1`
            // floor keeps the most-recent entry even when it alone
            // exceeds the budget (see the budget constant's docs).
            while self.retained_bytes > self.byte_budget && self.entries.len() > 1 {
                self.evict_least_recent();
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

#[cfg(test)]
mod tests {
    use tide_markdown_api::MarkdownParser;
    use tide_markdown_pulldown::PulldownParser;
    use tide_types::Revision;

    use super::*;

    fn parse_doc(source: &str) -> Document {
        PulldownParser::new()
            .parse(source, Revision::INITIAL)
            .expect("parse")
    }

    fn lay(cache: &mut LayoutCache, document: &Document, source: &str, width: usize) {
        let _ =
            cache.layout_cached_without_syntax(document, source, None, LayoutOptions::new(width));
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

    fn estimated_at_width(document: &Document, source: &str, width: usize) -> usize {
        let model = layout_with_syntax(document, source, None, LayoutOptions::new(width), None);
        estimate_render_model_bytes(&model, source.len())
    }

    #[test]
    fn estimator_counts_span_grapheme_map() {
        let make = |graphemes: Vec<SourceRange>| {
            let mut model = RenderModel::new(Revision::INITIAL, 40);
            model
                .lines
                .push(Line::with_spans(vec![Span::new("abcd", "text", graphemes)]));
            model
        };
        // Distinct, non-contiguous ranges stay Mixed (explicit Vec)
        // and are charged at capacity; contiguous/repeated spans now
        // compact to O(1) and charge ~0 (see heap_bytes docs).
        let disjoint = [
            SourceRange::from_usize_pair(0, 1),
            SourceRange::from_usize_pair(5, 6),
            SourceRange::from_usize_pair(9, 10),
            SourceRange::from_usize_pair(20, 21),
        ]
        .to_vec();
        let bare = estimate_render_model_bytes(&make(Vec::new()), 4);
        let mapped = estimate_render_model_bytes(&make(disjoint), 4);
        assert_eq!(
            mapped - bare,
            4 * std::mem::size_of::<SourceRange>(),
            "the explicit per-grapheme map is charged at capacity"
        );
    }

    #[test]
    fn byte_budget_evicts_least_recently_used_until_under_budget() {
        // Budget fitting any two of the three width variants, with
        // capacity (8) deliberately not the limiting factor.
        let source = "Hello brave world";
        let doc = parse_doc(source);
        let ests = [
            estimated_at_width(&doc, source, 40),
            estimated_at_width(&doc, source, 41),
            estimated_at_width(&doc, source, 42),
        ];
        let smallest = ests.iter().min().expect("widths");
        let budget: usize = ests.iter().sum::<usize>().saturating_sub(*smallest);
        assert!(budget > 0);
        let mut cache = LayoutCache::with_capacity_and_byte_budget(8, budget);
        assert_eq!(cache.capacity(), 8);
        assert_eq!(cache.byte_budget(), budget);

        lay(&mut cache, &doc, source, 40);
        lay(&mut cache, &doc, source, 41);
        assert_counters(&cache, 0, 2, 2);
        assert!(cache.retained_bytes() <= cache.byte_budget());

        // Touching width 40 makes width 41 the least-recently-used.
        lay(&mut cache, &doc, source, 40);
        assert_counters(&cache, 1, 2, 2);

        // Inserting width 42 exceeds the byte budget and evicts
        // width 41 (LRU), not the just-touched width 40.
        lay(&mut cache, &doc, source, 42);
        assert_counters(&cache, 1, 3, 2);
        assert!(cache.retained_bytes() <= cache.byte_budget());
        lay(&mut cache, &doc, source, 40);
        assert_counters(&cache, 2, 3, 2);
        lay(&mut cache, &doc, source, 41);
        assert_counters(&cache, 2, 4, 2);
        assert!(cache.retained_bytes() <= cache.byte_budget());
    }

    #[test]
    fn entry_larger_than_budget_is_retained_alone() {
        // A 1-byte budget fits no model, yet the most-recent entry
        // is retained by itself (the single-entry floor): the
        // active huge document keeps hitting instead of re-laying
        // out on every cursor move, and older models never stack
        // next to it.
        let source = "Hello brave world";
        let doc = parse_doc(source);
        let mut cache = LayoutCache::with_capacity_and_byte_budget(4, 1);

        lay(&mut cache, &doc, source, 40);
        assert_counters(&cache, 0, 1, 1);
        assert!(cache.retained_bytes() > cache.byte_budget());
        lay(&mut cache, &doc, source, 40);
        assert_counters(&cache, 1, 1, 1);

        lay(&mut cache, &doc, source, 41);
        assert_counters(&cache, 1, 2, 1);
        lay(&mut cache, &doc, source, 40);
        assert_counters(&cache, 1, 3, 1);
    }

    #[test]
    fn under_budget_default_cache_behaves_as_before() {
        let source = "Hello world";
        let doc = parse_doc(source);
        let mut cache = LayoutCache::new();
        assert_eq!(cache.capacity(), DEFAULT_LAYOUT_CACHE_CAPACITY);
        assert_eq!(cache.byte_budget(), DEFAULT_LAYOUT_CACHE_BYTE_BUDGET);

        lay(&mut cache, &doc, source, 40);
        lay(&mut cache, &doc, source, 40);
        assert_counters(&cache, 1, 1, 1);
        assert!(cache.retained_bytes() > 0);
        assert!(cache.retained_bytes() <= cache.byte_budget());
    }

    #[test]
    fn zero_byte_budget_disables_retention() {
        let source = "Hello world";
        let doc = parse_doc(source);
        let mut cache = LayoutCache::with_capacity_and_byte_budget(4, 0);
        lay(&mut cache, &doc, source, 40);
        lay(&mut cache, &doc, source, 40);
        assert_counters(&cache, 0, 2, 0);
        assert_eq!(cache.retained_bytes(), 0);
    }
}
