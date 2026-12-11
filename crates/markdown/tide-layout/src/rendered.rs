//! Rendered (syntax-hidden) layout: word tokenization, greedy
//! wrapping with continuation indents, and pre-splitting over-wide
//! words. Table padding is applied by [`crate::tables`].

use tide_document::{Block, BlockKind};
use tide_render_model::Line;
use tide_types::{ByteOffset, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

use crate::LayoutOptions;
use crate::inline_style::{grapheme_destination, grapheme_render_style, task_marker_style};
use crate::spans::{StyledGrapheme, grapheme_width, point_span, spans_from_styled, style_name};
use crate::tables::{TablePad, pad_table_lines};

/// A whitespace-delimited word of plain text with its grapheme sources.
#[derive(Default)]
struct Word {
    text: String,
    width: usize,
    sources: Vec<SourceRange>,
    /// Render style per grapheme, parallel to `sources`.
    styles: Vec<String>,
    /// Link/image destination per grapheme, parallel to `sources`.
    destinations: Vec<Option<String>>,
    /// Style of the single joining space emitted before this word (the
    /// style of the source whitespace grapheme preceding it), if any.
    leading_space_style: Option<String>,
    /// Destination of that joining space, if the preceding source
    /// whitespace grapheme carried one (e.g. a space inside link
    /// text).
    leading_space_destination: Option<String>,
}

pub(crate) fn rendered_lines(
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
    let mut pending_sep_destination: Option<Option<String>> = None;
    let mut current_leading: Option<String> = None;
    let mut current_leading_destination: Option<String> = None;
    for (i, grapheme) in block.text.graphemes(true).enumerate() {
        let source = block.grapheme_sources.get(i).copied();
        let grapheme_style =
            grapheme_render_style(block, i, grapheme, source, body_style, task_style);
        let grapheme_destination = grapheme_destination(block, source);
        if grapheme == " "
            || grapheme == "\n"
            || grapheme == "\r\n"
            || grapheme == "\r"
            || grapheme == "\t"
        {
            if !current.text.is_empty() {
                current.leading_space_style = current_leading.take();
                current.leading_space_destination = current_leading_destination.take();
                words.push(std::mem::take(&mut current));
                pending_sep_style = Some(grapheme_style);
                pending_sep_destination = Some(grapheme_destination);
            }
            continue;
        }
        if current.text.is_empty() {
            current_leading = pending_sep_style.take();
            current_leading_destination = pending_sep_destination.take().flatten();
        }
        current.width += grapheme_width(grapheme);
        current.text.push_str(grapheme);
        current.styles.push(grapheme_style);
        current.destinations.push(grapheme_destination);
        if let Some(source) = source {
            current.sources.push(source);
        }
    }
    if !current.text.is_empty() {
        current.leading_space_style = current_leading.take();
        current.leading_space_destination = current_leading_destination.take();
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
                 block_start: ByteOffset,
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
                    destination: word.leading_space_destination.clone(),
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
                    destination: word.destinations.get(gi).cloned().unwrap_or(None),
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
        // Only the first chunk carries the word's joining-space style
        // and destination.
        let mut chunk = Word {
            leading_space_style: word.leading_space_style.clone(),
            leading_space_destination: word.leading_space_destination.clone(),
            ..Default::default()
        };
        for (i, grapheme) in graphemes.iter().enumerate() {
            let gw = grapheme_width(grapheme);
            if chunk.width + gw > avail_full && !chunk.text.is_empty() {
                chunk.leading_space_style = None;
                chunk.leading_space_destination = None;
                chunks.push(std::mem::take(&mut chunk));
            }
            chunk.width += gw;
            chunk.text.push_str(grapheme);
            if let Some(style) = word.styles.get(i) {
                chunk.styles.push(style.clone());
            }
            if let Some(destination) = word.destinations.get(i) {
                chunk.destinations.push(destination.clone());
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
