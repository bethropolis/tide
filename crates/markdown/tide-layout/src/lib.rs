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

use tide_document::{Block, BlockKind, Document};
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
    for (i, block) in document.blocks.iter().enumerate() {
        if i > 0 {
            model.lines.push(Line::new());
        }
        let mut lines = block_lines(block, source, cursor, opts, highlighter);
        if let Some(selection) = opts.selection {
            for line in &mut lines {
                apply_selection(line, selection);
            }
        }
        model.lines.extend(lines);
    }
    model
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
        _ => rendered_lines(block, opts),
    }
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
}

fn rendered_lines(block: &Block, opts: LayoutOptions) -> Vec<Line> {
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
    let body_style = if matches!(block.kind, BlockKind::ListItem { .. }) {
        "text"
    } else {
        &style
    };
    let prefix_width: usize = prefix.graphemes(true).map(grapheme_width).sum();

    // Tokenize into words with their per-grapheme sources.
    let mut words: Vec<Word> = Vec::new();
    let mut current = Word {
        text: String::new(),
        width: 0,
        sources: Vec::new(),
    };
    for (i, grapheme) in block.text.graphemes(true).enumerate() {
        if grapheme == " "
            || grapheme == "\n"
            || grapheme == "\r\n"
            || grapheme == "\r"
            || grapheme == "\t"
        {
            if !current.text.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.width += grapheme_width(grapheme);
        current.text.push_str(grapheme);
        if let Some(source) = block.grapheme_sources.get(i) {
            current.sources.push(*source);
        }
    }
    if !current.text.is_empty() {
        words.push(current);
    }

    if words.is_empty() {
        return vec![Line::with_spans(vec![point_span(
            &prefix,
            &style,
            block.source.start,
        )])];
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
                 prefix_width: usize| {
        let mut spans = Vec::new();
        if first {
            if !prefix.is_empty() {
                spans.push(point_span(prefix, style, block_start));
            }
        } else if prefix_width > 0 {
            spans.push(point_span(&" ".repeat(prefix_width), style, block_start));
        }
        let mut text = String::new();
        let mut sources: Vec<SourceRange> = Vec::new();
        for (i, word) in line_words.iter().enumerate() {
            if i > 0 {
                text.push(' ');
                let at = word.sources.first().map_or(block_start, |s| s.start);
                sources.push(SourceRange::point(at));
            }
            text.push_str(&word.text);
            sources.extend(word.sources.iter().copied());
        }
        spans.push(make_span(text, body_style, sources));
        lines.push(Line::with_spans(spans));
    };

    // Pre-split words wider than a full line into grapheme chunks so the
    // greedy pass below never needs hard-wrapping mid-line.
    let avail_full = width.saturating_sub(prefix_width).max(1);
    let mut chunks: Vec<Word> = Vec::new();
    for word in words {
        if word.width <= avail_full {
            chunks.push(word);
            continue;
        }
        let graphemes: Vec<&str> = word.text.graphemes(true).collect();
        let mut chunk = Word {
            text: String::new(),
            width: 0,
            sources: Vec::new(),
        };
        for (i, grapheme) in graphemes.iter().enumerate() {
            let gw = grapheme_width(grapheme);
            if chunk.width + gw > avail_full && !chunk.text.is_empty() {
                chunks.push(std::mem::take(&mut chunk));
            }
            chunk.width += gw;
            chunk.text.push_str(grapheme);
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
                prefix_width,
            );
            first_line = false;
            line_words.clear();
            line_width = prefix_width;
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
        prefix_width,
    );
    lines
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

    #[test]
    fn revision_is_tagged() {
        let model = lay("# T", None, 10);
        assert_eq!(model.revision, Revision::INITIAL);
    }
}
