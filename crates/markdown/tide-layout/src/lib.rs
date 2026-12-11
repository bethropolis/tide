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

mod cache;
mod inline_style;
mod rendered;
mod selection;
mod source_lines;
mod spans;
mod tables;

pub use cache::{CacheStats, DEFAULT_LAYOUT_CACHE_CAPACITY, LayoutCache};

use tide_document::{Block, BlockKind, Document};
use tide_render_model::{Line, RenderModel, Span};
use tide_syntax_api::SyntaxHighlighter;
use tide_types::{ByteOffset, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

use rendered::rendered_lines;
use selection::apply_selection;
use source_lines::{code_card_lines, code_lines, revealed_code_lines, source_lines};
use spans::style_name;
use tables::{is_table_cell, table_column_widths, table_grid_lines};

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
    /// Whether the block containing the cursor is laid out from its
    /// raw source (syntax revealed). `false` (the default) renders
    /// every block in rendered form regardless of cursor position;
    /// the app sets this from its mode (Insert reveals, Normal does
    /// not). Code-block contents and HTML blocks stay literal
    /// either way: revealed fenced-code *fences* are gated by this
    /// flag, code contents and HTML source are not.
    pub reveal_active_block: bool,
}

impl LayoutOptions {
    /// Options for a terminal of the given width (tab width 4, no
    /// selection, no source reveal).
    #[must_use]
    pub fn new(width: usize) -> Self {
        Self {
            width: width.max(1),
            tab_width: 4,
            selection: None,
            reveal_active_block: false,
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
    let table_widths = table_column_widths(document, opts.tab_width);
    // Lay out block by block, consuming each consecutive table-cell
    // run as bordered grids (one per `table_id` segment) instead of
    // one block per cell. The blank separator precedes every layout
    // unit except the first — inside a grid there are no blanks, and
    // a table is followed by exactly the usual separator before the
    // next block. Runs whose cells lack `TableCellInfo`, and grids
    // that do not fit even at minimum column width, degrade to the
    // legacy cell-per-line rendering for their segment.
    let mut index = 0;
    let mut first_unit = true;
    while index < document.blocks.len() {
        let (mut lines, next_index) = if is_table_cell(&document.blocks[index]) {
            let mut run_end = index + 1;
            while run_end < document.blocks.len() && is_table_cell(&document.blocks[run_end]) {
                run_end += 1;
            }
            if document.blocks[index..run_end]
                .iter()
                .any(|block| block.table_cell.is_none())
            {
                (
                    fallback_cell_lines(
                        document,
                        index,
                        run_end,
                        source,
                        cursor,
                        opts,
                        highlighter,
                        &table_widths,
                    ),
                    run_end,
                )
            } else {
                let table_id = document.blocks[index]
                    .table_cell
                    .expect("checked above")
                    .table_id;
                let mut segment_end = index + 1;
                while segment_end < run_end
                    && document.blocks[segment_end]
                        .table_cell
                        .is_some_and(|info| info.table_id == table_id)
                {
                    segment_end += 1;
                }
                let segment: Vec<&Block> = document.blocks[index..segment_end].iter().collect();
                match table_grid_lines(&segment, source, cursor, opts) {
                    Some(lines) => (lines, segment_end),
                    None => (
                        fallback_cell_lines(
                            document,
                            index,
                            segment_end,
                            source,
                            cursor,
                            opts,
                            highlighter,
                            &table_widths,
                        ),
                        segment_end,
                    ),
                }
            }
        } else {
            (
                block_lines(
                    &document.blocks[index],
                    source,
                    cursor,
                    opts,
                    highlighter,
                    table_widths[index],
                ),
                index + 1,
            )
        };
        if !first_unit {
            model.lines.push(Line::new());
        }
        first_unit = false;
        if let Some(selection) = opts.selection {
            for line in &mut lines {
                apply_selection(line, selection);
            }
        }
        model.lines.extend(lines);
        index = next_index;
    }
    model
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
    opts: LayoutOptions,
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
                .any(|t| t.trim_end().starts_with("│ let x = 1;")),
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
                .any(|t| t.trim_end().starts_with("│ fn main() {}")),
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
        let first_source = model.lines[1].spans[0].grapheme_sources[0];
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
                .any(|t| t.trim_end().starts_with("│ let x = 1;")),
            "{texts:?}"
        );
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
            start: ByteOffset(brave),
            end: ByteOffset(brave + "brave".len()),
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
    fn cache_reveal_flag_change_misses() {
        // The cache key includes `reveal_active_block`: flipping it
        // (same cursor, same everything else) must recompute, not
        // serve the rendered model for a revealed request.
        let source = "Hello **brave** world";
        let doc = parse_doc(source, Revision::INITIAL);
        let base = LayoutOptions::new(40);
        let mut cache = LayoutCache::new();

        let rendered = cached_model(&mut cache, &doc, source, Some(8), base, None, 0);
        assert_counters(&cache, 0, 1, 1);
        let joined = rendered
            .lines
            .iter()
            .map(|line| line.text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!joined.contains("**"), "rendered: {joined:?}");
        let _ = cached_model(&mut cache, &doc, source, Some(8), base, None, 0);
        assert_counters(&cache, 1, 1, 1);

        let mut revealed_opts = base;
        revealed_opts.reveal_active_block = true;
        let revealed = cached_model(&mut cache, &doc, source, Some(8), revealed_opts, None, 0);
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
        // marker collapses to a single checkbox grapheme.
        assert_eq!(
            texts,
            vec![
                "• ☑ done".to_owned(),
                String::new(),
                "• ☐ todo".to_owned(),
                String::new(),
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
        let bracket_range = checked[0].grapheme_sources[0];
        assert_eq!(&source[bracket_range.to_std_range()], "[");
        let space_at = source.find("] ").expect("marker end") + 1;
        assert_eq!(checked[0].grapheme_sources[1].start, ByteOffset(space_at));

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
                    .all(|range| *range == SourceRange::point(first_start)),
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
        // Depth-1 continuation is the marker width (2), depth-2 is the
        // marker plus one nesting level (4) — exactly the pre-existing
        // prefix-measured indents for this fixture.
        assert_eq!(
            texts,
            vec![
                "• aaaa".to_owned(),
                "  bbbb".to_owned(),
                "  cccc".to_owned(),
                String::new(),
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
        // border span, before `code_bg` padding), every space
        // keeping the tab's own source range.
        for (tab_width, expected) in [(1_usize, " let x;"), (8, "        let x;")] {
            let model = lay_with_tab(source, None, 40, tab_width);
            let line = model
                .lines
                .iter()
                .find(|l| l.text().trim_end().ends_with(expected))
                .unwrap_or_else(|| panic!("tab_width {tab_width}: {model:?}"));
            assert_eq!(line.spans[0].text, "│ ", "tab_width {tab_width}: {line:?}");
            assert_eq!(line.spans[0].style, "code_border");
            let code_span = &line.spans[1];
            assert_eq!(code_span.text, expected, "tab_width {tab_width}: {line:?}");
            assert_eq!(code_span.grapheme_sources.len(), expected.len());
            assert_eq!(
                code_span.styles,
                vec!["code_bg".to_owned(), "code".to_owned()],
                "tab_width {tab_width}: {line:?}"
            );
            for source_range in &code_span.grapheme_sources[..tab_width] {
                assert_eq!(
                    *source_range, tab_range,
                    "expanded spaces keep the tab source"
                );
            }
            let let_at = source.find("let").expect("let offset");
            assert_eq!(
                code_span.grapheme_sources[tab_width],
                SourceRange {
                    start: ByteOffset(let_at),
                    end: ByteOffset(let_at + 1)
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
                start: ByteOffset(let_start),
                end: ByteOffset(let_start + 1)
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
                start: ByteOffset(closing),
                end: ByteOffset(closing + 1)
            }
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

        let model = lay("3. three\n4. four\n", None, 80);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert!(texts.iter().any(|t| t == "3. three"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "4. four"), "{texts:?}");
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
        assert_eq!(body.spans[1].text, "fn main() {}");
        assert_eq!(
            body.spans[1].styles,
            vec!["code_bg".to_owned(), "code".to_owned()]
        );
        assert_eq!(body.spans[2].style, "code_bg", "padding span: {body:?}");
        let line_end = source.find("fn main").expect("code") + "fn main() {}".len();
        assert!(
            body.spans[2]
                .grapheme_sources
                .iter()
                .all(|range| *range == SourceRange::point(ByteOffset(line_end))),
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

        // Source-map invariant holds on every card line.
        for line in &model.lines {
            let sources: usize = line.spans.iter().map(|s| s.grapheme_sources.len()).sum();
            assert_eq!(sources, line.text().graphemes(true).count(), "{line:?}");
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
            model.lines[1].text().trim_end().starts_with("│ let x = 1;"),
            "{:?}",
            model.lines[1]
        );

        // Below width 8 the card degrades to plain code lines.
        let model = lay("```rust\nlet x = 1;\n```", None, 7);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert_eq!(texts, vec!["let x = 1;".to_owned()], "{texts:?}");
        let code = spans_with_style(&model, "code");
        assert_eq!(code.len(), 1, "model: {model:?}");
        assert_eq!(code[0].styles, vec!["code".to_owned()]);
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
            .flat_map(|s| s.grapheme_sources.iter().copied())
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
            .flat_map(|s| s.grapheme_sources.iter().copied())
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
}
