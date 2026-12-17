//! Per-unit height index: exact width-only height estimation over
//! the base [`layout_units_base`] decomposition, with prefix sums
//! for absolute-line lookup and estimate-then-refine repair
//! (windowed-layout design §2.2, §4.1, slice 1).
//!
//! The estimator simulates [`crate::rendered::rendered_lines`]'s
//! greedy wrap width-only (sharing [`crate::rendered::prefix_widths`]),
//! the code-card body split, the verbatim-source chunk count, and
//! the table grid width phase — so every rendered-form height is
//! *exact*, not approximate. The single inexact case is a
//! sole-image unit whose pixel dimensions are unknown at build
//! time: it is estimated as the 3-row card and refined on
//! materialization (error bounded by the pixel-slot rows 1–20,
//! windowed-layout §3.7). Revealed-form heights never occur here:
//! the index is built from the cursor-free base decomposition, and
//! the cursor unit's revealed form is materialized directly and
//! recorded with [`HeightIndex::refine`].
//!
//! [`layout_units_base`]: crate::units::layout_units_base

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

use tide_document::{Block, BlockKind, Document, InlineKind, TaskState};
use tide_types::{ByteOffset, Revision};
use unicode_segmentation::UnicodeSegmentation;

use crate::LayoutImageMode;
use crate::LayoutOptions;
use crate::inline_style::task_marker_style;
use crate::rendered::prefix_widths;
use crate::source_lines::source_line_count;
use crate::spans::grapheme_width;
use crate::tables::{MIN_COL_WIDTH, cell_text_width, grid_total_width, table_column_widths};
use crate::units::{LayoutUnit, UnitKind, layout_units_base, plain_row_units};

/// Deterministic hash of a collapsed-details id set: sorted ids,
/// length-prefixed, FNV-1a 64 over little-endian bytes. This
/// mirrors `collapsed_details_hash` in `cache.rs` (same algorithm,
/// duplicated because the cache module's hashing stays private to
/// the layout cache in this slice — keep the two in sync if either
/// changes; a mismatch only costs a missed index reuse, never a
/// wrong height, because [`HeightIndex::matches`] compares keys
/// built by this same function on both sides... except against a
/// cache key, which this hash is never compared with).
fn collapsed_details_hash(collapsed: &HashSet<u64>) -> u64 {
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

/// The inputs a [`HeightIndex`] is built for (windowed-layout
/// §2.2). Reuse is valid only while the key matches (and the
/// document revision is unchanged): cursor byte, selection, search
/// matches/current, and syntax presence/epoch are deliberately
/// *not* in the key — none of them changes a line count. Left
/// padding is folded into `content_width`, exactly as
/// `layout_with_syntax` normalizes the width before wrapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeightKey {
    /// Content width in cells: `opts.width` minus left/right
    /// padding, `max(1)`, as `layout_with_syntax` normalizes it.
    pub content_width: usize,
    /// Tab width, `max(1)`.
    pub tab_width: usize,
    /// Deterministic hash of the sorted collapsed-details ids
    /// (see this module's `collapsed_details_hash`).
    pub collapsed_details_hash: u64,
    /// How block images are slotted (card vs pixel geometry
    /// changes sole-image heights).
    pub image_mode: LayoutImageMode,
    /// Plain-text mode (windowed-layout §3.9 slice 4): plain units
    /// are source rows, and the flag is part of the identity so a
    /// plain/markdown switch can never alias. The plain content
    /// width additionally subtracts the line-number gutter inside
    /// the estimator; the gutter width is a function of the source
    /// row count, which is fixed for a given revision (the only
    /// reuse condition besides this key), so it needs no separate
    /// key field. Syntax presence/epoch is deliberately absent for
    /// plain rows too: highlighting changes styles only, never the
    /// hard-wrap widths (see `plain_text_lines`).
    pub plain_text: bool,
    /// Badge-state epoch from `LayoutOptions` (see its docs):
    /// badge pill widths feed rendered heights, so a spec change
    /// signalled by an epoch bump must not reuse a stale index.
    pub badge_epoch: u64,
    /// Whether a badge resolver is wired and its `file_icons`
    /// answer (pill caps change pill widths, hence heights).
    /// The resolver's identity beyond the epoch is the caller's
    /// contract, exactly like the syntax epoch in the layout
    /// cache.
    pub badge_resolver_present: bool,
    pub badge_file_icons: bool,
    /// Active colour scheme (see `LayoutOptions::color_scheme`):
    /// `<picture>` candidate choice changes pill widths and
    /// sole-image destinations, hence heights.
    pub color_scheme: crate::ColorScheme,
}

impl HeightKey {
    /// The key `opts` would build an index under: content width
    /// normalized exactly as `layout_with_syntax` does, tab width
    /// floored at 1. Cursor, selection, search, syntax, and pixel
    /// contents are excluded by construction (pixel *dimensions*
    /// may refine individual image units, never the key).
    #[must_use]
    pub fn from_opts(opts: &LayoutOptions) -> Self {
        let width = opts.width.max(1);
        let content_width = width
            .saturating_sub(opts.left_padding.saturating_add(opts.right_padding))
            .max(1);
        Self {
            content_width,
            tab_width: opts.tab_width.max(1),
            collapsed_details_hash: collapsed_details_hash(&opts.collapsed_details),
            image_mode: opts.image_mode,
            plain_text: opts.plain_text,
            badge_epoch: opts.badge_epoch,
            badge_resolver_present: opts.badge_resolver.is_some(),
            badge_file_icons: crate::badge::file_icons(opts.badge_resolver.as_deref()),
            color_scheme: opts.color_scheme,
        }
    }
}

/// Height facts for one layout unit: the blank separator charged
/// to it (charged to the *following* unit, §2.2), its content line
/// count, and whether that count is exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitHeight {
    separator: u32,
    content: u32,
    exact: bool,
}

impl UnitHeight {
    /// Blank separator lines before this unit's content: 0 or 1.
    #[must_use]
    pub fn separator(&self) -> u32 {
        self.separator
    }

    /// Content lines emitted by the unit (0 if hidden/non-emitting).
    #[must_use]
    pub fn content(&self) -> u32 {
        self.content
    }

    /// Total advance of the unit: `separator + content`.
    #[must_use]
    pub fn advance(&self) -> u32 {
        self.separator.saturating_add(self.content)
    }

    /// Whether `content` is the exact rendered-form line count at
    /// this key. True by construction for every kind except a
    /// sole-image unit with unknown pixel dimensions (estimated as
    /// the card height); [`HeightIndex::refine`] sets it once a
    /// unit has been materialized (e.g. a revealed cursor unit).
    #[must_use]
    pub fn is_exact(&self) -> bool {
        self.exact
    }
}

/// Prefix sums over the base layout units of one document at one
/// [`HeightKey`]: absolute line of every unit in O(units) small
/// integers, replacing the O(graphemes) full model for questions
/// of *where* a unit/line/byte sits (windowed-layout §2.2).
///
/// `prefix[i]` is the absolute line of unit `i`'s separator (or
/// its content when it has no separator); `prefix` has
/// `unit_count + 1` entries and `prefix[unit_count]` is the total
/// line count. Separator lines belong to the unit that follows
/// them; zero-advance (hidden/non-emitting) units share their
/// successor's start line and never satisfy
/// [`unit_at_line`](Self::unit_at_line).
///
/// In plain-text mode (slice 4, §3.9) the units are the source
/// rows of `plain_row_units`: `units` is empty, `heights`/
/// `prefix` are parallel to the rows (every row emits, never with
/// a separator), and byte lookups go through `plain_starts`.
#[derive(Debug, Clone, Eq)]
pub struct HeightIndex {
    revision: Revision,
    key: HeightKey,
    /// Markdown base units, parallel to `heights`. Empty in plain
    /// mode, where units are source rows instead (slice 4).
    units: Vec<LayoutUnit>,
    heights: Vec<UnitHeight>,
    prefix: Vec<usize>,
    /// Plain mode only: absolute byte offset of each source row's
    /// first byte, parallel to `heights` (`plain_row_units` starts).
    /// Empty in markdown mode. Row *i*'s byte range is
    /// `plain_starts[i]..plain_starts[i + 1]` (or `..plain_source_len`
    /// for the last row), so the `\n` (and any `\r` of a CRLF pair)
    /// terminating a row belongs to that row — the same attribution
    /// cursor-line semantics use.
    plain_starts: Vec<usize>,
    /// Plain mode only: byte length of the indexed source.
    plain_source_len: usize,
    /// Char-alignment memo (see
    /// [`HeightIndex::alignment_verdict`]): the verdict of the
    /// [`crate::sanitized_document`] scan run by the markdown
    /// `build` path, keyed on the exact block allocation it ran
    /// over. Plain builds never scan (plain layout ignores block
    /// ranges), so they leave this unchecked. Excluded from
    /// `PartialEq` below: a cache keyed on allocation identity is
    /// not part of the index's value identity.
    alignment_checked: bool,
    alignment_source_len: usize,
    alignment_blocks_ptr: usize,
    alignment_blocks_len: usize,
    /// The snapped clone when the build-time scan found a
    /// misaligned range; `None` when it found the document aligned
    /// (the common case — no clone is retained).
    sanitized: Option<Box<Document>>,
    /// Markdown mode only: per-block table column widths computed once
    /// at build time (they were rescanned on every window layout —
    /// the hull plus each refined unit). Keyed on revision, block count
    /// and `tab_width` (see `table_widths`); excluded from `PartialEq`.
    table_widths: Option<std::sync::Arc<Vec<Option<usize>>>>,
    table_tab_width: usize,
}

/// Value identity of a [`HeightIndex`]: every field except the
/// alignment memo (allocation-keyed cache state, see the field
/// docs on `alignment_checked`). Two indexes built from different
/// allocations of equal documents compare equal, exactly as
/// before the memo existed.
impl PartialEq for HeightIndex {
    fn eq(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.key == other.key
            && self.units == other.units
            && self.heights == other.heights
            && self.prefix == other.prefix
            && self.plain_starts == other.plain_starts
            && self.plain_source_len == other.plain_source_len
    }
}

/// The char-alignment verdict for one [`sanitized_document`][crate::sanitized_document]
/// scan, as memoized by [`HeightIndex::build`].
pub(crate) enum AlignmentVerdict<'a> {
    /// This index's build-time scan already proved this exact
    /// document aligned against a source of this length: use the
    /// document as-is, without rescanning.
    Aligned,
    /// The scan found misalignment; this is the snapped clone to
    /// lay out instead (retained by the index, so windowed calls
    /// never rescan or re-clone).
    Sanitized(&'a Document),
    /// The memo does not identify this document (different
    /// revision, source length, block count, or block allocation):
    /// the caller must run the scan itself. This is the fallback
    /// for hand-built/provider documents and for documents cloned
    /// or spliced since the index was built.
    Unchecked,
}

impl HeightIndex {
    /// Builds the index for `document` (parsed from `source` at
    /// `document.revision`) under `opts`, estimating every base
    /// unit's height width-only (see the module docs).
    ///
    /// `image_dims` supplies pixel `(width, height)` for a sole
    /// image destination when known without decoding (e.g. from
    /// an image cache); destinations it does not know fall back
    /// to the dimensions in `opts.images`, and destinations known
    /// to neither are estimated as card height (inexact). The
    /// closure is assumed to describe the same pixels
    /// materialization will use — dimensions are what heights
    /// depend on, never pixel contents.
    ///
    /// Plain-text mode (§3.9 slice 4): units are the source rows
    /// of `plain_row_units(source)` (the document is ignored except
    /// for its revision — plain layout is source-driven, and the
    /// app's code-file document is empty), each row's height is the
    /// exact hard-wrap count at the plain content width (terminal
    /// width minus both paddings and the line-number gutter whose
    /// digit count derives from the total row count). Every plain
    /// height is exact: syntax styles never affect wrap widths, and
    /// there is no reveal form in plain mode.
    #[must_use]
    pub fn build(
        document: &Document,
        source: &str,
        opts: &LayoutOptions,
        image_dims: &dyn Fn(&str) -> Option<(u32, u32)>,
    ) -> Self {
        let key = HeightKey::from_opts(opts);
        if opts.plain_text {
            let rows = plain_row_units(source);
            let digits = rows.len().to_string().len().max(1);
            let gutter_width = digits + 1;
            let content_width = opts
                .width
                .max(1)
                .saturating_sub(
                    opts.left_padding
                        .saturating_add(opts.right_padding)
                        .saturating_add(gutter_width),
                )
                .max(1);
            let tab_width = opts.tab_width.max(1);
            let mut heights: Vec<UnitHeight> = Vec::with_capacity(rows.len());
            let mut prefix: Vec<usize> = Vec::with_capacity(rows.len() + 1);
            prefix.push(0);
            let mut total = 0usize;
            for row in &rows {
                let content = estimate_plain_row_height(row.text, content_width, tab_width);
                heights.push(UnitHeight {
                    separator: 0,
                    content: u32::try_from(content).unwrap_or(u32::MAX),
                    exact: true,
                });
                total = total.saturating_add(content);
                prefix.push(total);
            }
            return Self {
                revision: document.revision,
                key,
                units: Vec::new(),
                heights,
                prefix,
                plain_starts: rows.iter().map(|row| row.start).collect(),
                plain_source_len: source.len(),
                // Plain layout never consults block ranges, so no
                // alignment scan runs (or is memoized) here.
                alignment_checked: false,
                alignment_source_len: 0,
                alignment_blocks_ptr: 0,
                alignment_blocks_len: 0,
                sanitized: None,
                table_widths: None,
                table_tab_width: 0,
            };
        }
        // Same defensive alignment as materialization (see
        // `crate::sanitized_document`) so estimates are computed
        // over the ranges the materializer will actually emit.
        // The verdict (and the snapped clone, when any) is memoized
        // on the returned index keyed by this document's block
        // allocation — `alignment_verdict` — so the windowed path
        // (build → hull window → per-unit refine windows) pays
        // this whole-document scan once per keystroke, not once
        // per window call. The allocation is captured from the
        // *caller's* document, before the sanitized shadow below:
        // moving a `Document` (as the app does into its state
        // between build and window) preserves the allocation.
        let alignment_blocks_ptr = document.blocks.as_ptr() as usize;
        let alignment_blocks_len = document.blocks.len();
        let alignment_source_len = source.len();
        let sanitized = crate::sanitized_document(document, source);
        let document = sanitized.as_ref().unwrap_or(document);
        let units = layout_units_base(document, &opts.collapsed_details);
        let table_widths = table_column_widths(document, opts.tab_width);
        // Pixel dimensions for the estimator: the caller's lookup
        // first (cache dims without decoded pixels), then the
        // dims of any pixels already in `opts.images`. Zero-sized
        // dimensions are unusable (materialization filters them
        // out and slots a card), so they count as unknown here too.
        let dims_of = |destination: &str| -> Option<(u32, u32)> {
            image_dims(destination)
                .filter(|&(w, h)| w > 0 && h > 0)
                .or_else(|| {
                    opts.images
                        .get(destination)
                        .filter(|pixels| pixels.width > 0 && pixels.height > 0)
                        .map(|pixels| (pixels.width, pixels.height))
                })
        };
        let heights: Vec<UnitHeight> = units
            .iter()
            .map(|unit| {
                estimate_unit_height(
                    unit,
                    document,
                    source,
                    key.content_width,
                    opts.tab_width,
                    &opts.collapsed_details,
                    &table_widths,
                    opts.image_mode,
                    &dims_of,
                    opts.badge_resolver.as_deref(),
                    opts.color_scheme,
                )
            })
            .collect();
        let mut prefix: Vec<usize> = Vec::with_capacity(units.len() + 1);
        prefix.push(0);
        let mut total = 0usize;
        for height in &heights {
            total = total.saturating_add(usize::try_from(height.advance()).unwrap_or(usize::MAX));
            prefix.push(total);
        }
        Self {
            revision: document.revision,
            key,
            units,
            heights,
            prefix,
            plain_starts: Vec::new(),
            plain_source_len: 0,
            alignment_checked: true,
            alignment_source_len,
            alignment_blocks_ptr,
            alignment_blocks_len,
            sanitized: sanitized.map(Box::new),
            table_widths: Some(std::sync::Arc::new(table_widths)),
            table_tab_width: opts.tab_width,
        }
    }

    /// Document revision this index was built from.
    #[must_use]
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// The [`HeightKey`] this index was built under.
    #[must_use]
    pub fn key(&self) -> HeightKey {
        self.key
    }

    /// Whether this index may be reused for `revision` laid out
    /// under `opts`: same revision and same [`HeightKey`].
    /// Cursor/selection/search/syntax differences in `opts` do
    /// not affect the answer (they are not keyed), by design.
    #[must_use]
    pub fn matches(&self, revision: Revision, opts: &LayoutOptions) -> bool {
        self.revision == revision && self.key == HeightKey::from_opts(opts)
    }

    /// The memoized char-alignment verdict for `document` laid out
    /// against `source` (see [`AlignmentVerdict`]).
    ///
    /// The memo applies only when every part of the key matches
    /// the build-time scan: same revision, same source length,
    /// same block count, and the *same block allocation* — the
    /// last condition is what keeps a hand-built or cloned
    /// document that merely shares a revision/length from being
    /// trusted. A document mutated in place is outside the
    /// revision contract every index consumer already relies on
    /// (a splice both bumps the revision and stores a new one on
    /// the document), and any other deviation — clone, splice,
    /// reallocation, rebuilt blocks — falls back to
    /// [`AlignmentVerdict::Unchecked`], i.e. a fresh scan. The
    /// guard is therefore never weakened into trust in how ranges
    /// originated (parser emission or suffix shifting); it is
    /// only ever *reused* for the exact allocation already
    /// scanned.
    pub(crate) fn alignment_verdict<'a>(
        &'a self,
        document: &'a Document,
        source: &str,
    ) -> AlignmentVerdict<'a> {
        if !self.alignment_checked
            || self.key.plain_text
            || self.revision != document.revision
            || self.alignment_source_len != source.len()
            || self.alignment_blocks_len != document.blocks.len()
            || self.alignment_blocks_ptr != document.blocks.as_ptr() as usize
        {
            return AlignmentVerdict::Unchecked;
        }
        match &self.sanitized {
            Some(clean) => AlignmentVerdict::Sanitized(clean),
            None => AlignmentVerdict::Aligned,
        }
    }

    /// The table column widths memoized at build time for `document`
    /// under `tab_width`; `None` when the memo does not identify it (the
    /// caller recomputes). Keyed on revision and block count, not on the
    /// block allocation: the parse cache hands out clones of one parse
    /// (new allocations, same revision), and the windowed path already
    /// treats revision as the identity of an index
    /// ([`HeightIndex::matches`]).
    pub(crate) fn table_widths(
        &self,
        document: &Document,
        tab_width: usize,
    ) -> Option<std::sync::Arc<Vec<Option<usize>>>> {
        if self.key.plain_text
            || self.revision != document.revision
            || self.table_tab_width != tab_width
            || self.alignment_blocks_len != document.blocks.len()
        {
            return None;
        }
        self.table_widths.clone()
    }

    /// Number of layout units (including zero-advance ones). In
    /// plain mode these are the source rows (`plain_starts` length,
    /// which is also `heights` length).
    #[must_use]
    pub fn unit_count(&self) -> usize {
        if self.key.plain_text {
            self.heights.len()
        } else {
            self.units.len()
        }
    }

    /// Total (estimated, unless every unit is exact) visual line
    /// count of the whole document.
    #[must_use]
    pub fn total_lines(&self) -> usize {
        self.prefix.last().copied().unwrap_or(0)
    }

    /// Height facts for `unit`, if it is in range.
    #[must_use]
    pub fn unit_height(&self, unit: usize) -> Option<UnitHeight> {
        self.heights.get(unit).copied()
    }

    /// Content line count for `unit`, if it is in range.
    #[must_use]
    pub fn content_lines(&self, unit: usize) -> Option<u32> {
        self.heights.get(unit).map(|height| height.content)
    }

    /// Whether `unit`'s height is exact (see [`UnitHeight::is_exact`]).
    #[must_use]
    pub fn is_exact(&self, unit: usize) -> Option<bool> {
        self.heights.get(unit).map(|height| height.exact)
    }

    /// Whether every unit's height is exact, i.e. `total_lines()`
    /// is the true line count (windowed-layout invariant I4).
    #[must_use]
    pub fn all_exact(&self) -> bool {
        self.heights.iter().all(|height| height.exact)
    }

    /// Absolute line at which `unit` starts (its separator line,
    /// or its first content line when it has no separator).
    /// `unit_count` is accepted and yields `total_lines()`.
    #[must_use]
    pub fn start_line_of_unit(&self, unit: usize) -> Option<usize> {
        self.prefix.get(unit).copied()
    }

    /// The base layout units, parallel to the height facts. These
    /// are the cursor-free decomposition; materialization applies
    /// reveal on top (see `crate::units::effective_units`).
    #[must_use]
    pub(crate) fn base_units(&self) -> &[LayoutUnit] {
        &self.units
    }

    /// Unit covering absolute visual `line` (binary search over
    /// the prefix sums). Separator lines belong to the following
    /// unit; zero-advance units never satisfy this. `None` when
    /// `line >= total_lines()`.
    #[must_use]
    pub fn unit_at_line(&self, line: usize) -> Option<usize> {
        if line >= self.total_lines() {
            return None;
        }
        // First unit whose end is past `line`: partition the
        // unit-end prefix entries (`prefix[1..]`, non-decreasing)
        // at `<= line`. Zero-advance units end where they start,
        // so a line at their start resolves to the next emitting
        // unit, as required.
        let unit = self.prefix[1..].partition_point(|&end| end <= line);
        (unit < self.unit_count()).then_some(unit)
    }

    /// Unit containing source byte `byte` (a raw UTF-8 byte offset
    /// at this public boundary), via
    /// [`Document::block_index_at_byte`] mapped through the unit
    /// partition. `None` when no block contains the byte (gaps
    /// between blocks, past the end) — mandated-unit lookup by
    /// byte goes through here, never through lines (§2.2).
    ///
    /// Plain mode (slice 4): `document` is ignored (plain layout is
    /// source-driven). The row whose `[start, next_start)` byte
    /// range contains `byte` wins, so a row's terminating `\r`/`\n`
    /// bytes belong to that row, and EOF (`byte == source len`)
    /// belongs to the last row — including when the source ends
    /// with a newline and `plain_row_units` popped the phantom
    /// trailing row. Bytes past the source length miss.
    #[must_use]
    pub fn unit_at_byte(&self, document: &Document, byte: usize) -> Option<usize> {
        if self.key.plain_text {
            if self.plain_starts.is_empty() || byte > self.plain_source_len {
                return None;
            }
            let candidate = self.plain_starts.partition_point(|&start| start <= byte);
            return candidate.checked_sub(1);
        }
        let block_index = document.block_index_at_byte(ByteOffset(byte))?;
        // Units partition the blocks in order; the candidate is
        // the last unit starting at or before this block.
        let candidate = self
            .units
            .partition_point(|unit| unit.block_start <= block_index);
        if candidate == 0 {
            return None;
        }
        let unit = candidate - 1;
        (block_index < self.units[unit].block_end).then_some(unit)
    }

    /// Unit containing block `block_index` (blocks are partitioned
    /// by the units in order). `None` when out of range. App-side
    /// mandated-unit lookup uses this for cursor bytes that fall in
    /// the gaps between blocks, where
    /// [`unit_at_byte`](Self::unit_at_byte) misses. Always `None`
    /// in plain mode (there are no blocks; [`unit_at_byte`] covers
    /// every in-source byte there).
    #[must_use]
    pub fn unit_for_block(&self, block_index: usize) -> Option<usize> {
        if self.key.plain_text {
            return None;
        }
        let candidate = self
            .units
            .partition_point(|unit| unit.block_start <= block_index);
        if candidate == 0 {
            return None;
        }
        let unit = candidate - 1;
        (block_index < self.units[unit].block_end).then_some(unit)
    }

    /// Block span `[block_start, block_end)` of `unit`, if in range:
    /// the blocks a materialization of this unit lays out. The app
    /// uses it to bound find-match clipping and image resolution to
    /// the materialized hull (windowed-layout §3.4/§3.7). Always
    /// `None` in plain mode (no blocks — see
    /// [`unit_byte_range`](Self::unit_byte_range)).
    #[must_use]
    pub fn unit_block_range(&self, unit: usize) -> Option<Range<usize>> {
        self.units
            .get(unit)
            .map(|unit| unit.block_start..unit.block_end)
    }

    /// Source byte range `[start, end)` of plain row `unit`: from
    /// the row's first byte to the next row's first byte (or the
    /// source length for the last row), so the row's terminating
    /// `\r`/`\n` belong to it. `None` in markdown mode and out of
    /// range. The app uses consecutive rows' ranges to clip find
    /// matches to a plain materialized hull (§3.4), the plain
    /// analogue of [`unit_block_range`](Self::unit_block_range).
    #[must_use]
    pub fn unit_byte_range(&self, unit: usize) -> Option<Range<usize>> {
        if !self.key.plain_text {
            return None;
        }
        let start = *self.plain_starts.get(unit)?;
        let end = self
            .plain_starts
            .get(unit + 1)
            .copied()
            .unwrap_or(self.plain_source_len);
        Some(start..end)
    }

    /// Range of units intersecting absolute lines
    /// `[first, last_exclusive)` (the hull a window covering those
    /// lines must at least materialize). Clamped to the document:
    /// a window starting past the end yields `unit_count..unit_count`,
    /// an empty/inverted window yields an empty range at the unit
    /// covering `first`.
    #[must_use]
    pub fn range_for_lines(&self, first: usize, last_exclusive: usize) -> Range<usize> {
        let count = self.unit_count();
        if count == 0 {
            return 0..0;
        }
        let start = if first >= self.total_lines() {
            count
        } else {
            self.unit_at_line(first).unwrap_or(count)
        };
        if last_exclusive <= first {
            return start..start;
        }
        let end = if last_exclusive > self.total_lines() {
            count
        } else {
            self.unit_at_line(last_exclusive - 1)
                .map_or(count, |unit| unit + 1)
        };
        start..end.max(start)
    }

    /// Records a materialized unit's actual content line count,
    /// repairing the prefix suffix in O(units) (§2.2 slice 1: a
    /// plain `Vec` repair, no Fenwick tree). Returns the signed
    /// content delta (actual − previously recorded) so callers
    /// can anchor the scroll position (§4.2); `0` for an
    /// out-of-range unit, which is ignored rather than panicking.
    ///
    /// The unit's separator is *not* changed: separators are a
    /// whole-document decomposition fact, and the only units whose
    /// effective separator can differ from the base one are
    /// reveal-affected cursor units, whose materialization the
    /// caller accounts for when it stamps absolute lines.
    pub fn refine(&mut self, unit: usize, actual_content_lines: usize) -> i64 {
        let Some(height) = self.heights.get_mut(unit) else {
            return 0;
        };
        let recorded = i64::from(height.content);
        height.content = u32::try_from(actual_content_lines).unwrap_or(u32::MAX);
        height.exact = true;
        let delta = i64::from(height.content) - recorded;
        if delta == 0 {
            return 0;
        }
        let magnitude = delta.unsigned_abs() as usize;
        for start in &mut self.prefix[unit + 1..] {
            if delta > 0 {
                *start = start.saturating_add(magnitude);
            } else {
                *start = start.saturating_sub(magnitude);
            }
        }
        delta
    }
}

/// Estimated (or exact) content height of one base unit at
/// `width` (normalized content width), following the per-kind
/// table in windowed-layout §4.1. `table_widths` is the
/// whole-document per-block fallback column width vector from
/// [`table_column_widths`]; `dims_of` resolves sole-image pixel
/// dimensions (see [`HeightIndex::build`]).
#[allow(clippy::too_many_arguments)]
fn estimate_unit_height(
    unit: &LayoutUnit,
    document: &Document,
    source: &str,
    width: usize,
    tab_width: usize,
    collapsed_details: &HashSet<u64>,
    table_widths: &[Option<usize>],
    image_mode: LayoutImageMode,
    dims_of: &dyn Fn(&str) -> Option<(u32, u32)>,
    badge_resolver: Option<&dyn crate::BadgeResolver>,
    color_scheme: crate::ColorScheme,
) -> UnitHeight {
    let separator = u32::from(unit.separator);
    if !unit.emits {
        return UnitHeight {
            separator: 0,
            content: 0,
            exact: true,
        };
    }
    let start = unit.block_start;
    let (content, exact) = match unit.kind {
        UnitKind::DetailsStructural => (0, true),
        UnitKind::DetailsSynthetic => (1, true),
        UnitKind::DetailsSummary => (
            estimate_summary_height(
                &document.blocks[start],
                source,
                width,
                collapsed_details,
                badge_resolver,
                color_scheme,
            ),
            true,
        ),
        UnitKind::TableFallback => (
            estimate_fallback_height(
                document,
                start,
                unit.block_end,
                source,
                width,
                table_widths,
                badge_resolver,
                color_scheme,
            ),
            true,
        ),
        UnitKind::TableGrid => {
            match estimate_table_grid_height(
                &document.blocks[start..unit.block_end],
                width,
                tab_width,
                badge_resolver,
                color_scheme,
            ) {
                Some(height) => (height, true),
                // The grid does not fit even at minimum column
                // widths: materialization degrades to the same
                // cell-per-line fallback estimated here.
                None => (
                    estimate_fallback_height(
                        document,
                        start,
                        unit.block_end,
                        source,
                        width,
                        table_widths,
                        badge_resolver,
                        color_scheme,
                    ),
                    true,
                ),
            }
        }
        UnitKind::Block => {
            let block = &document.blocks[start];
            match sole_image_height(
                block,
                width,
                image_mode,
                dims_of,
                color_scheme,
                crate::badge::endpoint_host(badge_resolver),
            ) {
                Some((height, exact)) => (height, exact),
                None => (
                    estimate_block_height(
                        block,
                        source,
                        width,
                        table_widths[start],
                        badge_resolver,
                        color_scheme,
                    ),
                    true,
                ),
            }
        }
    };
    UnitHeight {
        separator,
        content: u32::try_from(content).unwrap_or(u32::MAX),
        exact,
    }
}

/// Height of the cell-per-line table fallback over
/// `blocks[start..end]`: Σ cell heights + one blank separator
/// between consecutive cells (mirroring `fallback_cell_lines`).
#[allow(clippy::too_many_arguments)]
fn estimate_fallback_height(
    document: &Document,
    start: usize,
    end: usize,
    source: &str,
    width: usize,
    table_widths: &[Option<usize>],
    badge_resolver: Option<&dyn crate::BadgeResolver>,
    color_scheme: crate::ColorScheme,
) -> usize {
    let mut height = 0usize;
    for (offset, index) in (start..end).enumerate() {
        if offset > 0 {
            height = height.saturating_add(1);
        }
        height = height.saturating_add(estimate_block_height(
            &document.blocks[index],
            source,
            width,
            table_widths[index],
            badge_resolver,
            color_scheme,
        ));
    }
    height
}

/// Height of a [`BlockKind::Block`] unit's block in rendered
/// form, dispatching exactly like `block_lines` with reveal off:
/// thematic breaks 1 line, code blocks card/plain body counts,
/// HTML blocks verbatim source lines, everything else rendered.
fn estimate_block_height(
    block: &Block,
    source: &str,
    width: usize,
    table_column_width: Option<usize>,
    badge_resolver: Option<&dyn crate::BadgeResolver>,
    color_scheme: crate::ColorScheme,
) -> usize {
    match block.kind {
        BlockKind::ThematicBreak => 1,
        BlockKind::CodeBlock { .. } => {
            let body = code_body_line_count(&block.text);
            if width.max(1) >= 8 {
                body.saturating_add(2)
            } else {
                body
            }
        }
        BlockKind::HtmlBlock => source_line_count(block, source),
        _ => estimate_rendered_height(
            block,
            width,
            table_column_width,
            false,
            badge_resolver,
            color_scheme,
        ),
    }
}

/// Body line count of a code block: lines split on `'\n'` /
/// `'\r\n'` / `'\r'` graphemes, with the trailing-partial-line
/// rule shared by `code_lines`/`code_card_lines` (the final
/// partial line counts iff it holds a grapheme, or the body is
/// otherwise empty).
fn code_body_line_count(text: &str) -> usize {
    let mut lines = 0usize;
    let mut current_has_grapheme = false;
    for grapheme in text.graphemes(true) {
        if matches!(grapheme, "\n" | "\r\n" | "\r") {
            lines += 1;
            current_has_grapheme = false;
        } else {
            current_has_grapheme = true;
        }
    }
    if current_has_grapheme || lines == 0 {
        lines += 1;
    }
    lines
}

/// Exact hard-wrap height of one plain-text source row at plain
/// content width `content_width` (windowed-layout §3.9 slice 4,
/// §4.1 plain row): a width-only simulation of the per-row loop in
/// `plain_text_lines` (`lib.rs`). A tab contributes `tab_width`
/// separate 1-cell pieces (each may wrap on its own, exactly as
/// the materializer pushes one piece per space), every other
/// grapheme contributes `grapheme_width(grapheme)`, and a piece
/// flushes the current visual line iff the chunk is non-empty and
/// adding it would exceed the content width. A grapheme wider
/// than the content width therefore occupies its own line, and
/// the row always ends with a final visual line (an empty row is
/// exactly 1). Syntax styles play no role: the materializer's
/// wrap decision uses these same widths for every piece.
///
/// `text` is the row text from `plain_row_units` (terminating
/// `\n` removed, a CRLF pair's `\r` already stripped), matching
/// what the materializer iterates.
fn estimate_plain_row_height(text: &str, content_width: usize, tab_width: usize) -> usize {
    let content_width = content_width.max(1);
    let tab_width = tab_width.max(1);
    // Flushes during this row; the final visual line is always
    // emitted (even for an empty row), hence height = flushes + 1.
    let mut lines = 1usize;
    let mut chunk_has_piece = false;
    let mut chunk_width = 0usize;
    let push_piece = |piece_width: usize,
                      lines: &mut usize,
                      chunk_has_piece: &mut bool,
                      chunk_width: &mut usize| {
        if *chunk_has_piece && chunk_width.saturating_add(piece_width) > content_width {
            *lines = lines.saturating_add(1);
            *chunk_width = 0;
            *chunk_has_piece = false;
        }
        *chunk_width = chunk_width.saturating_add(piece_width);
        *chunk_has_piece = true;
    };
    for grapheme in text.graphemes(true) {
        if grapheme == "\t" {
            for _ in 0..tab_width {
                push_piece(1, &mut lines, &mut chunk_has_piece, &mut chunk_width);
            }
        } else {
            push_piece(
                grapheme_width(grapheme),
                &mut lines,
                &mut chunk_has_piece,
                &mut chunk_width,
            );
        }
    }
    lines
}

/// Rendered height of a details Summary unit: the rendered lines
/// of the stripped inner text at the indicator-reduced width
/// (exactly `summary_lines`' construction), or — when stripping
/// fails to parse and materialization falls back to the block's
/// ordinary path — that path's height.
fn estimate_summary_height(
    block: &Block,
    source: &str,
    width: usize,
    collapsed_details: &HashSet<u64>,
    badge_resolver: Option<&dyn crate::BadgeResolver>,
    color_scheme: crate::ColorScheme,
) -> usize {
    match crate::stripped_summary(block) {
        Some((inner_text, inner_sources)) => {
            let indicator = crate::details_indicator(block.details_id, collapsed_details);
            let indicator_width: usize = indicator.graphemes(true).map(grapheme_width).sum();
            let mut stripped = block.clone();
            stripped.kind = BlockKind::Paragraph;
            stripped.text = inner_text;
            stripped.grapheme_sources = inner_sources;
            stripped.task = None;
            stripped.table_cell = None;
            stripped.footnote_label = None;
            estimate_rendered_height(
                &stripped,
                width.max(1).saturating_sub(indicator_width).max(1),
                None,
                false,
                badge_resolver,
                color_scheme,
            )
        }
        None => estimate_block_height(block, source, width, None, badge_resolver, color_scheme),
    }
}

/// Height of a sole-image block unit, if `block` slots as a block
/// image in rendered form: `(rows, exact)`. Mirrors
/// `pending_image_slot`'s predicate and geometry without pixels —
/// card mode is exactly 3 rows; known pixel dimensions give the
/// exact pixel-slot rows; unknown dimensions estimate the card
/// height inexactly. `None` when the block is not a sole image
/// (or the slot declines for width), leaving the rendered
/// estimate to apply.
fn sole_image_height(
    block: &Block,
    width: usize,
    image_mode: LayoutImageMode,
    dims_of: &dyn Fn(&str) -> Option<(u32, u32)>,
    color_scheme: crate::ColorScheme,
    endpoint_host: &str,
) -> Option<(usize, bool)> {
    if !matches!(
        block.kind,
        BlockKind::Paragraph | BlockKind::BlockQuote { .. }
    ) {
        return None;
    }
    // Mirror `pending_image_slot`: a sole `<picture>` resolves by
    // scheme before the sole-image predicate applies.
    let resolved = crate::badge::resolve_pictures(block, color_scheme, endpoint_host);
    let block = resolved.as_ref();
    let span = block.inlines.first()?;
    if block.inlines.len() != 1 || span.kind != InlineKind::Image || block.text != span.text {
        return None;
    }
    let destination = span.destination.as_deref()?;
    let quote_level = match &block.kind {
        BlockKind::BlockQuote { level, .. } => *level,
        _ => block.quote_level,
    };
    let col_offset = 2 * usize::from(quote_level);
    let available = width.max(1).saturating_sub(col_offset);
    if available < 4 {
        return None;
    }
    if image_mode == LayoutImageMode::Card {
        return Some((3, true));
    }
    match dims_of(destination) {
        Some((pixel_w, pixel_h)) => {
            // `pending_image_slot` geometry (dims validated > 0 by
            // the caller): cols0 = min(available, pw),
            // rows0 = ceil(ph * cols0 / pw / 2), capped at 20.
            let available64 = u64::try_from(available).unwrap_or(u64::MAX);
            let cols0 = available64.min(u64::from(pixel_w));
            let rows0 = (u64::from(pixel_h) * cols0).div_ceil(2 * u64::from(pixel_w));
            let rows = if rows0 > 20 { 20 } else { rows0.max(1) };
            Some((usize::try_from(rows).unwrap_or(usize::MAX), true))
        }
        None => Some((3, false)),
    }
}

/// Height of a table grid: replicates `table_grid_lines`' width
/// phase (natural per-column widths, shrink widest-leftmost one
/// cell at a time to [`MIN_COL_WIDTH`], failure ⇒ fallback) and
/// sums per-row cell heights. `None` when the grid cannot fit, in
/// which case materialization degrades to the fallback estimator.
fn estimate_table_grid_height(
    blocks: &[Block],
    available_width: usize,
    tab_width: usize,
    badge_resolver: Option<&dyn crate::BadgeResolver>,
    color_scheme: crate::ColorScheme,
) -> Option<usize> {
    if blocks.is_empty() || blocks.iter().any(|block| block.table_cell.is_none()) {
        return None;
    }
    // Rows by row index, columns by column; first cell wins a
    // duplicated (row, column) slot — as in `table_grid_lines`.
    let mut rows: BTreeMap<u32, BTreeMap<usize, &Block>> = BTreeMap::new();
    let mut column_count = 0usize;
    for block in blocks.iter() {
        let info = block.table_cell?;
        column_count = column_count.max(info.column + 1);
        rows.entry(info.row)
            .or_default()
            .entry(info.column)
            .or_insert(block);
    }
    if column_count == 0 {
        return None;
    }
    let quote_level = blocks
        .iter()
        .map(|block| block.quote_level)
        .max()
        .unwrap_or(0);
    let bars = "│ ".repeat(usize::from(quote_level));
    let bars_width: usize = bars.graphemes(true).map(grapheme_width).sum();

    let mut widths = vec![0usize; column_count];
    for row in rows.values() {
        for (column, block) in row {
            widths[*column] = widths[*column].max(cell_text_width(block, tab_width));
        }
    }
    let available = available_width.max(1);
    while grid_total_width(&widths, bars_width) > available {
        let mut candidate: Option<usize> = None;
        for (idx, &w) in widths.iter().enumerate() {
            if w <= MIN_COL_WIDTH {
                continue;
            }
            match candidate {
                Some(current) if widths[current] >= w => {}
                _ => candidate = Some(idx),
            }
        }
        let Some(idx) = candidate else { break };
        widths[idx] -= 1;
    }
    if grid_total_width(&widths, bars_width) > available {
        return None;
    }
    let has_header = rows.get(&0).is_some_and(|row| {
        row.values()
            .any(|block| block.table_cell.is_some_and(|info| info.header))
    });
    // Two borders + per-row max cell height (+ header separator).
    let mut height = 2usize;
    for (row_idx, row) in &rows {
        let row_height = (0..column_count)
            .map(|column| {
                row.get(&column).map_or(0, |block| {
                    estimate_rendered_height(
                        block,
                        widths[column],
                        None,
                        true,
                        badge_resolver,
                        color_scheme,
                    )
                })
            })
            .max()
            .unwrap_or(0)
            .max(1);
        height = height.saturating_add(row_height);
        if *row_idx == 0 && has_header {
            height = height.saturating_add(1);
        }
    }
    Some(height)
}

/// Greedy word-packing state for [`estimate_rendered_height`]:
/// the width-only mirror of `rendered_lines`' flush loop.
struct ChunkPacker {
    width: usize,
    continuation_width: usize,
    lines: usize,
    line_has_word: bool,
    line_width: usize,
    saw_word: bool,
}

impl ChunkPacker {
    fn push_chunk(&mut self, chunk_width: usize) {
        self.saw_word = true;
        let needed = if self.line_has_word {
            chunk_width + 1
        } else {
            chunk_width
        };
        if self.line_has_word && self.line_width.saturating_add(needed) > self.width {
            self.lines = self.lines.saturating_add(1);
            self.line_width = self.continuation_width;
            self.line_has_word = false;
            // Deliberately no `needed` recomputation: mirror
            // `rendered_lines` exactly — the joining-space charge
            // (+1) is carried over, so the first word on a
            // continuation line is charged a space that is not
            // drawn there. Recomputing it here would make the
            // estimator disagree with the materializer on every
            // wrap boundary (found by the oracle test).
        }
        self.line_width = self.line_width.saturating_add(needed);
        self.line_has_word = true;
    }

    /// Feeds one tokenized word: unchanged when it fits a full
    /// line, otherwise pre-split into grapheme chunks exactly as
    /// `rendered_lines` pre-splits (a chunk is flushed when the
    /// next grapheme would exceed `avail_full`; a grapheme wider
    /// than `avail_full` occupies its own over-wide chunk).
    fn push_word(&mut self, grapheme_widths: &[usize], word_width: usize, avail_full: usize) {
        if word_width <= avail_full {
            self.push_chunk(word_width);
            return;
        }
        let mut chunk_width = 0usize;
        let mut chunk_has_grapheme = false;
        for &grapheme_width in grapheme_widths {
            if chunk_width.saturating_add(grapheme_width) > avail_full && chunk_has_grapheme {
                self.push_chunk(chunk_width);
                // The current grapheme starts the next chunk.
                chunk_width = 0;
            }
            chunk_width = chunk_width.saturating_add(grapheme_width);
            chunk_has_grapheme = true;
        }
        if chunk_has_grapheme {
            self.push_chunk(chunk_width);
        }
    }
}

/// Exact rendered line count of `block` at content `width`,
/// computed width-only (windowed-layout §4.1): tokenize
/// `block.text` into words exactly as `rendered_lines` does
/// (whitespace graphemes separate and collapse to single joining
/// spaces; a task marker's first three graphemes collapse to one
/// glyph), pre-split over-wide words, then greedy-pack with the
/// shared [`prefix_widths`] budgets. No spans, styles, or sources
/// are built; `table_column_width` is accepted for signature
/// symmetry with `rendered_lines` — table padding never changes
/// a line count, so it cannot affect the result. Block alignment
/// padding likewise changes no line count. `<picture>` spans are
/// resolved under `color_scheme` first, exactly as the
/// materializer resolves them.
pub(crate) fn estimate_rendered_height(
    block: &Block,
    width: usize,
    table_column_width: Option<usize>,
    suppress_quote_prefix: bool,
    badge_resolver: Option<&dyn crate::BadgeResolver>,
    color_scheme: crate::ColorScheme,
) -> usize {
    let _ = table_column_width;
    let resolved = crate::badge::resolve_pictures(
        block,
        color_scheme,
        crate::badge::endpoint_host(badge_resolver),
    );
    let block = resolved.as_ref();
    let width = width.max(1);
    let (prefix_width, continuation_width) = prefix_widths(block, suppress_quote_prefix);
    let avail_full = width
        .saturating_sub(prefix_width.max(continuation_width))
        .max(1);
    // Badge pills, mirroring `rendered_lines`: placements in
    // original `block.text` grapheme coordinates, priced by pill
    // width at the same budget the materializer renders with.
    // Unresolvable badges keep their covered alt graphemes, so
    // they simply never enter these maps.
    let grapheme_count = block.text.graphemes(true).count();
    let badge_sources: Vec<Option<tide_types::SourceRange>> = (0..grapheme_count)
        .map(|index| block.grapheme_sources.get(index).copied())
        .collect();
    let mut pill_widths_at: std::collections::HashMap<usize, Vec<usize>> =
        std::collections::HashMap::new();
    let mut badge_covered: std::collections::HashSet<usize> = std::collections::HashSet::new();
    if block
        .inlines
        .iter()
        .any(|span| span.kind == InlineKind::Badge)
    {
        for placement in crate::badge::placements(block, &badge_sources) {
            let span = &block.inlines[placement.span_index];
            if let Some(pill_width) = crate::badge::pill_width(badge_resolver, span, avail_full) {
                badge_covered.extend(placement.covered.iter().copied());
                pill_widths_at
                    .entry(placement.at)
                    .or_default()
                    .push(pill_width);
            }
        }
    }
    // Task-marker collapse, mirroring `rendered_lines`: when the
    // block is a task item whose text still carries `[x]`/`[ ]`,
    // the first three graphemes count as one glyph.
    let task_glyph: Option<&'static str> = if task_marker_style(block).is_some() {
        match block.task {
            Some(TaskState::Checked) => Some("☑"),
            Some(TaskState::Unchecked) => Some("☐"),
            None => None,
        }
    } else {
        None
    };

    let mut packer = ChunkPacker {
        width,
        continuation_width,
        lines: 0,
        line_has_word: false,
        line_width: prefix_width,
        saw_word: false,
    };
    let mut current_width = 0usize;
    let mut current_has_grapheme = false;
    let mut current_grapheme_widths: Vec<usize> = Vec::new();
    for (index, grapheme) in block.text.graphemes(true).enumerate() {
        // Pill insertion at this grapheme (mirrors the materializer
        // word boundaries): flush any in-progress word, then pack
        // the pill whole — never pre-split. Covered alt graphemes
        // are skipped entirely (including alt-internal spaces).
        if let Some(widths) = pill_widths_at.get(&index) {
            if current_has_grapheme {
                packer.push_word(&current_grapheme_widths, current_width, avail_full);
                current_width = 0;
                current_has_grapheme = false;
                current_grapheme_widths.clear();
            }
            for pill_width in widths {
                packer.push_chunk(*pill_width);
            }
        }
        if badge_covered.contains(&index) {
            continue;
        }
        let (effective, effective_width) = match (task_glyph, index) {
            (Some(glyph), 0) => (glyph, grapheme_width(glyph)),
            (Some(_), 1 | 2) => continue,
            _ => (grapheme, grapheme_width(grapheme)),
        };
        if matches!(effective, " " | "\n" | "\r\n" | "\r" | "\t") {
            if current_has_grapheme {
                packer.push_word(&current_grapheme_widths, current_width, avail_full);
                current_width = 0;
                current_has_grapheme = false;
                current_grapheme_widths.clear();
            }
            continue;
        }
        current_width = current_width.saturating_add(effective_width);
        current_has_grapheme = true;
        current_grapheme_widths.push(effective_width);
    }
    if current_has_grapheme {
        packer.push_word(&current_grapheme_widths, current_width, avail_full);
    }
    // End-of-text pills (empty-alt badge after the last grapheme).
    if let Some(widths) = pill_widths_at.get(&grapheme_count) {
        for pill_width in widths {
            packer.push_chunk(*pill_width);
        }
    }
    if !packer.saw_word {
        // `rendered_lines` emits exactly one (prefix-only) line
        // for a wordless block.
        1
    } else {
        // Completed lines plus the final flush.
        packer.lines.saturating_add(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LayoutOptions, layout_window, layout_with_syntax};
    use tide_document::{Block as DocBlock, TableCellInfo};
    use tide_markdown_api::MarkdownParser;
    use tide_markdown_pulldown::PulldownParser;
    use tide_render_model::DecodedPixels;
    use tide_types::{ByteOffset, Revision, SourceRange};

    fn parse(source: &str) -> Document {
        PulldownParser::new()
            .parse(source, Revision::INITIAL)
            .expect("parse")
    }

    fn pixels(width: u32, height: u32) -> DecodedPixels {
        DecodedPixels {
            width,
            height,
            rgba: vec![128; (width * height * 4) as usize],
        }
    }

    /// The slice-1 oracle (§6): for one document laid out in
    /// rendered form (no cursor, no reveal), every unit's
    /// estimated advance must equal its materialized advance, the
    /// index prefix must equal the actual cumulative starts, and
    /// each single-unit window must equal the corresponding slice
    /// of the full model (lines, absolute image slots, offset).
    fn assert_oracle(name: &str, document: &Document, source: &str, opts: &LayoutOptions) {
        let full = layout_with_syntax(document, source, None, opts.clone(), None);
        let dims = |destination: &str| {
            opts.images
                .get(destination)
                .map(|pixels| (pixels.width, pixels.height))
        };
        let index = HeightIndex::build(document, source, opts, &dims);
        assert_eq!(
            index.total_lines(),
            full.lines.len(),
            "{name}: index total vs full layout line count"
        );
        assert_eq!(
            index.total_lines(),
            full.virtual_line_count(),
            "{name}: index total vs full virtual line count"
        );
        let mut actual_start = 0usize;
        for unit in 0..index.unit_count() {
            let height = index.unit_height(unit).expect("unit height");
            let window = layout_window(
                document,
                source,
                None,
                opts.clone(),
                None,
                &index,
                unit..unit + 1,
            );
            assert_eq!(
                window.line_offset, actual_start,
                "{name}: unit {unit} window line_offset"
            );
            let actual_advance = window.lines.len();
            assert_eq!(
                usize::try_from(height.advance()).unwrap_or(usize::MAX),
                actual_advance,
                "{name}: unit {unit} estimated advance (sep {} + content {}) \
                 vs materialized advance; unit={:?}",
                height.separator(),
                height.content(),
                index.base_units()[unit],
            );
            assert_eq!(
                index.start_line_of_unit(unit),
                Some(actual_start),
                "{name}: unit {unit} prefix start"
            );
            assert_eq!(
                window.lines,
                full.lines[actual_start..actual_start + actual_advance],
                "{name}: unit {unit} window lines vs full-model slice"
            );
            let full_slots: Vec<_> = full
                .images
                .iter()
                .filter(|slot| {
                    slot.line_start >= actual_start
                        && slot.line_start < actual_start + actual_advance
                })
                .cloned()
                .collect();
            assert_eq!(
                window.images, full_slots,
                "{name}: unit {unit} absolute image slots"
            );
            actual_start += actual_advance;
        }
        assert_eq!(
            actual_start,
            full.lines.len(),
            "{name}: units tile the model"
        );
        assert_eq!(
            index.start_line_of_unit(index.unit_count()),
            Some(actual_start)
        );
    }

    fn check(name: &str, source: &str, width: usize) {
        let document = parse(source);
        assert_oracle(name, &document, source, &LayoutOptions::new(width));
    }

    #[test]
    fn oracle_paragraphs_lists_quotes_alerts_headings() {
        check(
            "plain wrapping",
            "Alpha beta gamma delta epsilon zeta eta theta iota kappa.",
            12,
        );
        check(
            "multi para",
            "One.\n\nTwo **bold** and [link](https://example.com) text.\n\nThird.",
            20,
        );
        check(
            "tight list",
            "- a\n- b\n- longer item that wraps around here\n- d\n",
            14,
        );
        check("loose list", "- a\n\n- b\n\npara after\n", 14);
        check(
            "ordered nested list",
            "1. one\n   - nested wraps here please\n2. two\n",
            14,
        );
        check(
            "quote",
            "> quoted text that is long enough to wrap\n> more.\n\nplain\n",
            16,
        );
        check(
            "alert",
            "> [!NOTE]\n> Alert body text that wraps nicely.\n\nplain\n",
            16,
        );
        check("quote list", "> - a\n> - b item\n\nplain\n", 16);
        check("heading in quote", "> # Quoted heading\n\npara\n", 16);
        check("headings", "# H1\n\n## H2 text\n\nbody\n", 12);
        check("thematic", "above\n\n---\n\nbelow\n", 20);
        check(
            "footnote",
            "Text[^1] here.\n\n[^1]: Footnote definition text that wraps.\n",
            16,
        );
        check("empty doc", "", 20);
        check("wordless blocks", "``\n\n- \n", 10);
    }

    #[test]
    fn oracle_code_and_html() {
        check(
            "fenced card",
            "```rust\nfn main() {}\nlet x = 1;\n```\n\nAfter.\n",
            24,
        );
        check(
            "fenced narrow",
            "```rust\nfn main() { println!(); }\n```\n\nAfter.\n",
            6,
        );
        check("fenced empty", "```rust\n```\n\nAfter.\n", 20);
        check(
            "indented code",
            "para\n\n    code line one\n    code line two\n\nAfter.\n",
            20,
        );
        check("code crlf body", "```\na\r\nb\r\n```\n\nAfter.\n", 20);
        check("html block", "<div>\nhello\n</div>\n\nAfter.\n", 20);
        check("empty-ish html", "```\n\n\n```\n\nAfter.\n", 20);
        // Phase A2: centred HTML (alignment pads change no line
        // counts), a badge row, a sole `<picture>`, and an HTML
        // table — the estimator must still match materialization.
        check(
            "html centered badge row",
            "<p align=\"center\"><a href=\"https://example.com\">\
             <img src=\"https://img.shields.io/badge/build-passing-brightgreen\" alt=\"Build\"></a> \
             <img src=\"https://img.shields.io/badge/license-MIT-blue\" alt=\"License\"></p>\n\nAfter.\n",
            18,
        );
        check(
            "html sole picture",
            "<p align=\"center\"><picture>\
             <source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png\">\
             <img src=\"fallback.png\" alt=\"Logo\"></picture></p>\n\nAfter.\n",
            24,
        );
        check(
            "html table",
            "<table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table>\n\nAfter.\n",
            24,
        );
        check(
            "html centered right headings",
            "<h1 align=\"center\">Title</h1>\n\n<p align=\"right\">tail words here</p>\n",
            12,
        );
    }

    #[test]
    fn oracle_tables_grid_shrink_and_fallback() {
        check(
            "grid",
            "| Name | Value |\n|---|---|\n| alpha | 1 |\n| beta | 22 |\n\nAfter.\n",
            40,
        );
        check(
            "grid shrink wraps",
            "| Name | Value |\n|---|---|\n| alpha beta gamma | delta epsilon zeta |\n",
            18,
        );
        check(
            "grid narrow degrade",
            "| AA | BB |\n|---|---|\n| 1111 | 2222 |\n| 3333 | 4444 |\n",
            10,
        );
        check(
            "adjacent tables",
            "| A |\n|---|\n| 1 |\n\n| B |\n|---|\n| 2 |\n",
            20,
        );
        check(
            "quoted table",
            "> | A | B |\n> |---|---|\n> | 1 | 2 |\n\nAfter.\n",
            30,
        );
        check(
            "quoted table degrade",
            "> | A | B |\n> |---|---|\n> | 1 | 2 |\n\nAfter.\n",
            10,
        );
    }

    #[test]
    fn oracle_missing_info_table_fallback_handbuilt() {
        // Hand-built mixed-info run: one fallback unit for the
        // whole run (the units.rs slice-0 fixture shape).
        let cell = |start: usize, text: &str, info: Option<TableCellInfo>| {
            let mut block = DocBlock::new(
                BlockKind::TableCell,
                SourceRange {
                    start: ByteOffset(start),
                    end: ByteOffset(start + text.len()),
                },
            );
            block.text = text.to_owned();
            block.grapheme_sources = text
                .graphemes(true)
                .enumerate()
                .map(|(i, grapheme)| SourceRange {
                    start: ByteOffset(start + i),
                    end: ByteOffset(start + i + grapheme.len()),
                })
                .collect();
            block.table_cell = info;
            block
        };
        let info = TableCellInfo {
            header: false,
            align: tide_document::TableAlign::None,
            column: 0,
            table_id: 0,
            row: 0,
        };
        let document = Document {
            revision: Revision::INITIAL,
            blocks: vec![cell(0, "Alpha beta", Some(info)), cell(11, "B", None)],
        };
        assert_oracle(
            "missing-info fallback",
            &document,
            "Alpha beta B",
            &LayoutOptions::new(8),
        );
    }

    #[test]
    fn oracle_details_variants() {
        let source = "<details>\n<summary>Title here</summary>\n\nBody text that wraps around.\n\n</details>\n\nAfter.\n";
        let document = parse(source);
        let mut collapsed = LayoutOptions::new(18);
        collapsed.collapsed_details = [1].into_iter().collect();
        assert_oracle("details collapsed", &document, source, &collapsed);
        assert_oracle(
            "details expanded",
            &document,
            source,
            &LayoutOptions::new(18),
        );
        check(
            "details summary-less",
            "<details>\nBody text here.\n</details>\n\nAfter.\n",
            18,
        );
        let wide_source = "<details>\n<summary>T</summary>\n\nBody.\n\n</details>\n\nAfter.\n";
        let wide_doc = parse(wide_source);
        let mut collapsed2 = LayoutOptions::new(40);
        collapsed2.collapsed_details = [1].into_iter().collect();
        assert_oracle(
            "details collapsed wide",
            &wide_doc,
            wide_source,
            &collapsed2,
        );
    }

    #[test]
    fn oracle_tasks_widths_and_crlf() {
        check(
            "tasks",
            "- [ ] todo item that wraps around\n- [x] done item also wraps here\n",
            12,
        );
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        let flag = "\u{1f1fa}\u{1f1f8}";
        let source = format!(
            "a {family} x {flag} y \u{4e16}\u{754c} e\u{301}clair \u{4e2d}\u{6587} done wrapping"
        );
        check("cjk emoji combining", &source, 12);
        check(
            "crlf",
            "One\r\n\r\nTwo **bold** words\r\nwrapping here.\r\n",
            12,
        );
        check(
            "tabs in text",
            "word\tmore words\tend of the line here\n",
            12,
        );
        check(
            "overwide words",
            "aaaaaaaaaaaaaaaaaaaaaaaa bbb cccccccccccccccccccccccc d\n",
            10,
        );
        check("width one", "ab cd ef\n", 1);
    }

    #[test]
    fn oracle_tab_width_variants() {
        let source = "| A\tB |\n|---|\n| x | y |\n\nPara text here.\n";
        let document = parse(source);
        for tab_width in [1usize, 4, 8] {
            let mut opts = LayoutOptions::new(16);
            opts.tab_width = tab_width;
            assert_oracle(&format!("tab_width {tab_width}"), &document, source, &opts);
        }
    }

    fn image_opts(
        source: &str,
        with_pixels: bool,
        mode: LayoutImageMode,
    ) -> (Document, LayoutOptions) {
        let document = parse(source);
        let mut opts = LayoutOptions::new(40);
        opts.image_mode = mode;
        if with_pixels {
            opts.images.insert("img.png".to_owned(), pixels(4, 4));
        }
        (document, opts)
    }

    #[test]
    fn oracle_sole_images_card_pixel_and_card_mode() {
        let source = "Before.\n\n![alt text](img.png)\n\nAfter **bold**.";
        // Card (no pixels): estimate is the 3-row card, exact.
        let (document, opts) = image_opts(source, false, LayoutImageMode::Auto);
        assert_oracle("image card no pixels", &document, source, &opts);
        // Pixel slot with dims supplied consistently to layout
        // and estimator: exact, flag set.
        let (document, opts) = image_opts(source, true, LayoutImageMode::Auto);
        assert_oracle("image pixel exact", &document, source, &opts);
        let no_dims = |_: &str| None;
        let index = HeightIndex::build(&document, source, &opts, &no_dims);
        let image_unit = (0..index.unit_count())
            .find(|&unit| index.base_units()[unit].block_start == 1)
            .expect("image unit");
        assert!(
            index.is_exact(image_unit).unwrap(),
            "dims supplied via opts.images"
        );
        // Card mode ignores pixels entirely: exact card height.
        let (document, opts) = image_opts(source, true, LayoutImageMode::Card);
        assert_oracle("image card mode", &document, source, &opts);
        // Quote-stamped sole image also slots (col offset).
        check("quoted sole image", "> ![alt](img.png)\n\nAfter.\n", 40);
    }

    #[test]
    fn image_unknown_dims_error_is_bounded_by_doc() {
        // Estimator sees no dims (card estimate 3); materialization
        // uses pixels. Per §3.7 the error is within [-2, +17]:
        // pixel rows run 1..=20 against the estimated 3.
        for (pw, ph, expected_rows) in [(10u32, 100u32, 20usize), (40, 2, 1)] {
            let source = "![alt](img.png)\n";
            let document = parse(source);
            let base_opts = LayoutOptions::new(40);
            let no_dims = |_: &str| None;
            let index = HeightIndex::build(&document, source, &base_opts, &no_dims);
            assert_eq!(index.unit_count(), 1);
            assert_eq!(index.content_lines(0), Some(3), "card estimate");
            assert_eq!(index.is_exact(0), Some(false), "unknown dims are inexact");

            let mut layout_opts = LayoutOptions::new(40);
            layout_opts
                .images
                .insert("img.png".to_owned(), pixels(pw, ph));
            let full = layout_with_syntax(&document, source, None, layout_opts, None);
            assert_eq!(full.images.len(), 1, "pixel slot expected");
            assert_eq!(full.images[0].rows as usize, expected_rows);
            assert_eq!(full.lines.len(), expected_rows);
            let error = full.lines.len() as i64 - index.total_lines() as i64;
            assert!(
                (-2..=17).contains(&error),
                "error {error} outside [-2, 17] for {pw}x{ph}"
            );
            assert_eq!(error, expected_rows as i64 - 3);

            // Supplying the same dims to the estimator closes the
            // error exactly.
            let dims = |destination: &str| (destination == "img.png").then_some((pw, ph));
            let mut build_opts = LayoutOptions::new(40);
            build_opts
                .images
                .insert("img.png".to_owned(), pixels(pw, ph));
            let exact_index = HeightIndex::build(&document, source, &build_opts, &dims);
            assert_eq!(exact_index.total_lines(), full.lines.len());
            assert_eq!(exact_index.is_exact(0), Some(true));
        }
    }

    #[test]
    fn height_key_excludes_cursor_selection_search_and_syntax_inputs() {
        let source = "Para one.\n\nPara two.\n";
        let document = parse(source);
        let no_dims = |_: &str| None;
        let base = LayoutOptions::new(20);
        let index = HeightIndex::build(&document, source, &base, &no_dims);
        assert!(index.matches(document.revision, &base));
        // Revision change invalidates.
        assert!(!index.matches(Revision(99), &base));
        // Width / padding (content width), tab width, collapsed
        // details, image mode, and plain mode all invalidate.
        assert!(!index.matches(document.revision, &LayoutOptions::new(21)));
        let mut padded = LayoutOptions::new(20);
        padded.left_padding = 2;
        assert!(
            !index.matches(document.revision, &padded),
            "padding folds into content width"
        );
        let mut same_content = LayoutOptions::new(22);
        same_content.left_padding = 2;
        assert!(
            index.matches(document.revision, &same_content),
            "same content width reuses"
        );
        let mut tabbed = LayoutOptions::new(20);
        tabbed.tab_width = 8;
        assert!(!index.matches(document.revision, &tabbed));
        let mut collapsed = LayoutOptions::new(20);
        collapsed.collapsed_details = [1].into_iter().collect();
        assert!(!index.matches(document.revision, &collapsed));
        let mut card = LayoutOptions::new(20);
        card.image_mode = LayoutImageMode::Card;
        assert!(!index.matches(document.revision, &card));
        let mut plain = LayoutOptions::new(20);
        plain.plain_text = true;
        assert!(!index.matches(document.revision, &plain));
        // Selection and search styling never change heights, so
        // they must not invalidate the index.
        let mut styled = LayoutOptions::new(20);
        styled.selection = Some(SourceRange {
            start: ByteOffset(0),
            end: ByteOffset(4),
        });
        styled.search_matches = vec![SourceRange {
            start: ByteOffset(0),
            end: ByteOffset(4),
        }];
        styled.search_current = styled.search_matches.first().copied();
        assert!(index.matches(document.revision, &styled));
    }

    #[test]
    fn height_index_lookup_and_refine() {
        let source = "First para.\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\nLast para.\n";
        let document = parse(source);
        let opts = LayoutOptions::new(30);
        let no_dims = |_: &str| None;
        let mut index = HeightIndex::build(&document, source, &opts, &no_dims);
        assert_eq!(
            index.unit_count(),
            3,
            "para, table grid, para: {:?}",
            index.base_units()
        );
        let total = index.total_lines();
        // unit_at_line: separator lines belong to the following
        // unit; lines past the end miss.
        assert_eq!(index.unit_at_line(total), None);
        for line in 0..total {
            let unit = index.unit_at_line(line).expect("line in range");
            let start = index.start_line_of_unit(unit).expect("start");
            let advance = index.unit_height(unit).expect("height").advance() as usize;
            assert!(
                start <= line && line < start + advance,
                "line {line} in unit {unit} [{start}, {})",
                start + advance
            );
            assert!(advance > 0, "zero-advance units never satisfy unit_at_line");
        }
        // range_for_lines covers exactly the intersecting units.
        assert_eq!(index.range_for_lines(0, total), 0..3);
        assert_eq!(index.range_for_lines(0, 1), 0..1);
        assert_eq!(index.range_for_lines(total, total + 5), 3..3);
        let first_table_line = index.start_line_of_unit(1).expect("table start");
        assert_eq!(index.range_for_lines(first_table_line, total), 1..3);
        assert_eq!(
            index.range_for_lines(2, 2),
            1..1,
            "empty window at its unit"
        );

        // unit_at_byte: bytes inside the table's second cell map
        // to the grid unit; bytes in block 0 to unit 0; a byte in
        // no block (past the end) misses.
        let cell2 = source.rfind('2').expect("cell byte");
        assert_eq!(index.unit_at_byte(&document, cell2), Some(1));
        assert_eq!(index.unit_at_byte(&document, 0), Some(0));
        assert_eq!(index.unit_at_byte(&document, source.len() + 10), None);

        // refine: grow unit 1 by 5, shrink unit 0 by 1; suffix
        // prefixes follow, deltas report, exactness is recorded.
        let before_total = index.total_lines();
        let table_content = index.content_lines(1).expect("table content");
        assert_eq!(index.refine(1, (table_content + 5) as usize), 5);
        assert_eq!(index.total_lines(), before_total + 5);
        assert_eq!(index.refine(0, 0), -1, "unit 0 content was 1");
        assert_eq!(index.total_lines(), before_total + 4);
        assert!(index.is_exact(0).unwrap() && index.is_exact(1).unwrap());
        assert_eq!(index.refine(99, 3), 0, "out of range is a no-op");
    }

    #[test]
    fn height_index_plain_text_indexes_source_rows() {
        // Slice 4 (§3.9): plain units are source rows. "ab\r\ncd\n\nef"
        // is rows "ab" (bytes 0..4 incl. CRLF), "cd" (4..7 incl. LF),
        // "" (7..8) and "ef" (8..10); no trailing newline.
        let source = "ab\r\ncd\n\nef";
        let document = parse(source);
        let mut opts = LayoutOptions::new(20);
        opts.plain_text = true;
        let no_dims = |_: &str| None;
        let index = HeightIndex::build(&document, source, &opts, &no_dims);
        assert!(index.key().plain_text);
        assert_eq!(index.unit_count(), 4, "one unit per source row");
        assert_eq!(index.total_lines(), 4, "one visual line per short row");
        assert!(index.all_exact(), "plain heights are exact by construction");
        assert_eq!(index.unit_block_range(0), None, "plain has no blocks");
        assert_eq!(index.unit_byte_range(0), Some(0..4));
        assert_eq!(index.unit_byte_range(1), Some(4..7));
        assert_eq!(index.unit_byte_range(2), Some(7..8));
        assert_eq!(index.unit_byte_range(3), Some(8..10));
        assert_eq!(index.unit_byte_range(4), None);
        // Byte attribution: text bytes, the CR of the CRLF pair and
        // each LF belong to the row they terminate; EOF belongs to
        // the last row; past-the-end misses.
        for (byte, expected) in [
            (0, 0),
            (1, 0),
            (2, 0), // '\r' of CRLF
            (3, 0), // '\n'
            (4, 1),
            (6, 1), // '\n'
            (7, 2), // the blank row's '\n'
            (8, 3),
            (10, 3), // EOF
        ] {
            assert_eq!(
                index.unit_at_byte(&document, byte),
                Some(expected),
                "byte {byte}"
            );
        }
        assert_eq!(index.unit_at_byte(&document, 11), None);
        assert_eq!(index.unit_at_line(0), Some(0));
        assert_eq!(index.unit_at_line(3), Some(3));
        assert_eq!(index.unit_at_line(4), None);
        assert_eq!(index.range_for_lines(0, 10), 0..4);
        assert_eq!(index.unit_for_block(0), None);
    }

    /// Slice-4 plain oracle (§6): for one plain source, the index
    /// total, every row's estimated advance, and every single-row
    /// window must equal the corresponding slice of the full plain
    /// layout — and a full-range window must equal the full model.
    fn assert_plain_oracle(
        name: &str,
        source: &str,
        width: usize,
        tab_width: usize,
        left_padding: usize,
        right_padding: usize,
    ) {
        let document = parse(source);
        let mut opts = LayoutOptions::new(width);
        opts.plain_text = true;
        opts.tab_width = tab_width;
        opts.left_padding = left_padding;
        opts.right_padding = right_padding;
        let full = layout_with_syntax(&document, source, None, opts.clone(), None);
        let no_dims = |_: &str| None;
        let index = HeightIndex::build(&document, source, &opts, &no_dims);
        assert_eq!(
            index.total_lines(),
            full.lines.len(),
            "{name}: index total vs full plain line count"
        );
        assert_eq!(
            index.total_lines(),
            full.virtual_line_count(),
            "{name}: index total vs full virtual line count"
        );
        assert!(index.all_exact(), "{name}: every plain height is exact");
        let whole = layout_window(
            &document,
            source,
            None,
            opts.clone(),
            None,
            &index,
            0..index.unit_count(),
        );
        assert_eq!(
            whole, full,
            "{name}: full-range plain window == full layout"
        );
        let mut actual_start = 0usize;
        for unit in 0..index.unit_count() {
            let height = index.unit_height(unit).expect("unit height");
            assert_eq!(
                height.separator(),
                0,
                "{name}: plain rows have no separator"
            );
            let window = layout_window(
                &document,
                source,
                None,
                opts.clone(),
                None,
                &index,
                unit..unit + 1,
            );
            assert_eq!(
                window.line_offset, actual_start,
                "{name}: unit {unit} window line_offset"
            );
            let advance = usize::try_from(height.advance()).unwrap_or(usize::MAX);
            assert_eq!(
                advance,
                window.lines.len(),
                "{name}: unit {unit} estimated advance vs materialized"
            );
            assert_eq!(
                window.lines,
                full.lines[actual_start..actual_start + advance],
                "{name}: unit {unit} window lines vs full-model slice"
            );
            assert_eq!(
                window.virtual_line_count(),
                index.total_lines(),
                "{name}: unit {unit} virtual total"
            );
            actual_start += advance;
        }
        assert_eq!(
            actual_start,
            full.lines.len(),
            "{name}: rows tile the model"
        );
    }

    #[test]
    fn oracle_plain_rows_adversarial_fixtures() {
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        let fixtures: &[(&str, &str)] = &[
            ("tabs", "a\tb\tcd\te\n\t\tleading tabs\ntrailing\t\n"),
            ("tab at wrap boundary", "abcde\tfghij\tklm\n"),
            (
                "cjk wide",
                "\u{4e16}\u{754c}\u{4e2d}\u{6587} text \u{4e16}\u{754c}\n",
            ),
            ("emoji family", &format!("x {family} y {family} z\n")),
            (
                "combining marks",
                "e\u{301}clair cafe\u{301} nai\u{680}ve\n",
            ),
            ("standalone combining", "a\u{301}b \u{301} c\n"),
            ("crlf rows", "one\r\n\r\nthree four\r\nfive\r\n"),
            ("lone cr inside row", "a\rb c\rd\n"),
            ("long line", &"abcdefghij".repeat(12)),
            ("empty lines", "a\n\n\nb\n\n"),
            ("trailing newline", "one\ntwo\n"),
            ("no trailing newline", "one\ntwo"),
            ("empty source", ""),
            ("single newline", "\n"),
            ("only blank rows", "\n\n\n"),
            ("spaces only row", "   \n \tx \n"),
        ];
        for (name, source) in fixtures {
            for width in [6usize, 10, 20] {
                assert_plain_oracle(name, source, width, 4, 0, 0);
            }
        }
    }

    #[test]
    fn oracle_plain_window_with_syntax_matches_full_layout() {
        // Syntax highlighting is style-only: it must not change any
        // plain height, and a windowed slice highlighted with the
        // whole-source pass must equal the same slice of the full
        // highlighted layout (the range only limits emission).
        let highlighter = tide_syntax_syntect::SyntectHighlighter::new();
        let source = "fn main() {\n    let value = \"needle\";\n    println!(\"{value}\");\n}\nfn second() {}\n";
        let document = parse(source);
        let mut opts = LayoutOptions::new(20);
        opts.plain_text = true;
        opts.plain_language = Some("rust".to_owned());
        let full = layout_with_syntax(&document, source, None, opts.clone(), Some(&highlighter));
        let no_dims = |_: &str| None;
        let index = HeightIndex::build(&document, source, &opts, &no_dims);
        assert_eq!(index.total_lines(), full.lines.len());
        let window = layout_window(
            &document,
            source,
            None,
            opts,
            Some(&highlighter),
            &index,
            1..4,
        );
        let offset = window.line_offset;
        assert_eq!(
            window.lines,
            full.lines[offset..offset + window.lines.len()],
            "middle-row window equals full highlighted slice"
        );
        assert_eq!(window.virtual_line_count(), full.lines.len());
    }

    #[test]
    fn oracle_plain_tab_width_and_padding_variants() {
        let source = "\ta\tbcd\tefgh\tij\nklm\t\n";
        for tab_width in [1usize, 2, 4, 8] {
            assert_plain_oracle("tab widths", source, 12, tab_width, 0, 0);
            assert_plain_oracle("tab widths padded", source, 12, tab_width, 2, 3);
        }
        // Narrow widths: the CJK grapheme (2 cells) is wider than
        // the content width and must occupy its own line.
        assert_plain_oracle(
            "wide grapheme overflows alone",
            "\u{4e16}a\u{4e16}b\u{4e16}\n",
            4,
            4,
            0,
            0,
        );
        assert_plain_oracle("width one content", "ab\tcd ef\n", 3, 4, 0, 0);
        // App plain padding shape (left 0, right 1).
        assert_plain_oracle(
            "app padding",
            "function call(argument_one, argument_two)\n",
            20,
            4,
            0,
            1,
        );
    }

    #[test]
    fn layout_window_full_and_middle_ranges_match_full_layout() {
        let source = "Intro para wraps here.\n\n- list one\n- list two\n\n![alt](img.png)\n\n```rust\ncode();\n```\n\nOutro.\n";
        let document = parse(source);
        let mut opts = LayoutOptions::new(24);
        opts.images.insert("img.png".to_owned(), pixels(4, 4));
        opts.selection = Some(SourceRange {
            start: ByteOffset(30),
            end: ByteOffset(38),
        });
        opts.search_matches = vec![SourceRange {
            start: ByteOffset(0),
            end: ByteOffset(5),
        }];
        let full = layout_with_syntax(&document, source, None, opts.clone(), None);
        let index = HeightIndex::build(&document, source, &opts, &|_: &str| None);

        // Full range: byte-identical model (lines, slots, fields).
        let windowed = layout_window(
            &document,
            source,
            None,
            opts.clone(),
            None,
            &index,
            0..index.unit_count(),
        );
        assert_eq!(windowed, full, "full-range window equals full layout");

        // Middle range (list units through the code card): the
        // slice of the full model starting at the index prefix.
        let range = index.range_for_lines(2, index.total_lines().saturating_sub(1));
        assert!(range.start < range.end && range.end <= index.unit_count());
        let slice = layout_window(
            &document,
            source,
            None,
            opts.clone(),
            None,
            &index,
            range.clone(),
        );
        let offset = slice.line_offset;
        assert_eq!(
            slice.lines,
            full.lines[offset..offset + slice.lines.len()],
            "middle window lines"
        );
        assert_eq!(slice.virtual_line_count(), index.total_lines());
        assert_eq!(slice.virtual_line_count(), full.lines.len());
        let expected_slots: Vec<_> = full
            .images
            .iter()
            .filter(|slot| {
                slot.line_start >= offset && slot.line_start < offset + slice.lines.len()
            })
            .cloned()
            .collect();
        assert_eq!(
            slice.images, expected_slots,
            "absolute image slots in middle window"
        );
        let _ = range;
    }

    #[test]
    fn layout_window_revealed_cursor_matches_full_layout() {
        // The base/effective split: the index is cursor-free, yet
        // a full-range window with a revealed cursor (including a
        // cursor inside a collapsed details body, which unhides
        // that block only at materialization) equals the full
        // layout for the same cursor.
        let source = "<details>\n<summary>T</summary>\n\nHidden **body** text.\n\n</details>\n\nAfter **bold** para.\n";
        let document = parse(source);
        let mut opts = LayoutOptions::new(30);
        opts.collapsed_details = [1].into_iter().collect();
        opts.reveal_active_block = true;
        let index_no_cursor = HeightIndex::build(&document, source, &opts, &|_: &str| None);
        // Index built without any cursor knowledge is reusable
        // for every cursor position (key excludes the cursor).
        let body_byte = source.find("body").expect("body byte");
        let full = layout_with_syntax(&document, source, Some(body_byte), opts.clone(), None);
        let windowed = layout_window(
            &document,
            source,
            Some(body_byte),
            opts.clone(),
            None,
            &index_no_cursor,
            0..index_no_cursor.unit_count(),
        );
        assert_eq!(windowed.lines, full.lines, "revealed hidden body: lines");
        assert_eq!(windowed.images, full.images);
        assert!(
            windowed
                .lines
                .iter()
                .any(|line| line.text().contains("body")),
            "cursor body is unhidden at materialization: {:?}",
            windowed.lines.iter().map(|l| l.text()).collect::<Vec<_>>()
        );
        assert!(index_no_cursor.matches(document.revision, &opts));

        // Revealed ordinary paragraph (cursor inside **body**
        // style markup shown verbatim for that block only).
        let source2 = "First **bold** para.\n\nSecond para here.\n";
        let document2 = parse(source2);
        let mut opts2 = LayoutOptions::new(30);
        opts2.reveal_active_block = true;
        let index2 = HeightIndex::build(&document2, source2, &opts2, &|_: &str| None);
        let cursor = source2.find("bold").expect("bold byte");
        let full2 = layout_with_syntax(&document2, source2, Some(cursor), opts2.clone(), None);
        let windowed2 = layout_window(
            &document2,
            source2,
            Some(cursor),
            opts2,
            None,
            &index2,
            0..index2.unit_count(),
        );
        assert_eq!(windowed2.lines, full2.lines);
    }

    #[test]
    fn materialized_spliced_combining_crlf_sources_stay_aligned() {
        // Regression (Phase D fuzz `fuzz_mixed_html_crlf_unicode`,
        // seed 1 step 145): a grapheme source must never land
        // inside a cluster (`e` + U+0301 = bytes 6..9 below) after
        // an edit + splice + targeted materialization. The
        // document here is spliced at the document layer (window
        // grows `aa` -> `aaaa`, suffix shifts +2), so the layout
        // assertions cover the exact post-splice coordinates the
        // fuzzer observed; full layout, revealed layout, and a
        // single-unit window must all keep the cluster whole.
        use unicode_segmentation::UnicodeSegmentation;

        fn para(start: usize, text: &str) -> DocBlock {
            let mut block = DocBlock::new(
                BlockKind::Paragraph,
                SourceRange {
                    start: ByteOffset(start),
                    end: ByteOffset(start + text.len()),
                },
            );
            block.text = text.to_owned();
            let mut offset = start;
            for grapheme in text.graphemes(true) {
                block.grapheme_sources.push(SourceRange {
                    start: ByteOffset(offset),
                    end: ByteOffset(offset + grapheme.len()),
                });
                offset += grapheme.len();
            }
            block
        }

        fn assert_aligned(
            sources: impl Iterator<Item = SourceRange>,
            source: &str,
            haystack: &mut Vec<SourceRange>,
        ) {
            for range in sources {
                assert!(
                    source.is_char_boundary(range.start.get())
                        && source.is_char_boundary(range.end.get()),
                    "grapheme source {range:?} not on char boundaries"
                );
                haystack.push(range);
            }
        }

        let suffix_text = "e\u{301}\r\nx";
        let mut document = Document {
            revision: Revision::INITIAL,
            blocks: vec![para(0, "aa"), para(4, suffix_text)],
        };
        document
            .splice_window(0, 1, vec![para(0, "aaaa")], 2, Revision(2))
            .expect("splice applies");
        let cluster_block = &document.blocks[1];
        assert_eq!(
            cluster_block.grapheme_sources,
            vec![
                SourceRange {
                    start: ByteOffset(6),
                    end: ByteOffset(9),
                },
                SourceRange {
                    start: ByteOffset(9),
                    end: ByteOffset(11),
                },
                SourceRange {
                    start: ByteOffset(11),
                    end: ByteOffset(12),
                },
            ],
            "post-splice: combining cluster and CRLF grapheme whole"
        );
        let source = "aaaa\n\ne\u{301}\r\nx\n";

        // Rendered full layout.
        let opts = LayoutOptions::new(40);
        let full = layout_with_syntax(&document, source, None, opts.clone(), None);
        let mut seen = Vec::new();
        for line in &full.lines {
            for span in &line.spans {
                assert_aligned(span.grapheme_sources.iter(), source, &mut seen);
            }
        }
        assert!(
            seen.contains(&SourceRange {
                start: ByteOffset(6),
                end: ByteOffset(9),
            }),
            "rendered layout keeps the combining cluster's exact source"
        );

        // Targeted single-unit window over the spliced block must
        // materialize the same aligned sources (the fuzz path:
        // paste, then a navigation key materializing this unit).
        let index = HeightIndex::build(&document, source, &opts, &|_: &str| None);
        assert_eq!(index.unit_count(), 2);
        let window = layout_window(&document, source, None, opts.clone(), None, &index, 1..2);
        let mut seen = Vec::new();
        for line in &window.lines {
            for span in &line.spans {
                assert_aligned(span.grapheme_sources.iter(), source, &mut seen);
            }
        }
        assert!(
            seen.contains(&SourceRange {
                start: ByteOffset(6),
                end: ByteOffset(9),
            }),
            "windowed materialization keeps the combining cluster whole"
        );

        // Revealed (cursor inside the block): source lines derive
        // sources from the source slice — CRLF stripped from the
        // displayed chunk, cluster range still exact.
        let mut revealed_opts = LayoutOptions::new(40);
        revealed_opts.reveal_active_block = true;
        let revealed = layout_with_syntax(&document, source, Some(6), revealed_opts, None);
        let mut seen = Vec::new();
        for line in &revealed.lines {
            for span in &line.spans {
                assert_aligned(span.grapheme_sources.iter(), source, &mut seen);
            }
        }
        assert!(
            seen.contains(&SourceRange {
                start: ByteOffset(6),
                end: ByteOffset(9),
            }),
            "revealed source lines keep the combining cluster whole"
        );
    }

    // --- alignment memo (perf audit: one scan per keystroke) ---

    /// Bug-2 fixture shape: `é` really at 7..9 and `世` at 9..12 in
    /// `source`; the given grapheme sources may be provider-shifted.
    fn crlf_doc(grapheme_sources: Vec<SourceRange>) -> Document {
        let mut block = DocBlock::new(
            BlockKind::Paragraph,
            SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(18),
            },
        );
        block.text = "\u{e9}\u{4e16}".to_owned();
        block.grapheme_sources = grapheme_sources;
        Document {
            revision: Revision::INITIAL,
            blocks: vec![block],
        }
    }

    fn window_sources(model: &tide_render_model::RenderModel, source: &str) -> Vec<SourceRange> {
        let mut seen = Vec::new();
        for line in &model.lines {
            for span in &line.spans {
                for range in span.grapheme_sources.iter() {
                    assert!(
                        source.is_char_boundary(range.start.get())
                            && source.is_char_boundary(range.end.get()),
                        "grapheme source {range:?} not on char boundaries"
                    );
                    seen.push(range);
                }
            }
        }
        seen
    }

    #[test]
    fn alignment_memo_snaps_misaligned_doc_through_window() {
        // The build-time scan finds the provider ranges mid-char;
        // the index retains the snapped clone and windowed
        // materialization reuses it (no per-window rescan), while
        // emitting exactly the full-layout lines.
        let source = "<div>\r\n\u{e9}\u{4e16}\r\n</div>\r\n";
        let document = crlf_doc(vec![
            SourceRange {
                start: ByteOffset(6),
                end: ByteOffset(8),
            },
            SourceRange {
                start: ByteOffset(8),
                end: ByteOffset(11),
            },
        ]);
        let opts = LayoutOptions::new(40);
        let index = HeightIndex::build(&document, source, &opts, &|_: &str| None);
        assert!(
            matches!(
                index.alignment_verdict(&document, source),
                AlignmentVerdict::Sanitized(_)
            ),
            "build memoizes the snapped clone for this allocation"
        );
        let full = layout_with_syntax(&document, source, None, opts.clone(), None);
        let window = layout_window(
            &document,
            source,
            None,
            opts.clone(),
            None,
            &index,
            0..index.unit_count(),
        );
        assert_eq!(window.lines, full.lines, "window reuses the snapped clone");
        assert_eq!(
            window_sources(&window, source),
            vec![
                SourceRange {
                    start: ByteOffset(6),
                    end: ByteOffset(9),
                },
                SourceRange {
                    start: ByteOffset(7),
                    end: ByteOffset(12),
                },
            ],
            "misaligned ranges snap floor-start/ceil-end through the memo"
        );
    }

    #[test]
    fn alignment_memo_alien_clone_falls_back_to_scan() {
        // An index built over an aligned allocation must not bless
        // a different allocation (here: a clone mutated to
        // misaligned ranges, same revision/source/block count).
        // The verdict is Unchecked and layout still snaps.
        let source = "<div>\r\n\u{e9}\u{4e16}\r\n</div>\r\n";
        let document = crlf_doc(vec![
            SourceRange {
                start: ByteOffset(7),
                end: ByteOffset(9),
            },
            SourceRange {
                start: ByteOffset(9),
                end: ByteOffset(12),
            },
        ]);
        let opts = LayoutOptions::new(40);
        let index = HeightIndex::build(&document, source, &opts, &|_: &str| None);
        assert!(
            matches!(
                index.alignment_verdict(&document, source),
                AlignmentVerdict::Aligned
            ),
            "aligned allocation memoizes as Aligned (no clone retained)"
        );
        let mut alien = document.clone();
        alien.blocks[0].grapheme_sources = vec![
            SourceRange {
                start: ByteOffset(6),
                end: ByteOffset(8),
            },
            SourceRange {
                start: ByteOffset(8),
                end: ByteOffset(11),
            },
        ];
        assert!(
            matches!(
                index.alignment_verdict(&alien, source),
                AlignmentVerdict::Unchecked
            ),
            "a different allocation is never trusted by the memo"
        );
        let window = layout_window(
            &alien,
            source,
            None,
            opts.clone(),
            None,
            &index,
            0..index.unit_count(),
        );
        assert_eq!(
            window_sources(&window, source),
            vec![
                SourceRange {
                    start: ByteOffset(6),
                    end: ByteOffset(9),
                },
                SourceRange {
                    start: ByteOffset(7),
                    end: ByteOffset(12),
                },
            ],
            "alien misaligned doc still snaps via the fallback scan"
        );
    }

    #[test]
    fn table_widths_are_memoized_at_build_and_keyed_on_the_document() {
        let source = "| a | bb |\n| - | - |\n| ccc | d |\n\nafter\n";
        let document = parse(source);
        let opts = LayoutOptions::new(60);
        let index = HeightIndex::build(&document, source, &opts, &|_| None);
        let memo = index
            .table_widths(&document, opts.tab_width)
            .expect("memo for the built document");
        assert_eq!(
            *memo,
            crate::tables::table_column_widths(&document, opts.tab_width)
        );
        assert!(memo.iter().any(Option::is_some), "the table has widths");
        // A different tab width or another revision is not identified
        // by the memo; a clone of the same parse is.
        assert!(index.table_widths(&document, opts.tab_width + 1).is_none());
        let clone = document.clone();
        assert_eq!(index.table_widths(&clone, opts.tab_width), Some(memo));
        let mut newer = document.clone();
        newer.revision = Revision(document.revision.0 + 1);
        assert!(index.table_widths(&newer, opts.tab_width).is_none());
        let mut plain = LayoutOptions::new(60);
        plain.plain_text = true;
        let plain_index = HeightIndex::build(&document, source, &plain, &|_| None);
        assert!(
            plain_index
                .table_widths(&document, plain.tab_width)
                .is_none()
        );
    }
}
