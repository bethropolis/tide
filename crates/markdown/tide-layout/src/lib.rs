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
}

impl LayoutOptions {
    /// Options for a terminal of the given width (tab width 4).
    #[must_use]
    pub fn new(width: usize) -> Self {
        Self {
            width: width.max(1),
            tab_width: 4,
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
    let width = opts.width.max(1);
    let mut model = RenderModel::new(document.revision, width);
    for (i, block) in document.blocks.iter().enumerate() {
        if i > 0 {
            model.lines.push(Line::new());
        }
        model.lines.extend(block_lines(block, source, cursor, opts));
    }
    model
}

fn block_lines(
    block: &Block,
    source: &str,
    cursor: Option<usize>,
    opts: LayoutOptions,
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
        BlockKind::CodeBlock { fenced, .. } => {
            if inside && *fenced {
                // Reveal the fences too: layout straight from source.
                source_lines(block, source, "source", opts.tab_width)
            } else {
                // Literal code contents, one visual line per source line.
                split_mapped_lines(&block.text, &block.grapheme_sources)
                    .into_iter()
                    .map(|(text, sources)| {
                        let (text, sources) = expand_tabs(&text, &sources, opts.tab_width);
                        Line::with_spans(vec![make_span(text, "code", sources)])
                    })
                    .collect()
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
        offset += chunk.len() + 1; // + the '\n' (or '\r\n' approximation)
        if offset > end {
            offset = end;
        }
    }
    if lines.is_empty() {
        lines.push(Line::new());
    }
    lines
}

/// Splits plain text (with per-grapheme sources) at `'\n'` graphemes.
fn split_mapped_lines(
    text: &str,
    grapheme_sources: &[SourceRange],
) -> Vec<(String, Vec<SourceRange>)> {
    let mut lines: Vec<(String, Vec<SourceRange>)> = Vec::new();
    let mut current = (String::new(), Vec::new());
    for (i, grapheme) in text.graphemes(true).enumerate() {
        if grapheme == "\n" {
            lines.push(std::mem::take(&mut current));
            continue;
        }
        current.0.push_str(grapheme);
        if let Some(source) = grapheme_sources.get(i) {
            current.1.push(*source);
        }
    }
    if !current.0.is_empty() || lines.is_empty() {
        lines.push(current);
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
        if grapheme == " " || grapheme == "\n" || grapheme == "\t" {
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
        let mut buf = CropBuffer::from_text(source);
        let text = buf.text();
        let doc = PulldownParser::new()
            .parse(&text, buf.revision())
            .expect("parse");
        layout(&doc, &text, cursor, LayoutOptions::new(width))
    }

    #[test]
    fn rendered_hides_markup_and_wraps() {
        let model = lay("Hello **brave** new world of markdown", None, 12);
        let texts: Vec<String> = model.lines.iter().map(|l| l.text()).collect();
        assert!(texts.iter().all(|t| !t.contains("**")), "{texts:?}");
        assert!(texts.iter().all(|t| t.chars().count() <= 12), "{texts:?}");
        assert_eq!(texts.concat().contains("brave"), true);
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
    fn revision_is_tagged() {
        let model = lay("# T", None, 10);
        assert_eq!(model.revision, Revision::INITIAL);
    }
}
