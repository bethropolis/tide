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

/// One parsed HTML tag from a raw `Event::InlineHtml` string.
///
/// Deliberately constrained and total (never panics on malformed
/// input): optional `/`, a tag name of ASCII-alphabetic characters
/// (lowercased), attributes (`name`, `name=value` with `"…"`, `'…'`,
/// or a bare token; malformed fragments are skipped), and an optional
/// self-closing `/>`. Attribute values are untrusted strings kept
/// verbatim for `destination`/`title` only — never executed or
/// fetched.
pub(crate) struct HtmlTag {
    pub(crate) closing: bool,
    /// Tag name, lowercased (ASCII-alphabetic only).
    pub(crate) name: String,
    /// `(lowercased name, value)` pairs in source order; a valueless
    /// attribute stores `""`.
    pub(crate) attrs: Vec<(String, String)>,
    pub(crate) self_closing: bool,
    /// Bytes consumed from the raw string, including the closing
    /// `>` when present (the whole input when it is missing).
    pub(crate) len: usize,
}

impl HtmlTag {
    /// First value for attribute `name` (already lowercased), if any.
    pub(crate) fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Parses one raw HTML tag string (e.g. `<a href="x">`, `</strong>`,
/// `<br/>`). Returns `None` when there is no `<` or no tag name.
pub(crate) fn parse_html_tag(raw: &str) -> Option<HtmlTag> {
    let bytes = raw.as_bytes();
    if bytes.first() != Some(&b'<') {
        return None;
    }
    let mut i = 1usize;
    let closing = bytes.get(i) == Some(&b'/');
    if closing {
        i += 1;
    }
    let name_start = i;
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        i += 1;
    }
    if i == name_start {
        return None;
    }
    let name = raw[name_start..i].to_ascii_lowercase();
    let mut attrs = Vec::new();
    let mut self_closing = false;
    let mut consumed = bytes.len();
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'>' => {
                consumed = i + 1;
                break;
            }
            b'/' if bytes.get(i + 1) == Some(&b'>') => {
                self_closing = true;
                consumed = i + 2;
                break;
            }
            b'/' => i += 1,
            _ => {
                let attr_start = i;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && bytes[i] != b'='
                    && bytes[i] != b'>'
                    && bytes[i] != b'/'
                {
                    i += 1;
                }
                if i == attr_start {
                    // Stray character (e.g. a lone `=`): skip it so
                    // the scan always makes progress.
                    i += 1;
                    continue;
                }
                let attr_name = raw[attr_start..i].to_ascii_lowercase();
                let mut j = i;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                let mut value = String::new();
                if bytes.get(j) == Some(&b'=') {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    match bytes.get(j) {
                        Some(&b'"') | Some(&b'\'') => {
                            let quote = bytes[j];
                            j += 1;
                            let value_start = j;
                            while j < bytes.len() && bytes[j] != quote {
                                j += 1;
                            }
                            value = raw[value_start..j].to_string();
                            if j < bytes.len() {
                                j += 1; // closing quote
                            }
                        }
                        _ => {
                            let value_start = j;
                            while j < bytes.len()
                                && !bytes[j].is_ascii_whitespace()
                                && bytes[j] != b'>'
                                && !(bytes[j] == b'/' && bytes.get(j + 1) == Some(&b'>'))
                            {
                                j += 1;
                            }
                            value = raw[value_start..j].to_string();
                        }
                    }
                    i = j;
                } else {
                    i = j;
                }
                attrs.push((attr_name, value));
            }
        }
    }
    Some(HtmlTag {
        closing,
        name,
        attrs,
        self_closing,
        len: consumed,
    })
}

/// Inline kind for a whitelisted HTML tag name, or `None` for tags
/// with no inline representation (unknown tags are ignored; their
/// inner text is kept as plain text). `sup`/`sub` are intentionally
/// absent (deferred).
fn html_tag_kind(name: &str) -> Option<InlineKind> {
    match name {
        "b" | "strong" => Some(InlineKind::Strong),
        "i" | "em" => Some(InlineKind::Emphasis),
        "u" => Some(InlineKind::Underline),
        "s" | "del" => Some(InlineKind::Strikethrough),
        "code" => Some(InlineKind::Code),
        "kbd" => Some(InlineKind::Kbd),
        "a" => Some(InlineKind::Link),
        _ => None,
    }
}

/// Finishes open inlines on `frame` up to and including the nearest
/// (innermost) one of `kind`, mirroring [`finish_inline`] for each
/// popped span. Unmatched kinds are ignored by the caller checking
/// presence first via this function's `rposition` scan.
fn finish_inline_up_to(frame: &mut Frame, kind: InlineKind, end_byte: ByteOffset) {
    let Some(pos) = frame.inline_stack.iter().rposition(|o| o.kind == kind) else {
        return;
    };
    while frame.inline_stack.len() > pos {
        let Some(open) = frame.inline_stack.pop() else {
            break;
        };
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

/// Applies one raw `Event::InlineHtml` tag to the nearest leaf frame:
/// whitelisted open tags push onto the leaf's inline stack (link/`img`
/// destinations and titles come from attributes, stored verbatim and
/// never fetched), `<img>` completes an `Image` span whose text is the
/// `alt` attribute mapped over the tag's range, `<br>` appends a
/// newline mapped like a hard break, and close tags pop up to and
/// including the nearest matching kind. Everything else (unknown
/// tags, unmatched closes, malformed fragments) is ignored — inner
/// text events still flow through as plain text.
pub(crate) fn apply_inline_html(
    stack: &mut [Frame],
    source: &str,
    raw: &str,
    range: std::ops::Range<usize>,
) {
    let Some(tag) = parse_html_tag(raw) else {
        return;
    };
    if tag.closing {
        if let Some(kind) = html_tag_kind(&tag.name)
            && let Some(frame) = nearest_leaf(stack)
        {
            finish_inline_up_to(frame, kind, ByteOffset(range.end));
        }
        return;
    }
    match tag.name.as_str() {
        "br" => append_mapped(stack, source, "\n", range),
        "img" => {
            let destination = tag.attr("src").and_then(non_empty);
            let title = tag.attr("title").and_then(non_empty);
            let alt = tag.attr("alt").unwrap_or("").to_owned();
            if let Some(frame) = nearest_leaf(stack) {
                frame.inline_stack.push(crate::frame::OpenInline {
                    kind: InlineKind::Image,
                    start: ByteOffset(range.start),
                    text: String::new(),
                    destination,
                    title,
                    label: None,
                });
            }
            append_mapped(stack, source, &alt, range.clone());
            finish_inline(stack, ByteOffset(range.end));
        }
        name => {
            let Some(kind) = html_tag_kind(name) else {
                return;
            };
            let (destination, title) = if kind == InlineKind::Link {
                (
                    tag.attr("href").and_then(non_empty),
                    tag.attr("title").and_then(non_empty),
                )
            } else {
                (None, None)
            };
            if let Some(frame) = nearest_leaf(stack) {
                frame.inline_stack.push(crate::frame::OpenInline {
                    kind,
                    start: ByteOffset(range.start),
                    text: String::new(),
                    destination,
                    title,
                    label: None,
                });
            }
            if tag.self_closing {
                finish_inline(stack, ByteOffset(range.end));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_html_tag_open_close_and_attrs() {
        let tag = parse_html_tag("<a href=\"x\" title='y'>").expect("tag");
        assert!(!tag.closing && !tag.self_closing);
        assert_eq!(tag.name, "a");
        assert_eq!(tag.attr("href"), Some("x"));
        assert_eq!(tag.attr("title"), Some("y"));
        assert_eq!(tag.len, "<a href=\"x\" title='y'>".len());

        let tag = parse_html_tag("</strong>").expect("tag");
        assert!(tag.closing);
        assert_eq!(tag.name, "strong");

        let tag = parse_html_tag("<BR/>").expect("tag");
        assert_eq!(tag.name, "br", "names are lowercased");
        assert!(tag.self_closing);

        let tag = parse_html_tag("<img src=i.png alt=A>").expect("tag");
        assert_eq!(tag.attr("src"), Some("i.png"));
        assert_eq!(tag.attr("alt"), Some("A"));

        let tag = parse_html_tag("<img src=i.png/>").expect("tag");
        assert_eq!(tag.attr("src"), Some("i.png"), "bare value stops at '/>'");
        assert!(tag.self_closing);
    }

    #[test]
    fn parse_html_tag_malformed_never_panics() {
        // Unterminated attribute/value: parsed as far as possible.
        let tag = parse_html_tag("<a href=").expect("partial tag");
        assert_eq!(tag.name, "a");
        assert_eq!(tag.attr("href"), Some(""));
        let tag = parse_html_tag("<a href=\"x").expect("partial tag");
        assert_eq!(tag.attr("href"), Some("x"));
        for raw in ["", "<", "</", "<>", "< a>", "plain", "<a = = >", "<//>"] {
            let _ = parse_html_tag(raw); // must not panic
        }
        assert!(parse_html_tag("plain").is_none());
        assert!(parse_html_tag("<>").is_none());
    }
}
