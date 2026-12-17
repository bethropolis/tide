//! Zed-style diff view: lays a [`ParsedDiff`] out as a [`RenderModel`]
//! of washed rows — per-file header bars, hunk separators, line-number
//! gutters, red/green row washes with stronger changed-word spans, and
//! syntax colours on top. Wide panes show **side-by-side** columns,
//! narrow ones a **unified** list.
//!
//! The model is *sourceless* on purpose: rows pair lines from different
//! places in the diff text, so there is no monotonic source mapping for
//! the cursor/hit-test machinery. Diff tabs are scroll-only (see
//! `App::handle_diff_key`); the buffer stays the source of truth and
//! the model is rebuilt from it on revision/width changes.

use std::sync::Arc;

use tide_buffer_api::TextBuffer;
use tide_markdown_api::MarkdownParser;
use tide_render_model::{Line, RenderModel, Span};
use tide_syntax_api::{SyntaxHighlighter, style as syn};
use tide_terminal_api::{KeyCode, KeyEvent};
use tide_theme::style_name as sn;
use tide_types::Revision;
use tide_vcs_api::{
    DiffFile, DiffHunk, DiffLine, FileStatus, LineKind, ParsedDiff, parse_unified_diff,
};

use crate::App;
use crate::types::{Action, AppError, FileKind};

/// Body widths at or above this use side-by-side columns.
pub(crate) const SIDE_BY_SIDE_MIN_WIDTH: usize = 120;
/// Above this many diff lines syntax highlighting is skipped (cost cap).
const HIGHLIGHT_LINE_CAP: usize = 20_000;

/// A laid-out diff.
pub(crate) struct DiffLayout {
    pub(crate) model: RenderModel,
    /// First model line of each file's header (for `]` / `[`).
    pub(crate) file_starts: Vec<usize>,
}

/// One displayed character with its colours.
#[derive(Clone)]
struct Cell {
    ch: char,
    width: usize,
    syntax: Option<&'static str>,
    word: bool,
}

fn char_width(ch: char) -> usize {
    let mut buffer = [0_u8; 4];
    tide_text::display_width(ch.encode_utf8(&mut buffer))
}

/// Per-line syntax runs `(start_byte, end_byte, style)` of `lines`
/// highlighted together as one snippet.
fn line_styles(
    syntax: Option<&dyn SyntaxHighlighter>,
    hint: Option<&str>,
    lines: &[&str],
) -> Vec<Vec<(usize, usize, &'static str)>> {
    let mut out = vec![Vec::new(); lines.len()];
    let Some(syntax) = syntax else {
        return out;
    };
    let joined = lines.join("\n");
    // (start of line in `joined`) per line.
    let mut starts = Vec::with_capacity(lines.len());
    let mut at = 0;
    for line in lines {
        starts.push(at);
        at += line.len() + 1;
    }
    for span in syntax.highlight(&joined, hint).iter() {
        let Some(name) = syn::ALL.iter().find(|name| **name == span.style) else {
            continue;
        };
        let (start, end) = (span.range.start.get(), span.range.end.get());
        // The first line starting at or before `start`.
        let first = starts.partition_point(|s| *s <= start).saturating_sub(1);
        for (index, line_start) in starts.iter().enumerate().skip(first) {
            if *line_start >= end {
                break;
            }
            let line_end = line_start + lines[index].len();
            let (from, to) = (start.max(*line_start), end.min(line_end));
            if from < to {
                out[index].push((from - line_start, to - line_start, *name));
            }
        }
    }
    out
}

/// Characters of `text` (tabs expanded) coloured by `styles`.
fn cells_for(text: &str, tab_width: usize, styles: &[(usize, usize, &'static str)]) -> Vec<Cell> {
    let mut cells = Vec::with_capacity(text.len());
    let mut column = 0;
    for (byte, ch) in text.char_indices() {
        let syntax = styles
            .iter()
            .find(|(from, to, _)| byte >= *from && byte < *to)
            .map(|(_, _, name)| *name);
        if ch == '\t' {
            let pad = tab_width.max(1) - column % tab_width.max(1);
            for _ in 0..pad {
                cells.push(Cell {
                    ch: ' ',
                    width: 1,
                    syntax,
                    word: false,
                });
            }
            column += pad;
        } else if ch.is_control() {
            continue;
        } else {
            let width = char_width(ch);
            column += width;
            cells.push(Cell {
                ch,
                width,
                syntax,
                word: false,
            });
        }
    }
    cells
}

/// Marks the changed middle of a removed/added pair (common prefix and
/// suffix trimmed). Whole-line rewrites are left unmarked: the row wash
/// already says it.
fn mark_words(old: &mut [Cell], new: &mut [Cell]) {
    let prefix = old
        .iter()
        .zip(new.iter())
        .take_while(|(a, b)| a.ch == b.ch)
        .count();
    let max_suffix = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a.ch == b.ch)
        .count();
    if prefix + suffix == 0 {
        return;
    }
    let (old_end, new_end) = (old.len() - suffix, new.len() - suffix);
    for cell in &mut old[prefix..old_end] {
        cell.word = true;
    }
    for cell in &mut new[prefix..new_end] {
        cell.word = true;
    }
}

/// Splits `cells` into chunks of at most `width` display columns (at
/// least one, possibly empty, chunk).
fn wrap(cells: &[Cell], width: usize) -> Vec<Vec<Cell>> {
    let width = width.max(1);
    let mut chunks = vec![Vec::new()];
    let mut used = 0;
    for cell in cells {
        if used + cell.width > width && used > 0 {
            chunks.push(Vec::new());
            used = 0;
        }
        used += cell.width;
        chunks.last_mut().expect("one chunk").push(cell.clone());
    }
    chunks
}

fn span(text: impl Into<String>, styles: &[&str]) -> Span {
    let mut span = Span::new(text, styles.last().copied().unwrap_or("text"), Vec::new());
    span.styles = styles.iter().map(|s| (*s).to_owned()).collect();
    span
}

/// What a row of the diff looks like.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    Context,
    Added,
    Removed,
    Empty,
}

impl Look {
    fn of(kind: LineKind) -> Self {
        match kind {
            LineKind::Context => Self::Context,
            LineKind::Added => Self::Added,
            LineKind::Removed => Self::Removed,
        }
    }

    fn wash(self) -> &'static str {
        match self {
            Self::Context => sn::TEXT,
            Self::Added => sn::DIFF_ADDED,
            Self::Removed => sn::DIFF_REMOVED,
            Self::Empty => sn::DIFF_EMPTY,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Added => sn::DIFF_ADDED_WORD,
            Self::Removed => sn::DIFF_REMOVED_WORD,
            _ => self.wash(),
        }
    }

    fn gutter(self) -> &'static str {
        match self {
            Self::Added => sn::DIFF_ADDED_GUTTER,
            Self::Removed => sn::DIFF_REMOVED_GUTTER,
            Self::Context => sn::DIFF_GUTTER,
            Self::Empty => sn::DIFF_EMPTY,
        }
    }

    fn sign(self) -> &'static str {
        match self {
            Self::Added => "+",
            Self::Removed => "-",
            _ => " ",
        }
    }
}

/// `cells` as spans over `look`'s wash, padded with wash to `width`.
fn content_spans(cells: &[Cell], look: Look, width: usize) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    let mut run = String::new();
    let mut run_key: Option<(Option<&'static str>, bool)> = None;
    let mut used = 0;
    let mut flush = |run: &mut String, key: Option<(Option<&'static str>, bool)>| {
        if let Some((syntax, word)) = key
            && !run.is_empty()
        {
            let base = if word { look.word() } else { look.wash() };
            let styles: Vec<&str> = std::iter::once(base).chain(syntax).collect();
            spans.push(span(std::mem::take(run), &styles));
        }
    };
    for cell in cells {
        let key = Some((cell.syntax, cell.word));
        if key != run_key {
            flush(&mut run, run_key);
            run_key = key;
        }
        run.push(cell.ch);
        used += cell.width;
    }
    flush(&mut run, run_key);
    if used < width {
        spans.push(span(" ".repeat(width - used), &[look.wash()]));
    }
    spans
}

fn number(no: Option<u32>, width: usize) -> String {
    no.map_or_else(|| " ".repeat(width), |n| format!("{n:>width$}"))
}

/// One half of a side-by-side row (exactly `column` cells wide).
fn half(
    look: Look,
    no: Option<u32>,
    chunk: Option<&[Cell]>,
    first: bool,
    num_w: usize,
    column: usize,
) -> Vec<Span> {
    let gutter_w = num_w + 4;
    let Some(cells) = chunk else {
        return vec![span(" ".repeat(column), &[sn::DIFF_EMPTY])];
    };
    let (number_text, sign) = if first {
        (number(no, num_w), look.sign())
    } else {
        (" ".repeat(num_w), " ")
    };
    let mut spans = vec![
        span(format!(" {number_text} "), &[look.gutter()]),
        span(format!("{sign} "), &[look.wash()]),
    ];
    spans.extend(content_spans(cells, look, column.saturating_sub(gutter_w)));
    spans
}

/// Unified row: both numbers, sign, content.
fn unified_row(line: &DiffLine, cells: &[Cell], first: bool, num_w: usize, width: usize) -> Line {
    let look = Look::of(line.kind);
    let (old, new) = if first {
        (number(line.old_no, num_w), number(line.new_no, num_w))
    } else {
        (" ".repeat(num_w), " ".repeat(num_w))
    };
    let sign = if first { look.sign() } else { " " };
    let gutter_w = 2 * num_w + 5;
    let mut spans = vec![
        span(format!(" {old} {new} "), &[look.gutter()]),
        span(format!("{sign} "), &[look.wash()]),
    ];
    spans.extend(content_spans(cells, look, width.saturating_sub(gutter_w)));
    Line::with_spans(spans)
}

/// A full-width bar of `style` with `left` text and `right` segments.
fn bar(left: Vec<Span>, right: Vec<Span>, style: &str, width: usize) -> Line {
    let used = |spans: &[Span]| {
        spans
            .iter()
            .map(|s| tide_text::display_width(&s.text))
            .sum::<usize>()
    };
    let right_w = used(&right);
    let mut spans = left;
    // Elide the left side when the right counts need the room.
    while used(&spans) + right_w + 1 > width && !spans.is_empty() {
        let last = spans.last_mut().expect("non-empty");
        let mut text = std::mem::take(&mut last.text);
        text.pop();
        if text.is_empty() {
            spans.pop();
        } else {
            last.text = text;
            last.grapheme_sources = Default::default();
        }
    }
    let gap = width.saturating_sub(used(&spans) + right_w);
    spans.push(span(" ".repeat(gap), &[style]));
    spans.extend(right);
    Line::with_spans(spans)
}

fn dim_text(text: impl Into<String>) -> Span {
    span(text, &[sn::STATUS_POSITION])
}

fn file_header(file: &DiffFile, width: usize) -> Line {
    let path = file.display_path();
    let (dir, name) = path.rsplit_once('/').map_or(("", path), |(d, n)| (d, n));
    let mut left = vec![span(" ▾  ", &[sn::DIFF_FILE])];
    let mut name_span = span(name.to_owned(), &[sn::DIFF_FILE]);
    name_span.bold = true;
    left.push(name_span);
    if !dir.is_empty() {
        left.push(span(
            format!("  {dir}/"),
            &[sn::DIFF_FILE, sn::STATUS_POSITION],
        ));
    }
    let tag = match file.status {
        FileStatus::Added => Some("new".to_owned()),
        FileStatus::Deleted => Some("deleted".to_owned()),
        FileStatus::Renamed => Some(format!("← {}", file.old_path)),
        FileStatus::Binary => Some("binary".to_owned()),
        FileStatus::Modified => None,
    };
    if let Some(tag) = tag {
        left.push(span(
            format!("  {tag}"),
            &[sn::DIFF_FILE, sn::STATUS_MSG_WARN],
        ));
    }
    let right = if file.status == FileStatus::Binary {
        Vec::new()
    } else {
        vec![
            span(
                format!("+{}", file.added),
                &[sn::DIFF_FILE, sn::STATUS_MSG_OK],
            ),
            span(
                format!(" −{} ", file.removed),
                &[sn::DIFF_FILE, sn::STATUS_MSG_ERR],
            ),
        ]
    };
    bar(left, right, sn::DIFF_FILE, width)
}

fn hunk_row(hunk: &DiffHunk, width: usize) -> Line {
    let label = if hunk.section.is_empty() {
        format!("  ⋯  line {}", hunk.new_start.max(hunk.old_start))
    } else {
        format!("  ⋯  {}", hunk.section)
    };
    bar(
        vec![span(label, &[sn::DIFF_HUNK])],
        Vec::new(),
        sn::DIFF_HUNK,
        width,
    )
}

fn extension_hint(file: &DiffFile) -> Option<String> {
    std::path::Path::new(file.display_path())
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
}

/// Width-independent styling of one hunk: coloured cells per hunk line
/// (syntax + changed-word marks) and the old/new row pairing.
pub(crate) struct HunkStyled {
    cells: Vec<Vec<Cell>>,
    pairs: Vec<(Option<usize>, Option<usize>)>,
}

/// Width-independent styling of a whole diff, so a resize re-wraps
/// instead of re-highlighting (`files[file][hunk]`).
pub(crate) struct DiffStyled {
    files: Vec<Vec<HunkStyled>>,
}

/// Highlights and pairs every hunk of `parsed`.
pub(crate) fn style_diff(
    parsed: &ParsedDiff,
    tab_width: usize,
    syntax: Option<&dyn SyntaxHighlighter>,
) -> DiffStyled {
    let total_lines: usize = parsed
        .files
        .iter()
        .flat_map(|f| f.hunks.iter())
        .map(|h| h.lines.len())
        .sum();
    let highlight = if total_lines <= HIGHLIGHT_LINE_CAP {
        syntax
    } else {
        None
    };
    let files = parsed
        .files
        .iter()
        .map(|file| {
            let hint = extension_hint(file);
            file.hunks
                .iter()
                .map(|hunk| {
                    // Highlight each side of the hunk as one snippet.
                    let side = |keep: fn(LineKind) -> bool| -> Vec<&DiffLine> {
                        hunk.lines.iter().filter(|l| keep(l.kind)).collect()
                    };
                    let old_lines = side(|k| k != LineKind::Added);
                    let new_lines = side(|k| k != LineKind::Removed);
                    let old_text: Vec<&str> = old_lines.iter().map(|l| l.text.as_str()).collect();
                    let new_text: Vec<&str> = new_lines.iter().map(|l| l.text.as_str()).collect();
                    let old_styles = line_styles(highlight, hint.as_deref(), &old_text);
                    let new_styles = line_styles(highlight, hint.as_deref(), &new_text);
                    // Cells per hunk line, in hunk order.
                    let (mut old_at, mut new_at) = (0, 0);
                    let mut cells: Vec<Vec<Cell>> = Vec::with_capacity(hunk.lines.len());
                    for line in &hunk.lines {
                        let styles = match line.kind {
                            LineKind::Removed => {
                                old_at += 1;
                                &old_styles[old_at - 1]
                            }
                            LineKind::Added => {
                                new_at += 1;
                                &new_styles[new_at - 1]
                            }
                            LineKind::Context => {
                                old_at += 1;
                                new_at += 1;
                                &new_styles[new_at - 1]
                            }
                        };
                        cells.push(cells_for(&line.text, tab_width, styles));
                    }
                    // Pair each removed run with the added run that follows.
                    let mut index = 0;
                    let mut pairs: Vec<(Option<usize>, Option<usize>)> = Vec::new();
                    while index < hunk.lines.len() {
                        if hunk.lines[index].kind == LineKind::Context {
                            pairs.push((Some(index), Some(index)));
                            index += 1;
                            continue;
                        }
                        let removed_start = index;
                        while index < hunk.lines.len()
                            && hunk.lines[index].kind == LineKind::Removed
                        {
                            index += 1;
                        }
                        let added_start = index;
                        while index < hunk.lines.len() && hunk.lines[index].kind == LineKind::Added
                        {
                            index += 1;
                        }
                        let (removed, added) = (removed_start..added_start, added_start..index);
                        for offset in 0..removed.len().max(added.len()) {
                            pairs.push((removed.clone().nth(offset), added.clone().nth(offset)));
                        }
                    }
                    for (left, right) in &pairs {
                        if let (Some(l), Some(r)) = (left, right)
                            && l != r
                        {
                            let (a, b) = if l < r {
                                let (head, tail) = cells.split_at_mut(*r);
                                (&mut head[*l], &mut tail[0])
                            } else {
                                let (head, tail) = cells.split_at_mut(*l);
                                (&mut tail[0], &mut head[*r])
                            };
                            mark_words(a, b);
                        }
                    }

                    HunkStyled { cells, pairs }
                })
                .collect()
        })
        .collect();
    DiffStyled { files }
}

/// Lays `parsed` out for a body `width` cells wide (styling included).
#[cfg(test)]
pub(crate) fn layout_diff(
    parsed: &ParsedDiff,
    width: usize,
    tab_width: usize,
    syntax: Option<&dyn SyntaxHighlighter>,
    revision: Revision,
) -> DiffLayout {
    let styled = style_diff(parsed, tab_width, syntax);
    layout_styled(parsed, &styled, width, revision)
}

/// Lays an already styled diff out for a body `width` cells wide.
pub(crate) fn layout_styled(
    parsed: &ParsedDiff,
    styled: &DiffStyled,
    width: usize,
    revision: Revision,
) -> DiffLayout {
    let width = width.max(24);
    let side_by_side = width >= SIDE_BY_SIDE_MIN_WIDTH;
    let max_no = parsed
        .files
        .iter()
        .flat_map(|f| f.hunks.iter())
        .flat_map(|h| h.lines.iter())
        .flat_map(|l| [l.old_no, l.new_no])
        .flatten()
        .max()
        .unwrap_or(0);
    let num_w = max_no.to_string().len().max(3);
    let mut lines: Vec<Line> = Vec::new();
    let mut file_starts = Vec::new();

    if let Some(commit) = &parsed.commit {
        let mut subject = span(
            commit.message.first().cloned().unwrap_or_default(),
            &[sn::TEXT],
        );
        subject.bold = true;
        lines.push(Line::with_spans(vec![span("  ", &[sn::TEXT]), subject]));
        for body in commit.message.iter().skip(1) {
            lines.push(Line::with_spans(vec![dim_text(format!("  {body}"))]));
        }
        let short: String = commit.hash.chars().take(7).collect();
        let author = commit.author.split(" <").next().unwrap_or(&commit.author);
        lines.push(Line::with_spans(vec![dim_text(format!(
            "  {author} • {} • {short}",
            commit.date
        ))]));
        lines.push(Line::new());
    }

    for (file_index, file) in parsed.files.iter().enumerate() {
        if file_index > 0 {
            lines.push(Line::new());
        }
        file_starts.push(lines.len());
        lines.push(file_header(file, width));
        if file.hunks.is_empty() {
            let note = if file.status == FileStatus::Binary {
                "  Binary file differs"
            } else {
                "  (no textual changes)"
            };
            lines.push(Line::with_spans(vec![dim_text(note)]));
            continue;
        }
        for (hunk, styled) in file.hunks.iter().zip(&styled.files[file_index]) {
            lines.push(hunk_row(hunk, width));
            let HunkStyled { cells, pairs } = styled;
            let pairs = pairs.clone();
            if side_by_side {
                let column = (width - 1) / 2;
                let content_w = column.saturating_sub(num_w + 4);
                for (left, right) in pairs {
                    let left_chunks = left.map(|i| wrap(&cells[i], content_w));
                    let right_chunks = right.map(|i| wrap(&cells[i], content_w));
                    let rows = left_chunks
                        .as_ref()
                        .map_or(1, Vec::len)
                        .max(right_chunks.as_ref().map_or(1, Vec::len));
                    for row in 0..rows {
                        let mut spans = match (left, &left_chunks) {
                            (Some(i), Some(chunks)) => half(
                                Look::of(hunk.lines[i].kind),
                                hunk.lines[i].old_no,
                                chunks.get(row).map(Vec::as_slice),
                                row == 0,
                                num_w,
                                column,
                            ),
                            _ => half(Look::Empty, None, None, row == 0, num_w, column),
                        };
                        spans.push(span("│", &[sn::DIFF_GUTTER]));
                        spans.extend(match (right, &right_chunks) {
                            (Some(i), Some(chunks)) => half(
                                Look::of(hunk.lines[i].kind),
                                hunk.lines[i].new_no,
                                chunks.get(row).map(Vec::as_slice),
                                row == 0,
                                num_w,
                                width - column - 1,
                            ),
                            _ => half(Look::Empty, None, None, row == 0, num_w, width - column - 1),
                        });
                        lines.push(Line::with_spans(spans));
                    }
                }
            } else {
                let content_w = width.saturating_sub(2 * num_w + 5);
                for (index, line) in hunk.lines.iter().enumerate() {
                    for (row, chunk) in wrap(&cells[index], content_w).iter().enumerate() {
                        lines.push(unified_row(line, chunk, row == 0, num_w, width));
                    }
                }
            }
        }
    }
    for note in &parsed.notes {
        lines.push(Line::new());
        lines.push(Line::with_spans(vec![dim_text(format!("  {note}"))]));
    }
    if parsed.files.is_empty() && parsed.commit.is_none() {
        lines.push(Line::with_spans(vec![dim_text("  No textual changes.")]));
    }
    let mut model = RenderModel::new(revision, width);
    model.lines = lines;
    DiffLayout { model, file_starts }
}

/// The active diff tab's layout, keyed by what it was built from.
pub(crate) struct DiffCache {
    revision: Revision,
    len: usize,
    width: usize,
    /// The parsed diff does not depend on the width, so a resize
    /// re-lays it out without re-parsing the text.
    parsed: Arc<ParsedDiff>,
    /// Highlighting and word marks, also width-independent (keyed on
    /// the tab width they expanded tabs with).
    styled: Arc<DiffStyled>,
    tab_width: usize,
    layout: DiffLayout,
}

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Whether the active tab is a read-only virtual diff (opened from
    /// Source Control) rendered by [`layout_diff`].
    pub(crate) fn is_diff_tab(&self) -> bool {
        self.virtual_title.is_some() && self.read_only && self.file_kind == FileKind::Code
    }

    /// Rebuilds `self.model` from the diff text (cached per revision and
    /// width) and neutralises everything layout-derived.
    pub(crate) fn refresh_diff_view(&mut self, source: &Arc<str>) -> Result<(), AppError> {
        let revision = self.buffer.revision();
        let width = self.document_width();
        let hit = self
            .diff_cache
            .as_ref()
            .is_some_and(|c| c.revision == revision && c.len == source.len() && c.width == width);
        if !hit {
            // One column stays free for the scrollbar.
            let extra = tide_render_model::pane_top(usize::from(self.height));
            let usable = width.saturating_sub(1 + extra);
            let reusable = self
                .diff_cache
                .as_ref()
                .filter(|c| c.revision == revision && c.len == source.len())
                .map(|c| Arc::clone(&c.parsed));
            let parsed = reusable.unwrap_or_else(|| Arc::new(parse_unified_diff(source)));
            let tab_width = self.config.editor.tab_width;
            let styled = self
                .diff_cache
                .as_ref()
                .filter(|c| {
                    c.revision == revision && c.len == source.len() && c.tab_width == tab_width
                })
                .map(|c| Arc::clone(&c.styled))
                .unwrap_or_else(|| {
                    Arc::new(style_diff(&parsed, tab_width, self.syntax.as_deref()))
                });
            let layout = layout_styled(&parsed, &styled, usable, revision);
            self.diff_cache = Some(DiffCache {
                revision,
                len: source.len(),
                width,
                parsed,
                styled,
                tab_width,
                layout,
            });
        }
        if let Some(cache) = &self.diff_cache {
            self.model = cache.layout.model.clone();
            // `reflow_sidebar` compares against the document width.
            self.model.width = width;
        }
        // Scroll-only: no cursor, no document semantics, no windowing.
        self.cursor = 0;
        self.selection_anchor = None;
        self.document = tide_document::Document::new(revision);
        self.document_source = None;
        self.height_index = None;
        self.materialized_units = 0..0;
        self.prev_cursor_unit = None;
        self.source_index = Some(tide_hit_test::SourceIndex::build(&self.model));
        self.pending_render = None;
        self.render_outbox = None;
        self.scroll_line = self.scroll_line.min(self.max_scroll());
        self.status = self.default_status();
        Ok(())
    }

    /// Scroll keys for a diff tab; `None` leaves the key to the usual
    /// handlers (tabs, sidebar focus, close).
    pub(crate) fn handle_diff_key(&mut self, key: &KeyEvent) -> Option<Action> {
        if key.modifiers.control() || key.modifiers.alt() {
            return None;
        }
        let page = self.body_rows().saturating_sub(1).max(1);
        let max = self.max_scroll();
        let starts: Vec<usize> = self
            .diff_cache
            .as_ref()
            .map(|c| c.layout.file_starts.clone())
            .unwrap_or_default();
        let target = match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.scroll_line.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_line + 1,
            KeyCode::PageUp => self.scroll_line.saturating_sub(page),
            KeyCode::PageDown | KeyCode::Char(' ') => self.scroll_line + page,
            KeyCode::Home | KeyCode::Char('g') => 0,
            KeyCode::End | KeyCode::Char('G') => max,
            KeyCode::Char(']') => starts
                .iter()
                .copied()
                .find(|s| *s > self.scroll_line)
                .unwrap_or(max),
            KeyCode::Char('[') => starts
                .iter()
                .rev()
                .copied()
                .find(|s| *s < self.scroll_line)
                .unwrap_or(0),
            // Cursor motion keys do nothing in a scroll-only view.
            KeyCode::Left | KeyCode::Right => return Some(Action::None),
            _ => return None,
        };
        self.scroll_line = target.min(max);
        Some(Action::Redraw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "commit abcdef1234\nAuthor: Ada <a@x.io>\nDate:   Mon\n\n    fix: thing\n\ndiff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,4 +1,5 @@ fn main() {\n keep\n-let old = 1;\n+let new = 1;\n+extra\n tail\ndiff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+hi\n";

    fn width_of(line: &Line) -> usize {
        line.spans
            .iter()
            .map(|s| tide_text::display_width(&s.text))
            .sum()
    }

    fn text_of(line: &Line) -> String {
        line.spans.iter().map(|s| s.text.as_str()).collect()
    }

    fn layout(width: usize) -> DiffLayout {
        layout_diff(&parse_unified_diff(DIFF), width, 4, None, Revision::INITIAL)
    }

    #[test]
    fn unified_rows_are_washed_to_full_width() {
        let out = layout(80);
        let rows: Vec<String> = out.model.lines.iter().map(text_of).collect();
        assert!(rows[0].contains("fix: thing"), "{rows:?}");
        assert!(rows.iter().any(|r| r.contains("Ada • Mon • abcdef1")));
        let header = rows.iter().position(|r| r.contains("a.rs")).unwrap();
        assert!(
            rows[header].contains("+2") && rows[header].contains("−1"),
            "{}",
            rows[header]
        );
        assert_eq!(out.file_starts[0], header);
        let removed = rows.iter().position(|r| r.contains("let old")).unwrap();
        let added = rows.iter().position(|r| r.contains("let new")).unwrap();
        assert!(
            rows[removed].contains("  2 ") && rows[removed].contains("- let old"),
            "{}",
            rows[removed]
        );
        assert!(rows[added].contains("+ let new"), "{}", rows[added]);
        // The wash must paint the whole row: every diff row is `width` cells.
        for row in [removed, added, header] {
            assert_eq!(
                width_of(&out.model.lines[row]),
                80,
                "row {row}: {}",
                rows[row]
            );
        }
        // Changed words are marked inside a removed/added pair.
        let marked = &out.model.lines[removed];
        assert!(
            marked
                .spans
                .iter()
                .any(|s| s.styles.contains(&sn::DIFF_REMOVED_WORD.to_owned()))
        );
        assert_eq!(out.file_starts.len(), 2);
    }

    #[test]
    fn wide_panes_pair_removed_and_added_rows_side_by_side() {
        let out = layout(140);
        let rows: Vec<String> = out.model.lines.iter().map(text_of).collect();
        let paired = rows
            .iter()
            .find(|r| r.contains("let old") && r.contains("let new"))
            .unwrap_or_else(|| panic!("old/new share a row: {rows:#?}"));
        assert!(paired.find("let old").unwrap() < paired.find('│').unwrap());
        assert!(paired.find('│').unwrap() < paired.find("let new").unwrap());
        // The extra added line has an empty left half.
        let extra = out
            .model
            .lines
            .iter()
            .find(|l| text_of(l).contains("extra"))
            .unwrap();
        assert!(
            extra
                .spans
                .iter()
                .any(|s| s.styles.contains(&sn::DIFF_EMPTY.to_owned()))
        );
        for line in &out.model.lines {
            let text = text_of(line);
            if text.contains('│') || text.contains("▾") {
                assert_eq!(width_of(line), 140, "row: {text}");
            }
        }
    }

    #[test]
    fn long_lines_wrap_with_blank_gutters_and_new_files_get_a_tag() {
        let long = format!(
            "diff --git a/n b/n\nnew file mode 100644\n--- /dev/null\n+++ b/n\n@@ -0,0 +1 @@\n+{}\n",
            "x".repeat(150)
        );
        let out = layout_diff(&parse_unified_diff(&long), 80, 4, None, Revision::INITIAL);
        let rows: Vec<String> = out.model.lines.iter().map(text_of).collect();
        assert!(rows[0].contains("new"), "{rows:?}");
        let body: Vec<_> = rows.iter().filter(|r| r.contains('x')).collect();
        assert_eq!(body.len(), 3, "{rows:?}");
        assert!(
            body[1].trim_start().starts_with('x'),
            "continuation has no number/sign"
        );
        for line in out.model.lines.iter().skip(2) {
            assert_eq!(width_of(line), 80);
        }
    }

    #[test]
    fn binary_and_empty_diffs_say_so() {
        let bin = parse_unified_diff(
            "diff --git a/i.png b/i.png\nBinary files a/i.png and b/i.png differ\n",
        );
        let out = layout_diff(&bin, 80, 4, None, Revision::INITIAL);
        let rows: Vec<String> = out.model.lines.iter().map(text_of).collect();
        assert!(
            rows[0].contains("binary") && rows[1].contains("Binary file differs"),
            "{rows:?}"
        );
        let empty = layout_diff(
            &parse_unified_diff("(no textual changes)\n"),
            80,
            4,
            None,
            Revision::INITIAL,
        );
        assert!(text_of(&empty.model.lines[0]).contains("No textual changes"));
    }

    #[test]
    fn one_styling_serves_every_width() {
        let parsed = parse_unified_diff(DIFF);
        let styled = style_diff(&parsed, 4, None);
        for width in [30, 60, 120, 200] {
            let shared = layout_styled(&parsed, &styled, width, Revision::INITIAL);
            let fresh = layout(width);
            assert_eq!(shared.model.lines.len(), fresh.model.lines.len(), "{width}");
            for (a, b) in shared.model.lines.iter().zip(&fresh.model.lines) {
                assert_eq!(text_of(a), text_of(b), "{width}");
            }
            assert_eq!(shared.file_starts, fresh.file_starts);
        }
    }
}
