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
/// destination of the first destined Link/Image inline span whose
/// source contains the grapheme's source, else `None`. Mirrors the
/// containment test in [`grapheme_render_style`] (footnote
/// references carry no destination, so they never contribute one).
pub(crate) fn grapheme_destination(block: &Block, source: Option<SourceRange>) -> Option<String> {
    let source = source?;
    block
        .inlines
        .iter()
        .find(|span| {
            matches!(span.kind, InlineKind::Link | InlineKind::Image)
                && span.destination.is_some()
                && span.source.start <= source.start
                && source.end <= span.source.end
        })
        .and_then(|span| span.destination.clone())
}

/// Render style for one grapheme of a rendered block: task markers,
/// footnote references and destined links/images override the block's
/// body style; header table cells use `"table_header"`.
pub(crate) fn grapheme_render_style(
    block: &Block,
    index: usize,
    grapheme: &str,
    source: Option<SourceRange>,
    body_style: &str,
    task_style: Option<&str>,
) -> String {
    if is_task_marker_grapheme(block, index, grapheme, task_style) {
        // `is_task_marker_grapheme` is true only when `task_style` is
        // `Some`; fall through to the body style defensively otherwise.
        return task_style.map_or_else(|| body_style.to_owned(), ToOwned::to_owned);
    }
    if let Some(source) = source {
        for span in &block.inlines {
            if span.source.start <= source.start && source.end <= span.source.end {
                match span.kind {
                    InlineKind::FootnoteReference => return "footnote".to_owned(),
                    InlineKind::Link | InlineKind::Image if span.destination.is_some() => {
                        return "link".to_owned();
                    }
                    _ => {}
                }
            }
        }
    }
    if block.table_cell.is_some_and(|info| info.header) {
        return "table_header".to_owned();
    }
    body_style.to_owned()
}
