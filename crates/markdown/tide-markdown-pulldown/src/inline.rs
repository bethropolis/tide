//! Inline text mapping: appending rendered text to the nearest leaf
//! frame with a per-grapheme source map, task markers, and closing
//! inline spans.

use tide_document::{InlineKind, InlineSpan, TaskState};
use tide_markdown_api::{ByteOffset, SourceRange};
use unicode_segmentation::UnicodeSegmentation;

use crate::frame::{Frame, nearest_leaf};

/// Appends a rendered task-list marker (`"[x] "` / `"[ ] "`) with a
/// per-grapheme source map.
///
/// The event range covers the source marker (`[x]` / `[ ]`, possibly with
/// the trailing space). When the range is exactly the text, mapping is
/// exact; otherwise the first graphemes map onto the corresponding source
/// bytes (`[`, the checkbox character, `]`) and a trailing rendered space
/// beyond the source maps to a point at the range end — finer-grained
/// than `append_mapped`'s whole-range fallback, so hit-testing a checkbox
/// cell lands on the checkbox byte, not the `[`.
pub(crate) fn append_task_marker(
    stack: &mut [Frame],
    source: &str,
    text: &str,
    task: TaskState,
    range: std::ops::Range<usize>,
) {
    let Some(frame) = nearest_leaf(stack) else {
        return;
    };
    // Keep the field consistent with the rendered text marker.
    frame.task = Some(task);
    let source_slice = source.get(range.clone()).unwrap_or("");
    // Byte offset of each source char, in order.
    let source_chars: Vec<ByteOffset> = source_slice
        .char_indices()
        .map(|(off, _)| ByteOffset(range.start + off))
        .collect();
    for (i, grapheme) in text.graphemes(true).enumerate() {
        // Graphemes beyond the source marker (the rendered trailing space
        // when the range excludes it) rest as a point at the range end.
        let grapheme_range = match source_chars.get(i) {
            Some(&start) => {
                let end = source_chars
                    .get(i + 1)
                    .copied()
                    .unwrap_or(ByteOffset(range.end));
                SourceRange { start, end }
            }
            None => SourceRange::point(ByteOffset(range.end)),
        };
        frame.text.push_str(grapheme);
        frame.grapheme_sources.push(grapheme_range);
        for open in &mut frame.inline_stack {
            open.text.push_str(grapheme);
        }
    }
}

/// Appends plain `text` (from source `range`) to the nearest leaf frame,
/// recording a source range per grapheme.
pub(crate) fn append_mapped(
    stack: &mut [Frame],
    source: &str,
    text: &str,
    range: std::ops::Range<usize>,
) {
    let Some(frame) = nearest_leaf(stack) else {
        return;
    };
    let source_slice = source.get(range.clone()).unwrap_or("");
    let exact = source_slice == text;
    let mut byte_cursor = ByteOffset(range.start);
    for grapheme in text.graphemes(true) {
        let grapheme_range = if exact {
            let end = byte_cursor.saturating_add(grapheme.len());
            let r = SourceRange {
                start: byte_cursor,
                end,
            };
            byte_cursor = end;
            r
        } else {
            SourceRange {
                start: ByteOffset(range.start),
                end: ByteOffset(range.end),
            }
        };
        frame.text.push_str(grapheme);
        frame.grapheme_sources.push(grapheme_range);
        for open in &mut frame.inline_stack {
            open.text.push_str(grapheme);
        }
    }
}

/// Closes the innermost open inline span in the nearest leaf frame.
pub(crate) fn finish_inline(stack: &mut [Frame], end_byte: ByteOffset) {
    let Some(frame) = nearest_leaf(stack) else {
        return;
    };
    if let Some(open) = frame.inline_stack.pop() {
        frame.inlines.push(InlineSpan {
            kind: open.kind,
            source: SourceRange {
                start: open.start,
                end: end_byte,
            },
            text: open.text,
            destination: open.destination,
            title: open.title,
            label: open.label,
        });
    }
}

/// Maps an emphasis-like start tag to its [`OpenInline`], or `None` for
/// tags with no inline representation (defensive; callers only pass the
/// five emphasis/link/image tags).
pub(crate) fn open_inline(
    tag: &pulldown_cmark::Tag<'_>,
    start: ByteOffset,
) -> Option<crate::frame::OpenInline> {
    let (kind, destination, title, label) = match tag {
        pulldown_cmark::Tag::Emphasis => (InlineKind::Emphasis, None, None, None),
        pulldown_cmark::Tag::Strong => (InlineKind::Strong, None, None, None),
        pulldown_cmark::Tag::Strikethrough => (InlineKind::Strikethrough, None, None, None),
        pulldown_cmark::Tag::Link {
            dest_url,
            title,
            id,
            ..
        } => (
            InlineKind::Link,
            Some(dest_url.to_string()),
            non_empty(title),
            non_empty(id),
        ),
        pulldown_cmark::Tag::Image {
            dest_url,
            title,
            id,
            ..
        } => (
            InlineKind::Image,
            Some(dest_url.to_string()),
            non_empty(title),
            non_empty(id),
        ),
        _ => return None,
    };
    Some(crate::frame::OpenInline {
        kind,
        start,
        text: String::new(),
        destination,
        title,
        label,
    })
}

/// pulldown reports an absent link/image title (and reference id) as an
/// empty string; empty maps to `None`, anything else is kept verbatim.
pub(crate) fn non_empty(value: &str) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value.to_owned())
    }
}
