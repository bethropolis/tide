//! Rendered (syntax-hidden) layout: word tokenization, greedy
//! wrapping with continuation indents, and pre-splitting over-wide
//! words. Table padding is applied by [`crate::tables`].

use tide_document::{Block, BlockKind, QuoteKind};
use tide_render_model::{Line, Rgb};
use tide_types::{ByteOffset, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

use crate::LayoutOptions;
use crate::inline_style::{grapheme_destination, grapheme_render_styles, task_marker_style};
use crate::spans::{StyledGrapheme, grapheme_width, point_span, spans_from_styled, style_name};
use crate::tables::{TablePad, pad_table_lines};

/// A whitespace-delimited word of plain text with its grapheme sources.
#[derive(Default)]
struct Word {
    text: String,
    width: usize,
    sources: Vec<SourceRange>,
    /// Composed style stack per grapheme, parallel to `sources`.
    styles: Vec<Vec<String>>,
    /// Explicit colours/bold per grapheme (badge pill segments),
    /// parallel to `styles`; `(None, None, false)` everywhere else.
    colours: Vec<(Option<Rgb>, Option<Rgb>, bool)>,
    /// Link/image destination per grapheme, parallel to `sources`.
    destinations: Vec<Option<String>>,
    /// Badge pill word: never pre-split when wider than a line, and
    /// no synthetic joining space is drawn before it (the pill's
    /// own padding separates it). The greedy packer still charges
    /// the usual joining cell in its width accounting, mirroring
    /// the height estimator exactly.
    unbreakable: bool,
    /// Style stack of the single joining space emitted before this
    /// word (the stack of the source whitespace grapheme preceding
    /// it), if any.
    leading_space_styles: Option<Vec<String>>,
    /// Source range of that whitespace grapheme, kept for the joining
    /// space (falling back to a point at this word's first source).
    leading_space_source: Option<SourceRange>,
    /// Destination of that joining space, if the preceding source
    /// whitespace grapheme carried one (e.g. a space inside link
    /// text).
    leading_space_destination: Option<String>,
}

/// One grapheme entering word tokenization, after style resolution
/// and the task-marker glyph collapse.
struct InputGrapheme {
    text: String,
    source: Option<SourceRange>,
    styles: Vec<String>,
    destination: Option<String>,
    /// Explicit colours/bold (badge pill segments); defaults
    /// everywhere else.
    fg: Option<Rgb>,
    bg: Option<Rgb>,
    bold: bool,
    /// Part of a badge pill: whitespace graphemes here are pill
    /// padding, not word separators, and every grapheme maps to
    /// the badge's whole source range.
    badge: bool,
    /// First grapheme of a badge pill: forces a word boundary
    /// before the pill (and between consecutive pills).
    badge_start: bool,
}

/// Blockquote ancestry driving prefix bars: blockquote-paragraph
/// kinds carry it in the kind; every other block uses the stamped
/// `quote_level`/`quote_kind` fields.
fn effective_quote_context(block: &Block) -> (u8, QuoteKind) {
    match &block.kind {
        BlockKind::BlockQuote { level, kind } => (*level, *kind),
        _ => (block.quote_level, block.quote_kind),
    }
}

/// Alert label text for a quote kind (`Plain` has none).
fn alert_label(kind: QuoteKind) -> &'static str {
    match kind {
        QuoteKind::Plain => "",
        QuoteKind::Note => "NOTE",
        QuoteKind::Tip => "TIP",
        QuoteKind::Important => "IMPORTANT",
        QuoteKind::Warning => "WARNING",
        QuoteKind::Caution => "CAUTION",
    }
}

/// Alert label style name for a quote kind.
fn alert_style(kind: QuoteKind) -> &'static str {
    match kind {
        QuoteKind::Plain => "quote_bar",
        QuoteKind::Note => "alert_note",
        QuoteKind::Tip => "alert_tip",
        QuoteKind::Important => "alert_important",
        QuoteKind::Warning => "alert_warning",
        QuoteKind::Caution => "alert_caution",
    }
}

/// List nesting depth for bullet selection: the block's recorded
/// `list_depth`, falling back to the prefix indentation for
/// hand-built items without one.
fn effective_list_depth(block: &Block, raw_prefix: &str) -> u8 {
    if block.list_depth >= 1 {
        return block.list_depth;
    }
    let indent = raw_prefix.len() - raw_prefix.trim_start_matches(' ').len();
    u8::try_from(indent / 2 + 1).unwrap_or(u8::MAX)
}

/// Rendered list prefix: two cells of indent per nesting level beyond
/// the first, then the depth marker.
///
/// Unordered markers become depth bullets (`•`/`–`/`·`) and ordered
/// numeric markers keep their number, trimmed of the raw prefix
/// indentation (which pulldown makes unreliable): the prefix is the
/// source of the *marker*, the depth is the source of the indent.
/// Any trailing space after the marker is preserved.
fn rendered_list_prefix(raw_prefix: &str, depth: u8) -> String {
    let indent = " ".repeat(2 * usize::from(depth.saturating_sub(1)));
    let marker = raw_prefix.trim_start_matches(' ');
    match marker.strip_prefix('-') {
        Some(after) => {
            let bullet = match depth {
                0 | 1 => "•",
                2 => "–",
                _ => "·",
            };
            format!("{indent}{bullet}{after}")
        }
        None => format!("{indent}{marker}"),
    }
}

/// Display width of a prefix segment list.
pub(crate) fn segments_width(segments: &[(String, String)]) -> usize {
    segments
        .iter()
        .map(|(text, _)| text.graphemes(true).map(grapheme_width).sum::<usize>())
        .sum()
}

/// The prefix segments a rendered block's lines carry: quote bars
/// (with an alert label on the first line only) and any list marker,
/// for the first line and for continuation lines, plus the
/// continuation width in cells. Extracted (slice 0) so a future
/// width-only height estimator can share this exact construction
/// instead of re-deriving prefix widths.
pub(crate) struct PrefixSegments {
    pub(crate) first: Vec<(String, String)>,
    pub(crate) continuation: Vec<(String, String)>,
    pub(crate) continuation_width: usize,
}

/// `(first_line_prefix_width, continuation_prefix_width)` in cells
/// for `block` — the width-only view of [`prefix_segments`], shared
/// by [`rendered_lines`] (which derives its widths from the same
/// segment construction) and the height estimator in
/// `crate::height`, so the two cannot drift on quote bars, alert
/// labels, or list markers (windowed-layout §4.1).
pub(crate) fn prefix_widths(block: &Block, suppress_quote_prefix: bool) -> (usize, usize) {
    let prefixes = prefix_segments(block, suppress_quote_prefix);
    prefix_widths_of(&prefixes)
}

/// [`prefix_widths`] for already-built [`PrefixSegments`] (the
/// [`rendered_lines`] path, which needs the segments themselves).
pub(crate) fn prefix_widths_of(prefixes: &PrefixSegments) -> (usize, usize) {
    (segments_width(&prefixes.first), prefixes.continuation_width)
}

pub(crate) fn prefix_segments(block: &Block, suppress_quote_prefix: bool) -> PrefixSegments {
    let (quote_level, quote_kind) = if suppress_quote_prefix {
        (0, QuoteKind::Plain)
    } else {
        effective_quote_context(block)
    };
    let bars = "│ ".repeat(usize::from(quote_level));
    let bars_width = bars.graphemes(true).map(grapheme_width).sum::<usize>();
    let mut first_segments: Vec<(String, String)> = Vec::new();
    let mut cont_segments: Vec<(String, String)> = Vec::new();
    let mut continuation_width = 0usize;
    if quote_level > 0 {
        first_segments.push((bars.clone(), "quote_bar".to_owned()));
        if quote_kind != QuoteKind::Plain {
            first_segments.push((
                alert_label(quote_kind).to_owned(),
                alert_style(quote_kind).to_owned(),
            ));
            first_segments.push((" ".to_owned(), "quote_bar".to_owned()));
        }
        cont_segments.push((bars.clone(), "quote_bar".to_owned()));
        continuation_width = bars_width;
    }
    if let BlockKind::ListItem { prefix: raw_prefix } = &block.kind {
        let depth = effective_list_depth(block, raw_prefix);
        let rendered_prefix = rendered_list_prefix(raw_prefix, depth);
        let marker_width: usize = rendered_prefix
            .trim_start_matches(' ')
            .graphemes(true)
            .map(grapheme_width)
            .sum();
        // Unordered bullets carry a per-depth style (`list_marker_1`
        // / `_2` / `_3`, clamped exactly like the glyph in
        // `rendered_list_prefix`); ordered numeric prefixes keep the
        // single `"list_marker"` style — the style ladder is for
        // bullets only.
        let marker_style = if raw_prefix.trim_start_matches(' ').starts_with('-') {
            match depth {
                0 | 1 => "list_marker_1",
                2 => "list_marker_2",
                _ => "list_marker_3",
            }
        } else {
            "list_marker"
        };
        first_segments.push((rendered_prefix.clone(), marker_style.to_owned()));
        // Continuation-line indent: derived from `list_depth` (two
        // cells per nesting level beyond the first, plus the marker
        // width) rather than by measuring the prefix string's
        // indentation. For pulldown-built prefixes this is exactly
        // the old prefix-measured indent; blocks without a recorded
        // depth keep the measured prefix width.
        let list_continuation = if block.list_depth >= 1 {
            2 * usize::from(block.list_depth - 1) + marker_width
        } else {
            rendered_prefix.graphemes(true).map(grapheme_width).sum()
        };
        if list_continuation > 0 {
            cont_segments.push((" ".repeat(list_continuation), marker_style.to_owned()));
        }
        continuation_width += list_continuation;
    }
    PrefixSegments {
        first: first_segments,
        continuation: cont_segments,
        continuation_width,
    }
}

/// Leading alignment pad for one rendered line: `Center` splits
/// the slack with the smaller half on the left (the table-cell
/// convention), `Right` pads the whole slack on the left, `Left`
/// pads nothing. The pad span is *sourceless* (zero grapheme
/// sources), exactly like the content `left_padding` span added
/// by `finish_unit_lines` (2c): hit-testing accounts for its cells
/// and lands on real graphemes by their sources, and the app's
/// pointer path resolves a click inside the pad to the line's
/// first source byte. `width` is the content width (the width
/// `rendered_lines` wrapped at).
pub(crate) fn apply_block_align(
    lines: &mut [Line],
    align: tide_document::BlockAlign,
    width: usize,
    style: &str,
) {
    if align == tide_document::BlockAlign::Left {
        return;
    }
    for line in lines.iter_mut() {
        let line_width: usize = line.text().graphemes(true).map(grapheme_width).sum();
        let slack = width.saturating_sub(line_width);
        let left = match align {
            tide_document::BlockAlign::Center => slack / 2,
            tide_document::BlockAlign::Right => slack,
            tide_document::BlockAlign::Left => 0,
        };
        if left > 0 {
            line.spans.insert(
                0,
                crate::spans::make_span(" ".repeat(left), style, Vec::new()),
            );
        }
    }
}

pub(crate) fn rendered_lines(
    block: &Block,
    opts: &LayoutOptions,
    table_column_width: Option<usize>,
    suppress_quote_prefix: bool,
) -> Vec<Line> {
    // `<picture>` spans resolve here (theme choice by scheme) so
    // every rendered path — including table cells — sees plain
    // Badge/Image spans.
    let resolved = crate::badge::resolve_pictures(
        block,
        opts.color_scheme,
        crate::badge::endpoint_host(opts.badge_resolver.as_deref()),
    );
    let block = resolved.as_ref();
    let width = opts.width.max(1);
    // Base body style: headings keep headingN even inside a quote,
    // blockquote paragraphs stay "blockquote", list bodies are plain
    // text, table cells are "table" (header graphemes append
    // "table_header" in `grapheme_render_styles`).
    let body_style_owned = style_name(&block.kind);
    let body_style = body_style_owned.as_str();
    // Fallback style for synthetic spans (empty lines, table padding)
    // where the old single-style code used the header style itself.
    let fallback_style: &str = if block.table_cell.is_some_and(|info| info.header) {
        "table_header"
    } else {
        body_style
    };
    let task_style = task_marker_style(block);
    let table_pad = table_column_width.map(|width| TablePad {
        width,
        align: block.table_cell.map(|info| info.align).unwrap_or_default(),
    });

    // Prefix segments (text, style) for the first line and for
    // continuation lines. Quote bars lead whenever the block is
    // quoted (blockquote paragraphs and any stamped block); alerts
    // add their label to the first line only. List markers follow
    // the bars. Headings have no marker prefix.
    // Table-grid cells suppress the quote prefix (and any alert
    // label): the grid draws the quote bars itself, once, outside
    // the bordered table, so wrapping at the column width must not
    // also reserve cells for per-cell bars.
    let prefixes = prefix_segments(block, suppress_quote_prefix);
    let (prefix_width, continuation_width) = prefix_widths_of(&prefixes);
    let first_segments = prefixes.first;
    let cont_segments = prefixes.continuation;
    // Full content width available to a word on its own line; also
    // the badge pill width budget (render_badge shrinks to fit).
    let avail_full = width
        .saturating_sub(prefix_width.max(continuation_width))
        .max(1);

    // Tokenize into words with their per-grapheme sources, styles,
    // and destinations. Styles and destinations are resolved per
    // original grapheme first; a task item's `[x]`/`[ ]` marker then
    // collapses to the single `☑`/`☐` grapheme (source of `[`),
    // dropping the middle graphemes while the following space keeps
    // its source — all before wrapping, so wrapping and hit-testing
    // see exactly the rendered grapheme vector.
    let mut input: Vec<InputGrapheme> = block
        .text
        .graphemes(true)
        .enumerate()
        .map(|(i, grapheme)| {
            let source = block.grapheme_sources.get(i).copied();
            InputGrapheme {
                text: grapheme.to_owned(),
                styles: grapheme_render_styles(block, i, grapheme, source, body_style, task_style),
                destination: grapheme_destination(block, source),
                source,
                fg: None,
                bg: None,
                bold: false,
                badge: false,
                badge_start: false,
            }
        })
        .collect();
    if task_style.is_some() && input.len() >= 3 {
        let glyph = match block.task {
            Some(tide_document::TaskState::Checked) => "☑",
            Some(tide_document::TaskState::Unchecked) => "☐",
            None => unreachable!("task style implies a task state"),
        };
        input[0].text = glyph.to_owned();
        input.drain(1..3);
    }

    // Badge pills: each `Badge` inline's alt-text graphemes are
    // replaced by the pill's segment graphemes (every one mapping
    // to the badge's whole source range), inserted at the first
    // covered grapheme — or at the span's position for an
    // empty-alt badge. Unresolvable badges (no key, or a key that
    // does not parse and is unknown to the resolver) keep their
    // alt-text graphemes untouched. Placements are computed
    // against the post-task-collapse sequence the tokenizer below
    // consumes, shared with the height estimator via
    // `crate::badge::placements`.
    if block
        .inlines
        .iter()
        .any(|span| span.kind == tide_document::InlineKind::Badge)
    {
        let sources: Vec<Option<SourceRange>> = input.iter().map(|entry| entry.source).collect();
        let placements = crate::badge::placements(block, &sources);
        let resolver = opts.badge_resolver.as_deref();
        let mut pills_at: std::collections::HashMap<usize, Vec<Vec<InputGrapheme>>> =
            std::collections::HashMap::new();
        let mut covered: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for placement in &placements {
            let span = &block.inlines[placement.span_index];
            let Some(segments) = crate::badge::segments_for(resolver, span, avail_full) else {
                continue;
            };
            covered.extend(placement.covered.iter().copied());
            let mut pill: Vec<InputGrapheme> = Vec::new();
            let mut styles = vec![body_style.to_owned(), "badge".to_owned()];
            if span.destination.is_some() {
                styles.push("link".to_owned());
            }
            let mut first = true;
            for segment in &segments {
                for grapheme in segment.text.graphemes(true) {
                    pill.push(InputGrapheme {
                        text: grapheme.to_owned(),
                        source: Some(span.source),
                        styles: styles.clone(),
                        destination: span.destination.clone(),
                        fg: Some(segment.fg),
                        bg: Some(segment.bg),
                        bold: segment.bold,
                        badge: true,
                        badge_start: first,
                    });
                    first = false;
                }
            }
            pills_at.entry(placement.at).or_default().push(pill);
        }
        if !pills_at.is_empty() {
            let mut expanded: Vec<InputGrapheme> = Vec::with_capacity(input.len());
            for (index, entry) in input.into_iter().enumerate() {
                if let Some(pills) = pills_at.remove(&index) {
                    for pill in pills {
                        expanded.extend(pill);
                    }
                }
                if !covered.contains(&index) {
                    expanded.push(entry);
                }
            }
            // Pills inserted at the very end (empty-alt badge after
            // the last grapheme): any remaining entries are keyed
            // at or past the original length, in placement order.
            let mut tail: Vec<(usize, Vec<Vec<InputGrapheme>>)> = pills_at.into_iter().collect();
            tail.sort_by_key(|(at, _)| *at);
            for (_, pills) in tail {
                for pill in pills {
                    expanded.extend(pill);
                }
            }
            input = expanded;
        }
    }

    // Whitespace graphemes are dropped (words are rejoined with single
    // spaces), but the first whitespace grapheme after a word keeps
    // its styles/source/destination as the joining space's, so a
    // styled run crossing a space (link text, the task marker) stays
    // styled across the rejoined space.
    let mut words: Vec<Word> = Vec::new();
    let mut current = Word::default();
    let mut pending_sep_styles: Option<Vec<String>> = None;
    let mut pending_sep_source: Option<SourceRange> = None;
    let mut pending_sep_destination: Option<Option<String>> = None;
    let mut current_leading_styles: Option<Vec<String>> = None;
    let mut current_leading_source: Option<SourceRange> = None;
    let mut current_leading_destination: Option<String> = None;
    // Whether `current` is a badge pill word: a pill is a word
    // boundary on both sides (before its first grapheme and before
    // the first prose grapheme after it), and its internal padding
    // spaces are content, not separators.
    let mut current_is_badge = false;
    for entry in input {
        if !entry.badge && matches!(entry.text.as_str(), " " | "\n" | "\r\n" | "\r" | "\t") {
            if !current.text.is_empty() {
                current.leading_space_styles = current_leading_styles.take();
                current.leading_space_source = current_leading_source.take();
                current.leading_space_destination = current_leading_destination.take();
                words.push(std::mem::take(&mut current));
                current_is_badge = false;
                pending_sep_styles = Some(entry.styles);
                pending_sep_source = entry.source;
                pending_sep_destination = Some(entry.destination);
            }
            continue;
        }
        if !current.text.is_empty() && (entry.badge_start || (!entry.badge && current_is_badge)) {
            current.leading_space_styles = current_leading_styles.take();
            current.leading_space_source = current_leading_source.take();
            current.leading_space_destination = current_leading_destination.take();
            words.push(std::mem::take(&mut current));
            current_is_badge = false;
        }
        if current.text.is_empty() {
            current_leading_styles = pending_sep_styles.take();
            current_leading_source = pending_sep_source.take();
            current_leading_destination = pending_sep_destination.take().flatten();
            current_is_badge = entry.badge;
        }
        if entry.badge {
            current.unbreakable = true;
        }
        current.width += grapheme_width(&entry.text);
        current.text.push_str(&entry.text);
        current.styles.push(entry.styles);
        current.destinations.push(entry.destination);
        current.colours.push((entry.fg, entry.bg, entry.bold));
        if let Some(source) = entry.source {
            current.sources.push(source);
        }
    }
    if !current.text.is_empty() {
        current.leading_space_styles = current_leading_styles.take();
        current.leading_space_source = current_leading_source.take();
        current.leading_space_destination = current_leading_destination.take();
        words.push(current);
    }

    if words.is_empty() {
        let mut spans: Vec<_> = first_segments
            .iter()
            .filter(|(text, _)| !text.is_empty())
            .map(|(text, style)| point_span(text, style, block.source.start))
            .collect();
        if spans.is_empty() {
            spans.push(point_span("", fallback_style, block.source.start));
        }
        let lines = vec![Line::with_spans(spans)];
        return match table_pad {
            Some(pad) => pad_table_lines(lines, block, pad, fallback_style, width),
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
                 first_segments: &[(String, String)],
                 cont_segments: &[(String, String)],
                 fallback_style: &str,
                 tab_width: usize| {
        let mut spans = Vec::new();
        let segments = if first { first_segments } else { cont_segments };
        for (text, style) in segments {
            if !text.is_empty() {
                spans.push(point_span(text, style, block_start));
            }
        }
        // Group consecutive graphemes of equal style stack (and
        // destination); for unstyled body text this reproduces the
        // previous single body span exactly (same text, same
        // per-grapheme sources, same synthetic joining spaces — now
        // carrying the whitespace grapheme's own source when known).
        let mut styled: Vec<StyledGrapheme> = Vec::new();
        for (i, word) in line_words.iter().enumerate() {
            // No synthetic joining space before a badge pill: its
            // own padding separates it (the packer still charged
            // the joining cell above — see `Word::unbreakable`).
            if i > 0 && !word.unbreakable {
                let at = word.sources.first().map_or(block_start, |s| s.start);
                styled.push(StyledGrapheme {
                    text: " ".to_owned(),
                    styles: word
                        .leading_space_styles
                        .clone()
                        .unwrap_or_else(|| vec![fallback_style.to_owned()]),
                    source: word.leading_space_source.unwrap_or(SourceRange::point(at)),
                    destination: word.leading_space_destination.clone(),
                    fg: None,
                    bg: None,
                    bold: false,
                });
            }
            for (gi, grapheme) in word.text.graphemes(true).enumerate() {
                let (fg, bg, bold) = word.colours.get(gi).copied().unwrap_or((None, None, false));
                styled.push(StyledGrapheme {
                    text: grapheme.to_owned(),
                    styles: word
                        .styles
                        .get(gi)
                        .cloned()
                        .unwrap_or_else(|| vec![fallback_style.to_owned()]),
                    source: word
                        .sources
                        .get(gi)
                        .copied()
                        .unwrap_or(SourceRange::point(block_start)),
                    destination: word.destinations.get(gi).cloned().unwrap_or(None),
                    fg,
                    bg,
                    bold,
                });
            }
        }
        spans.extend(spans_from_styled(styled, tab_width, fallback_style));
        lines.push(Line::with_spans(spans));
    };

    // Pre-split words wider than a full line into grapheme chunks so the
    // greedy pass below never needs hard-wrapping mid-line. Badge
    // pills are exempt: `render_badge` already shrank them to the
    // budget, and a pill must never split across lines.
    let mut chunks: Vec<Word> = Vec::new();
    for word in words {
        if word.width <= avail_full || word.unbreakable {
            chunks.push(word);
            continue;
        }
        let graphemes: Vec<&str> = word.text.graphemes(true).collect();
        // Only the first chunk carries the word's joining-space
        // styles, source, and destination.
        let mut chunk = Word {
            leading_space_styles: word.leading_space_styles.clone(),
            leading_space_source: word.leading_space_source,
            leading_space_destination: word.leading_space_destination.clone(),
            ..Default::default()
        };
        for (i, grapheme) in graphemes.iter().enumerate() {
            let gw = grapheme_width(grapheme);
            if chunk.width + gw > avail_full && !chunk.text.is_empty() {
                chunk.leading_space_styles = None;
                chunk.leading_space_source = None;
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
            chunk
                .colours
                .push(word.colours.get(i).copied().unwrap_or((None, None, false)));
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
                &first_segments,
                &cont_segments,
                fallback_style,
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
        &first_segments,
        &cont_segments,
        fallback_style,
        opts.tab_width,
    );
    let mut lines = match table_pad {
        Some(pad) => pad_table_lines(lines, block, pad, fallback_style, width),
        None => lines,
    };
    // Block alignment (HTML `align`): centre/right-pad each line
    // within the content width. Table cells are always Left here
    // (column alignment is applied by the table grid), and the
    // wordless early return above has no content to align.
    apply_block_align(&mut lines, block.align, width, fallback_style);
    lines
}
