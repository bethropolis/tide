//! Per-grapheme render styles for rendered blocks: task markers,
//! footnote references, destined links/images, and table headers.

use tide_document::{Block, InlineKind};
use tide_types::SourceRange;

/// Task-marker style for `block`, if it is a task item whose text still
/// carries the rendered `[x] ` / `[ ] ` marker.
pub(crate) fn task_marker_style(block: &Block) -> Option<&'static str> {
    if !(block.text.starts_with("[x]") || block.text.starts_with("[ ]")) {
        return None;
    }
    match block.task {
        Some(tide_document::TaskState::Checked) => Some("task_checked"),
        Some(tide_document::TaskState::Unchecked) => Some("task_unchecked"),
        None => None,
    }
}

/// Whether grapheme `index` (text `grapheme`) of `block` is part of its
/// leading task marker (`[x]` / `[ ]` plus a trailing space).
fn is_task_marker_grapheme(
    block: &Block,
    index: usize,
    grapheme: &str,
    task_style: Option<&str>,
) -> bool {
    task_style.is_some()
        && (index < 3
            || (index == 3
                && grapheme == " "
                && (block.text.starts_with("[x] ") || block.text.starts_with("[ ] "))))
}

/// Link/image destination for one grapheme of a rendered block: the
/// destination of the first destined Link/Image/Badge inline span
/// whose source contains the grapheme's source, else `None`.
/// Mirrors the containment test in [`grapheme_render_styles`]
/// (footnote references carry no destination, so they never
/// contribute one; a `Badge` span's destination is its wrapping
/// link's, which is exactly what its pill graphemes should carry —
/// badge spans finish before their enclosing `Link`, so they are
/// found first and stay innermost).
pub(crate) fn grapheme_destination(block: &Block, source: Option<SourceRange>) -> Option<String> {
    let source = source?;
    block
        .inlines
        .iter()
        .find(|span| {
            matches!(
                span.kind,
                InlineKind::Link | InlineKind::Image | InlineKind::Badge | InlineKind::Picture
            ) && span.destination.is_some()
                && span.source.start <= source.start
                && source.end <= span.source.end
        })
        .and_then(|span| span.destination.clone())
}

/// Composed render styles for one grapheme of a rendered block,
/// weakest to strongest:
///
/// `[body_style] + [kind styles for every covering inline, in
/// `block.inlines` order]`, where Emphasis→`"emphasis"`,
/// Strong→`"strong"`, Strikethrough→`"strikethrough"`,
/// Code→`"inline_code"`, Image→`"image"`, Badge→`"badge"` (only on
/// the alt-text fallback path — a rendered pill carries its own
/// styles from `rendered.rs`), Link→`"link"`,
/// Underline→`"underline"`, Kbd→`"kbd"`, and
/// FootnoteReference→`"footnote"`. Link/footnote styles are deferred
/// after every other covering inline's style (keeping their relative
/// order) so a link inside strong text still ends strongest.
/// Header table-cell graphemes append `"table_header"` last.
///
/// Task-marker graphemes are the one exception: their stack is the
/// single task style (`"task_checked"`/`"task_unchecked"`), with no
/// body or inline styles layered under or over it.
pub(crate) fn grapheme_render_styles(
    block: &Block,
    index: usize,
    grapheme: &str,
    source: Option<SourceRange>,
    body_style: &str,
    task_style: Option<&str>,
) -> Vec<String> {
    if is_task_marker_grapheme(block, index, grapheme, task_style) {
        // `is_task_marker_grapheme` is true only when `task_style` is
        // `Some`; fall through to the body style defensively otherwise.
        return vec![task_style.map_or_else(|| body_style.to_owned(), ToOwned::to_owned)];
    }
    let mut styles = vec![body_style.to_owned()];
    if let Some(source) = source {
        let mut deferred: Vec<&'static str> = Vec::new();
        for span in &block.inlines {
            if span.source.start <= source.start && source.end <= span.source.end {
                match span.kind {
                    InlineKind::Emphasis => styles.push("emphasis".to_owned()),
                    InlineKind::Strong => styles.push("strong".to_owned()),
                    InlineKind::Strikethrough => styles.push("strikethrough".to_owned()),
                    InlineKind::Code => styles.push("inline_code".to_owned()),
                    InlineKind::Image => styles.push("image".to_owned()),
                    // Unresolved pictures (layout resolves them to
                    // Image/Badge before rendering) style like images.
                    InlineKind::Picture => styles.push("image".to_owned()),
                    InlineKind::Badge => styles.push("badge".to_owned()),
                    InlineKind::Link => deferred.push("link"),
                    InlineKind::FootnoteReference => deferred.push("footnote"),
                    InlineKind::Underline => styles.push("underline".to_owned()),
                    InlineKind::Kbd => styles.push("kbd".to_owned()),
                }
            }
        }
        styles.extend(deferred.into_iter().map(ToOwned::to_owned));
    }
    if block.table_cell.is_some_and(|info| info.header) {
        styles.push("table_header".to_owned());
    }
    styles
}
