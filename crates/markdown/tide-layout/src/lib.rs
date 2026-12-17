//! Width-aware layout of semantic document content.
//!
//! Layout turns a [`tide_document::Document`] into a framework-independent
//! [`tide_render_model::RenderModel`] for a specific terminal width. It is
//! independent of Ratatui: it produces spans, styles, and per-grapheme
//! source mappings only.
//!
//! Hybrid editing rule: when [`LayoutOptions::reveal_active_block`] is
//! set, a block containing the cursor is laid out from its **source**
//! (syntax visible, mapping exact); other blocks are laid out from
//! their plain text (syntax hidden, wrapping applied). Code blocks
//! always show their literal contents; fences appear only while the
//! cursor is inside the block and reveal is enabled, and otherwise
//! (fenced or indented, width permitting) they render as cards.
//!
//! A block whose only content is one image (`![alt](dest)` alone in
//! a paragraph, including the standalone-`<img>` conversion and
//! quote-stamped paragraphs) becomes a
//! [`tide_render_model::ImageSlot`] instead of alt-text lines: the
//! block reserves `slot.rows` empty placeholder lines and the slot
//! geometry/pixels ride on the model for a later renderer slice.
//! Images mixed with other text keep their inline alt-text
//! rendering (a documented limitation). Revealing the block under
//! the cursor, or a width too narrow for a slot, keeps the usual
//! source/alt-text path.
//!
//! A `Badge` inline renders as one unbreakable coloured pill: the
//! resolver (or the offline URL parse with no resolver wired)
//! supplies its spec, `tide-badge` renders segments at the content
//! width (shrinking over-wide badges), and every pill grapheme maps
//! to the badge's whole source range as synthetic content — so
//! wrapping, hit-testing, and Insert-mode source reveal behave as
//! for other synthetic content. See the `badge` module.
//!
//! `<details>` blocks are the one HTML exception in rendered mode:
//! Open/Close emit nothing (an Open without a Summary sibling emits
//! a synthetic `▾ Details`/`▸ Details` label), a Summary renders its
//! inner text with a fold indicator, and bodies of details whose
//! parse-local id is in [`LayoutOptions::collapsed_details`] emit
//! no lines at all. Revealing the block under the cursor always
//! shows its verbatim source instead.

mod badge;
mod cache;
mod height;
mod inline_style;
mod rendered;
mod search;
mod selection;
mod source_lines;
mod spans;
mod tables;
mod units;

pub use badge::BadgeResolver;
pub use cache::{
    CacheStats, DEFAULT_LAYOUT_CACHE_BYTE_BUDGET, DEFAULT_LAYOUT_CACHE_CAPACITY, LayoutCache,
};
pub use height::{HeightIndex, HeightKey, UnitHeight};

use height::AlignmentVerdict;

use tide_document::{Block, BlockKind, DetailsPart, Document, InlineKind};
use tide_render_model::{DecodedPixels, ImageSlot, Line, RenderModel, Span};
use tide_syntax_api::SyntaxHighlighter;
use tide_types::{ByteOffset, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

use rendered::rendered_lines;
use search::apply_search;
use selection::apply_selection;
use source_lines::{code_card_lines, code_lines, revealed_code_lines, source_lines};
use spans::{StyledGrapheme, grapheme_width, point_span, spans_from_styled, style_name};
use tables::{table_column_widths, table_grid_lines};
use units::{LayoutUnit, UnitKind, effective_units, layout_units, plain_row_units};

/// How block-level images are slotted by layout.
///
/// `Auto` and `HalfBlock` both draw from supplied pixels when
/// available (half-block glyphs are the only pixel renderer for
/// now); the modes differ only in intent for later slices.
/// `Card` never uses pixels and always reserves a card-sized slot.
/// Without pixels in the map, every mode produces the card slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LayoutImageMode {
    /// Pixels when supplied, card otherwise.
    #[default]
    Auto,
    /// Pixel (half-block) rendering when pixels are supplied,
    /// card otherwise.
    HalfBlock,
    /// Always the card slot; supplied pixels are ignored.
    Card,
}

/// Active colour scheme for `<picture>` source selection (Phase
/// A2): a `<source media="(prefers-color-scheme: dark|light)">`
/// candidate is preferred when its scheme matches this value,
/// otherwise the media-less `<source>` candidate, otherwise the
/// fallback `<img>`. The parser is theme-free and records all
/// candidates on the `Picture` inline span; layout chooses here.
/// `Dark` is the default (and what the app currently always
/// passes — see `tide-app`'s view wiring).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ColorScheme {
    /// Dark terminal theme.
    #[default]
    Dark,
    /// Light terminal theme.
    Light,
}

/// Options controlling layout.
///
/// Equality is manual (see the `PartialEq` impl below): the badge
/// resolver is an opaque `Arc<dyn BadgeResolver>` that compares by
/// identity, so two option sets carrying different resolver
/// instances never compare equal — the conservative direction for
/// the cache-keyed consumers of this type.
#[derive(Debug, Clone)]
pub struct LayoutOptions {
    /// Available terminal width in cells.
    ///
    /// This is always the full terminal width: in Markdown mode
    /// [`LayoutOptions::left_padding`] and
    /// [`LayoutOptions::right_padding`] are carved out of it for
    /// content, and in plain-text mode the line-number gutter is
    /// carved out as well.
    pub width: usize,
    /// Columns a tab character expands to.
    pub tab_width: usize,
    /// Selected source range (`[start, end)` UTF-8 byte offsets), if any.
    ///
    /// Graphemes whose source range intersects this range are laid out
    /// with the `"selection"` style, overriding their usual style.
    /// `None` (the default) leaves styles unchanged.
    pub selection: Option<SourceRange>,
    /// Whether the block containing the cursor is laid out from its
    /// raw source (syntax revealed). `false` (the default) renders
    /// every block in rendered form regardless of cursor position;
    /// the app sets this from its mode (Insert reveals, Normal does
    /// not). Code-block contents and HTML blocks stay literal
    /// either way: revealed fenced-code *fences* are gated by this
    /// flag, code contents and HTML source are not.
    pub reveal_active_block: bool,
    /// Parse-local `<details>` ids (see
    /// [`tide_document::DetailsPart`]) whose bodies are collapsed:
    /// their Body blocks (and, via nesting, anything inside a
    /// collapsed ancestor) emit no lines. Empty (the default) shows
    /// every details body. Ids are parser-local (`1`, `2`, … per
    /// parse), so a caller must re-derive them from the current
    /// document after an edit that renumbers details elements.
    pub collapsed_details: std::collections::HashSet<u64>,
    /// Decoded pixels for block images, keyed by destination
    /// exactly as written in the source. Layout downscales them
    /// into slots; it never fetches or decodes anything itself.
    /// Empty (the default) slots every block image as a card.
    pub images: std::collections::HashMap<String, DecodedPixels>,
    /// Keep full pixel data for a native terminal graphics presenter.
    pub native_images: bool,
    /// How block images are slotted (see [`LayoutImageMode`]).
    /// [`LayoutImageMode::Auto`] by default.
    pub image_mode: LayoutImageMode,
    /// Source ranges of every find-bar match. Graphemes intersecting
    /// one are restyled `"search_match"` (weakest: the selection is
    /// applied afterwards and wins). Empty (the default) disables
    /// match highlighting.
    pub search_matches: Vec<SourceRange>,
    /// Source range of the current find-bar match, restyled
    /// `"search_current"` instead of `"search_match"` when it also
    /// intersects a match range.
    pub search_current: Option<SourceRange>,
    /// Whether to lay the buffer out as plain source text (a code
    /// file) instead of Markdown: one source line per row with a
    /// line-number gutter, syntax highlighting from
    /// [`LayoutOptions::plain_language`], hard wrapping, and no
    /// Markdown structure. Tables, details, images, quote bars,
    /// headings, reveal and block separators are all ignored;
    /// find-bar highlighting and the selection still apply.
    /// `false` (the default) keeps the Markdown layout.
    pub plain_text: bool,
    /// Language hint passed to the syntax highlighter in plain-text
    /// mode (for example a file extension such as `"rs"`). `None`
    /// (the default) asks the highlighter for its plain fallback.
    pub plain_language: Option<String>,
    /// Blank cells reserved before every content line.
    ///
    /// In Markdown mode this shrinks the content width and prefixes
    /// every emitted line with a sourceless pad span; in plain-text
    /// mode it precedes the line-number gutter. `0` by default.
    pub left_padding: usize,
    /// Blank cells reserved after content. Nothing is drawn for
    /// them: they only shrink the content width. `0` by default.
    pub right_padding: usize,
    /// App-owned badge state lookup for `Badge` inlines (see
    /// [`BadgeResolver`]), or `None` (the default) to resolve
    /// badge URLs offline inside layout (static spec / dynamic
    /// placeholder). Wrapped in `Arc` so the off-thread render
    /// path can clone the options freely.
    pub badge_resolver: Option<std::sync::Arc<dyn BadgeResolver>>,
    /// Badge-state epoch, part of the layout-cache identity
    /// (mirrors the syntax epoch guarding the opaque
    /// highlighter): callers MUST bump it whenever the resolver's
    /// effective specs or `file_icons` answer could change output
    /// for otherwise identical inputs. `0` by default; Phase B's
    /// fetch/cache layer bumps it as dynamic badge data arrives.
    pub badge_epoch: u64,
    /// Active colour scheme for `<picture>` source selection
    /// (see [`ColorScheme`]). [`ColorScheme::Dark`] by default.
    /// Part of the layout-cache and height-index identity: the
    /// chosen candidate can change pill widths and image-slot
    /// geometry.
    pub color_scheme: ColorScheme,
}

impl PartialEq for LayoutOptions {
    fn eq(&self, other: &Self) -> bool {
        let same_resolver = match (&self.badge_resolver, &other.badge_resolver) {
            (None, None) => true,
            (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
            _ => false,
        };
        same_resolver
            && self.width == other.width
            && self.tab_width == other.tab_width
            && self.selection == other.selection
            && self.reveal_active_block == other.reveal_active_block
            && self.collapsed_details == other.collapsed_details
            && self.images == other.images
            && self.native_images == other.native_images
            && self.image_mode == other.image_mode
            && self.search_matches == other.search_matches
            && self.search_current == other.search_current
            && self.plain_text == other.plain_text
            && self.plain_language == other.plain_language
            && self.left_padding == other.left_padding
            && self.right_padding == other.right_padding
            && self.badge_epoch == other.badge_epoch
            && self.color_scheme == other.color_scheme
    }
}

impl Eq for LayoutOptions {}

impl LayoutOptions {
    /// Options for a terminal of the given width (tab width 4, no
    /// selection, no source reveal, no padding, Markdown mode).
    #[must_use]
    pub fn new(width: usize) -> Self {
        Self {
            width: width.max(1),
            tab_width: 4,
            selection: None,
            reveal_active_block: false,
            collapsed_details: std::collections::HashSet::new(),
            images: std::collections::HashMap::new(),
            native_images: false,
            image_mode: LayoutImageMode::Auto,
            search_matches: Vec::new(),
            search_current: None,
            plain_text: false,
            plain_language: None,
            left_padding: 0,
            right_padding: 0,
            badge_resolver: None,
            badge_epoch: 0,
            color_scheme: ColorScheme::Dark,
        }
    }
}

/// Lays out `document` (parsed from `source` at its revision) for `opts`.
///
/// `cursor` is the current source byte offset of the cursor (raw
/// `usize` at this public boundary; converted to `ByteOffset` internally),
/// used for contextual source reveal when
/// `opts.reveal_active_block` is set. `source` must be the buffer text the document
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

/// Whether `range` lies within `source` on char boundaries.
fn range_aligned(source: &str, range: &SourceRange) -> bool {
    range.start.get() <= range.end.get()
        && range.end.get() <= source.len()
        && source.is_char_boundary(range.start.get())
        && source.is_char_boundary(range.end.get())
}

/// `range` clamped into `source` on char boundaries: start floored,
/// end ceiled (the same defensive clamp [`source_lines`] applies to
/// block ranges). Identity for an aligned range.
fn snapped_range(source: &str, range: SourceRange) -> SourceRange {
    let mut start = range.start.get().min(source.len());
    while start > 0 && !source.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = range.end.get().min(source.len());
    while end < source.len() && !source.is_char_boundary(end) {
        end += 1;
    }
    SourceRange {
        start: ByteOffset(start),
        end: ByteOffset(end.max(start)),
    }
}

/// A clone of `document` with every block/grapheme/inline source
/// range snapped onto `source` char boundaries, or `None` when the
/// document is already aligned (the common case: no clone).
///
/// Layout's contract is that `source` is the text the document was
/// parsed from and ranges are clamped defensively when it is not
/// (see [`layout`]). A provider that emits a grapheme source
/// landing mid-character — e.g. offsets computed in a
/// CRLF-normalized copy of an HTML leaf, off by one byte per
/// stripped `\r` — must never propagate into a render model: a
/// mid-char grapheme source breaks hit-testing slices and the
/// app's char-boundary invariants. Snapping restores alignment by
/// construction at materialization time (exactness of the snapped
/// range still depends on the provider; only alignment is
/// guaranteed here, mirroring the `source_lines` clamp). Applied
/// at every materialization entry point so full layout, windowed
/// layout, and height estimation all see the same ranges.
///
/// Cost shape: this scan is O(blocks + grapheme sources + inlines)
/// with no clone when aligned, so it is paid once per
/// `layout_with_syntax` call and once per `HeightIndex::build`.
/// The windowed path previously paid it again in every
/// `layout_window` call (hull plus per-unit refine windows);
/// `HeightIndex` now memoizes the build-time verdict keyed on
/// the exact block allocation scanned (see
/// `HeightIndex::alignment_verdict`), and `layout_window` reuses
/// it only for that allocation. The scan itself is never skipped
/// on trust in how ranges originated (parser emission, a
/// `splice_window` suffix shift, or a hand-built document): any
/// document the memo does not identify is scanned here, and
/// misaligned ranges are still snapped exactly as before.
pub(crate) fn sanitized_document(document: &Document, source: &str) -> Option<Document> {
    let misaligned = document.blocks.iter().any(|block| {
        !range_aligned(source, &block.source)
            || block
                .grapheme_sources
                .iter()
                .chain(block.inlines.iter().map(|span| &span.source))
                .any(|range| !range_aligned(source, range))
    });
    if !misaligned {
        return None;
    }
    let mut clean = document.clone();
    for block in &mut clean.blocks {
        block.source = snapped_range(source, block.source);
        for range in &mut block.grapheme_sources {
            *range = snapped_range(source, *range);
        }
        for span in &mut block.inlines {
            span.source = snapped_range(source, span.source);
        }
    }
    Some(clean)
}

/// Lays out `document` like [`layout`], additionally syntax-highlighting
/// code-block contents through `highlighter` when it is `Some`.
///
/// Highlight spans partition `block.text` by byte offset; each content
/// grapheme takes the style of the span covering its byte offset in
/// `block.text`, while its recorded source range still points into the
/// original document `source`. This applies both to rendered code
/// blocks and to revealed (cursor inside, fenced, reveal enabled)
/// code blocks, where the fence lines keep the `"source"` style. With `None` the plain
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
    // Public cursor stays a raw byte offset (see README); typed from here in.
    let cursor = cursor.map(ByteOffset);
    let width = opts.width.max(1);
    let mut model = RenderModel::new(document.revision, width);
    // Plain-text (code file) mode: no Markdown structure at all. The
    // same post-processing helper as the Markdown path still applies
    // find-bar highlighting and the selection (and the left pad).
    if opts.plain_text {
        let mut lines = plain_text_lines(source, &opts, highlighter);
        finish_unit_lines(&mut lines, &opts);
        model.lines = lines;
        // Full layout: the stored virtual total is the slice
        // length (windowed-layout §2.3); `line_offset` stays 0.
        model.virtual_line_count = model.lines.len();
        return model;
    }
    // Content padding in Markdown mode: the inner width drives every
    // wrapping and table-width decision, while the model keeps the
    // full terminal width for callers. Pads are added per emitted
    // line by `finish_unit_lines`.
    let mut opts = opts;
    opts.width = width
        .saturating_sub(opts.left_padding.saturating_add(opts.right_padding))
        .max(1);
    // Defensive alignment (see `sanitized_document`): never emit a
    // grapheme source that is not on a char boundary of `source`.
    let sanitized;
    let document = match sanitized_document(document, source) {
        Some(clean) => {
            sanitized = clean;
            &sanitized
        }
        None => document,
    };
    let table_widths = table_column_widths(document, opts.tab_width);
    // Slice 0 (windowed-layout.md §2.1/§6): decompose the document into
    // explicit layout units — table grids/fallback runs, details
    // hidden/structural units, ordinary blocks \u2014 with emission and
    // separator facts precomputed by `layout_units`, then materialize
    // each emitting unit through the shared `layout_unit`. This is a
    // behaviour-preserving refactor of the former inline loop; the
    // characterization tests in this module pin the output (lines,
    // spans, sources, image slots) across the refactor.
    let units = layout_units(
        document,
        &opts.collapsed_details,
        cursor,
        opts.reveal_active_block,
    );
    let context = UnitLayoutContext {
        document,
        source,
        cursor,
        opts: &opts,
        highlighter,
        table_widths: &table_widths,
    };
    for unit in &units {
        if !unit.emits {
            continue;
        }
        let output = layout_unit(unit, &context);
        let mut lines = output.lines;
        if unit.separator {
            model.lines.push(Line::new());
        }
        // Content padding, find-bar highlighting, then the selection:
        // every emitted unit flows through here (table grids and
        // fallback cell lines included); image-slot placeholder
        // lines have no spans, so only the padding step is skipped
        // for them (slots own their geometry).
        finish_unit_lines(&mut lines, &opts);
        if let Some(slot) = output.pending_slot {
            model.images.push(ImageSlot {
                source: slot.source,
                destination: slot.destination,
                alt: slot.alt,
                line_start: model.lines.len(),
                col_offset: slot.col_offset,
                cols: slot.cols,
                rows: slot.rows,
                pixels: slot.pixels,
            });
        }
        model.lines.extend(lines);
    }
    // Full layout: stored virtual total equals the slice length,
    // `line_offset` stays 0 (windowed-layout §2.3).
    model.virtual_line_count = model.lines.len();
    model
}

/// Lays out only the units in `units` (indexes into
/// `index`'s base decomposition) and returns them as a windowed
/// [`RenderModel`]: `lines` holds just those units' lines,
/// `line_offset` is the absolute line of `lines[0]`, image slots
/// carry absolute `line_start`s, and the stored
/// `virtual_line_count` is a snapshot of `index.total_lines()` at
/// call time (the caller refines the index per materialized unit
/// and re-reads the total from it; see
/// [`HeightIndex::refine`]).
///
/// This runs the same per-unit code path as
/// [`layout_with_syntax`] — [`layout_unit`] plus
/// `finish_unit_lines` with the caller's full selection/search
/// options — so a window over `[0, all)` equals the full layout,
/// and a middle window equals the corresponding slice of it
/// (pinned by the slice-1 oracle tests in `height.rs`). Two
/// whole-document facts are *not* re-derived from window-local
/// state: separators come from the whole-document decomposition
/// transformed for this cursor by `effective_units` (which equals
/// the index's base separators for every unit except
/// reveal-affected ones — a base-hidden unit the cursor unhides,
/// or a revealed details tag, must take its full-model separator,
/// so the effective whole-document separator is used rather than
/// the base index separator for those units), and the offset
/// comes from the index prefix sums.
///
/// Plain-text mode (slice 4, §3.9) windows by source row: units
/// are `plain_row_units(source)` rows (no separators, gutter
/// digits from the total row count), materialized through
/// `plain_text_lines_range` plus the same `finish_unit_lines`
/// finishing the full plain path applies.
///
/// Defensive fallbacks (never panics, never a silently wrong
/// slice): an index that does not match this document/`opts`
/// (stale revision/key, a markdown decomposition that does not
/// partition this document's blocks, or a plain index whose row
/// count differs from this source's) cannot be trusted for
/// prefix sums — it falls back to the full [`layout_with_syntax`]
/// result and ignores `units`. Ranges are clamped to the unit
/// count.
#[must_use]
pub fn layout_window(
    document: &Document,
    source: &str,
    cursor: Option<usize>,
    opts: LayoutOptions,
    highlighter: Option<&dyn SyntaxHighlighter>,
    index: &HeightIndex,
    units: std::ops::Range<usize>,
) -> RenderModel {
    if opts.plain_text {
        // Slice 4 (§3.9): plain units are source rows. The index is
        // trusted only when it matches this revision/options *and*
        // was built over exactly this source's rows (row count is
        // the shape check the block partition gives markdown);
        // anything else falls back to the full plain layout.
        if !index.key().plain_text || !index.matches(document.revision, &opts) {
            return layout_with_syntax(document, source, cursor, opts, highlighter);
        }
        if index.unit_count() != plain_row_units(source).len() {
            return layout_with_syntax(document, source, cursor, opts, highlighter);
        }
        let width = opts.width.max(1);
        let count = index.unit_count();
        let start = units.start.min(count);
        let end = units.end.min(count).max(start);
        let line_offset = index
            .start_line_of_unit(start)
            .unwrap_or_else(|| index.total_lines());
        let mut model = RenderModel::new(document.revision, width);
        model.line_offset = line_offset;
        model.virtual_line_count = index.total_lines();
        let mut lines = plain_text_lines_range(source, &opts, highlighter, start..end);
        finish_unit_lines(&mut lines, &opts);
        model.lines = lines;
        return model;
    }
    let shape_ok = match index.base_units().last() {
        Some(last) => last.block_end == document.blocks.len(),
        None => document.blocks.is_empty(),
    };
    if !shape_ok || !index.matches(document.revision, &opts) {
        return layout_with_syntax(document, source, cursor, opts, highlighter);
    }
    // Same defensive alignment as the full driver (see
    // `sanitized_document`) so windowed materialization cannot
    // emit a mid-char grapheme source the full layout would snap.
    // In the windowed flow the index was just built over this
    // exact document allocation, so its memoized verdict
    // (`HeightIndex::alignment_verdict`) applies and the
    // whole-document scan runs once per keystroke (in `build`)
    // rather than once per window — the hull window plus each
    // per-unit refine window previously rescanned every grapheme
    // range to materialize a handful of units. Documents the
    // memo does not identify (hand-built, cloned, spliced, or an
    // index built from another allocation) fall back to the scan
    // here, unchanged.
    let sanitized;
    let caller_document = document;
    let document = match index.alignment_verdict(document, source) {
        AlignmentVerdict::Aligned => document,
        AlignmentVerdict::Sanitized(clean) => clean,
        AlignmentVerdict::Unchecked => match sanitized_document(document, source) {
            Some(clean) => {
                sanitized = clean;
                &sanitized
            }
            None => document,
        },
    };
    let cursor = cursor.map(ByteOffset);
    let width = opts.width.max(1);
    let mut opts = opts;
    opts.width = width
        .saturating_sub(opts.left_padding.saturating_add(opts.right_padding))
        .max(1);
    // Reused from the index when it identifies this document (the
    // windowed flow always does); recomputed otherwise.
    let memo_widths = index.table_widths(caller_document, opts.tab_width);
    let computed_widths;
    let table_widths: &[Option<usize>] = match &memo_widths {
        Some(widths) => widths,
        None => {
            computed_widths = table_column_widths(document, opts.tab_width);
            &computed_widths
        }
    };
    let effective = effective_units(
        index.base_units(),
        document,
        cursor,
        opts.reveal_active_block,
    );
    let count = effective.len();
    let start = units.start.min(count);
    let end = units.end.min(count);
    let end = end.max(start);

    // Absolute line of the first emitted line in the window: the
    // index prefix of the first emitting unit (its separator line
    // when it has one). A window with no emitting unit has no
    // lines; its offset is the prefix of its clamped start.
    let first_emitting = (start..end).find(|&unit| effective[unit].emits);
    let line_offset = match first_emitting {
        Some(unit) => index.start_line_of_unit(unit).unwrap_or(0),
        None => index
            .start_line_of_unit(start)
            .unwrap_or_else(|| index.total_lines()),
    };

    let context = UnitLayoutContext {
        document,
        source,
        cursor,
        opts: &opts,
        highlighter,
        table_widths,
    };
    let mut model = RenderModel::new(document.revision, width);
    model.line_offset = line_offset;
    model.virtual_line_count = index.total_lines();
    for unit in &effective[start..end] {
        if !unit.emits {
            continue;
        }
        let output = layout_unit(unit, &context);
        let mut lines = output.lines;
        if unit.separator {
            model.lines.push(Line::new());
        }
        finish_unit_lines(&mut lines, &opts);
        if let Some(slot) = output.pending_slot {
            model.images.push(ImageSlot {
                source: slot.source,
                destination: slot.destination,
                alt: slot.alt,
                // Absolute line: the offset plus the placeholder
                // lines' slice position (the separator above has
                // already been pushed, matching the full driver).
                line_start: line_offset.saturating_add(model.lines.len()),
                col_offset: slot.col_offset,
                cols: slot.cols,
                rows: slot.rows,
                pixels: slot.pixels,
            });
        }
        model.lines.extend(lines);
    }
    model
}

/// Everything [`layout_unit`] needs besides the unit itself: the
/// document and its source text, the cursor, the (width-normalized)
/// options, the optional syntax highlighter, and the whole-document
/// per-block table column widths.
struct UnitLayoutContext<'a> {
    document: &'a Document,
    source: &'a str,
    cursor: Option<ByteOffset>,
    opts: &'a LayoutOptions,
    highlighter: Option<&'a dyn SyntaxHighlighter>,
    table_widths: &'a [Option<usize>],
}

/// Materialized output of one emitting unit: its lines (before the
/// separator, padding/search/selection finishing, and slot stamping
/// the driver applies) plus its block-image slot, if any.
struct LaidOutUnit {
    lines: Vec<Line>,
    pending_slot: Option<PendingImageSlot>,
}

/// Materializes one layout unit: the shared per-unit code path the
/// full layout driver runs for every emitting unit (windowed-layout
/// design §2.3: later slices call this for a window of units).
///
/// Precondition: `unit` comes from [`layout_units`] called with the
/// same cursor/reveal inputs as `context`, and `unit.emits` is true
/// (non-emitting units — hidden blocks, structural details tags —
/// are skipped by the driver and produce no lines and no slot).
///
/// The block-image slot is computed before the kind branch, exactly
/// as the former inline loop computed it for the unit's first block:
/// only a plain [`UnitKind::Block`] turns it into placeholder lines,
/// but a slot detected on any other kind is still returned for the
/// driver to stamp (genuine table cells and details tags never
/// detect one — `pending_image_slot` declines their kinds).
fn layout_unit(unit: &LayoutUnit, context: &UnitLayoutContext<'_>) -> LaidOutUnit {
    debug_assert!(unit.emits, "non-emitting units are skipped by the driver");
    let document = context.document;
    let opts = context.opts;
    let start = unit.block_start;
    let block = &document.blocks[start];
    let pending_slot = if unit.hidden {
        None
    } else {
        let revealed = opts.reveal_active_block
            && context
                .cursor
                .is_some_and(|position| block.source.contains(position));
        pending_image_slot(block, opts, revealed)
    };
    let lines = match unit.kind {
        UnitKind::TableGrid => {
            let segment: Vec<&Block> = document.blocks[unit.block_start..unit.block_end]
                .iter()
                .collect();
            match table_grid_lines(&segment, context.source, context.cursor, opts) {
                Some(lines) => lines,
                None => fallback_cell_lines(
                    document,
                    start,
                    unit.block_end,
                    context.source,
                    context.cursor,
                    opts,
                    context.highlighter,
                    context.table_widths,
                ),
            }
        }
        UnitKind::TableFallback => fallback_cell_lines(
            document,
            start,
            unit.block_end,
            context.source,
            context.cursor,
            opts,
            context.highlighter,
            context.table_widths,
        ),
        UnitKind::DetailsSynthetic => {
            vec![synthetic_details_line(block, &opts.collapsed_details)]
        }
        UnitKind::DetailsSummary => match summary_lines(block, opts) {
            Some(lines) => lines,
            // Stripping failed to parse: fall back to the block's
            // current (verbatim-source) path.
            None => block_lines(
                block,
                context.source,
                context.cursor,
                opts,
                context.highlighter,
                context.table_widths[start],
            ),
        },
        UnitKind::DetailsStructural => Vec::new(),
        UnitKind::Block => {
            if let Some(slot) = &pending_slot {
                vec![Line::new(); usize::from(slot.rows)]
            } else {
                block_lines(
                    block,
                    context.source,
                    context.cursor,
                    opts,
                    context.highlighter,
                    context.table_widths[start],
                )
            }
        }
    };
    LaidOutUnit {
        lines,
        pending_slot,
    }
}

/// Shared post-processing for one emitted layout unit: the left
/// content pad, then find-bar highlighting, then the selection
/// (weakest to strongest).
///
/// The pad is a sourceless `"text"` span prepended before every other
/// prefix (quote bars, list markers, table borders, the plain-mode
/// gutter). Right padding draws nothing, so it only shrinks the width
/// upstream. Lines with no spans (image-slot placeholders, blank
/// fallback separators) are left untouched: there is nothing to
/// indent and slots own their geometry.
fn finish_unit_lines(lines: &mut [Line], opts: &LayoutOptions) {
    if opts.left_padding > 0 {
        for line in lines.iter_mut() {
            if line.spans.is_empty() {
                continue;
            }
            let mut spans = Vec::with_capacity(line.spans.len() + 1);
            spans.push(Span::new(" ".repeat(opts.left_padding), "text", Vec::new()));
            spans.append(&mut line.spans);
            line.spans = spans;
        }
    }
    if !opts.search_matches.is_empty() || opts.search_current.is_some() {
        for line in lines.iter_mut() {
            apply_search(line, &opts.search_matches, opts.search_current);
        }
    }
    if let Some(selection) = opts.selection {
        for line in lines.iter_mut() {
            apply_selection(line, selection);
        }
    }
}

/// Byte-offset syntax-style lookup over one highlight pass.
///
/// Highlight spans partition the source in ascending order, so
/// resolving graphemes while walking the source forward is amortized
/// O(1) (the cursor only advances). Offsets no span covers (an empty
/// highlight or a byte the highlighter skipped) fall back to `"text"`.
struct StyleLookup<'a> {
    spans: &'a [tide_syntax_api::HighlightedSpan],
    index: usize,
}

impl<'a> StyleLookup<'a> {
    fn new(spans: &'a [tide_syntax_api::HighlightedSpan]) -> Self {
        Self { spans, index: 0 }
    }

    /// Style covering byte `offset`, or `"text"`.
    fn style_at(&mut self, offset: usize) -> &'a str {
        while self
            .spans
            .get(self.index)
            .is_some_and(|span| span.range.end.get() <= offset)
        {
            self.index += 1;
        }
        self.spans
            .get(self.index)
            .filter(|span| span.range.start.get() <= offset && offset < span.range.end.get())
            .map_or("text", |span| span.style.as_str())
    }
}

/// Appends one plain-mode visual line: the gutter span, then the
/// wrapped content chunk grouped into spans (`"text"` when empty).
fn push_plain_visual_line(
    lines: &mut Vec<Line>,
    chunk: &mut Vec<StyledGrapheme>,
    gutter: Span,
    tab_width: usize,
) {
    let mut spans = vec![gutter];
    spans.extend(spans_from_styled(std::mem::take(chunk), tab_width, "text"));
    lines.push(Line::with_spans(spans));
}

/// Plain-text (code file) layout: `source` split into rows, each row
/// prefixed by its 1-based line number in a right-aligned gutter and
/// hard-wrapped at the content width. Markdown structure is ignored.
///
/// Gutter: `digits` is the decimal width of the row count (min 1); a
/// row's first visual line starts with `"{n:>digits$} "` and
/// continuations with `digits + 1` spaces, all styled
/// `"line_number"` and sourceless (empty `grapheme_sources`), so
/// hit-testing skips them and the cursor maps to real text.
///
/// Content: the whole source is highlighted once (with
/// `opts.plain_language` as the hint, or a single plain span without
/// a highlighter) and every grapheme takes the style covering its
/// first byte (`"text"` when uncovered) while keeping its exact
/// absolute source range. Tabs expand to `tab_width` spaces that keep
/// the tab's source. Content wraps by display width at
/// `width - left_padding - right_padding - (digits + 1)`, hard (no
/// word wrapping); a grapheme wider than that stays alone on its
/// line. Every visual line gets `left_padding` leading cells from
/// [`finish_unit_lines`] (right padding draws nothing).
fn plain_text_lines(
    source: &str,
    opts: &LayoutOptions,
    highlighter: Option<&dyn SyntaxHighlighter>,
) -> Vec<Line> {
    plain_text_lines_range(source, opts, highlighter, 0..usize::MAX)
}

/// Plain layout restricted to source rows `rows` (slice 4): the
/// same code path as [`plain_text_lines`] with the emission loop
/// bounded to the clamped row range — gutter digits and row
/// numbers stay absolute (derived from the whole source), and the
/// range only limits which rows emit lines. The whole source is
/// still highlighted once, because a row's styles depend on the
/// highlight state accumulated from the start of the source
/// (highlighting a mid-file slice in a stateful grammar would
/// style it wrong); [`StyleLookup`] skips spans before the first
/// emitted grapheme by advancing its span cursor, so off-window
/// rows cost span scans, not line construction.
fn plain_text_lines_range(
    source: &str,
    opts: &LayoutOptions,
    highlighter: Option<&dyn SyntaxHighlighter>,
    rows: std::ops::Range<usize>,
) -> Vec<Line> {
    let all_rows = plain_row_units(source);
    let row_start = rows.start.min(all_rows.len());
    let row_end = rows.end.min(all_rows.len()).max(row_start);
    let rows = &all_rows[row_start..row_end];
    // Gutter digits derive from the *total* row count, never the
    // emitted range (slice-4 windowed rows keep absolute numbers).
    let digits = all_rows.len().to_string().len().max(1);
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
    let highlighted = match highlighter {
        Some(highlighter) => highlighter.highlight(source, opts.plain_language.as_deref()),
        None if source.is_empty() => std::sync::Arc::from(Vec::new()),
        None => std::sync::Arc::from(vec![tide_syntax_api::HighlightedSpan::plain(
            SourceRange {
                start: ByteOffset::ZERO,
                end: ByteOffset(source.len()),
            },
            source,
        )]),
    };
    let mut lookup = StyleLookup::new(&highlighted);
    let tab_width = opts.tab_width.max(1);
    let mut lines: Vec<Line> = Vec::new();
    for row in rows {
        let number = row.index + 1;
        let first_gutter = Span::new(format!("{number:>digits$} "), "line_number", Vec::new());
        let continuation_gutter = Span::new(" ".repeat(gutter_width), "line_number", Vec::new());
        let mut first_visual = true;
        let mut chunk: Vec<StyledGrapheme> = Vec::new();
        let mut chunk_width = 0usize;
        let mut offset = row.start;
        for grapheme in row.text.graphemes(true) {
            let grapheme_start = offset;
            let grapheme_end = offset.saturating_add(grapheme.len());
            offset = grapheme_end;
            let style = lookup.style_at(grapheme_start);
            let source_range = SourceRange {
                start: ByteOffset(grapheme_start),
                end: ByteOffset(grapheme_end),
            };
            let pieces: Vec<&str> = if grapheme == "\t" {
                vec![" "; tab_width]
            } else {
                vec![grapheme]
            };
            let piece_width = if grapheme == "\t" {
                1
            } else {
                grapheme_width(grapheme)
            };
            for piece in pieces {
                if !chunk.is_empty() && chunk_width + piece_width > content_width {
                    let gutter = if first_visual {
                        first_gutter.clone()
                    } else {
                        continuation_gutter.clone()
                    };
                    push_plain_visual_line(&mut lines, &mut chunk, gutter, tab_width);
                    first_visual = false;
                    chunk_width = 0;
                }
                chunk.push(StyledGrapheme {
                    text: piece.to_owned(),
                    styles: vec![style.to_owned()],
                    source: source_range,
                    destination: None,
                    fg: None,
                    bg: None,
                    bold: false,
                });
                chunk_width += piece_width;
            }
        }
        let gutter = if first_visual {
            first_gutter
        } else {
            continuation_gutter
        };
        push_plain_visual_line(&mut lines, &mut chunk, gutter, tab_width);
    }
    lines
}

/// Legacy cell-per-line layout for `document.blocks[start..end]`
/// (consecutive table cells): each cell rendered on its own lines,
/// padded to its column width, with the usual blank separator
/// between cells (the caller emits the separator before the run).
#[allow(clippy::too_many_arguments)]
fn fallback_cell_lines(
    document: &Document,
    start: usize,
    end: usize,
    source: &str,
    cursor: Option<ByteOffset>,
    opts: &LayoutOptions,
    highlighter: Option<&dyn SyntaxHighlighter>,
    table_widths: &[Option<usize>],
) -> Vec<Line> {
    let mut lines = Vec::new();
    for (offset, idx) in (start..end).enumerate() {
        if offset > 0 {
            lines.push(Line::new());
        }
        lines.extend(block_lines(
            &document.blocks[idx],
            source,
            cursor,
            opts,
            highlighter,
            table_widths[idx],
        ));
    }
    lines
}

fn block_lines(
    block: &Block,
    source: &str,
    cursor: Option<ByteOffset>,
    opts: &LayoutOptions,
    highlighter: Option<&dyn SyntaxHighlighter>,
    table_column_width: Option<usize>,
) -> Vec<Line> {
    let inside = cursor.is_some_and(|c| block.source.contains(c));
    match &block.kind {
        BlockKind::ThematicBreak => {
            let text = "─".repeat(opts.width.max(1));
            let sources =
                vec![SourceRange::point(block.source.start); text.graphemes(true).count()];
            vec![Line::with_spans(vec![Span::new(text, "rule", sources)])]
        }
        BlockKind::CodeBlock {
            fenced, language, ..
        } => {
            // Highlight spans partition `block.text` by byte offset.
            let syntax = highlighter.map(|h| h.highlight(&block.text, language.as_deref()));
            if inside && opts.reveal_active_block && *fenced {
                // Reveal the fences too: layout straight from source.
                // Fence lines keep "source"; content lines get syntax
                // styles when a highlighter is present.
                match &syntax {
                    Some(spans) => revealed_code_lines(block, source, spans, opts.tab_width),
                    None => source_lines(block, source, "source", opts.tab_width),
                }
            } else if opts.width.max(1) >= 8 {
                // Rendered code: a left-bar card (borders, optional
                // language label, `code_bg` padding) spanning the
                // layout width. Below width 8 the card would be
                // garbage, so narrow layouts degrade to plain lines.
                code_card_lines(block, opts.tab_width, syntax.as_deref(), opts.width.max(1))
            } else {
                // Literal code contents, one visual line per source line.
                code_lines(block, opts.tab_width, syntax.as_deref())
            }
        }
        // HTML blocks have no rendered representation and always
        // stay verbatim source lines (baseline invariant), whether
        // or not reveal is enabled.
        BlockKind::HtmlBlock => source_lines(block, source, "source", opts.tab_width),
        _ if inside && opts.reveal_active_block => {
            source_lines(block, source, &style_name(&block.kind), opts.tab_width)
        }
        _ => rendered_lines(block, opts, table_column_width, false),
    }
}

/// A block-image slot before `line_start` is known (it depends on
/// the separator preceding the block, stamped in
/// [`layout_with_syntax`] once the line index is final).
struct PendingImageSlot {
    source: SourceRange,
    destination: String,
    alt: String,
    col_offset: u16,
    cols: u16,
    rows: u16,
    pixels: Option<DecodedPixels>,
}

/// Display width of `text` in terminal cells (grapheme-width sum).
fn text_display_width(text: &str) -> usize {
    text.graphemes(true).map(grapheme_width).sum()
}

fn cells_to_u16(cells: usize) -> u16 {
    u16::try_from(cells).unwrap_or(u16::MAX)
}

/// The slot for `block`, if it is a block-level image.
///
/// A block qualifies when it is a paragraph or blockquote
/// paragraph (including quote-stamped paragraphs and the
/// standalone-`<img>` conversion, which arrives as a paragraph)
/// whose inlines are exactly one `Image` span with a destination
/// and whose block text is exactly that span's alt text. The text
/// check matters because plain prose is carried by `block.text`,
/// not by an inline span: `See ![alt](x) end` has one inline (the
/// image) but is not a block image. `revealed` (reveal on and
/// cursor inside the block) declines so the existing source-lines
/// path shows the markup; images mixed with other content never
/// reach here and keep their inline alt-text rendering.
///
/// Geometry (available width `A` = `width - 2 * quote_level`):
/// with pixels in `opts.images` (exact destination key) and mode
/// not `Card`, `cols0 = min(A, pixel_w)`,
/// `rows0 = ceil(pixel_h * cols0 / pixel_w / 2)` (halved for
/// half-block cells), capped at 20 rows with width recomputed as
/// `min(A, max(1, 40 * pixel_w / pixel_h))`; slot pixels are the
/// source downscaled (nearest neighbour) to `cols x rows*2`.
/// Without usable pixels (or in `Card` mode): `rows = 3`,
/// `cols = clamp(dest_width + alt_width + 6, 12, min(A, 48))`,
/// `pixels = None`. `A < 4` declines the slot altogether.
fn pending_image_slot(
    block: &Block,
    opts: &LayoutOptions,
    revealed: bool,
) -> Option<PendingImageSlot> {
    if revealed
        || !matches!(
            block.kind,
            BlockKind::Paragraph | BlockKind::BlockQuote { .. }
        )
    {
        return None;
    }
    // A sole `<picture>` slots by its scheme-resolved candidate.
    let resolved = crate::badge::resolve_pictures(
        block,
        opts.color_scheme,
        crate::badge::endpoint_host(opts.badge_resolver.as_deref()),
    );
    let block = resolved.as_ref();
    let span = block.inlines.first()?;
    if block.inlines.len() != 1 || span.kind != InlineKind::Image || block.text != span.text {
        return None;
    }
    let destination = span.destination.clone()?;
    // Quote bars cost two cells per level: the kind carries the
    // level for blockquote paragraphs, the stamped field for
    // every other (quote-stamped) paragraph.
    let quote_level = match &block.kind {
        BlockKind::BlockQuote { level, .. } => *level,
        _ => block.quote_level,
    };
    let col_offset = 2 * usize::from(quote_level);
    let available = opts.width.max(1).saturating_sub(col_offset);
    if available < 4 {
        return None;
    }
    let source_pixels = match opts.image_mode {
        LayoutImageMode::Card => None,
        LayoutImageMode::Auto | LayoutImageMode::HalfBlock => opts
            .images
            .get(&destination)
            .filter(|pixels| pixels.width > 0 && pixels.height > 0),
    };
    let (cols, rows, pixels) = match source_pixels {
        Some(source) => {
            let available64 = u64::try_from(available).unwrap_or(u64::MAX);
            let cols0 = available64.min(u64::from(source.width));
            let rows0 = (u64::from(source.height) * cols0).div_ceil(2 * u64::from(source.width));
            let (cols64, rows64) = if rows0 > 20 {
                let capped = (40 * u64::from(source.width) / u64::from(source.height)).max(1);
                (capped.min(available64), 20)
            } else {
                (cols0, rows0.max(1))
            };
            let cols32 = u32::try_from(cols64).unwrap_or(u32::MAX);
            let rows32 = u32::try_from(rows64).unwrap_or(u32::MAX);
            let pixels = if opts.native_images {
                source.clone()
            } else {
                downscale_nearest(source, cols32, rows32 * 2)
            };
            (
                cells_to_u16(cols64 as usize),
                cells_to_u16(rows64 as usize),
                Some(pixels),
            )
        }
        None => {
            // Card slot. When `min(available, 48) < 12` the spec's
            // `clamp(..., 12, upper)` would invert, so the upper
            // bound wins (the slot still fits the line).
            let desired = text_display_width(&destination) + text_display_width(&span.text) + 6;
            let upper = available.min(48);
            let cols = if upper >= 12 {
                desired.clamp(12, upper)
            } else {
                upper
            };
            (cells_to_u16(cols), 3, None)
        }
    };
    // Block alignment (HTML `align` on the sole-image block):
    // centre/right the slot within the width left after the quote
    // offset. `cols` never exceeds `available` by construction.
    let align_pad = match block.align {
        tide_document::BlockAlign::Center => available.saturating_sub(usize::from(cols)) / 2,
        tide_document::BlockAlign::Right => available.saturating_sub(usize::from(cols)),
        tide_document::BlockAlign::Left => 0,
    };
    Some(PendingImageSlot {
        source: span.source,
        destination,
        alt: span.text.clone(),
        col_offset: cells_to_u16(opts.left_padding + col_offset + align_pad),
        cols,
        rows,
        pixels,
    })
}

/// Nearest-neighbour resample of `source` to exactly
/// `width` x `height` pixels: destination pixel `(x, y)` copies
/// source pixel `(x * source_w / width, y * source_h / height)`
/// (floor mapping). A same-size source is cloned untouched, and
/// every in-bounds sample copies its full RGBA quad verbatim —
/// transparent pixels keep their stored RGB and alpha (alpha is
/// never premultiplied, unpremultiplied, or forced opaque).
/// Out-of-range samples (coordinates outside the source, a
/// zero-sized source, or a short `rgba` buffer) are fully
/// transparent `[0, 0, 0, 0]`, not opaque black:
/// [`DecodedPixels::pixel`] returns opaque black for those
/// cases, so the bounds and buffer length are checked here
/// and the stored bytes are copied directly instead.
pub(crate) fn downscale_nearest(source: &DecodedPixels, width: u32, height: u32) -> DecodedPixels {
    if source.width == width && source.height == height {
        return source.clone();
    }
    if width == 0 || height == 0 {
        return DecodedPixels {
            width,
            height,
            rgba: Vec::new(),
        };
    }
    let capacity = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    let mut rgba = Vec::with_capacity(capacity);
    for y in 0..height {
        let source_y = if source.height == 0 {
            0
        } else {
            u32::try_from(u64::from(y) * u64::from(source.height) / u64::from(height))
                .unwrap_or(u32::MAX)
                .min(source.height - 1)
        };
        for x in 0..width {
            let source_x = if source.width == 0 {
                0
            } else {
                u32::try_from(u64::from(x) * u64::from(source.width) / u64::from(width))
                    .unwrap_or(u32::MAX)
                    .min(source.width - 1)
            };
            let sampled: [u8; 4] = if source_x >= source.width || source_y >= source.height {
                [0, 0, 0, 0]
            } else {
                let index = (source_y as usize)
                    .checked_mul(source.width as usize)
                    .and_then(|row| row.checked_add(source_x as usize))
                    .and_then(|pixel| pixel.checked_mul(4));
                match index.and_then(|at| source.rgba.get(at..at + 4)) {
                    Some(bytes) => [bytes[0], bytes[1], bytes[2], bytes[3]],
                    None => [0, 0, 0, 0],
                }
            };
            rgba.extend_from_slice(&sampled);
        }
    }
    DecodedPixels {
        width,
        height,
        rgba,
    }
}

/// Whether any entry of `stack` is collapsed.
fn stack_has_collapsed(stack: &[u64], collapsed: &std::collections::HashSet<u64>) -> bool {
    stack.iter().any(|id| collapsed.contains(id))
}

/// Precomputes, per block index, whether the block is hidden by the
/// collapsed-`<details>` projection.
///
/// The document is scanned once in document order with an explicit
/// stack of open `details_id`s, reconstructing nesting the parser
/// only stamps directly on each block (glued leaves and nested
/// details arrive as Open/Summary/Body/Close segments in order):
///
/// - **Open**: hidden iff any id already on the stack (an ancestor)
///   is collapsed; its own id is then pushed even when hidden, so
///   nesting stays aligned for everything it encloses.
/// - **Summary**: hidden iff a collapsed id is on the stack other
///   than its own id. The summary belongs to the innermost open id
///   (the stack top in well-formed documents), and its own collapsed
///   state must not hide it — it is the toggle handle that stays on
///   screen (`▸ Title`). An orphan summary (`details_id None`) has
///   no own id to exclude, so any collapsed ancestor hides it.
/// - **Body** (and unstamped blocks, which only occur between
///   Open/Close when the parser did not stamp them): hidden iff any
///   id on the stack is collapsed. A Body block whose own id is
///   collapsed is hidden even if the stack lost sync (defensive).
/// - **Close**: never renders in rendered mode, so hidden is
///   irrelevant; the innermost id is popped after evaluation
///   (mirroring the parser), restoring the enclosing details.
///
/// Exception: with `reveal_active_block` set, a block containing
/// the cursor is never hidden — its source lines stay shown so
/// editing hidden content remains possible.
fn hidden_details_blocks(
    document: &Document,
    collapsed: &std::collections::HashSet<u64>,
    cursor: Option<ByteOffset>,
    reveal_active_block: bool,
) -> Vec<bool> {
    let mut hidden = vec![false; document.blocks.len()];
    if collapsed.is_empty() {
        return hidden;
    }
    let mut stack: Vec<u64> = Vec::new();
    for (index, block) in document.blocks.iter().enumerate() {
        let mut is_hidden = match block.details_part {
            Some(DetailsPart::Open) => {
                let any_collapsed_ancestor = stack_has_collapsed(&stack, collapsed);
                if let Some(id) = block.details_id {
                    stack.push(id);
                }
                any_collapsed_ancestor
            }
            Some(DetailsPart::Summary) => {
                // Exclude the summary's own id (ids are unique per
                // parse, so this is the stack top in a well-formed
                // document); collapsed ancestors still hide it.
                stack
                    .iter()
                    .any(|id| collapsed.contains(id) && Some(*id) != block.details_id)
            }
            Some(DetailsPart::Close) => stack_has_collapsed(&stack, collapsed),
            Some(DetailsPart::Body) | None => {
                stack_has_collapsed(&stack, collapsed)
                    || (block.details_part == Some(DetailsPart::Body)
                        && block.details_id.is_some_and(|id| collapsed.contains(&id)))
            }
        };
        if is_hidden
            && reveal_active_block
            && cursor.is_some_and(|position| block.source.contains(position))
        {
            is_hidden = false;
        }
        hidden[index] = is_hidden;
        if block.details_part == Some(DetailsPart::Close) {
            // Pop after evaluating (a no-op on an empty stack).
            let _ = stack.pop();
        }
    }
    hidden
}

/// Fold indicator for a details id: collapsed `▸ `, expanded `▾ `,
/// and nothing for an orphan (`None`).
fn details_indicator(
    details_id: Option<u64>,
    collapsed: &std::collections::HashSet<u64>,
) -> &'static str {
    match details_id {
        None => "",
        Some(id) if collapsed.contains(&id) => "▸ ",
        Some(_) => "▾ ",
    }
}

/// The synthetic label line for an `<details>` Open with no Summary
/// sibling anywhere in the document: indicator + `"Details"`, one
/// `details_summary` span whose graphemes are point sources at the
/// block start.
fn synthetic_details_line(block: &Block, collapsed: &std::collections::HashSet<u64>) -> Line {
    let indicator = details_indicator(block.details_id, collapsed);
    Line::with_spans(vec![point_span(
        &format!("{indicator}Details"),
        "details_summary",
        block.source.start,
    )])
}

/// Byte index of the `>` ending the tag that starts at or before
/// `from`, skipping `>` bytes inside single/double quotes (quoted
/// attribute values). `None` when the tag never closes.
fn find_tag_end(bytes: &[u8], from: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (offset, &byte) in bytes.iter().enumerate().skip(from) {
        match quote {
            Some(active) if byte == active => quote = None,
            Some(_) => {}
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None if byte == b'>' => return Some(offset),
            None => {}
        }
    }
    None
}

/// First byte position at or after `from` holding an ASCII
/// case-insensitive occurrence of `needle` (lowercase ASCII).
fn find_ascii_ci(bytes: &[u8], needle: &str, from: usize) -> Option<usize> {
    let needle = needle.as_bytes();
    if needle.is_empty() || bytes.len() < needle.len() || from > bytes.len() - needle.len() {
        return None;
    }
    (from..=bytes.len() - needle.len())
        .find(|&index| bytes[index..index + needle.len()].eq_ignore_ascii_case(needle))
}

/// True when `bytes` starts with the ASCII `prefix` (lowercase),
/// case-insensitively.
fn starts_with_ascii_ci(bytes: &[u8], prefix: &str) -> bool {
    let prefix = prefix.as_bytes();
    bytes.len() >= prefix.len() && bytes[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// Strips the `<summary …>` opening tag (through its `>`) and the
/// trailing `</summary>` tag from a Summary block's text, returning
/// the inner text and the matching slice of `grapheme_sources`.
///
/// Grapheme alignment: the prefix (optional leading whitespace plus
/// the opening tag) and suffix (`</summary>` plus trailing
/// whitespace, which the parser attaches to the segment) are each
/// counted in graphemes of their own byte slices — safe because both
/// cuts fall on ASCII `<`/`>` boundaries, so no grapheme cluster
/// crosses a cut — and the inner sources are the corresponding
/// slice of `block.grapheme_sources`. Fails (returns `None`, and the
/// caller falls back to the block's verbatim source path) when the
/// text does not start with a `<summary` tag, has no closing tag,
/// has non-whitespace content after `</summary>`, or when the
/// grapheme-source invariant (`len == grapheme_count(text)`) does
/// not hold.
fn stripped_summary(block: &Block) -> Option<(String, Vec<SourceRange>)> {
    let text = &block.text;
    let bytes = text.as_bytes();
    let mut lead = 0usize;
    while lead < bytes.len() && bytes[lead].is_ascii_whitespace() {
        lead += 1;
    }
    if lead >= bytes.len() || !starts_with_ascii_ci(&bytes[lead..], "<summary") {
        return None;
    }
    // The tag name must be followed by whitespace, `>` or `/`.
    match bytes.get(lead + "<summary".len()) {
        Some(&byte) if byte.is_ascii_whitespace() || byte == b'>' || byte == b'/' => {}
        _ => return None,
    }
    let open_end = find_tag_end(bytes, lead)? + 1;
    let close_start = find_ascii_ci(bytes, "</summary", open_end)?;
    let close_end = find_tag_end(bytes, close_start)? + 1;
    if !text[close_end..].chars().all(|ch| ch.is_whitespace()) {
        return None;
    }
    let total_graphemes = text.graphemes(true).count();
    if block.grapheme_sources.len() != total_graphemes {
        return None;
    }
    let prefix_graphemes = text[..open_end].graphemes(true).count();
    let suffix_graphemes = text[close_start..].graphemes(true).count();
    let inner_count = total_graphemes.checked_sub(prefix_graphemes + suffix_graphemes)?;
    let sources = block
        .grapheme_sources
        .get(prefix_graphemes..prefix_graphemes + inner_count)?
        .to_vec();
    Some((text[open_end..close_start].to_owned(), sources))
}

/// Whether `style` belongs to a synthetic prefix segment (quote
/// bars, list markers, alert labels) rather than body text, in
/// [`summary_lines`].
fn is_prefix_style(style: &str) -> bool {
    style == "quote_bar" || style.starts_with("list_marker") || style.starts_with("alert_")
}

/// Rendered-mode lines for a Summary block: the inner text of
/// `<summary>…</summary>` (see [`stripped_summary`]) laid out as a
/// paragraph, prefixed with the fold indicator (`▸ `/`▾ `, omitted
/// for an orphan summary), every body grapheme keeping its existing
/// composed styles with `"details_summary"` appended last
/// (strongest) — so plain summary text is `["text",
/// "details_summary"]` and inner inline styles (strong, links, …)
/// compose underneath it — and the indicator span styled
/// `details_summary` with point sources at the block start. Prefix
/// segments (quote bars etc.) keep their own styles; the indicator
/// follows them. Returns `None` when stripping fails to parse.
fn summary_lines(block: &Block, opts: &LayoutOptions) -> Option<Vec<Line>> {
    let (inner_text, inner_sources) = stripped_summary(block)?;
    let indicator = details_indicator(block.details_id, &opts.collapsed_details);
    let indicator_width: usize = indicator.graphemes(true).map(grapheme_width).sum();
    let mut stripped = block.clone();
    stripped.kind = BlockKind::Paragraph;
    stripped.text = inner_text;
    stripped.grapheme_sources = inner_sources;
    stripped.task = None;
    stripped.table_cell = None;
    stripped.footnote_label = None;
    let mut inner_opts = opts.clone();
    inner_opts.width = opts.width.max(1).saturating_sub(indicator_width).max(1);
    let mut lines = rendered_lines(&stripped, &inner_opts, None, false);
    for line in &mut lines {
        for span in &mut line.spans {
            if is_prefix_style(&span.style) {
                continue;
            }
            span.styles.push("details_summary".to_owned());
            span.style = "details_summary".to_owned();
        }
    }
    if !indicator.is_empty()
        && let Some(first) = lines.first_mut()
    {
        let insert_at = first
            .spans
            .iter()
            .position(|span| !is_prefix_style(&span.style))
            .unwrap_or(first.spans.len());
        first.spans.insert(
            insert_at,
            point_span(indicator, "details_summary", block.source.start),
        );
    }
    Some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tide_buffer_api::TextBuffer;
    use tide_buffer_crop::CropBuffer;
    use tide_document::InlineKind;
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
        // Preserve these tests' reveal intent: a `Some` cursor in
        // the reveal tests means "cursor inside, revealed".
        opts.reveal_active_block = cursor.is_some();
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
        opts.reveal_active_block = cursor.is_some();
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

    fn range(start: usize, len: usize) -> SourceRange {
        SourceRange {
            start: ByteOffset(start),
            end: ByteOffset(start + len),
        }
    }

    /// Lays out `source` at width 80 with find-bar options (and an
    /// optional selection) applied.
    fn lay_search(
        source: &str,
        matches: &[SourceRange],
        current: Option<SourceRange>,
        selection: Option<SourceRange>,
    ) -> RenderModel {
        let buf = CropBuffer::from_text(source);
        let text = buf.text();
        let doc = PulldownParser::new()
            .parse(&text, buf.revision())
            .expect("parse");
        let mut opts = LayoutOptions::new(80);
        opts.search_matches = matches.to_vec();
        opts.search_current = current;
        opts.selection = selection;
        layout_with_syntax(&doc, &text, None, opts, None)
    }

    fn byte_ranges(start: usize, text: &str) -> Vec<SourceRange> {
        let mut ranges = Vec::new();
        let mut offset = ByteOffset(start);
        for grapheme in text.graphemes(true) {
            let end = offset.saturating_add(grapheme.len());
            ranges.push(SourceRange { start: offset, end });
            offset = end;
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
    fn cursor_inside_block_without_reveal_flag_renders() {
        // Default is no reveal: the same cursor that reveals above
        // renders the block when `reveal_active_block` is false
        // (Normal mode), and reveals again when it is set (Insert).
        assert!(!LayoutOptions::new(40).reveal_active_block);
        let source = "Hello **brave** world";
        let doc = parse_doc(source, Revision::INITIAL);

        let rendered = layout(&doc, source, Some(8), LayoutOptions::new(40));
        let joined = rendered
            .lines
            .iter()
            .map(|l| l.text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!joined.contains("**"), "not revealed: {joined:?}");
        assert!(joined.contains("brave"), "rendered text: {joined:?}");

        let mut revealed_opts = LayoutOptions::new(40);
        revealed_opts.reveal_active_block = true;
        let revealed = layout(&doc, source, Some(8), revealed_opts);
        let joined = revealed
            .lines
            .iter()
            .map(|l| l.text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("**brave**"), "revealed: {joined:?}");
    }

    #[test]
    fn heading_has_no_marker_and_code_renders_as_card() {
        let src = "## Head\n\n```rust\nlet x = 1;\n```";
        let model = lay(src, None, 40);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        // Heading markers are hidden; the text keeps heading2 style.
        assert!(texts.iter().any(|t| t == "Head"), "{texts:?}");
        assert!(texts.iter().all(|t| !t.starts_with("#")), "{texts:?}");
        let headings = spans_with_style(&model, "heading2");
        assert_eq!(headings.len(), 1, "model: {model:?}");
        assert_eq!(headings[0].text, "Head");
        // Rendered (non-revealed) code is a card, not fence lines:
        // top border carries the language, the body is left-barred
        // and padded, and there is a bottom border.
        assert!(texts.iter().all(|t| !t.starts_with("```")), "{texts:?}");
        assert!(
            texts
                .iter()
                .any(|t| t.starts_with("┌") && t.contains(" rust ") && t.ends_with("┐")),
            "top border with language: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|t| t.trim_end().starts_with("│ 1 let x = 1;")),
            "card body: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.starts_with("└") && t.ends_with("┘")),
            "{texts:?}"
        );

        // Revealed fenced code is unchanged: source fence lines.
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
            start: ByteOffset(start),
            end: ByteOffset(start + "brave".len()),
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
            start: ByteOffset(start),
            end: ByteOffset(start + "brave".len()),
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
        // Rendered code is a card: body line carries the code after
        // the left bar, padded with `code_bg` spaces.
        assert!(
            texts
                .iter()
                .any(|t| t.trim_end().starts_with("│ 1 fn main() {}")),
            "{texts:?}"
        );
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
        // Card body graphemes compose the background under the code
        // style; `style` remains the strongest entry.
        assert_eq!(
            code_spans[0].styles,
            vec!["code_bg".to_owned(), "code".to_owned()]
        );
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
            start: ByteOffset(start),
            end: ByteOffset(start + 2),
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
        let first_source = model.lines[1].spans[0]
            .grapheme_sources
            .first()
            .expect("second line first source");
        assert_eq!(
            first_source,
            SourceRange {
                start: ByteOffset(second_start),
                end: ByteOffset(second_start + 1),
            },
            "second visual line must not drift by the CR byte"
        );
    }

    #[test]
    fn crlf_code_block_lines_drop_cr() {
        let source = "```\r\nlet x = 1;\r\n```";
        let model = lay(source, None, 40);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        // Card body line (prefix + code + padding) with no CR.
        assert!(
            texts
                .iter()
                .any(|t| t.trim_end().starts_with("│ 1 let x = 1;")),
            "{texts:?}"
        );
        assert!(texts.iter().all(|t| !t.contains('\r')), "{texts:?}");
    }

    #[test]
    fn layout_snaps_mid_char_grapheme_sources() {
        // A provider that computes grapheme sources in a
        // CRLF-normalized copy of the text (one stripped `\r` per
        // CRLF) emits ranges landing mid-character: `é` really
        // sits at 7..9 in `source`, the provider said 6..8 (end
        // inside `é`). Layout must never emit such a grapheme
        // source — ranges are snapped to char boundaries at
        // materialization (Phase D fuzz regression:
        // `fuzz_mixed_html_crlf_unicode`).
        let source = "<div>\r\n\u{e9}\u{4e16}\r\n</div>\r\n";
        let mut block = Block::new(
            BlockKind::Paragraph,
            SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(18),
            },
        );
        block.text = "\u{e9}\u{4e16}".to_owned();
        block.grapheme_sources = vec![
            SourceRange {
                start: ByteOffset(6),
                end: ByteOffset(8),
            },
            SourceRange {
                start: ByteOffset(8),
                end: ByteOffset(11),
            },
        ];
        let document = Document {
            revision: Revision::INITIAL,
            blocks: vec![block],
        };
        let model = layout(&document, source, None, LayoutOptions::new(40));
        let mut seen = Vec::new();
        for line in &model.lines {
            for span in &line.spans {
                for range in span.grapheme_sources.iter() {
                    assert!(
                        source.is_char_boundary(range.start.get())
                            && source.is_char_boundary(range.end.get()),
                        "layout grapheme source {range:?} not on char boundaries"
                    );
                    seen.push(range);
                }
            }
        }
        assert_eq!(
            seen,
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
            "misaligned provider ranges snap floor-start/ceil-end"
        );
    }

    #[test]
    fn sanitized_document_none_for_aligned_some_for_misaligned() {
        // Aligned (the parser-emitted common case): no clone, so
        // callers keep laying out the caller's document as-is.
        let source = "Hello **brave** \u{e9}\u{4e16} world";
        let document = parse_doc(source, Revision::INITIAL);
        assert!(
            sanitized_document(&document, source).is_none(),
            "aligned document must not be cloned/snapped"
        );

        // Misaligned hand-built document (same shape as the bug-2
        // regression above): the guard still produces the snapped
        // clone with floor-start/ceil-end ranges.
        let source = "<div>\r\n\u{e9}\u{4e16}\r\n</div>\r\n";
        let mut block = Block::new(
            BlockKind::Paragraph,
            SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(18),
            },
        );
        block.text = "\u{e9}\u{4e16}".to_owned();
        block.grapheme_sources = vec![
            SourceRange {
                start: ByteOffset(6),
                end: ByteOffset(8),
            },
            SourceRange {
                start: ByteOffset(8),
                end: ByteOffset(11),
            },
        ];
        let document = Document {
            revision: Revision::INITIAL,
            blocks: vec![block],
        };
        let clean = sanitized_document(&document, source).expect("misaligned doc is snapped");
        assert_eq!(
            clean.blocks[0].grapheme_sources,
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
            "snap is floor-start/ceil-end, as in layout_snaps_mid_char_grapheme_sources"
        );
        // And the public entry still snaps through the full driver.
        let model = layout(&document, source, None, LayoutOptions::new(40));
        for line in &model.lines {
            for span in &line.spans {
                for range in span.grapheme_sources.iter() {
                    assert!(
                        source.is_char_boundary(range.start.get())
                            && source.is_char_boundary(range.end.get()),
                        "layout grapheme source {range:?} not on char boundaries"
                    );
                }
            }
        }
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
        opts: &LayoutOptions,
        highlighter: Option<&dyn SyntaxHighlighter>,
        syntax_epoch: u64,
    ) -> RenderModel {
        let cached = cache.layout_cached(
            document,
            source,
            cursor,
            opts.clone(),
            highlighter,
            syntax_epoch,
        );
        let direct = layout_with_syntax(document, source, cursor, opts.clone(), highlighter);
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

        let _ = cached_model(&mut cache, &doc, source, Some(8), &opts, None, 0);
        assert_counters(&cache, 0, 1, 1);
        let _ = cached_model(&mut cache, &doc, source, Some(8), &opts, None, 0);
        assert_counters(&cache, 1, 1, 1);

        // The no-syntax convenience (epoch 0) hits the same entry.
        let via_helper = cache.layout_cached_without_syntax(&doc, source, Some(8), opts.clone());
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
            start: ByteOffset(brave),
            end: ByteOffset(brave + "brave".len()),
        };
        let highlighter = tide_syntax_syntect::SyntectHighlighter::new();
        let mut cache = LayoutCache::new();

        // Base inputs: miss, then hit.
        let _ = cached_model(&mut cache, &doc, source, None, &base, None, 0);
        assert_counters(&cache, 0, 1, 1);
        let _ = cached_model(&mut cache, &doc, source, None, &base, None, 0);
        assert_counters(&cache, 1, 1, 1);

        // Width change.
        let _ = cached_model(
            &mut cache,
            &doc,
            source,
            None,
            &LayoutOptions::new(20),
            None,
            0,
        );
        assert_counters(&cache, 1, 2, 2);

        // Cursor change with reveal off: the cursor byte is not a
        // layout input (rendered mode lays out every block regardless
        // of the cursor), so this hits the base entry instead of
        // recomputing. See `cache_cursor_move_without_reveal_hits`.
        let _ = cached_model(&mut cache, &doc, source, Some(8), &base, None, 0);
        assert_counters(&cache, 2, 2, 2);

        // Selection change.
        let mut with_selection = base.clone();
        with_selection.selection = Some(selection);
        let _ = cached_model(&mut cache, &doc, source, None, &with_selection, None, 0);
        assert_counters(&cache, 2, 3, 3);

        // Tab-width change.
        let mut wide_tabs = base.clone();
        wide_tabs.tab_width = 8;
        let _ = cached_model(&mut cache, &doc, source, None, &wide_tabs, None, 0);
        assert_counters(&cache, 2, 4, 4);

        // Source change (and its document), everything else at base.
        let other_source = "Hello brave new world";
        let other_doc = parse_doc(other_source, Revision::INITIAL);
        let _ = cached_model(&mut cache, &other_doc, other_source, None, &base, None, 0);
        assert_counters(&cache, 2, 5, 4);

        // Revision change only: same source, same blocks.
        let rev_doc = parse_doc(source, Revision(9));
        let revised = cached_model(&mut cache, &rev_doc, source, None, &base, None, 0);
        assert_eq!(revised.revision, Revision(9));
        assert_counters(&cache, 2, 6, 4);

        // Syntax presence + epoch: highlighting the code block.
        let _ = cached_model(&mut cache, &doc, source, None, &base, Some(&highlighter), 1);
        assert_counters(&cache, 2, 7, 4);

        // Epoch bump alone must miss even though output is unchanged.
        let _ = cached_model(&mut cache, &doc, source, None, &base, Some(&highlighter), 2);
        assert_counters(&cache, 2, 8, 4);

        // Presence toggle at the same epoch must also miss.
        let _ = cached_model(&mut cache, &doc, source, None, &base, None, 2);
        assert_counters(&cache, 2, 9, 4);
    }

    #[test]
    fn cache_reveal_flag_change_misses() {
        // The cache key includes `reveal_active_block`: flipping it
        // (same cursor, same everything else) must recompute, not
        // serve the rendered model for a revealed request.
        let source = "Hello **brave** world";
        let doc = parse_doc(source, Revision::INITIAL);
        let base = LayoutOptions::new(40);
        let mut cache = LayoutCache::new();

        let rendered = cached_model(&mut cache, &doc, source, Some(8), &base, None, 0);
        assert_counters(&cache, 0, 1, 1);
        let joined = rendered
            .lines
            .iter()
            .map(|line| line.text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!joined.contains("**"), "rendered: {joined:?}");
        let _ = cached_model(&mut cache, &doc, source, Some(8), &base, None, 0);
        assert_counters(&cache, 1, 1, 1);

        let mut revealed_opts = base.clone();
        revealed_opts.reveal_active_block = true;
        let revealed = cached_model(&mut cache, &doc, source, Some(8), &revealed_opts, None, 0);
        assert_counters(&cache, 1, 2, 2);
        let joined = revealed
            .lines
            .iter()
            .map(|line| line.text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("**brave**"), "revealed: {joined:?}");
    }

    #[test]
    fn cache_search_options_hit_and_miss() {
        let source = "hello world";
        let doc = parse_doc(source, Revision::INITIAL);
        let world = range(6, 5);
        let mut opts = LayoutOptions::new(40);
        opts.search_matches = vec![world];
        let mut cache = LayoutCache::new();

        let _ = cached_model(&mut cache, &doc, source, None, &opts, None, 0);
        assert_counters(&cache, 0, 1, 1);
        let _ = cached_model(&mut cache, &doc, source, None, &opts, None, 0);
        assert_counters(&cache, 1, 1, 1);

        // An extra match range must miss.
        let mut extra = opts.clone();
        extra.search_matches.push(range(0, 5));
        let _ = cached_model(&mut cache, &doc, source, None, &extra, None, 0);
        assert_counters(&cache, 1, 2, 2);

        // Changing only the current match must miss too.
        let mut with_current = opts.clone();
        with_current.search_current = Some(world);
        let _ = cached_model(&mut cache, &doc, source, None, &with_current, None, 0);
        assert_counters(&cache, 1, 3, 3);

        // The match hash is ordered: the same set as `extra` in the
        // other order must miss (the model is identical, the key is
        // not), then hit once retained.
        let mut reordered = opts.clone();
        reordered.search_matches = vec![range(0, 5), world];
        let _ = cached_model(&mut cache, &doc, source, None, &reordered, None, 0);
        assert_counters(&cache, 1, 4, 4);
        let _ = cached_model(&mut cache, &doc, source, None, &reordered, None, 0);
        assert_counters(&cache, 2, 4, 4);
    }

    #[test]
    fn cache_cursor_move_without_reveal_hits() {
        // Normal mode (`reveal_active_block == false`): layout ignores
        // the cursor entirely, so every cursor position — including
        // `None` and EOF — must hit the one retained entry and match
        // direct layout. This is the Phase 6 hot path: cursor moves
        // used to miss and re-lay-out the whole document per move.
        let source = "Hello **brave** world\n\nSecond **block** here";
        let doc = parse_doc(source, Revision::INITIAL);
        let opts = LayoutOptions::new(40);
        let second = source.find("Second").expect("second block offset");
        let mut cache = LayoutCache::new();

        for cursor in [None, Some(0), Some(8), Some(second), Some(source.len())] {
            let _ = cached_model(&mut cache, &doc, source, cursor, &opts, None, 0);
        }
        assert_counters(&cache, 4, 1, 1);
    }

    #[test]
    fn cache_cursor_move_within_block_with_reveal_hits() {
        // Insert/reveal mode: layout depends on the cursor only
        // through which block(s) contain it, so moves within one
        // block hit; the retained model must still equal direct
        // layout for each byte (asserted by `cached_model`).
        let source = "Hello **brave** world\n\nSecond **block** here";
        let doc = parse_doc(source, Revision::INITIAL);
        let mut opts = LayoutOptions::new(40);
        opts.reveal_active_block = true;
        let mut cache = LayoutCache::new();

        for cursor in [8usize, 12, 0, 20] {
            let model = cached_model(&mut cache, &doc, source, Some(cursor), &opts, None, 0);
            let joined = model
                .lines
                .iter()
                .map(|line| line.text())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(joined.contains("**brave**"), "revealed: {joined:?}");
            assert!(!joined.contains("**block**"), "rendered: {joined:?}");
        }
        assert_counters(&cache, 3, 1, 1);
    }

    #[test]
    fn cache_cursor_move_across_blocks_with_reveal_misses() {
        // Reveal mode: crossing into another block changes which
        // block is revealed, so it must miss and recompute — while
        // the end-inclusive block end still keys as inside its block,
        // and a cursor in no block keys exactly like `None`.
        let source = "Hello **brave** world\n\nSecond **block** here";
        let doc = parse_doc(source, Revision::INITIAL);
        let mut opts = LayoutOptions::new(40);
        opts.reveal_active_block = true;
        let second = source.find("Second").expect("second block offset");
        let block0_end = doc.blocks[0].source.end.get();
        let mut cache = LayoutCache::new();

        let joined = |model: &RenderModel| {
            model
                .lines
                .iter()
                .map(|line| line.text())
                .collect::<Vec<_>>()
                .join("\n")
        };

        // Block 0 revealed.
        let model = cached_model(&mut cache, &doc, source, Some(8), &opts, None, 0);
        assert!(joined(&model).contains("**brave**"), "{}", joined(&model));
        assert_counters(&cache, 0, 1, 1);

        // Block 1 revealed instead: miss, and the model swaps reveals.
        let model = cached_model(&mut cache, &doc, source, Some(second), &opts, None, 0);
        let text = joined(&model);
        assert!(text.contains("**block**"), "revealed: {text:?}");
        assert!(!text.contains("**brave**"), "rendered: {text:?}");
        assert_counters(&cache, 0, 2, 2);

        // The end-inclusive end of block 0 counts as inside block 0:
        // it hits the block-0 entry retained above.
        let model = cached_model(&mut cache, &doc, source, Some(block0_end), &opts, None, 0);
        assert!(joined(&model).contains("**brave**"), "{}", joined(&model));
        assert_counters(&cache, 1, 2, 2);

        // A cursor before the first block (in no block) reveals
        // nothing and keys exactly like `None`: miss, then hit.
        let leading_source = "\n\nHello **brave** world";
        let leading_doc = parse_doc(leading_source, Revision::INITIAL);
        let mut leading_cache = LayoutCache::new();
        let model = cached_model(
            &mut leading_cache,
            &leading_doc,
            leading_source,
            Some(0),
            &opts,
            None,
            0,
        );
        let text = joined(&model);
        assert!(!text.contains("**"), "nothing revealed: {text:?}");
        assert_counters(&leading_cache, 0, 1, 1);
        let _ = cached_model(
            &mut leading_cache,
            &leading_doc,
            leading_source,
            None,
            &opts,
            None,
            0,
        );
        assert_counters(&leading_cache, 1, 1, 1);
    }

    #[test]
    fn cache_changed_document_with_same_source_and_revision_misses() {
        let source = "Hello world";
        let mut doc = parse_doc(source, Revision::INITIAL);
        doc.blocks[0].text = "Hello wurld".to_owned();
        let opts = LayoutOptions::new(40);
        let mut cache = LayoutCache::new();

        let _ = cached_model(&mut cache, &doc, source, None, &opts, None, 0);
        let _ = cached_model(&mut cache, &doc, source, None, &opts, None, 0);
        assert_counters(&cache, 1, 1, 1);

        // Same source/revision/block count, different block text:
        // the document fingerprint must force a recompute.
        let original = parse_doc(source, Revision::INITIAL);
        let restored = cached_model(&mut cache, &original, source, None, &opts, None, 0);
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

        let _ = cached_model(&mut cache, &doc, source, None, &at(40), None, 0);
        let _ = cached_model(&mut cache, &doc, source, None, &at(41), None, 0);
        // Touching width 40 makes width 41 the LRU entry.
        let _ = cached_model(&mut cache, &doc, source, None, &at(40), None, 0);
        assert_counters(&cache, 1, 2, 2);

        // Inserting width 42 evicts width 41, not the just-touched 40.
        let _ = cached_model(&mut cache, &doc, source, None, &at(42), None, 0);
        assert_counters(&cache, 1, 3, 2);
        let _ = cached_model(&mut cache, &doc, source, None, &at(40), None, 0);
        assert_counters(&cache, 2, 3, 2);
        let _ = cached_model(&mut cache, &doc, source, None, &at(41), None, 0);
        assert_counters(&cache, 2, 4, 2);
    }

    #[test]
    fn cache_clear_resets_entries_and_counters() {
        let source = "Hello world";
        let doc = parse_doc(source, Revision::INITIAL);
        let opts = LayoutOptions::new(40);
        let mut cache = LayoutCache::new();

        let _ = cached_model(&mut cache, &doc, source, None, &opts, None, 0);
        let _ = cached_model(&mut cache, &doc, source, None, &opts, None, 0);
        assert_counters(&cache, 1, 1, 1);

        cache.clear();
        assert_counters(&cache, 0, 0, 0);
        assert_eq!(cache.capacity(), DEFAULT_LAYOUT_CACHE_CAPACITY);

        let _ = cached_model(&mut cache, &doc, source, None, &opts, None, 0);
        assert_counters(&cache, 0, 1, 1);
    }

    #[test]
    fn cache_with_zero_capacity_never_stores() {
        let source = "Hello world";
        let doc = parse_doc(source, Revision::INITIAL);
        let opts = LayoutOptions::new(40);
        let mut cache = LayoutCache::with_capacity(0);

        let _ = cached_model(&mut cache, &doc, source, None, &opts, None, 0);
        let _ = cached_model(&mut cache, &doc, source, None, &opts, None, 0);
        assert_counters(&cache, 0, 2, 0);
    }

    #[test]
    fn revision_is_tagged() {
        let model = lay("# T", None, 10);
        assert_eq!(model.revision, Revision::INITIAL);
    }

    #[test]
    fn link_and_image_spans_use_link_and_image_styles() {
        let source = "See [example](https://example.com) and ![alt](img.png) end";
        let model = lay(source, None, 80);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert_eq!(texts, vec!["See example and alt end".to_owned()]);

        let links = spans_with_style(&model, "link");
        let link_texts: Vec<&str> = links.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(link_texts, ["example"]);
        let example = source.find("example").expect("example offset");
        assert_eq!(links[0].grapheme_sources, byte_ranges(example, "example"));

        // Images get the dedicated "image" style (strongest), with
        // the paragraph body style as the weakest composed layer.
        let images = spans_with_style(&model, "image");
        assert_eq!(images.len(), 1, "model: {model:?}");
        assert_eq!(images[0].text, "alt");
        assert_eq!(
            images[0].styles,
            vec!["text".to_owned(), "image".to_owned()]
        );

        // Destinations flow from the document model's inline spans
        // onto the render spans; `style` is the styles' last entry.
        assert_eq!(links[0].destination.as_deref(), Some("https://example.com"));
        assert_eq!(images[0].destination.as_deref(), Some("img.png"));
        assert_eq!(links[0].styles, vec!["text".to_owned(), "link".to_owned()]);
        assert_eq!(links[0].style, "link");
        assert!(
            spans_with_style(&model, "text")
                .iter()
                .all(|span| span.destination.is_none()),
            "body text carries no destination: {model:?}"
        );

        // Unrelated body text keeps the paragraph style.
        assert!(!spans_with_style(&model, "text").is_empty());
    }

    #[test]
    fn adjacent_links_with_different_destinations_split_spans() {
        // Same "link" style, different destinations: runs must
        // split at the destination change, not merge.
        let source = "[a](https://one.example) [b](https://two.example)";
        let model = lay(source, None, 80);
        let links = spans_with_style(&model, "link");
        let got: Vec<(&str, Option<&str>)> = links
            .iter()
            .map(|s| (s.text.as_str(), s.destination.as_deref()))
            .collect();
        assert_eq!(
            got,
            [
                ("a", Some("https://one.example")),
                ("b", Some("https://two.example")),
            ],
            "model: {model:?}"
        );

        // A space inside one link's text keeps its destination, so
        // the whole link text stays a single span.
        let model = lay("[example site](https://example.com)", None, 80);
        let links = spans_with_style(&model, "link");
        assert_eq!(links.len(), 1, "model: {model:?}");
        assert_eq!(links[0].text, "example site");
        assert_eq!(links[0].destination.as_deref(), Some("https://example.com"));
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
                start: ByteOffset(ref_start),
                end: ByteOffset(ref_start + "[^n]".len()),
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
                start: ByteOffset(ref_start),
                end: ByteOffset(ref_start + "[^n]".len()),
            }]
        );
    }

    #[test]
    fn task_marker_styles_checked_and_unchecked() {
        let source = "- [x] done\n- [ ] todo\n- plain\n";
        let model = lay(source, None, 80);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        // Unordered markers become bullets and the `[x]`/`[ ]`
        // marker collapses to a single checkbox grapheme. Consecutive
        // list items are one tight list: no blank separators.
        assert_eq!(
            texts,
            vec![
                "• ☑ done".to_owned(),
                "• ☐ todo".to_owned(),
                "• plain".to_owned(),
            ]
        );

        let checked = spans_with_style(&model, "task_checked");
        assert_eq!(checked.len(), 1, "model: {model:?}");
        assert_eq!(checked[0].text, "☑ ");
        assert_eq!(checked[0].styles, vec!["task_checked".to_owned()]);
        // One source per rendered grapheme: the glyph points at the
        // `[` byte, the space keeps its own (point) source.
        assert_eq!(checked[0].grapheme_sources.len(), 2);
        let bracket_range = checked[0].grapheme_sources.first().expect("bracket source");
        assert_eq!(&source[bracket_range.to_std_range()], "[");
        let space_at = source.find("] ").expect("marker end") + 1;
        assert_eq!(
            checked[0]
                .grapheme_sources
                .get(1)
                .expect("space source")
                .start,
            ByteOffset(space_at)
        );

        let unchecked = spans_with_style(&model, "task_unchecked");
        assert_eq!(unchecked.len(), 1, "model: {model:?}");
        assert_eq!(unchecked[0].text, "☐ ");
        assert_eq!(unchecked[0].grapheme_sources.len(), 2);

        // Every rendered line's sources match its grapheme count.
        for line in &model.lines {
            let sources: usize = line.spans.iter().map(|s| s.grapheme_sources.len()).sum();
            assert_eq!(sources, line.text().graphemes(true).count(), "{line:?}");
        }

        // Reveal mode still shows the raw `[x]` source marker for
        // the block under the cursor (the other item stays rendered).
        let revealed = lay(source, Some(source.find("[x]").expect("marker") + 1), 80);
        let rtexts: Vec<String> = revealed.lines.iter().map(|l| l.text()).collect();
        assert!(
            rtexts.iter().any(|t| t.contains("[x] done")),
            "revealed source marker: {rtexts:?}"
        );
        assert!(rtexts.iter().any(|t| t == "• ☐ todo"), "{rtexts:?}");
    }

    #[test]
    fn table_header_style_and_alignment_padding_preserve_sources() {
        let source = "| Name | Age |\n|:-----|----:|\n| Bo | 7 |\n| Alexander | 123 |\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let model = layout(&doc, source, None, LayoutOptions::new(80));
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        // Column 0 width 9 ("Alexander"), column 1 width 3 ("Age"/"123"):
        // a bordered grid with a header separator and no blank lines
        // between rows.
        assert_eq!(
            texts,
            vec![
                format!("┌{}┬{}┐", "─".repeat(11), "─".repeat(5)),
                format!("│ {:<9} │ {:<3} │", "Name", "Age"),
                format!("├{}┼{}┤", "─".repeat(11), "─".repeat(5)),
                format!("│ {:<9} │ {:>3} │", "Bo", "7"),
                format!("│ {:<9} │ {:>3} │", "Alexander", "123"),
                format!("└{}┴{}┘", "─".repeat(11), "─".repeat(5)),
            ]
        );
        // Every grapheme of every span (borders included) has a source.
        for line in &model.lines {
            for span in &line.spans {
                assert_eq!(
                    span.grapheme_sources.len(),
                    span.text.graphemes(true).count(),
                    "{line:?}"
                );
            }
        }
        // Border graphemes are points at the first cell's source start.
        let first_start = doc.blocks[0].source.start;
        for span in spans_with_style(&model, "table_border") {
            assert!(
                span.grapheme_sources
                    .iter()
                    .all(|range| range == SourceRange::point(first_start)),
                "border span {span:?}"
            );
        }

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

        // Right-aligned "7": the synthetic left padding points
        // (zero-length) at the cell line's end source; the digit
        // keeps its exact source byte (the click round-trip a
        // hit-test would map back to this offset).
        let seven_line = model
            .lines
            .iter()
            .find(|line| line.text() == texts[3])
            .expect("seven line");
        let seven_idx = seven_line
            .spans
            .iter()
            .position(|span| span.text == "7")
            .expect("seven span");
        let seven_pos = source.find('7').expect("seven offset");
        assert_eq!(
            seven_line.spans[seven_idx].grapheme_sources,
            byte_ranges(seven_pos, "7")
        );
        let pad = &seven_line.spans[seven_idx - 1];
        assert_eq!(pad.text, "  ");
        assert_eq!(pad.style, "table");
        assert_eq!(
            pad.grapheme_sources,
            vec![SourceRange::point(ByteOffset(seven_pos + 1)); 2]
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
                format!("┌{}┐", "─".repeat(6)),
                format!("│ {:^4} │", "H"),
                format!("├{}┤", "─".repeat(6)),
                format!("│ {:^4} │", "a"),
                format!("│ {:^4} │", "abcd"),
                format!("└{}┘", "─".repeat(6)),
            ]
        );
    }

    #[test]
    fn table_too_narrow_for_min_columns_falls_back_to_cell_per_line() {
        let source = "| Name | Age |\n|:-----|----:|\n| Bo | 7 |\n| Alexander | 123 |\n";
        // Minimum grid for two columns is 1 + 6 + 6 = 13 cells;
        // width 12 cannot fit even at MIN_COL, so the table
        // degrades to the legacy cell-per-line rendering.
        let model = lay(source, None, 12);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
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
        assert!(
            texts
                .iter()
                .all(|t| !t.contains('┌') && !t.contains('├') && !t.contains('│')),
            "{texts:?}"
        );
    }

    #[test]
    fn table_shrink_to_fit_wraps_long_cell_and_pads_sibling() {
        let source = "| A | B |\n|---|---|\n| longcelltext | x |\n";
        // Natural widths [12, 1] total 20 cells; at width 14 the
        // widest column shrinks to 6 so the grid fits, the long word
        // wraps to two physical lines, and the `x` cell is padded
        // with a blank content line to the same row height.
        let model = lay(source, None, 14);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert_eq!(
            texts,
            vec![
                format!("┌{}┬{}┐", "─".repeat(8), "─".repeat(3)),
                format!("│ {:<6} │ {:<1} │", "A", "B"),
                format!("├{}┼{}┤", "─".repeat(8), "─".repeat(3)),
                format!("│ {:<6} │ {:<1} │", "longce", "x"),
                format!("│ {:<6} │ {:<1} │", "lltext", ""),
                format!("└{}┴{}┘", "─".repeat(8), "─".repeat(3)),
            ]
        );
        for line in &model.lines {
            assert_eq!(line.text().graphemes(true).count(), 14, "{line:?}");
            for span in &line.spans {
                assert_eq!(
                    span.grapheme_sources.len(),
                    span.text.graphemes(true).count(),
                    "{line:?}"
                );
            }
        }
        // The wrapped second chunk keeps the exact source bytes of
        // the corresponding slice of the long word.
        let cell_start = source.find("longcelltext").expect("cell offset");
        let chunk = model.lines[4]
            .spans
            .iter()
            .find(|span| span.text == "lltext")
            .expect("second chunk");
        assert_eq!(
            chunk.grapheme_sources,
            byte_ranges(cell_start + 6, "lltext")
        );
    }

    #[test]
    fn table_grid_has_no_internal_blanks_and_one_separator_around_it() {
        let source = "Intro\n\n| A |\n|---|\n| 1 |\n\nOutro\n";
        let model = lay(source, None, 40);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert_eq!(
            texts,
            vec![
                "Intro".to_owned(),
                String::new(),
                format!("┌{}┐", "─".repeat(3)),
                "│ A │".to_owned(),
                format!("├{}┤", "─".repeat(3)),
                "│ 1 │".to_owned(),
                format!("└{}┘", "─".repeat(3)),
                String::new(),
                "Outro".to_owned(),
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
        // Both items are one tight list (no separator). Depth-1
        // continuation is the marker width (2), depth-2 is the marker
        // plus one nesting level (4) — first and continuation lines
        // align at 2 cells per level.
        assert_eq!(
            texts,
            vec![
                "• aaaa".to_owned(),
                "  bbbb".to_owned(),
                "  cccc".to_owned(),
                "  – dddd".to_owned(),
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
            start: ByteOffset(tab_at),
            end: ByteOffset(tab_at + 1),
        };

        // Rendered code (no cursor) is a card: tabs expand to
        // tab_width spaces inside the body span (after the "│ "
        // border span and the sourceless gutter, before `code_bg`
        // padding), every space keeping the tab's own source range.
        for (tab_width, expected) in [(1_usize, " let x;"), (8, "        let x;")] {
            let model = lay_with_tab(source, None, 40, tab_width);
            let line = model
                .lines
                .iter()
                .find(|l| l.text().trim_end().ends_with(expected))
                .unwrap_or_else(|| panic!("tab_width {tab_width}: {model:?}"));
            assert_eq!(line.spans[0].text, "│ ", "tab_width {tab_width}: {line:?}");
            assert_eq!(line.spans[0].style, "code_border");
            assert_eq!(line.spans[1].text, "1 ", "tab_width {tab_width}: {line:?}");
            assert_eq!(line.spans[1].style, "line_number");
            assert!(line.spans[1].grapheme_sources.is_empty(), "{line:?}");
            let code_span = &line.spans[2];
            assert_eq!(code_span.text, expected, "tab_width {tab_width}: {line:?}");
            assert_eq!(code_span.grapheme_sources.len(), expected.len());
            assert_eq!(
                code_span.styles,
                vec!["code_bg".to_owned(), "code".to_owned()],
                "tab_width {tab_width}: {line:?}"
            );
            for source_range in code_span.grapheme_sources.iter().take(tab_width) {
                assert_eq!(
                    source_range, tab_range,
                    "expanded spaces keep the tab source"
                );
            }
            let let_at = source.find("let").expect("let offset");
            assert_eq!(
                code_span.grapheme_sources.get(tab_width),
                Some(SourceRange {
                    start: ByteOffset(let_at),
                    end: ByteOffset(let_at + 1)
                })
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
            line.spans[0]
                .grapheme_sources
                .iter()
                .take(8)
                .all(|r| r == tab_range),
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
            start: ByteOffset(start),
            end: ByteOffset(start + 1),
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
            start: ByteOffset(start),
            end: ByteOffset(start + "fn main".len()),
        };
        let model = lay_with(CODE_SOURCE, None, 40, Some(selection), Some(&highlighter));
        let selected_text: String = spans_with_style(&model, "selection")
            .iter()
            .map(|s| s.text.as_str())
            .collect();
        assert_eq!(selected_text, "fn main");
        let selected_sources: Vec<SourceRange> = spans_with_style(&model, "selection")
            .iter()
            .flat_map(|s| s.grapheme_sources.iter())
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
            Some(SourceRange::point(ByteOffset(start + 1))),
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
    fn search_match_restyles_and_preserves_original_styles() {
        let source = "hello world";
        let world = range(source.find("world").expect("world offset"), "world".len());
        let model = lay_search(source, &[world], None, None);

        // Display text is unchanged; only styles split.
        assert_eq!(model_texts(&model), vec![source.to_owned()]);

        let matched = spans_with_style(&model, "search_match");
        assert_eq!(matched.len(), 1, "model: {model:?}");
        assert_eq!(matched[0].text, "world");
        assert_eq!(
            matched[0].styles,
            vec!["text".to_owned(), "search_match".to_owned()],
            "the paragraph style stays weakest, search appended strongest"
        );
        assert_eq!(
            matched[0].grapheme_sources,
            byte_ranges(world.start.get(), "world")
        );

        // The untouched prefix keeps its original span fields.
        let plain = &model.lines[0].spans[0];
        assert_eq!(plain.text, "hello ");
        assert_eq!(plain.style, "text");
        assert_eq!(plain.styles, vec!["text".to_owned()]);
    }

    #[test]
    fn search_current_takes_precedence_over_other_matches() {
        let source = "alpha beta gamma";
        let alpha = range(source.find("alpha").expect("alpha"), "alpha".len());
        let beta = range(source.find("beta").expect("beta"), "beta".len());
        let model = lay_search(source, &[alpha, beta], Some(beta), None);

        let current = spans_with_style(&model, "search_current");
        assert_eq!(current.len(), 1, "model: {model:?}");
        assert_eq!(current[0].text, "beta");

        let matched = spans_with_style(&model, "search_match");
        assert_eq!(matched.len(), 1, "model: {model:?}");
        assert_eq!(matched[0].text, "alpha");
    }

    #[test]
    fn empty_search_matches_is_a_noop() {
        let source = "hello world";
        let with_empty = lay_search(source, &[], None, None);
        let without = lay(source, None, 80);
        assert_eq!(with_empty, without);
        assert!(spans_with_style(&with_empty, "search_match").is_empty());
        assert!(spans_with_style(&with_empty, "search_current").is_empty());
    }

    #[test]
    fn search_restyle_preserves_link_destination() {
        let source = "See [example](https://example.com) end";
        let example = range(source.find("example").expect("example"), "example".len());
        let model = lay_search(source, &[example], None, None);

        let link = spans_with_style(&model, "search_match");
        assert_eq!(link.len(), 1, "model: {model:?}");
        assert_eq!(link[0].text, "example");
        assert_eq!(
            link[0].styles,
            vec![
                "text".to_owned(),
                "link".to_owned(),
                "search_match".to_owned()
            ]
        );
        assert_eq!(
            link[0].destination.as_deref(),
            Some("https://example.com"),
            "restyling must not drop the destination"
        );
    }

    #[test]
    fn selection_wins_over_search() {
        let source = "hello brave world";
        let brave = range(source.find("brave").expect("brave"), "brave".len());
        let model = lay_search(source, &[brave], Some(brave), Some(brave));

        let selected = spans_with_style(&model, "selection");
        assert_eq!(selected.len(), 1, "model: {model:?}");
        assert_eq!(selected[0].text, "brave");
        assert_eq!(
            selected[0].styles,
            vec!["selection".to_owned()],
            "selection replaces the search style stack"
        );
        assert!(
            spans_with_style(&model, "search_match")
                .iter()
                .chain(spans_with_style(&model, "search_current").iter())
                .all(|span| span.text != "brave"),
            "selected graphemes must not keep a search style: {model:?}"
        );
    }

    #[test]
    fn search_match_spans_graphemes_and_partially_overlaps_wide_graphemes() {
        // "你" is 3 bytes wide: a match covering only its last byte
        // still intersects (and restyles) the whole grapheme, and
        // stops before the next grapheme.
        let source = "你好世界";
        let model = lay_search(source, &[range(2, 1)], None, None);
        let matched: String = spans_with_style(&model, "search_match")
            .iter()
            .map(|span| span.text.as_str())
            .collect();
        assert_eq!(matched, "你", "model: {model:?}");

        // A match covering two graphemes groups them into one span
        // with per-grapheme sources in order.
        let model = lay_search(source, &[range(3, 6)], None, None);
        let matched = spans_with_style(&model, "search_match");
        assert_eq!(matched.len(), 1, "model: {model:?}");
        assert_eq!(matched[0].text, "好世");
        assert_eq!(matched[0].grapheme_sources, byte_ranges(3, "好世"));
    }

    #[test]
    fn zero_length_synthetic_source_inside_match_restyles() {
        // Quote bars / padding carry point sources. The documented
        // rule is the raw half-open inequality: a point strictly
        // inside a match counts, a point on either edge does not.
        let bar = || {
            Line::with_spans(vec![Span::new(
                "│ ",
                "quote_bar",
                vec![SourceRange::point(ByteOffset(3)); 2],
            )])
        };

        let mut inside = bar();
        apply_search(&mut inside, &[range(1, 4)], None); // 1..5
        assert!(
            inside.spans.iter().all(|span| span.style == "search_match"),
            "strictly inside: {inside:?}"
        );

        for edge in [range(3, 2), range(0, 3)] {
            let mut at_edge = bar();
            apply_search(&mut at_edge, &[edge], None);
            assert!(
                at_edge.spans.iter().all(|span| span.style == "quote_bar"),
                "edge {edge:?} must not restyle a point source: {at_edge:?}"
            );
        }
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
            code_line.spans[0].grapheme_sources.first(),
            Some(SourceRange {
                start: ByteOffset(let_start),
                end: ByteOffset(let_start + 1)
            }),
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
            fence_line.spans[0].grapheme_sources.first(),
            Some(SourceRange {
                start: ByteOffset(closing),
                end: ByteOffset(closing + 1)
            })
        );
    }

    #[test]
    fn composed_inline_styles_are_weakest_to_strongest() {
        // Link inside strong: the link style defers after strong, so
        // the stack is [body, strong, link] with style == "link".
        let source = "**[link](https://example.com)** and ~~gone~~ and `code`";
        let model = lay(source, None, 80);
        let link = spans_with_style(&model, "link")
            .into_iter()
            .find(|span| span.text == "link")
            .unwrap_or_else(|| panic!("link span: {model:?}"));
        assert_eq!(
            link.styles,
            vec!["text".to_owned(), "strong".to_owned(), "link".to_owned()]
        );
        assert_eq!(link.style, "link");
        assert_eq!(link.destination.as_deref(), Some("https://example.com"));

        let struck = spans_with_style(&model, "strikethrough");
        assert_eq!(struck.len(), 1, "model: {model:?}");
        assert_eq!(struck[0].text, "gone");
        assert_eq!(
            struck[0].styles,
            vec!["text".to_owned(), "strikethrough".to_owned()]
        );

        let code = spans_with_style(&model, "inline_code");
        assert_eq!(code.len(), 1, "model: {model:?}");
        assert_eq!(code[0].text, "code");
        assert_eq!(
            code[0].styles,
            vec!["text".to_owned(), "inline_code".to_owned()]
        );

        // Nested emphasis inside strong composes in `inlines` order
        // (innermost finishes first): [body, emphasis, strong].
        let model = lay("**bold *italic* end**", None, 80);
        let italic = model
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.text == "italic")
            .unwrap_or_else(|| panic!("italic span: {model:?}"));
        assert_eq!(
            italic.styles,
            vec![
                "text".to_owned(),
                "emphasis".to_owned(),
                "strong".to_owned()
            ]
        );
        assert_eq!(italic.style, "strong");
        // Every span keeps the Phase 0 invariant.
        for line in &model.lines {
            for span in &line.spans {
                assert_eq!(
                    span.style.as_str(),
                    span.styles.last().expect("non-empty styles")
                );
            }
        }
    }

    #[test]
    fn quote_bar_nested_alert_and_heading_rendering() {
        // Plain and nested quotes: bars repeat per level, styled
        // quote_bar with point sources at the block start.
        let model = lay("> shallow words here\n\n> > deep\n", None, 80);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert!(
            texts.iter().any(|t| t == "│ shallow words here"),
            "{texts:?}"
        );
        assert!(texts.iter().any(|t| t == "│ │ deep"), "{texts:?}");
        let bars = spans_with_style(&model, "quote_bar");
        assert!(bars.iter().any(|s| s.text == "│ "), "bars: {bars:?}");
        assert!(
            bars.iter().any(|s| s.text == "│ │ "),
            "nested bars: {bars:?}"
        );
        for bar in &bars {
            assert!(
                bar.grapheme_sources.iter().all(|range| range.is_empty()),
                "bar sources are point ranges: {bar:?}"
            );
        }
        // Body style stays blockquote for quote paragraphs.
        assert!(
            !spans_with_style(&model, "blockquote").is_empty(),
            "model: {model:?}"
        );

        // Wrapped quote lines keep bars (not spaces) on continuations.
        let model = lay("> aaaa bbbb cccc dddd", None, 10);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert!(texts.len() > 1, "{texts:?}");
        assert!(
            texts.iter().all(|t| t.starts_with("│ ")),
            "every wrapped line is barred: {texts:?}"
        );

        // Alerts: label on the first line only, styled alert_<kind>;
        // continuation lines carry bars only.
        let model = lay("> [!NOTE]\n> Heads up\n", None, 80);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert!(texts.iter().any(|t| t == "│ NOTE Heads up"), "{texts:?}");
        let labels = spans_with_style(&model, "alert_note");
        assert_eq!(labels.len(), 1, "model: {model:?}");
        assert_eq!(labels[0].text, "NOTE");

        let model = lay("> [!WARNING]\n> aaaa bbbb cccc dddd eeee", None, 20);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert!(texts[0].starts_with("│ WARNING "), "{texts:?}");
        assert!(
            texts[1..]
                .iter()
                .all(|t| t.starts_with("│ ") && !t.contains("WARNING")),
            "continuations are bars only: {texts:?}"
        );
        assert_eq!(
            spans_with_style(&model, "alert_warning").len(),
            1,
            "model: {model:?}"
        );

        // Heading inside a quote: bars plus heading-styled body, no
        // `#` markers.
        let model = lay("> # Quoted\n", None, 80);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert_eq!(texts, vec!["│ Quoted".to_owned()]);
        assert_eq!(spans_with_style(&model, "heading1")[0].text, "Quoted");
    }

    #[test]
    fn heading_wrap_has_no_continuation_indent() {
        let model = lay("# aaaa bbbb cccc dddd", None, 10);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert_eq!(texts, vec!["aaaa bbbb".to_owned(), "cccc dddd".to_owned()]);
    }

    #[test]
    fn list_bullet_progression_and_ordered_prefixes() {
        // Depth 1 → •, 2 → –, ≥3 → · (indent kept); ordered numeric
        // prefixes pass through unchanged.
        let model = lay("- a\n  - b\n    - c\n", None, 80);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert!(texts.iter().any(|t| t == "• a"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "  – b"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "    · c"), "{texts:?}");

        // Per-depth styles on the glyph segment (indent + glyph +
        // trailing space), clamped exactly like the glyphs.
        for (style, prefix) in [
            ("list_marker_1", "• "),
            ("list_marker_2", "  – "),
            ("list_marker_3", "    · "),
        ] {
            let spans = spans_with_style(&model, style);
            assert!(
                spans.iter().any(|s| s.text == prefix),
                "{style}: {spans:?} in {model:?}"
            );
        }

        // Continuation segments (the wrapped-line indent) carry the
        // same per-depth style as their glyph segment.
        for (source, width, style, continuation) in [
            ("- aaaa bbbb cccc\n", 10, "list_marker_1", "  "),
            ("- x\n  - aaaa bbbb cccc\n", 12, "list_marker_2", "    "),
            (
                "- x\n  - y\n    - aaaa bbbb cccc\n",
                14,
                "list_marker_3",
                "      ",
            ),
        ] {
            let model = lay(source, None, width);
            let spans = spans_with_style(&model, style);
            assert!(
                spans.iter().any(|s| s.text == continuation),
                "{style} continuation {continuation:?} in {source:?}: {model:?}"
            );
        }

        let model = lay("3. three\n4. four\n", None, 80);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert!(texts.iter().any(|t| t == "3. three"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "4. four"), "{texts:?}");
        // Ordered prefixes keep the single `list_marker` style (the
        // per-depth ladder is for bullets only).
        let ordered = spans_with_style(&model, "list_marker");
        assert!(
            ordered.iter().any(|s| s.text == "3. "),
            "ordered prefix style: {ordered:?} in {model:?}"
        );
        assert!(
            spans_with_style(&model, "list_marker_1").is_empty(),
            "ordered must not take a bullet style: {model:?}"
        );
    }

    #[test]
    fn code_card_geometry_label_padding_and_narrow_degrade() {
        let source = "```rust\nfn main() {}\nlet y = 2;\n```";
        let model = lay(source, None, 40);
        assert_eq!(model.lines.len(), 4, "top + 2 body + bottom: {model:?}");
        let top = &model.lines[0];
        assert_eq!(top.text().graphemes(true).count(), 40, "{top:?}");
        assert!(
            top.text().starts_with("┌") && top.text().ends_with("┐"),
            "{top:?}"
        );
        let top_styles: Vec<&str> = top.spans.iter().map(|s| s.style.as_str()).collect();
        assert_eq!(
            top_styles,
            ["code_border", "code_lang", "code_border"],
            "{top:?}"
        );
        assert_eq!(top.spans[1].text, " rust ");

        let body = &model.lines[1];
        assert_eq!(
            body.text().graphemes(true).count(),
            40,
            "padded to width: {body:?}"
        );
        assert_eq!(body.spans[0].text, "│ ");
        assert_eq!(body.spans[0].style, "code_border");
        // Per-block 1-based gutter, sourceless, after the bar.
        assert_eq!(body.spans[1].text, "1 ");
        assert_eq!(body.spans[1].style, "line_number");
        assert!(
            body.spans[1].grapheme_sources.is_empty(),
            "gutter is sourceless: {body:?}"
        );
        assert_eq!(body.spans[2].text, "fn main() {}");
        assert_eq!(
            body.spans[2].styles,
            vec!["code_bg".to_owned(), "code".to_owned()]
        );
        assert_eq!(body.spans[3].style, "code_bg", "padding span: {body:?}");
        let line_end = source.find("fn main").expect("code") + "fn main() {}".len();
        assert!(
            body.spans[3]
                .grapheme_sources
                .iter()
                .all(|range| range == SourceRange::point(ByteOffset(line_end))),
            "padding points at the source line end: {body:?}"
        );

        let bottom = &model.lines[3];
        assert_eq!(bottom.text().graphemes(true).count(), 40, "{bottom:?}");
        assert!(
            bottom.text().starts_with("└") && bottom.text().ends_with("┘"),
            "{bottom:?}"
        );
        assert!(
            bottom.spans.iter().all(|s| s.style == "code_border"),
            "{bottom:?}"
        );

        // Source-map invariant: on border lines sources == graphemes;
        // on body lines sources + gutter graphemes == graphemes (the
        // gutter is sourceless).
        for (index, line) in model.lines.iter().enumerate() {
            let sources: usize = line.spans.iter().map(|s| s.grapheme_sources.len()).sum();
            let graphemes = line.text().graphemes(true).count();
            if index == 0 || index == model.lines.len() - 1 {
                assert_eq!(sources, graphemes, "{line:?}");
            } else {
                let gutter: usize = line
                    .spans
                    .iter()
                    .filter(|s| s.style == "line_number")
                    .map(|s| s.text.graphemes(true).count())
                    .sum();
                assert!(gutter > 0, "body line carries a gutter: {line:?}");
                assert_eq!(sources + gutter, graphemes, "{line:?}");
            }
        }
        // Fitting body lines total exactly the card width (padding
        // recomputed around the gutter).
        for line in &model.lines[1..3] {
            let width: usize = line.text().graphemes(true).map(grapheme_width).sum();
            assert_eq!(width, 40, "{line:?}");
        }

        // Indented code renders a card with no language label.
        let model = lay("    let x = 1;\n", None, 20);
        assert_eq!(model.lines.len(), 3, "top + body + bottom: {model:?}");
        assert!(
            model.lines[0]
                .spans
                .iter()
                .all(|s| s.style == "code_border"),
            "no label segment: {:?}",
            model.lines[0]
        );
        assert_eq!(model.lines[0].text().graphemes(true).count(), 20);
        assert!(
            model.lines[1]
                .text()
                .trim_end()
                .starts_with("│ 1 let x = 1;"),
            "{:?}",
            model.lines[1]
        );

        // ≥10 body lines: digits = 2, gutters right-align (" 1 " …
        // "10 "), and fitting lines still total the card width.
        let source10 = "```\nl1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nl10\n```";
        let model = lay(source10, None, 40);
        assert_eq!(model.lines.len(), 12, "top + 10 body + bottom: {model:?}");
        let gutters: Vec<&str> = model.lines[1..11]
            .iter()
            .map(|line| {
                let gutter = &line.spans[1];
                assert_eq!(gutter.style, "line_number", "{line:?}");
                assert!(gutter.grapheme_sources.is_empty(), "{line:?}");
                gutter.text.as_str()
            })
            .collect();
        assert_eq!(
            gutters,
            [
                " 1 ", " 2 ", " 3 ", " 4 ", " 5 ", " 6 ", " 7 ", " 8 ", " 9 ", "10 "
            ]
        );
        for line in &model.lines[1..11] {
            let width: usize = line.text().graphemes(true).map(grapheme_width).sum();
            assert_eq!(width, 40, "{line:?}");
        }

        // Below width 8 the card degrades to plain code lines.
        let model = lay("```rust\nlet x = 1;\n```", None, 7);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert_eq!(texts, vec!["let x = 1;".to_owned()], "{texts:?}");
        let code = spans_with_style(&model, "code");
        assert_eq!(code.len(), 1, "model: {model:?}");
        assert_eq!(code[0].styles, vec!["code".to_owned()]);
        // The narrow degrade path carries no gutter.
        assert!(
            spans_with_style(&model, "line_number").is_empty(),
            "no gutter below width 8: {model:?}"
        );
    }

    #[test]
    fn table_header_style_appends_last_in_composition() {
        let source = "| **Name** | Age |\n|---|---|\n| Bo | 7 |\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let model = layout(&doc, source, None, LayoutOptions::new(80));
        let name = model
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.text == "Name")
            .unwrap_or_else(|| panic!("header span: {model:?}"));
        assert_eq!(
            name.styles,
            vec![
                "table".to_owned(),
                "strong".to_owned(),
                "table_header".to_owned()
            ]
        );
        assert_eq!(name.style, "table_header");
        let bo = model
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.text == "Bo")
            .unwrap_or_else(|| panic!("body span: {model:?}"));
        assert_eq!(bo.styles, vec!["table".to_owned()]);
    }

    #[test]
    fn pua_nerd_icons_keep_exact_sources() {
        // PUA icons are ordinary 1-cell graphemes in layout (widths
        // delegate to `tide_text::char_display_width`): a plain-text
        // paragraph carrying them lays out with exact per-grapheme
        // sources, including a supplementary-plane icon's 4 bytes.
        let source = "\u{F07B} folder \u{E73E} title";
        assert_eq!(crate::spans::grapheme_width("\u{F07B}"), 1);
        assert_eq!(crate::spans::grapheme_width("\u{E73E}"), 1);
        assert_eq!(crate::spans::grapheme_width("\u{F0001}"), 1);

        // Revealed source (cursor inside the block): visible text and
        // every grapheme source, spaces included, are exact.
        let revealed = lay(source, Some(0), 40);
        let texts: Vec<String> = revealed.lines.iter().map(|l| l.text()).collect();
        assert_eq!(texts, vec![source.to_owned()]);
        let sources: Vec<SourceRange> = revealed.lines[0]
            .spans
            .iter()
            .flat_map(|s| s.grapheme_sources.iter())
            .collect();
        assert_eq!(sources, byte_ranges(0, source));

        // Rendered: same visible text, and each icon grapheme keeps its
        // exact source range. (Joining spaces are synthetic point
        // sources in rendered mode, so no full byte_ranges equality.)
        let rendered = lay(source, None, 40);
        let texts: Vec<String> = rendered.lines.iter().map(|l| l.text()).collect();
        assert_eq!(texts, vec![source.to_owned()]);
        let sources: Vec<SourceRange> = rendered.lines[0]
            .spans
            .iter()
            .flat_map(|s| s.grapheme_sources.iter())
            .collect();
        for icon in ["\u{F07B}", "\u{E73E}"] {
            let start = source.find(icon).expect("icon offset");
            let range = SourceRange {
                start: ByteOffset(start),
                end: ByteOffset(start + icon.len()),
            };
            assert!(
                sources.contains(&range),
                "icon {icon:?} range {range:?} in {sources:?}"
            );
        }
    }

    fn model_texts(model: &RenderModel) -> Vec<String> {
        model.lines.iter().map(|line| line.text()).collect()
    }

    fn lay_details(source: &str, collapsed: &[u64]) -> RenderModel {
        let doc = parse_doc(source, Revision::INITIAL);
        let mut opts = LayoutOptions::new(80);
        opts.collapsed_details = collapsed.iter().copied().collect();
        layout(&doc, source, None, opts)
    }

    const DETAILS_SOURCE: &str =
        "<details>\n<summary>Title</summary>\n\nBody text.\n\n</details>\n\nAfter.\n";

    #[test]
    fn details_expanded_and_collapsed_render_summary_without_tags() {
        let expanded = lay_details(DETAILS_SOURCE, &[]);
        assert_eq!(
            model_texts(&expanded),
            vec![
                "▾ Title".to_owned(),
                String::new(),
                "Body text.".to_owned(),
                String::new(),
                "After.".to_owned(),
            ],
            "{expanded:?}"
        );
        // The summary body graphemes keep their exact inner sources
        // (the tag graphemes are stripped, alignment preserved) and
        // compose [text, details_summary].
        let title = spans_with_style(&expanded, "details_summary")
            .into_iter()
            .find(|span| span.text == "Title")
            .unwrap_or_else(|| panic!("summary span: {expanded:?}"));
        assert_eq!(
            title.styles,
            vec!["text".to_owned(), "details_summary".to_owned()]
        );
        let title_start = DETAILS_SOURCE.find("Title").expect("title offset");
        assert_eq!(title.grapheme_sources, byte_ranges(title_start, "Title"));

        let collapsed = lay_details(DETAILS_SOURCE, &[1]);
        assert_eq!(
            model_texts(&collapsed),
            vec!["▸ Title".to_owned(), String::new(), "After.".to_owned(),],
            "collapsed body and tags emit nothing: {collapsed:?}"
        );
        for model in [&expanded, &collapsed] {
            let joined = model_texts(model).concat();
            assert!(!joined.contains("<details>"), "{joined:?}");
            assert!(!joined.contains("</details>"), "{joined:?}");
            assert!(!joined.contains("<summary>"), "{joined:?}");
        }
    }

    #[test]
    fn details_nested_collapse_outer_hides_inner_collapse_inner_hides_body() {
        let source = "<details>\n<summary>Outer</summary>\n\n<details>\n<summary>Inner</summary>\n\n\
                      Inner body.\n\n</details>\n\nOuter body.\n\n</details>\n\nAfter.\n";
        assert_eq!(
            model_texts(&lay_details(source, &[])),
            vec![
                "▾ Outer".to_owned(),
                String::new(),
                "▾ Inner".to_owned(),
                String::new(),
                "Inner body.".to_owned(),
                String::new(),
                "Outer body.".to_owned(),
                String::new(),
                "After.".to_owned(),
            ]
        );
        // Collapsing the outer details (id 1) hides the inner
        // summary and both bodies; only its own summary remains.
        assert_eq!(
            model_texts(&lay_details(source, &[1])),
            vec!["▸ Outer".to_owned(), String::new(), "After.".to_owned()]
        );
        // Collapsing only the inner details (id 2) hides its body
        // but leaves the outer body and both summaries visible.
        assert_eq!(
            model_texts(&lay_details(source, &[2])),
            vec![
                "▾ Outer".to_owned(),
                String::new(),
                "▸ Inner".to_owned(),
                String::new(),
                "Outer body.".to_owned(),
                String::new(),
                "After.".to_owned(),
            ]
        );
    }

    #[test]
    fn details_open_without_summary_renders_synthetic_label() {
        // Glued-leaf form (no blank lines): the parser splits this
        // into Open/Body/Close segments with no Summary sibling.
        let source = "<details>\nBody text.\n</details>\n\nAfter.\n";
        let expanded = lay_details(source, &[]);
        assert_eq!(
            model_texts(&expanded),
            vec![
                "▾ Details".to_owned(),
                String::new(),
                "Body text.".to_owned(),
                String::new(),
                "After.".to_owned(),
            ],
            "{expanded:?}"
        );
        assert!(!spans_with_style(&expanded, "details_summary").is_empty());
        assert_eq!(
            model_texts(&lay_details(source, &[1])),
            vec!["▸ Details".to_owned(), String::new(), "After.".to_owned()]
        );
    }

    #[test]
    fn orphan_summary_renders_inner_text_without_indicator() {
        let model = lay_details("<summary>Only</summary>\n", &[]);
        assert_eq!(model_texts(&model), vec!["Only".to_owned()], "{model:?}");
        assert!(!spans_with_style(&model, "details_summary").is_empty());
    }

    #[test]
    fn reveal_cursor_in_collapsed_body_shows_source_lines() {
        let source = "<details>\n<summary>Title</summary>\n\nBody **bold** text.\n\n</details>\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let mut opts = LayoutOptions::new(80);
        opts.collapsed_details = [1].into_iter().collect();
        opts.reveal_active_block = true;
        let cursor = source.find("bold").expect("body offset");
        let model = layout(&doc, source, Some(cursor), opts);
        assert_eq!(
            model_texts(&model),
            vec![
                "▸ Title".to_owned(),
                String::new(),
                "Body **bold** text.".to_owned(),
            ],
            "revealed collapsed body shows its source: {model:?}"
        );
    }

    #[test]
    fn inline_underline_and_kbd_styles_compose() {
        let model = lay("a <u>under</u> <kbd>Key</kbd> end\n", None, 80);
        let under = spans_with_style(&model, "underline");
        assert_eq!(under.len(), 1, "model: {model:?}");
        assert_eq!(under[0].text, "under");
        assert_eq!(
            under[0].styles,
            vec!["text".to_owned(), "underline".to_owned()]
        );
        let key = spans_with_style(&model, "kbd");
        assert_eq!(key.len(), 1, "model: {model:?}");
        assert_eq!(key[0].text, "Key");
        assert_eq!(key[0].styles, vec!["text".to_owned(), "kbd".to_owned()]);
    }

    #[test]
    fn details_glued_leaf_segments_render_and_collapse() {
        // No blank lines: pulldown emits one glued HTML leaf and the
        // parser splits it into Open/Summary/Body/Close segments
        // (plus a trailing unstamped segment) with exact ranges.
        let source = "<details>\n<summary>Title</summary>\nBody text.\n</details>\nAfter.\n";
        assert_eq!(
            model_texts(&lay_details(source, &[])),
            vec![
                "▾ Title".to_owned(),
                String::new(),
                "Body text.".to_owned(),
                String::new(),
                "After.".to_owned(),
            ]
        );
        assert_eq!(
            model_texts(&lay_details(source, &[1])),
            vec!["▸ Title".to_owned(), String::new(), "After.".to_owned()]
        );
    }

    #[test]
    fn details_collapsed_hides_table_run_as_unit() {
        let source = "<details>\n<summary>T</summary>\n\n| A |\n|---|\n| 1 |\n\n</details>\n";
        let expanded = model_texts(&lay_details(source, &[]));
        assert!(
            expanded.iter().any(|line| line == "│ A │"),
            "expanded table grid: {expanded:?}"
        );
        // The whole table run (first cell hidden) emits no lines and
        // no separator.
        assert_eq!(
            model_texts(&lay_details(source, &[1])),
            vec!["▸ T".to_owned()]
        );
    }

    #[test]
    fn cache_collapsed_details_change_misses_and_hash_is_set_order_stable() {
        let doc = parse_doc(DETAILS_SOURCE, Revision::INITIAL);
        let mut cache = LayoutCache::new();
        let opts_with = |ids: &[u64]| {
            let mut opts = LayoutOptions::new(80);
            opts.collapsed_details = ids.iter().copied().collect();
            opts
        };
        let expanded = opts_with(&[]);
        let _ = cached_model(&mut cache, &doc, DETAILS_SOURCE, None, &expanded, None, 0);
        assert_counters(&cache, 0, 1, 1);
        // Insertion order differs; the sorted-id hash is identical,
        // so this is a different key from expanded (miss) …
        let both = opts_with(&[2, 1]);
        let _ = cached_model(&mut cache, &doc, DETAILS_SOURCE, None, &both, None, 0);
        assert_counters(&cache, 0, 2, 2);
        // … and the same set built in the other order hits it.
        let both_reordered = opts_with(&[1, 2]);
        let _ = cached_model(
            &mut cache,
            &doc,
            DETAILS_SOURCE,
            None,
            &both_reordered,
            None,
            0,
        );
        assert_counters(&cache, 1, 2, 2);
        // A different collapsed set misses again.
        let only_first = opts_with(&[1]);
        let _ = cached_model(&mut cache, &doc, DETAILS_SOURCE, None, &only_first, None, 0);
        assert_counters(&cache, 1, 3, 3);
    }

    fn solid_pixels(width: u32, height: u32) -> DecodedPixels {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for index in 0..width * height {
            let byte = index as u8;
            rgba.extend_from_slice(&[byte, byte.wrapping_add(40), byte.wrapping_add(80), 255]);
        }
        DecodedPixels {
            width,
            height,
            rgba,
        }
    }

    fn image_opts(
        width: usize,
        images: std::collections::HashMap<String, DecodedPixels>,
        mode: LayoutImageMode,
    ) -> LayoutOptions {
        let mut opts = LayoutOptions::new(width);
        opts.images = images;
        opts.image_mode = mode;
        opts
    }

    fn single_image_map(
        destination: &str,
        pixels: DecodedPixels,
    ) -> std::collections::HashMap<String, DecodedPixels> {
        std::collections::HashMap::from([(destination.to_owned(), pixels)])
    }

    #[test]
    fn block_image_with_pixels_slots_geometry_placeholders_and_source() {
        let source = "![alt](img.png)\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let span_source = doc.blocks[0].inlines[0].source;
        let opts = image_opts(
            40,
            single_image_map("img.png", solid_pixels(100, 50)),
            LayoutImageMode::Auto,
        );
        let model = layout(&doc, source, None, opts);
        // cols0 = min(40, 100) = 40; rows = ceil(50*40/100/2) = 10.
        assert_eq!(model.images.len(), 1, "model: {model:?}");
        let slot = &model.images[0];
        assert_eq!(slot.source, span_source);
        assert_eq!(slot.destination, "img.png");
        assert_eq!(slot.alt, "alt");
        assert_eq!(slot.line_start, 0);
        assert_eq!(slot.col_offset, 0);
        assert_eq!((slot.cols, slot.rows), (40, 10));
        let pixels = slot.pixels.as_ref().expect("pixel slot carries pixels");
        assert_eq!((pixels.width, pixels.height), (40, 20));
        assert_eq!(pixels.rgba.len(), 40 * 20 * 4);
        // Exactly `rows` empty placeholder lines, no separators.
        assert_eq!(model.lines.len(), 10, "model: {model:?}");
        assert!(
            model
                .lines
                .iter()
                .all(|line| line.spans.is_empty() && line.text().is_empty()),
            "placeholders are empty lines: {model:?}"
        );

        // 20-row cap: a tall image keeps its aspect at 20 rows.
        // cols0 = 10; rows0 = ceil(100*10/10/2) = 50 > 20, so
        // cols = max(1, 40*10/100) = 4, rows = 20.
        let capped = layout(
            &doc,
            source,
            None,
            image_opts(
                40,
                single_image_map("img.png", solid_pixels(10, 100)),
                LayoutImageMode::Auto,
            ),
        );
        let slot = &capped.images[0];
        assert_eq!((slot.cols, slot.rows), (4, 20));
        let pixels = slot.pixels.as_ref().expect("capped slot pixels");
        assert_eq!((pixels.width, pixels.height), (4, 40));
        assert_eq!(capped.lines.len(), 20);

        // Selection splitting over the placeholder lines is a
        // no-op, not a panic: slots and empty lines unchanged.
        let mut selecting = image_opts(
            40,
            single_image_map("img.png", solid_pixels(100, 50)),
            LayoutImageMode::Auto,
        );
        selecting.selection = Some(span_source);
        let selected = layout(&doc, source, None, selecting);
        assert_eq!(selected.lines.len(), 10);
        assert_eq!(selected.images.len(), 1);
        assert!(selected.lines.iter().all(|line| line.is_empty()));
    }

    #[test]
    fn downscale_nearest_samples_by_floor_and_clones_same_size() {
        let mut rgba = Vec::new();
        for index in 0..16_u8 {
            rgba.extend_from_slice(&[index, index, index, 255]);
        }
        let source = DecodedPixels {
            width: 4,
            height: 4,
            rgba,
        };
        let down = downscale_nearest(&source, 2, 2);
        assert_eq!((down.width, down.height), (2, 2));
        // (0,0)<-(0,0)=0, (1,0)<-(2,0)=2, (0,1)<-(0,2)=8, (1,1)<-(2,2)=10.
        assert_eq!(down.pixel(0, 0), [0, 0, 0, 255]);
        assert_eq!(down.pixel(1, 0), [2, 2, 2, 255]);
        assert_eq!(down.pixel(0, 1), [8, 8, 8, 255]);
        assert_eq!(down.pixel(1, 1), [10, 10, 10, 255]);
        // Already at target size: cloned untouched.
        assert_eq!(downscale_nearest(&source, 4, 4), source);
    }

    #[test]
    fn downscale_nearest_preserves_transparent_pixels_verbatim() {
        // 4x4 source whose 2x-downscale samples (0,0), (2,0),
        // (0,2), (2,2) are a transparent quad with nonzero RGB,
        // an opaque quad, a semi-transparent quad, and a second
        // transparent quad. All other pixels are opaque filler
        // that must not leak into the result.
        let transparent_a = [200, 100, 50, 0];
        let opaque = [10, 20, 30, 255];
        let semi = [1, 2, 3, 128];
        let transparent_b = [9, 8, 7, 0];
        let filler = [0, 0, 0, 255];
        let sampled = [
            (0_usize, 0_usize, transparent_a),
            (2, 0, opaque),
            (0, 2, semi),
            (2, 2, transparent_b),
        ];
        let mut rgba = Vec::new();
        for y in 0..4_usize {
            for x in 0..4_usize {
                let quad = sampled
                    .iter()
                    .find(|(sx, sy, _)| *sx == x && *sy == y)
                    .map_or(filler, |(_, _, quad)| *quad);
                rgba.extend_from_slice(&quad);
            }
        }
        let source = DecodedPixels {
            width: 4,
            height: 4,
            rgba,
        };
        // Same size: cloned untouched, alpha included.
        assert_eq!(downscale_nearest(&source, 4, 4), source);
        // 2x downscale: each destination pixel carries its
        // sample's full quad verbatim (alpha never dropped or
        // forced opaque, transparent RGB never painted black).
        let down = downscale_nearest(&source, 2, 2);
        let mut expected = Vec::new();
        for quad in [transparent_a, opaque, semi, transparent_b] {
            expected.extend_from_slice(&quad);
        }
        assert_eq!(down.rgba, expected);
    }

    #[test]
    fn downscale_nearest_out_of_range_samples_are_transparent_not_black() {
        // Target larger than source: nearest-neighbour repeats
        // the mapped source quads (existing semantics), carrying
        // alpha verbatim rather than inventing opaque pixels.
        let source = DecodedPixels {
            width: 2,
            height: 2,
            rgba: vec![
                255, 0, 0, 0, // (0,0) transparent, nonzero RGB
                0, 255, 0, 255, // (1,0) opaque
                0, 0, 255, 64, // (0,1) semi-transparent
                9, 9, 9, 0, // (1,1) transparent
            ],
        };
        let up = downscale_nearest(&source, 4, 4);
        // Floor mapping x*2/4 -> 0,0,1,1 repeats each quad 2x2.
        let mut expected = Vec::new();
        for row in [
            [
                source.rgba[0..4].to_vec(),
                source.rgba[0..4].to_vec(),
                source.rgba[4..8].to_vec(),
                source.rgba[4..8].to_vec(),
            ],
            [
                source.rgba[0..4].to_vec(),
                source.rgba[0..4].to_vec(),
                source.rgba[4..8].to_vec(),
                source.rgba[4..8].to_vec(),
            ],
            [
                source.rgba[8..12].to_vec(),
                source.rgba[8..12].to_vec(),
                source.rgba[12..16].to_vec(),
                source.rgba[12..16].to_vec(),
            ],
            [
                source.rgba[8..12].to_vec(),
                source.rgba[8..12].to_vec(),
                source.rgba[12..16].to_vec(),
                source.rgba[12..16].to_vec(),
            ],
        ] {
            for quad in row {
                expected.extend_from_slice(&quad);
            }
        }
        assert_eq!(up.rgba, expected);

        // Zero-sized source: every sample is out of range, so the
        // whole target is transparent (previously opaque black
        // via `pixel()` at (0, 0)).
        let empty = DecodedPixels {
            width: 0,
            height: 0,
            rgba: Vec::new(),
        };
        let padded = downscale_nearest(&empty, 2, 2);
        assert_eq!(padded.rgba, vec![0_u8; 16]);

        // Short buffer: coordinates in range but bytes missing.
        // Only (0, 0) has stored bytes; the rest upscaled samples
        // read transparent, never opaque black.
        let short = DecodedPixels {
            width: 2,
            height: 2,
            rgba: vec![10, 20, 30, 40],
        };
        let grown = downscale_nearest(&short, 4, 4);
        let mut expected = vec![0_u8; 4 * 4 * 4];
        for index in [0_usize, 1, 4, 5] {
            expected[index * 4..index * 4 + 4].copy_from_slice(&[10, 20, 30, 40]);
        }
        assert_eq!(grown.rgba, expected);
    }

    #[test]
    fn block_image_slot_preserves_transparency_and_repeats_odd_row() {
        // 2x1 fully transparent image: cols = min(40, 2) = 2,
        // rows = ceil(1*2/(2*2)) = 1, so the slot targets 2x2
        // pixels (rows * 2) — one more pixel row than the source
        // has. The extra row repeats source row 0 by nearest
        // sampling and must stay transparent, not opaque black.
        let transparent = [200, 100, 50, 0];
        let mut rgba = Vec::new();
        rgba.extend_from_slice(&transparent);
        rgba.extend_from_slice(&transparent);
        let source = "![alt](img.png)\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let model = layout(
            &doc,
            source,
            None,
            image_opts(
                40,
                single_image_map(
                    "img.png",
                    DecodedPixels {
                        width: 2,
                        height: 1,
                        rgba,
                    },
                ),
                LayoutImageMode::Auto,
            ),
        );
        assert_eq!(model.images.len(), 1, "model: {model:?}");
        let pixels = model.images[0]
            .pixels
            .as_ref()
            .expect("pixel slot carries pixels");
        assert_eq!((pixels.width, pixels.height), (2, 2));
        let mut expected = Vec::new();
        for _ in 0..4 {
            expected.extend_from_slice(&transparent);
        }
        assert_eq!(pixels.rgba, expected);
    }

    #[test]
    fn quote_wrapped_block_image_offsets_and_reduces_available_width() {
        let pixels = || single_image_map("img.png", solid_pixels(100, 50));
        // Level 1: bars cost 2 cells, available 40-2 = 38,
        // rows = ceil(50*38/100/2) = 10.
        let source = "> ![alt](img.png)\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let model = layout(
            &doc,
            source,
            None,
            image_opts(40, pixels(), LayoutImageMode::Auto),
        );
        assert_eq!(model.images.len(), 1, "model: {model:?}");
        assert_eq!(model.images[0].col_offset, 2);
        assert_eq!(
            (model.images[0].cols, model.images[0].rows),
            (38, 10),
            "slot: {:?}",
            model.images[0]
        );
        assert_eq!(model.lines.len(), 10);

        // Level 2: offset 4, available 36, rows = ceil(50*36/100/2) = 9.
        let source = "> > ![alt](img.png)\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let model = layout(
            &doc,
            source,
            None,
            image_opts(40, pixels(), LayoutImageMode::Auto),
        );
        assert_eq!(model.images.len(), 1, "model: {model:?}");
        assert_eq!(model.images[0].col_offset, 4);
        assert_eq!(
            (model.images[0].cols, model.images[0].rows),
            (36, 9),
            "slot: {:?}",
            model.images[0]
        );
        assert_eq!(model.lines.len(), 9);
    }

    #[test]
    fn block_image_without_pixels_is_a_card_slot_with_clamped_cols() {
        assert_eq!(LayoutOptions::new(40).image_mode, LayoutImageMode::Auto);
        assert!(LayoutOptions::new(40).images.is_empty());

        // dest 22 + alt 5 + 6 = 33, inside [12, min(80, 48)].
        let source = "![hello](some/long/path/img.png)\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let model = layout(
            &doc,
            source,
            None,
            image_opts(80, std::collections::HashMap::new(), LayoutImageMode::Auto),
        );
        assert_eq!(model.images.len(), 1, "model: {model:?}");
        let slot = &model.images[0];
        assert_eq!(slot.destination, "some/long/path/img.png");
        assert_eq!(slot.alt, "hello");
        assert_eq!((slot.cols, slot.rows), (33, 3));
        assert_eq!(slot.pixels, None);
        assert_eq!(model.lines.len(), 3);
        assert!(model.lines.iter().all(|line| line.spans.is_empty()));

        // Upper clamp: a long destination pins cols at 48.
        let source = format!("![alt]({})\n", "x".repeat(60));
        let doc = parse_doc(&source, Revision::INITIAL);
        let model = layout(
            &doc,
            &source,
            None,
            image_opts(80, std::collections::HashMap::new(), LayoutImageMode::Auto),
        );
        assert_eq!(model.images[0].cols, 48, "slot: {:?}", model.images[0]);

        // Lower clamp: alt 1 + dest 5 + 6 = 12.
        let source = "![a](i.png)\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let model = layout(
            &doc,
            source,
            None,
            image_opts(80, std::collections::HashMap::new(), LayoutImageMode::Auto),
        );
        assert_eq!(model.images[0].cols, 12, "slot: {:?}", model.images[0]);
        assert_eq!(model.images[0].rows, 3);
    }

    #[test]
    fn image_mode_card_ignores_pixels_and_halfblock_without_pixels_cards() {
        let source = "![alt](img.png)\n";
        let doc = parse_doc(source, Revision::INITIAL);

        // Card mode with pixels present: still a card slot.
        // cols = clamp(3 + 7 + 6, 12, 40) = 16.
        let model = layout(
            &doc,
            source,
            None,
            image_opts(
                40,
                single_image_map("img.png", solid_pixels(10, 10)),
                LayoutImageMode::Card,
            ),
        );
        assert_eq!(model.images.len(), 1, "model: {model:?}");
        assert_eq!((model.images[0].cols, model.images[0].rows), (16, 3));
        assert_eq!(model.images[0].pixels, None);
        assert_eq!(model.lines.len(), 3);

        // HalfBlock without pixels: also a card slot.
        let model = layout(
            &doc,
            source,
            None,
            image_opts(
                40,
                std::collections::HashMap::new(),
                LayoutImageMode::HalfBlock,
            ),
        );
        assert_eq!((model.images[0].cols, model.images[0].rows), (16, 3));
        assert_eq!(model.images[0].pixels, None);

        // HalfBlock with pixels: the pixel path (10x10 source at
        // width 40 -> cols 10, rows ceil(10*10/10/2) = 5).
        let model = layout(
            &doc,
            source,
            None,
            image_opts(
                40,
                single_image_map("img.png", solid_pixels(10, 10)),
                LayoutImageMode::HalfBlock,
            ),
        );
        assert_eq!((model.images[0].cols, model.images[0].rows), (10, 5));
        let pixels = model.images[0].pixels.as_ref().expect("halfblock pixels");
        assert_eq!((pixels.width, pixels.height), (10, 10));
    }

    #[test]
    fn inline_image_mixed_with_text_stays_inline_without_slot() {
        // Documented limitation: only a lone block image slots;
        // an image inside prose keeps its styled alt text even
        // when pixels for its destination were supplied.
        let source = "See ![alt](img.png) end\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let model = layout(
            &doc,
            source,
            None,
            image_opts(
                80,
                single_image_map("img.png", solid_pixels(10, 10)),
                LayoutImageMode::Auto,
            ),
        );
        assert!(model.images.is_empty(), "model: {model:?}");
        assert_eq!(model_texts(&model), vec!["See alt end".to_owned()]);
        let images = spans_with_style(&model, "image");
        assert_eq!(images.len(), 1, "model: {model:?}");
        assert_eq!(images[0].destination.as_deref(), Some("img.png"));
    }

    #[test]
    fn reveal_cursor_inside_block_image_keeps_source_lines() {
        let source = "![alt](img.png)\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let mut opts = image_opts(
            40,
            single_image_map("img.png", solid_pixels(10, 10)),
            LayoutImageMode::Auto,
        );
        opts.reveal_active_block = true;

        // Cursor inside the block (byte 2 is within `![`): the
        // existing source path wins over the slot.
        let revealed = layout(&doc, source, Some(2), opts.clone());
        assert!(revealed.images.is_empty(), "model: {revealed:?}");
        assert_eq!(model_texts(&revealed), vec!["![alt](img.png)".to_owned()]);

        // Reveal on but cursor absent: not revealed, so it slots.
        let slotted = layout(&doc, source, None, opts);
        assert_eq!(slotted.images.len(), 1, "model: {slotted:?}");
    }

    #[test]
    fn image_destination_keys_are_exact_including_fragment_and_remote() {
        // Fragment destination misses a map keyed by the bare path.
        let source = "![alt](img.png#frag)\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let model = layout(
            &doc,
            source,
            None,
            image_opts(
                40,
                single_image_map("img.png", solid_pixels(10, 10)),
                LayoutImageMode::Auto,
            ),
        );
        assert_eq!(model.images.len(), 1, "model: {model:?}");
        assert_eq!(model.images[0].destination, "img.png#frag");
        assert_eq!(model.images[0].pixels, None);
        assert_eq!(model.images[0].rows, 3);

        // A remote destination hits only its exact string…
        let source = "![alt](https://example.com/img.png)\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let hit = layout(
            &doc,
            source,
            None,
            image_opts(
                40,
                single_image_map("https://example.com/img.png", solid_pixels(20, 10)),
                LayoutImageMode::Auto,
            ),
        );
        assert_eq!(hit.images.len(), 1, "model: {hit:?}");
        assert_eq!((hit.images[0].cols, hit.images[0].rows), (20, 5));
        assert!(hit.images[0].pixels.is_some());

        // …and misses a map keyed by just the file name.
        let miss = layout(
            &doc,
            source,
            None,
            image_opts(
                40,
                single_image_map("img.png", solid_pixels(20, 10)),
                LayoutImageMode::Auto,
            ),
        );
        assert_eq!(miss.images[0].pixels, None);
        assert_eq!(miss.images[0].rows, 3);
    }

    #[test]
    fn two_block_images_slot_in_order_with_blank_separators_preserved() {
        let source = "Before\n\n![a](x.png)\n\nAfter\n\n![b](y.png)\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let model = layout(
            &doc,
            source,
            None,
            image_opts(40, std::collections::HashMap::new(), LayoutImageMode::Auto),
        );
        assert_eq!(model.images.len(), 2, "model: {model:?}");
        let destinations: Vec<&str> = model
            .images
            .iter()
            .map(|slot| slot.destination.as_str())
            .collect();
        assert_eq!(destinations, ["x.png", "y.png"]);
        let alts: Vec<&str> = model.images.iter().map(|slot| slot.alt.as_str()).collect();
        assert_eq!(alts, ["a", "b"]);
        // Before(0) blank(1) slot(2..5) blank(5) After(6) blank(7) slot(8..11).
        assert_eq!(
            model
                .images
                .iter()
                .map(|slot| slot.line_start)
                .collect::<Vec<_>>(),
            [2, 8]
        );
        assert!(
            model
                .images
                .iter()
                .all(|slot| slot.rows == 3 && slot.cols == 12),
            "slots: {:?}",
            model.images
        );
        assert_eq!(
            model_texts(&model),
            vec![
                "Before".to_owned(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                "After".to_owned(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            ],
            "separators around slots preserved exactly: {model:?}"
        );
    }

    #[test]
    fn standalone_img_html_block_slots_as_image_paragraph() {
        // The sole-`<img>` conversion arrives as a Paragraph with
        // one Image inline; it slots like a markdown image.
        let source = "<img src=\"i.png\" alt=\"A\">\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let model = layout(
            &doc,
            source,
            None,
            image_opts(40, std::collections::HashMap::new(), LayoutImageMode::Auto),
        );
        assert_eq!(model.images.len(), 1, "model: {model:?}");
        assert_eq!(model.images[0].destination, "i.png");
        assert_eq!(model.images[0].alt, "A");
        // cols = clamp(1 + 5 + 6, 12, 40) = 12.
        assert_eq!((model.images[0].cols, model.images[0].rows), (12, 3));
        assert_eq!(model.lines.len(), 3);
    }

    #[test]
    fn block_image_with_available_width_under_four_falls_back_to_alt_text() {
        let images = || single_image_map("img.png", solid_pixels(10, 10));
        // Plain width 3: available 3 < 4, no slot, alt text path.
        let source = "![alt](img.png)\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let model = layout(
            &doc,
            source,
            None,
            image_opts(3, images(), LayoutImageMode::Auto),
        );
        assert!(model.images.is_empty(), "model: {model:?}");
        assert_eq!(model_texts(&model), vec!["alt".to_owned()]);

        // Quoted width 5: available 5-2 = 3 < 4, barred alt text.
        let source = "> ![alt](img.png)\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let model = layout(
            &doc,
            source,
            None,
            image_opts(5, images(), LayoutImageMode::Auto),
        );
        assert!(model.images.is_empty(), "model: {model:?}");
        assert_eq!(model_texts(&model), vec!["│ alt".to_owned()]);
    }

    #[test]
    fn cache_image_map_and_mode_changes_miss() {
        let source = "![alt](img.png)\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let mut cache = LayoutCache::new();
        let base = image_opts(40, std::collections::HashMap::new(), LayoutImageMode::Auto);

        let card = cached_model(&mut cache, &doc, source, None, &base, None, 0);
        assert_counters(&cache, 0, 1, 1);
        assert_eq!(card.images[0].pixels, None);
        let _ = cached_model(&mut cache, &doc, source, None, &base, None, 0);
        assert_counters(&cache, 1, 1, 1);

        // Supplying pixels changes the hash: miss, pixel slot.
        let with_pixels = image_opts(
            40,
            single_image_map("img.png", solid_pixels(10, 10)),
            LayoutImageMode::Auto,
        );
        let slotted = cached_model(&mut cache, &doc, source, None, &with_pixels, None, 0);
        assert_counters(&cache, 1, 2, 2);
        assert!(slotted.images[0].pixels.is_some());
        let _ = cached_model(&mut cache, &doc, source, None, &with_pixels, None, 0);
        assert_counters(&cache, 2, 2, 2);

        // Mode change alone (same pixels) must also miss.
        let mut card_mode = with_pixels.clone();
        card_mode.image_mode = LayoutImageMode::Card;
        let carded = cached_model(&mut cache, &doc, source, None, &card_mode, None, 0);
        assert_counters(&cache, 2, 3, 3);
        assert_eq!(carded.images[0].pixels, None);

        // One changed RGBA byte (same mode) must miss too.
        let mut changed = solid_pixels(10, 10);
        changed.rgba[0] ^= 0xFF;
        let changed_opts = image_opts(
            40,
            single_image_map("img.png", changed),
            LayoutImageMode::Auto,
        );
        let _ = cached_model(&mut cache, &doc, source, None, &changed_opts, None, 0);
        assert_counters(&cache, 2, 4, 4);
        // …and the same changed inputs hit again.
        let _ = cached_model(&mut cache, &doc, source, None, &changed_opts, None, 0);
        assert_counters(&cache, 3, 4, 4);
    }

    fn lay_plain(
        source: &str,
        width: usize,
        configure: impl FnOnce(&mut LayoutOptions),
    ) -> RenderModel {
        let doc = parse_doc(source, Revision::INITIAL);
        let mut opts = LayoutOptions::new(width);
        opts.plain_text = true;
        configure(&mut opts);
        layout_with_syntax(&doc, source, None, opts, None)
    }

    #[test]
    fn plain_text_line_numbers_are_right_aligned_and_continuations_blank() {
        // 10 rows → 2-digit gutter, right aligned (" 9 " vs "10 ").
        let source = "a\n0123456789abcdefghij\nc\nd\ne\nf\ng\nh\ni\nj\n";
        let model = lay_plain(source, 20, |_| {});
        assert_eq!(
            model_texts(&model),
            vec![
                " 1 a".to_owned(),
                " 2 0123456789abcdefg".to_owned(),
                "   hij".to_owned(),
                " 3 c".to_owned(),
                " 4 d".to_owned(),
                " 5 e".to_owned(),
                " 6 f".to_owned(),
                " 7 g".to_owned(),
                " 8 h".to_owned(),
                " 9 i".to_owned(),
                "10 j".to_owned(),
            ],
            "{model:?}"
        );
        // The gutter is sourceless; a wrapped continuation keeps a
        // blank gutter of the same width.
        let first_gutter = &model.lines[0].spans[0];
        assert_eq!(first_gutter.text, " 1 ");
        assert_eq!(first_gutter.style, "line_number");
        assert!(first_gutter.grapheme_sources.is_empty(), "{first_gutter:?}");
        let continuation = &model.lines[2].spans[0];
        assert_eq!(continuation.text, "   ");
        assert_eq!(continuation.style, "line_number");
        assert!(continuation.grapheme_sources.is_empty(), "{continuation:?}");
    }

    #[test]
    fn plain_text_wraps_hard_and_keeps_exact_sources() {
        // 1 row → gutter 2 cells, content wraps at 4: hard wrap, so the
        // 10-grapheme line becomes 4 + 4 + 2.
        let source = "abcdefghij\n";
        let model = lay_plain(source, 6, |_| {});
        assert_eq!(
            model_texts(&model),
            vec!["1 abcd".to_owned(), "  efgh".to_owned(), "  ij".to_owned(),],
            "{model:?}"
        );
        let sources: Vec<SourceRange> = model
            .lines
            .iter()
            .flat_map(|line| line.spans.iter().skip(1))
            .flat_map(|span| span.grapheme_sources.iter())
            .collect();
        assert_eq!(sources, byte_ranges(0, "abcdefghij"));

        // No word wrapping: the space stays at the end of the first
        // chunk instead of moving the whole word down.
        let model = lay_plain("ab cd", 5, |_| {});
        assert_eq!(
            model_texts(&model),
            vec!["1 ab ".to_owned(), "  cd".to_owned()],
            "{model:?}"
        );
    }

    #[test]
    fn plain_text_empty_source_and_trailing_newline_convention() {
        // Empty source still emits one (empty) row.
        let model = lay_plain("", 10, |_| {});
        assert_eq!(model_texts(&model), vec!["1 ".to_owned()], "{model:?}");

        // A trailing newline terminates the last line instead of
        // opening an extra blank row…
        let model = lay_plain("a\n", 10, |_| {});
        assert_eq!(model_texts(&model), vec!["1 a".to_owned()], "{model:?}");
        // …but a blank line before it is a real row.
        let model = lay_plain("a\n\n", 10, |_| {});
        assert_eq!(
            model_texts(&model),
            vec!["1 a".to_owned(), "2 ".to_owned()],
            "{model:?}"
        );
    }

    #[test]
    fn plain_text_highlight_styles_apply_and_gutter_stays_unstyled() {
        let highlighter = tide_syntax_syntect::SyntectHighlighter::new();
        let source = "fn main() {}\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let mut opts = LayoutOptions::new(40);
        opts.plain_text = true;
        opts.plain_language = Some("rust".to_owned());
        let model = layout_with_syntax(&doc, source, None, opts, Some(&highlighter));

        let keywords: Vec<&Span> = spans_with_style(&model, "keyword")
            .into_iter()
            .filter(|span| span.text == "fn")
            .collect();
        assert_eq!(keywords.len(), 1, "model: {model:?}");
        assert_eq!(keywords[0].grapheme_sources, byte_ranges(0, "fn"));
        assert!(
            spans_with_style(&model, "line_number")
                .iter()
                .all(|span| span.grapheme_sources.is_empty()),
            "gutter must never take a syntax style: {model:?}"
        );
    }

    #[test]
    fn plain_text_search_and_selection_still_apply() {
        let source = "let value = 1;\n";
        let value = range(source.find("value").expect("value"), "value".len());
        let one = range(source.find('1').expect("one"), 1);
        let doc = parse_doc(source, Revision::INITIAL);
        let mut opts = LayoutOptions::new(40);
        opts.plain_text = true;
        opts.search_matches = vec![value, one];
        opts.search_current = Some(one);
        opts.selection = Some(one);
        let model = layout_with_syntax(&doc, source, None, opts, None);

        let matched = spans_with_style(&model, "search_match");
        assert_eq!(matched.len(), 1, "model: {model:?}");
        assert_eq!(matched[0].text, "value");
        // Selection wins over the current match on the same grapheme.
        let selected = spans_with_style(&model, "selection");
        assert_eq!(selected.len(), 1, "model: {model:?}");
        assert_eq!(selected[0].text, "1");
        assert!(
            spans_with_style(&model, "search_current")
                .iter()
                .all(|span| span.text != "1"),
            "selection must override search_current: {model:?}"
        );
        // The sourceless gutter is never restyled.
        let gutter = spans_with_style(&model, "line_number");
        assert!(!gutter.is_empty(), "{model:?}");
        assert!(
            gutter.iter().all(|span| span.grapheme_sources.is_empty()),
            "{model:?}"
        );
    }

    #[test]
    fn cache_plain_mode_and_padding_option_changes_miss() {
        let source = "fn main() {}\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let mut cache = LayoutCache::new();
        let base = LayoutOptions::new(40);

        let _ = cached_model(&mut cache, &doc, source, None, &base, None, 0);
        assert_counters(&cache, 0, 1, 1);
        let _ = cached_model(&mut cache, &doc, source, None, &base, None, 0);
        assert_counters(&cache, 1, 1, 1);

        // Table of variants: each new option is a distinct key.
        let mut variants: Vec<LayoutOptions> = Vec::new();
        let mut plain = base.clone();
        plain.plain_text = true;
        variants.push(plain);
        let mut language = base.clone();
        language.plain_language = Some("rs".to_owned());
        variants.push(language);
        let mut left = base.clone();
        left.left_padding = 1;
        variants.push(left);
        let mut right = base.clone();
        right.right_padding = 1;
        variants.push(right);

        // Capacity 4: the last variant evicts the LRU entry.
        for (step, opts) in variants.iter().enumerate() {
            let _ = cached_model(&mut cache, &doc, source, None, opts, None, 0);
            assert_counters(&cache, 1, 2 + step as u64, (2 + step).min(4));
        }
    }

    #[test]
    fn padding_shrinks_markdown_width_and_prefixes_lines() {
        // Inner width 12 - 1 - 1 = 10: the paragraph wraps there.
        let source = "aaaa bbbb cccc dddd";
        let doc = parse_doc(source, Revision::INITIAL);
        let mut opts = LayoutOptions::new(12);
        opts.left_padding = 1;
        opts.right_padding = 1;
        let model = layout(&doc, source, None, opts);

        assert_eq!(
            model_texts(&model),
            vec![" aaaa bbbb".to_owned(), " cccc dddd".to_owned()],
            "{model:?}"
        );
        let pad = &model.lines[0].spans[0];
        assert_eq!(pad.text, " ");
        assert_eq!(pad.style, "text");
        assert!(pad.grapheme_sources.is_empty(), "{pad:?}");
    }

    #[test]
    fn padding_precedes_quote_and_list_prefixes() {
        let source = "> quoted\n\n- item\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let mut opts = LayoutOptions::new(20);
        opts.left_padding = 2;
        let model = layout(&doc, source, None, opts);

        assert_eq!(
            model_texts(&model),
            vec![
                "  │ quoted".to_owned(),
                String::new(),
                "  • item".to_owned(),
            ],
            "{model:?}"
        );
        for line in [&model.lines[0], &model.lines[2]] {
            assert_eq!(line.spans[0].text, "  ");
            assert_eq!(line.spans[0].style, "text");
            assert!(line.spans[0].grapheme_sources.is_empty(), "{line:?}");
        }
        assert_eq!(model.lines[0].spans[1].style, "quote_bar");
        assert_eq!(model.lines[2].spans[1].style, "list_marker_1");
    }

    #[test]
    fn padding_table_grid_fits_inside_terminal() {
        // Inner width 12 - 1 - 1 = 10: the one-column grid still fits.
        let source = "| A |\n|---|\n| 1 |\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let mut opts = LayoutOptions::new(12);
        opts.left_padding = 1;
        opts.right_padding = 1;
        let model = layout(&doc, source, None, opts);

        assert_eq!(
            model_texts(&model),
            vec![
                " ┌───┐".to_owned(),
                " │ A │".to_owned(),
                " ├───┤".to_owned(),
                " │ 1 │".to_owned(),
                " └───┘".to_owned(),
            ],
            "{model:?}"
        );
        for line in &model.lines {
            let line_width: usize = line.text().graphemes(true).map(grapheme_width).sum();
            assert!(line_width <= 12, "{line:?}");
        }
    }

    #[test]
    fn padding_zero_is_the_default() {
        let opts = LayoutOptions::new(40);
        assert_eq!(opts.left_padding, 0);
        assert_eq!(opts.right_padding, 0);
        assert!(!opts.plain_text);
        assert_eq!(opts.plain_language, None);
    }

    // -- Phase A2 block alignment -----------------------------------

    #[test]
    fn centered_and_right_aligned_lines_pad_exactly() {
        // Even slack (18): centre splits 9/9.
        let model = lay("<p align=\"center\">Hi</p>\n", None, 20);
        assert_eq!(model_texts(&model), vec![format!("{}Hi", " ".repeat(9))]);
        // Odd slack (17): smaller half on the left (8), matching the
        // table-cell centre convention.
        let model = lay("<p align=\"center\">Hey</p>\n", None, 20);
        assert_eq!(model_texts(&model), vec![format!("{}Hey", " ".repeat(8))]);
        // Right: whole slack on the left.
        let model = lay("<p align=\"right\">Hi</p>\n", None, 20);
        assert_eq!(model_texts(&model), vec![format!("{}Hi", " ".repeat(18))]);
        // Heading alignment applies too.
        let model = lay("<h2 align=\"center\">Head</h2>\n", None, 20);
        assert_eq!(model_texts(&model), vec![format!("{}Head", " ".repeat(8))]);
        // Left (the Markdown default) never pads.
        let model = lay("plain\n", None, 20);
        assert_eq!(model_texts(&model), vec!["plain".to_owned()]);
        // The pad span is sourceless (2c left-pad precedent), so
        // source mapping of the real graphemes is untouched.
        let model = lay("<p align=\"center\">Hi</p>\n", None, 20);
        let pad = &model.lines[0].spans[0];
        assert_eq!(pad.text, " ".repeat(9));
        assert!(
            pad.grapheme_sources.is_empty(),
            "sourceless pad span: {pad:?}"
        );
    }

    #[test]
    fn centered_sole_html_img_slots_centered() {
        let source = "<p align=\"center\"><img src=\"logo.png\" alt=\"Logo\"></p>\n";
        let model = lay(source, None, 40);
        assert_eq!(model.images.len(), 1, "{model:?}");
        let slot = &model.images[0];
        assert_eq!(slot.destination, "logo.png");
        // Card cols = clamp(8 + 4 + 6, 12, 40) = 18; centred offset
        // = (40 - 18) / 2 = 11.
        assert_eq!(slot.cols, 18, "{slot:?}");
        assert_eq!(slot.col_offset, 11, "{slot:?}");
    }

    #[test]
    fn tight_list_items_have_no_separator() {
        let model = lay("- a\n- b\n- c\n", None, 20);
        assert_eq!(
            model_texts(&model),
            vec!["• a".to_owned(), "• b".to_owned(), "• c".to_owned()],
            "{model:?}"
        );
    }

    #[test]
    fn list_followed_by_paragraph_keeps_separator() {
        let model = lay("- a\n\npara\n", None, 20);
        assert_eq!(
            model_texts(&model),
            vec!["• a".to_owned(), String::new(), "para".to_owned()],
            "{model:?}"
        );
    }

    #[test]
    fn two_lists_separated_by_paragraph_keep_separators() {
        let model = lay("- a\n\npara\n\n- b\n", None, 20);
        assert_eq!(
            model_texts(&model),
            vec![
                "• a".to_owned(),
                String::new(),
                "para".to_owned(),
                String::new(),
                "• b".to_owned(),
            ],
            "{model:?}"
        );
    }

    #[test]
    fn nested_list_indents_two_cells_per_level_on_first_and_continuation() {
        // No wrapping: first-line prefixes.
        let model = lay("- a\n  - b\n    - c\n", None, 40);
        assert_eq!(
            model_texts(&model),
            vec!["• a".to_owned(), "  – b".to_owned(), "    · c".to_owned()],
            "{model:?}"
        );

        // Wrapping: continuation lines align with the first-line text
        // at both depths (2 and 4 cells).
        let model = lay("- aaaa bbbb\n  - cccc dddd\n", None, 8);
        assert_eq!(
            model_texts(&model),
            vec![
                "• aaaa".to_owned(),
                "  bbbb".to_owned(),
                "  – cccc".to_owned(),
                "    dddd".to_owned(),
            ],
            "{model:?}"
        );
    }

    #[test]
    fn ordered_nested_list_keeps_numbers_and_two_cell_indent() {
        let model = lay("1. one\n   1. two\n", None, 40);
        assert_eq!(
            model_texts(&model),
            vec!["1. one".to_owned(), "  1. two".to_owned()],
            "{model:?}"
        );
    }

    #[test]
    fn blockquote_list_bars_stay_outermost() {
        // The flat model carries a quoted list item as one ListItem block
        // (text included); the quote bar leads the rendered marker+text.
        let model = lay("> - a\n", None, 40);
        assert_eq!(model_texts(&model), vec!["│ • a".to_owned()], "{model:?}");
        for line in model.lines.iter().filter(|line| !line.is_empty()) {
            assert_eq!(line.spans[0].style, "quote_bar", "{line:?}");
        }
    }

    #[test]
    fn list_grouping_respects_quote_level() {
        let source = "a b";
        let item = |start: usize, text: &str, quote_level: u8| {
            let mut block = Block::new(
                BlockKind::ListItem {
                    prefix: "- ".to_owned(),
                },
                SourceRange {
                    start: ByteOffset(start),
                    end: ByteOffset(start + 1),
                },
            );
            block.text = text.to_owned();
            block.grapheme_sources = vec![SourceRange {
                start: ByteOffset(start),
                end: ByteOffset(start + 1),
            }];
            block.quote_level = quote_level;
            block
        };
        let layout_blocks = |blocks: Vec<Block>| {
            let doc = Document {
                revision: Revision::INITIAL,
                blocks,
            };
            model_texts(&layout(&doc, source, None, LayoutOptions::new(40)))
        };

        // Same quote level: one tight list, no separator.
        assert_eq!(
            layout_blocks(vec![item(0, "a", 1), item(2, "b", 1)]),
            vec!["│ • a".to_owned(), "│ • b".to_owned()]
        );
        // Different quote level: the usual separator.
        assert_eq!(
            layout_blocks(vec![item(0, "a", 1), item(2, "b", 2)]),
            vec!["│ • a".to_owned(), String::new(), "│ │ • b".to_owned(),]
        );
    }

    // ---- Slice 0 characterization (docs/architecture/windowed-layout.md
    // §2.1/§6): golden pins for the unit boundaries the layout loop
    // walks implicitly — tight/loose list grouping, details hidden and
    // non-emitting units, table grids/fallback runs, sole-image slots,
    // and plain-text rows. These assert semantic projections (line
    // texts, span texts/styles/destinations, per-grapheme sources,
    // image slots), not debug formatting, and must hold identically
    // before and after the layout-units refactor.

    type SemanticSpan = (String, Vec<String>, Option<String>, Vec<SourceRange>);

    fn semantic_spans(line: &Line) -> Vec<SemanticSpan> {
        line.spans
            .iter()
            .map(|span| {
                (
                    span.text.clone(),
                    span.styles.clone(),
                    span.destination.clone(),
                    span.grapheme_sources.to_vec(),
                )
            })
            .collect()
    }

    #[test]
    fn characterization_loose_list_items_stay_tight_by_emitted_adjacency() {
        // Loose vs tight is a source-level distinction the loop does
        // not consult: consecutive emitted list items at the same
        // quote level get no separator even when blank lines separate
        // them in the source. The paragraph after the list does.
        let model = lay("- a\n\n- b\n\npara\n", None, 20);
        assert_eq!(
            model_texts(&model),
            vec![
                "• a".to_owned(),
                "• b".to_owned(),
                String::new(),
                "para".to_owned(),
            ],
            "{model:?}"
        );
        assert!(model.images.is_empty(), "{model:?}");
    }

    #[test]
    fn characterization_quoted_list_groups_across_source_blank_line() {
        let source = "> - a\n> - b\n\n> - c\n\npara\n";
        let model = lay(source, None, 40);
        assert_eq!(
            model_texts(&model),
            vec![
                "│ • a".to_owned(),
                "│ • b".to_owned(),
                "│ • c".to_owned(),
                String::new(),
                "para".to_owned(),
            ],
            "{model:?}"
        );
        // Outermost span is the quote bar: point sources at the block
        // start, then the list marker, then the exact body source.
        let a_at = source.find("a").expect("item offset");
        let spans = semantic_spans(&model.lines[0]);
        assert_eq!(spans[0].1, vec!["quote_bar".to_owned()], "{spans:?}");
        assert!(
            spans[0].3.iter().all(|r| r.is_empty()),
            "quote bar sources are points: {spans:?}"
        );
        assert_eq!(spans[1].1, vec!["list_marker_1".to_owned()], "{spans:?}");
        assert_eq!(spans[2].0, "a");
        assert_eq!(spans[2].3, byte_ranges(a_at, "a"), "{spans:?}");
    }

    #[test]
    fn characterization_tight_list_interrupted_by_collapsed_details() {
        // The summary is an emitting unit between the two list runs:
        // it takes the usual separator before it and resets the
        // tight-list state, so the run after the details starts
        // fresh. The hidden body emits nothing and no separator.
        let source = "- a\n- b\n\n<details>\n<summary>T</summary>\n\n\
                      Hidden body.\n\n</details>\n\n- c\n- d\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let summary_start = doc
            .blocks
            .iter()
            .find(|block| block.details_part == Some(DetailsPart::Summary))
            .expect("summary block")
            .source
            .start;
        let mut opts = LayoutOptions::new(80);
        opts.collapsed_details = [1].into_iter().collect();
        let collapsed = layout(&doc, source, None, opts.clone());
        assert_eq!(
            model_texts(&collapsed),
            vec![
                "• a".to_owned(),
                "• b".to_owned(),
                String::new(),
                "▸ T".to_owned(),
                String::new(),
                "• c".to_owned(),
                "• d".to_owned(),
            ],
            "{collapsed:?}"
        );
        let title_at = source.find('T').expect("title offset");
        assert_eq!(
            semantic_spans(&collapsed.lines[3]),
            vec![
                (
                    "▸ ".to_owned(),
                    vec!["details_summary".to_owned()],
                    None,
                    vec![SourceRange::point(summary_start); 2],
                ),
                (
                    "T".to_owned(),
                    vec!["text".to_owned(), "details_summary".to_owned()],
                    None,
                    byte_ranges(title_at, "T"),
                ),
            ],
            "{collapsed:?}"
        );

        let expanded = layout(&doc, source, None, LayoutOptions::new(80));
        assert_eq!(
            model_texts(&expanded),
            vec![
                "• a".to_owned(),
                "• b".to_owned(),
                String::new(),
                "▾ T".to_owned(),
                String::new(),
                "Hidden body.".to_owned(),
                String::new(),
                "• c".to_owned(),
                "• d".to_owned(),
            ],
            "{expanded:?}"
        );
    }

    #[test]
    fn characterization_details_synthetic_label_is_first_unit_at_offset_zero() {
        // An Open with no Summary sibling emits its synthetic label;
        // as the first emitted unit it carries no leading separator,
        // in both collapsed and expanded states.
        let source = "<details>\n</details>\n\nAfter.\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let open_start = doc
            .blocks
            .iter()
            .find(|block| block.details_part == Some(DetailsPart::Open))
            .expect("open block")
            .source
            .start;
        for (collapsed_ids, label) in [(&[][..], "▾ Details"), (&[1][..], "▸ Details")] {
            let mut opts = LayoutOptions::new(80);
            opts.collapsed_details = collapsed_ids.iter().copied().collect();
            let model = layout(&doc, source, None, opts);
            assert_eq!(
                model_texts(&model),
                vec![label.to_owned(), String::new(), "After.".to_owned()],
                "{model:?}"
            );
            assert_eq!(
                semantic_spans(&model.lines[0]),
                vec![(
                    label.to_owned(),
                    vec!["details_summary".to_owned()],
                    None,
                    vec![SourceRange::point(open_start); label.graphemes(true).count()],
                )],
                "{model:?}"
            );
        }
    }

    #[test]
    fn characterization_adjacent_tables_are_two_grid_units() {
        // Consecutive cell blocks with different `table_id`s are two
        // grid units: exactly one blank separator between the grids,
        // and each grid's border graphemes point at its own first
        // cell's source start.
        let source = "| A |\n|---|\n| 1 |\n\n| BB |\n|---|\n| 22 |\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let model = layout(&doc, source, None, LayoutOptions::new(40));
        assert_eq!(
            model_texts(&model),
            vec![
                format!("┌{}┐", "─".repeat(3)),
                "│ A │".to_owned(),
                format!("├{}┤", "─".repeat(3)),
                "│ 1 │".to_owned(),
                format!("└{}┘", "─".repeat(3)),
                String::new(),
                format!("┌{}┐", "─".repeat(4)),
                "│ BB │".to_owned(),
                format!("├{}┤", "─".repeat(4)),
                "│ 22 │".to_owned(),
                format!("└{}┘", "─".repeat(4)),
            ],
            "{model:?}"
        );
        let first_start = doc.blocks[0].source.start;
        let second_start = doc.blocks[2].source.start;
        assert_ne!(first_start, second_start, "fixtures must differ: {doc:?}");
        for (line_index, expected) in [(0usize, first_start), (6, second_start)] {
            let line = &model.lines[line_index];
            for span in &line.spans {
                assert!(
                    span.grapheme_sources
                        .iter()
                        .all(|r| r == SourceRange::point(expected)),
                    "line {line_index} border sources point at {expected:?}: {line:?}"
                );
            }
        }
        assert!(model.images.is_empty(), "{model:?}");
    }

    #[test]
    fn characterization_spanning_grid_wraps_between_paragraphs() {
        // A shrink-to-fit grid is one unit: its wrapped multi-line
        // row stays inside the grid, with the usual single blank
        // separator on each side.
        let source = "Intro\n\n| A | B |\n|---|---|\n| longcelltext | x |\n| y | z |\n\nOutro\n";
        let model = lay(source, None, 14);
        assert_eq!(
            model_texts(&model),
            vec![
                "Intro".to_owned(),
                String::new(),
                format!("┌{}┬{}┐", "─".repeat(8), "─".repeat(3)),
                format!("│ {:<6} │ {:<1} │", "A", "B"),
                format!("├{}┼{}┤", "─".repeat(8), "─".repeat(3)),
                format!("│ {:<6} │ {:<1} │", "longce", "x"),
                format!("│ {:<6} │ {:<1} │", "lltext", ""),
                format!("│ {:<6} │ {:<1} │", "y", "z"),
                format!("└{}┴{}┘", "─".repeat(8), "─".repeat(3)),
                String::new(),
                "Outro".to_owned(),
            ],
            "{model:?}"
        );
        // The wrapped chunk keeps exact source bytes.
        let cell_at = source.find("longcelltext").expect("cell offset");
        let chunk = model.lines[6]
            .spans
            .iter()
            .find(|span| span.text == "lltext")
            .expect("wrapped chunk");
        assert_eq!(chunk.grapheme_sources, byte_ranges(cell_at + 6, "lltext"));
    }

    #[test]
    fn characterization_one_missing_cell_info_falls_back_the_whole_run() {
        // Hand-built run: the first cell carries `TableCellInfo`, the
        // second does not. One cell lacking info puts the *whole
        // run* on the cell-per-line fallback (blank between cells),
        // after which the following paragraph takes the usual
        // separator.
        use tide_document::{TableAlign, TableCellInfo};
        let source = "A B after";
        let make_cell = |start: usize, text: &str, info: Option<TableCellInfo>| {
            let mut block = Block::new(
                BlockKind::TableCell,
                SourceRange {
                    start: ByteOffset(start),
                    end: ByteOffset(start + text.len()),
                },
            );
            block.text = text.to_owned();
            block.grapheme_sources = byte_ranges(start, text);
            block.table_cell = info;
            block
        };
        let info = TableCellInfo {
            header: false,
            align: TableAlign::None,
            column: 0,
            table_id: 0,
            row: 0,
        };
        let mut para = Block::new(
            BlockKind::Paragraph,
            SourceRange {
                start: ByteOffset(4),
                end: ByteOffset(9),
            },
        );
        para.text = "after".to_owned();
        para.grapheme_sources = byte_ranges(4, "after");
        let doc = Document {
            revision: Revision::INITIAL,
            blocks: vec![make_cell(0, "A", Some(info)), make_cell(2, "B", None), para],
        };
        let model = layout(&doc, source, None, LayoutOptions::new(40));
        assert_eq!(
            model_texts(&model),
            vec![
                "A".to_owned(),
                String::new(),
                "B".to_owned(),
                String::new(),
                "after".to_owned(),
            ],
            "{model:?}"
        );
        assert_eq!(
            semantic_spans(&model.lines[0]),
            vec![(
                "A".to_owned(),
                vec!["table".to_owned()],
                None,
                byte_ranges(0, "A"),
            )],
            "{model:?}"
        );
        assert_eq!(
            semantic_spans(&model.lines[4]),
            vec![(
                "after".to_owned(),
                vec!["text".to_owned()],
                None,
                byte_ranges(4, "after"),
            )],
            "{model:?}"
        );
    }

    #[test]
    fn characterization_sole_image_slot_between_list_items() {
        // The image is an emitting non-list unit: separator before
        // its placeholder rows, card slot stamped after that
        // separator, separator again before the next list item (the
        // tight-list state was reset by the image unit).
        let source = "- a\n- b\n\n![alt](img.png)\n\n- c\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let span_source = doc.blocks[2].inlines[0].source;
        let model = layout(&doc, source, None, LayoutOptions::new(40));
        assert_eq!(
            model_texts(&model),
            vec![
                "• a".to_owned(),
                "• b".to_owned(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                "• c".to_owned(),
            ],
            "{model:?}"
        );
        for line in &model.lines[3..6] {
            assert!(line.spans.is_empty(), "placeholder rows: {line:?}");
        }
        assert_eq!(model.images.len(), 1, "{model:?}");
        let slot = &model.images[0];
        assert_eq!(slot.source, span_source);
        assert_eq!(slot.destination, "img.png");
        assert_eq!(slot.alt, "alt");
        assert_eq!(slot.line_start, 3);
        assert_eq!(slot.col_offset, 0);
        assert_eq!((slot.cols, slot.rows), (16, 3));
        assert!(slot.pixels.is_none(), "{slot:?}");
    }

    #[test]
    fn characterization_plain_mode_crlf_rows_keep_raw_byte_offsets() {
        // Plain rows drop the CR from display text but offsets still
        // count the raw bytes, so row 2 starts at byte 3, not 2.
        let model = lay_plain("a\r\nbb\r\nccc", 8, |_| {});
        assert_eq!(
            model_texts(&model),
            vec!["1 a".to_owned(), "2 bb".to_owned(), "3 ccc".to_owned()],
            "{model:?}"
        );
        let second: Vec<SourceRange> = model.lines[1]
            .spans
            .iter()
            .skip(1)
            .flat_map(|span| span.grapheme_sources.iter())
            .collect();
        assert_eq!(second, byte_ranges(3, "bb"), "{model:?}");
        let third: Vec<SourceRange> = model.lines[2]
            .spans
            .iter()
            .skip(1)
            .flat_map(|span| span.grapheme_sources.iter())
            .collect();
        assert_eq!(third, byte_ranges(7, "ccc"), "{model:?}");
    }

    // MIGRATED PIN (Phase A2): this previously asserted the raw
    // `<div>x</div>` HtmlBlock passthrough. Supported HTML now
    // renders structurally, so the div becomes a paragraph holding
    // just `x`; the thematic-break half of the characterization is
    // unchanged.
    #[test]
    fn characterization_thematic_break_and_structured_html_are_single_units() {
        let source = "Before\n\n---\n\n<div>x</div>\n\nAfter\n";
        let doc = parse_doc(source, Revision::INITIAL);
        let model = layout(&doc, source, None, LayoutOptions::new(20));
        assert_eq!(
            model_texts(&model),
            vec![
                "Before".to_owned(),
                String::new(),
                "─".repeat(20),
                String::new(),
                "x".to_owned(),
                String::new(),
                "After".to_owned(),
            ],
            "{model:?}"
        );
        let rule_start = source.find("---").expect("rule offset");
        let rule = &model.lines[2].spans[0];
        assert_eq!(rule.style, "rule");
        assert_eq!(
            rule.grapheme_sources,
            vec![SourceRange::point(ByteOffset(rule_start)); 20],
            "{rule:?}"
        );
        let html_at = source.find('x').expect("html text offset");
        let html = &model.lines[4].spans[0];
        assert_eq!(html.style, "text", "structured div renders as text");
        assert_eq!(html.grapheme_sources, byte_ranges(html_at, "x"));
    }
}
