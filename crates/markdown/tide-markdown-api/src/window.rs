//! Dirty-window expansion for incremental reparse (design:
//! `docs/architecture/incremental-reparse.md` §2–§3).
//!
//! The design places this machinery in `tide-document::dirty`; it lives
//! here for now because the slice-2 file ownership covers only the
//! markdown crates, and `tide-markdown-api` already depends on
//! `tide-document`. Moving [`expand_dirty_window`] next to
//! `DirtyTracker` later is a pure relocation.
//!
//! Everything here is conservative by construction: whenever the
//! window cannot be proven to start and end at parser-safe reset
//! points (§2.2 of the design), or a global trigger (reference
//! definitions, `<details>` segmentation, oversized windows) fires,
//! the result is `None` and the caller falls back to a whole-document
//! parse. `None` is always safe; a wrong `Some` is the only failure
//! mode that matters.

use tide_document::{Block, BlockKind, Document, InlineKind};
use tide_types::SourceRange;

/// The hull of one edit (or one undo/redo group), in **post-edit**
/// coordinates: `range` covers the inserted text in the new source,
/// and `len_delta` is `inserted.len() − deleted.len()` summed over
/// the edit. This mirrors `tide_history::AppliedEdit` field for
/// field; the translation happens in `tide-app` (the only crate that
/// depends on both), so no new dependency edge is introduced here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditSpan {
    /// Post-edit range of the inserted hull.
    pub range: SourceRange,
    /// Net length change of the edit (`Σ(inserted − deleted)`).
    pub len_delta: isize,
}

impl EditSpan {
    /// Builds a span from its post-edit range and length delta.
    #[must_use]
    pub const fn new(range: SourceRange, len_delta: isize) -> Self {
        Self { range, len_delta }
    }

    /// The edit's end in **pre-edit** coordinates, or `None` when the
    /// span is incoherent (negative or before its start) — expansion
    /// treats that as a whole-parse fallback.
    fn pre_edit_end(&self) -> Option<usize> {
        let end = i64::try_from(self.range.end.get()).ok()? - self.len_delta as i64;
        let start = i64::try_from(self.range.start.get()).ok()?;
        if end < start || end < 0 {
            return None;
        }
        usize::try_from(end).ok()
    }

    /// Post-edit coordinates of a pre-edit byte offset that lies at
    /// or after the edit: offsets before the edit are unchanged,
    /// offsets at/after the pre-edit end shift by [`len_delta`](Self::len_delta),
    /// and offsets *inside* the replaced region have no well-defined
    /// image (`None`).
    fn shift_offset_from(&self, offset: usize, pre_edit_end: usize) -> Option<usize> {
        let start = self.range.start.get();
        if offset <= start {
            Some(offset)
        } else if offset >= pre_edit_end {
            let shifted = offset as i64 + self.len_delta as i64;
            usize::try_from(shifted).ok()
        } else {
            None
        }
    }

    /// Post-edit start of an old block, or `None` when the block
    /// begins inside the replaced region.
    fn block_start_post(&self, block: &Block, pre_edit_end: usize) -> Option<usize> {
        self.shift_offset_from(block.source.start.get(), pre_edit_end)
    }

    /// Post-edit end of an old block. A block that contains the edit
    /// has its end shifted by the delta; a block entirely before the
    /// edit is unchanged.
    fn block_end_post(&self, block: &Block, _pre_edit_end: usize) -> Option<usize> {
        let end = block.source.end.get();
        if end <= self.range.start.get() {
            Some(end)
        } else {
            let shifted = end as i64 + self.len_delta as i64;
            usize::try_from(shifted).ok()
        }
    }
}

/// Whether `byte` is at the start of a line in `source`: position 0,
/// or only spaces/tabs/`\r` between the previous `\n` and `byte`
/// (block sources begin at the first content byte, so ≤3 columns of
/// indentation still count as a line start). Returns `false` for
/// out-of-bounds or non-char-boundary offsets.
#[must_use]
pub fn is_line_start(source: &str, byte: usize) -> bool {
    if byte > source.len() || !source.is_char_boundary(byte) {
        return false;
    }
    if byte == 0 {
        return true;
    }
    match source[..byte].rfind('\n') {
        Some(newline) => source[newline + 1..byte]
            .chars()
            .all(|c| c == ' ' || c == '\t' || c == '\r'),
        None => source[..byte]
            .chars()
            .all(|c| c == ' ' || c == '\t' || c == '\r'),
    }
}

/// Whether `gap` (the source between two blocks) contains a blank
/// line: a newline, optional spaces/tabs/`\r`, then another newline.
/// CRLF gaps (`"\n\r\n"`) count. A single newline (adjacent lines)
/// does not.
#[must_use]
pub fn gap_has_blank_line(gap: &str) -> bool {
    let bytes = gap.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let mut j = i + 1;
            while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t' || bytes[j] == b'\r') {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'\n' {
                return true;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    false
}

/// Whether the gap between a block ending at `prev_end` and the
/// next block starting at `curr_start` contains a blank line.
/// Block source ranges commonly include one trailing line
/// terminator, so the raw slice can be a lone `"\n"` for what is
/// really a blank-line separation; one trailing terminator of the
/// previous block is credited before the blank-line test.
#[must_use]
pub fn gap_has_blank_line_between(source: &str, prev_end: usize, curr_start: usize) -> bool {
    if prev_end > curr_start || curr_start > source.len() {
        return false;
    }
    let bytes = source.as_bytes();
    let mut from = prev_end;
    if from > 0 && bytes.get(from - 1) == Some(&b'\n') {
        from -= 1;
        if from > 0 && bytes.get(from - 1) == Some(&b'\r') {
            from -= 1;
        }
    }
    match source.get(from..curr_start) {
        Some(gap) => gap_has_blank_line(gap),
        None => false,
    }
}

/// The source-free half of the §2.2 safe-start predicate: `block` is
/// a top-level `Heading`, `ThematicBreak`, or unquoted `Paragraph`
/// with nothing open around it (no quote/list/table/details/
/// footnote ancestry). The blank-line-gap half needs source text —
/// see [`expand_dirty_window`].
#[must_use]
pub fn is_safe_start_block(block: &Block) -> bool {
    matches!(
        block.kind,
        BlockKind::Heading { .. } | BlockKind::ThematicBreak | BlockKind::Paragraph
    ) && block.quote_level == 0
        && block.list_depth == 0
        && block.table_cell.is_none()
        && block.details_part.is_none()
        && block.footnote_label.is_none()
}

/// Whether `line` is a link/footnote reference-definition line,
/// `^\s{0,3}\[[^\]]+\]:` (the two design patterns share this shape;
/// `[^label]:` is the footnote case).
fn line_is_ref_definition(line: &str) -> bool {
    let mut indent = 0usize;
    let mut index = 0usize;
    // Width is measured in bytes; tabs count once, which matches the
    // `\s{0,3}` intent conservatively (a tab is ≤3 columns of indent
    // in the worst interpretation here, and any doubt falls back).
    for byte in line.bytes() {
        match byte {
            b' ' | b'\t' => {
                indent += 1;
                if indent > 3 {
                    return false;
                }
                index += 1;
            }
            _ => break,
        }
    }
    let rest = &line[index..];
    let Some(rest) = rest.strip_prefix('[') else {
        return false;
    };
    let Some(close) = rest.find(']') else {
        return false;
    };
    close > 0 && rest[close..].starts_with("]:")
}

/// Whether any line of `text` is a reference-definition line (see
/// the module docs). Exported for implementors that must re-check
/// regions outside the window itself (e.g. the gap before it).
#[must_use]
pub fn text_has_ref_definition_line(text: &str) -> bool {
    text.lines().any(line_is_ref_definition)
}

/// Case-insensitive ASCII substring search without allocating.
fn contains_ascii_ci(haystack: &str, needle_lowercase: &str) -> bool {
    let needle = needle_lowercase.as_bytes();
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

fn text_has_details_tag(text: &str) -> bool {
    contains_ascii_ci(text, "<details")
        || contains_ascii_ci(text, "</details")
        || contains_ascii_ci(text, "<summary")
}

/// Whether a span carries a reference-style destination dependency:
/// a `Link` with a `label` (resolved against a definition that may
/// live outside the window), or any footnote reference.
fn span_depends_on_definition(span: &tide_document::InlineSpan) -> bool {
    (span.kind == InlineKind::Link && span.label.is_some())
        || span.kind == InlineKind::FootnoteReference
}

fn block_depends_on_definition(block: &Block) -> bool {
    block.inlines.iter().any(span_depends_on_definition)
}

/// The §3.1a step-4 global triggers for an already-expanded window.
/// Returns `true` when the caller must fall back to a whole parse:
///
/// - a reference/footnote definition line in the window text;
/// - a `<details>`/`</details>`/`<summary` tag in the window text
///   (case-insensitive ASCII; v1 punts on details — design Q4);
/// - the window covering at least 50% of the source;
/// - an old window block depending on a definition (labelled link
///   or footnote reference — substring parsing could lose or invent
///   the resolution);
/// - a mid-paragraph `]:` in the window text (a definition the
///   line scan cannot see — design Q2) while any kept block might
///   reference a definition (labelled span or `[` in its text,
///   covering shortcut refs like `[b]` that left no span).
///
/// Implementors re-check this rather than trusting the caller's
/// expansion (design §3.2). A window that is not a valid char-boundary
/// slice of `source` also triggers.
#[must_use]
pub fn window_has_global_trigger(
    source: &str,
    window: SourceRange,
    previous: &Document,
    len_delta: isize,
) -> bool {
    let start = window.start.get();
    let end = window.end.get();
    let Some(text) = source.get(start..end) else {
        return true;
    };
    if !source.is_empty() && (end - start).saturating_mul(2) >= source.len() {
        return true;
    }
    if text_has_ref_definition_line(text) || text_has_details_tag(text) {
        return true;
    }
    // Old (pre-edit) window extent: the start is prefix-unshifted by
    // construction of a valid expansion; the end unshifts by delta.
    let end_pre = end as i64 - len_delta as i64;
    let in_old_window = |block: &Block| {
        let block_start = block.source.start.get() as i64;
        block_start >= start as i64 && block_start < end_pre
    };
    if previous
        .blocks
        .iter()
        .filter(|b| in_old_window(b))
        .any(block_depends_on_definition)
    {
        return true;
    }
    if text.contains("]:") {
        let kept_may_reference = previous
            .blocks
            .iter()
            .filter(|b| !in_old_window(b))
            .any(|b| block_depends_on_definition(b) || b.text.contains('['));
        if kept_may_reference {
            return true;
        }
    }
    false
}

/// Whether adjacent blocks `a` (previous) and `b` belong to one
/// container group that must be reparsed together: same table, same
/// `<details>` element, a contiguous list-item run, a quoted run, or
/// a footnote-definition `Other` block and its neighbour (design
/// §3.1a step 2).
fn same_group(a: &Block, b: &Block) -> bool {
    match (a.table_cell, b.table_cell) {
        (Some(x), Some(y)) if x.table_id == y.table_id => return true,
        _ => {}
    }
    match (a.details_id, b.details_id) {
        (Some(x), Some(y)) if x == y => return true,
        _ => {}
    }
    if matches!(a.kind, BlockKind::ListItem { .. }) && matches!(b.kind, BlockKind::ListItem { .. })
    {
        return true;
    }
    if a.quote_level > 0 && b.quote_level > 0 {
        return true;
    }
    a.footnote_label.is_some() || b.footnote_label.is_some()
}

/// Expands an edit hull to the smallest window that is safe to
/// reparse standalone, per design §3.1a. `None` means "whole-document
/// parse" (unsafe start reached the document edge without a safe
/// point, a global trigger fired, the window reached the 50% cap,
/// or the span/window is incoherent against `source`).
//
// The blank-line half of the safe-start predicate is evaluated
// against the *new* source at post-edit coordinates, which is what
// catches blank-line deletions/insertions at the window boundary.
pub fn expand_dirty_window(old: &Document, source: &str, edit: EditSpan) -> Option<SourceRange> {
    let blocks = &old.blocks;
    let pre_edit_end = edit.pre_edit_end()?;
    let edit_start = edit.range.start.get();
    if edit.range.end.get() > source.len() {
        return None;
    }
    if blocks.is_empty() {
        let window = SourceRange::from_usize_pair(0, source.len());
        return (!window_has_global_trigger(source, window, old, edit.len_delta)).then_some(window);
    }

    let touches = |block: &Block| {
        block.source.end.get() >= edit_start && block.source.start.get() <= pre_edit_end
    };
    // Step 1: b_lo = first block overlapping/touching the edit in
    // pre-edit coordinates (end-inclusive touch). Gap insertions
    // start at the following block.
    let mut b_lo = match blocks.iter().position(touches) {
        Some(index) => index,
        None => match blocks
            .iter()
            .position(|b| b.source.start.get() > edit_start)
        {
            Some(index) => {
                // An insertion with content in the gap before this
                // block would be excluded by a window starting at
                // the block: include the previous block instead
                // (the backward loop below then applies).
                let inserted = source.get(edit_start..edit.range.end.get()).unwrap_or("");
                if inserted.chars().any(|c| !c.is_whitespace()) && index > 0 {
                    index - 1
                } else {
                    index
                }
            }
            // Edit is in the trailing gap: include the last block.
            None => blocks.len() - 1,
        },
    };

    let safe_at = |index: usize| -> bool {
        let block = &blocks[index];
        if !is_safe_start_block(block) {
            return false;
        }
        if index == 0 {
            return true;
        }
        let (Some(prev_end), Some(start)) = (
            edit.block_end_post(&blocks[index - 1], pre_edit_end),
            edit.block_start_post(block, pre_edit_end),
        ) else {
            return false;
        };
        gap_has_blank_line_between(source, prev_end, start)
    };

    // Step 2 (backward): expand until a safe start, always including
    // the previous block of any container group.
    while b_lo > 0 && (!safe_at(b_lo) || same_group(&blocks[b_lo - 1], &blocks[b_lo])) {
        b_lo -= 1;
    }

    // Step 1 (forward anchor): first block starting at/after the
    // pre-edit edit end; the window always includes block b_lo.
    let after_edit = blocks
        .iter()
        .position(|b| b.source.start.get() >= pre_edit_end)
        .unwrap_or(blocks.len());
    let mut b_hi = after_edit.max((b_lo + 1).min(blocks.len()));

    // Step 3 (forward): include further blocks while the next block
    // is not a safe start, lost its blank-line gap in the new
    // source, or shares a group with the last included block.
    while b_hi < blocks.len() {
        let included = !safe_at(b_hi) || same_group(&blocks[b_hi - 1], &blocks[b_hi]) || {
            match (
                edit.block_end_post(&blocks[b_hi - 1], pre_edit_end),
                edit.block_start_post(&blocks[b_hi], pre_edit_end),
            ) {
                (Some(prev_end), Some(start)) => {
                    !gap_has_blank_line_between(source, prev_end, start)
                }
                _ => true,
            }
        };
        if included {
            b_hi += 1;
        } else {
            break;
        }
    }

    // Step 5: window in post-edit coordinates.
    let start = edit.block_start_post(&blocks[b_lo], pre_edit_end)?;
    let end = if b_hi < blocks.len() {
        edit.block_start_post(&blocks[b_hi], pre_edit_end)?
    } else {
        source.len()
    };
    if start > end || end > source.len() {
        return None;
    }
    if !is_line_start(source, start) {
        return None;
    }
    let window = SourceRange::from_usize_pair(start, end);

    // C1/Q2 gap guard: reference definitions have no blocks, so an
    // edit that overlaps no block may be editing a definition in
    // the gap. When any kept block could reference a definition
    // (labelled span, or `[` in its text covering shortcut refs
    // that left no span), a gap edit must fall back — the kept
    // destination could change invisibly. Edits inside a block are
    // not affected by this guard (their window is block-aligned,
    // and definition lines inside it are caught by the triggers
    // below).
    if !blocks.iter().any(touches) {
        let kept_suspect = blocks[..b_lo]
            .iter()
            .chain(&blocks[b_hi..])
            .any(|b| block_depends_on_definition(b) || b.text.contains('['));
        if kept_suspect {
            return None;
        }
    }

    // Step 4: global triggers (shared with implementors).
    if window_has_global_trigger(source, window, old, edit.len_delta) {
        return None;
    }
    Some(window)
}

#[cfg(test)]
mod tests {
    use tide_document::{BlockKind, InlineSpan};
    use tide_types::{ByteOffset, Revision};

    use super::*;

    fn block(kind: BlockKind, start: usize, end: usize, text: &str) -> Block {
        let mut block = Block::new(
            kind,
            SourceRange {
                start: ByteOffset(start),
                end: ByteOffset(end),
            },
        );
        block.text = text.to_owned();
        block
    }

    fn para(start: usize, end: usize, text: &str) -> Block {
        block(BlockKind::Paragraph, start, end, text)
    }

    fn doc(blocks: Vec<Block>) -> Document {
        let mut document = Document::new(Revision::INITIAL);
        document.blocks = blocks;
        document
    }

    fn span(start: usize, end: usize, len_delta: isize) -> EditSpan {
        EditSpan::new(
            SourceRange {
                start: ByteOffset(start),
                end: ByteOffset(end),
            },
            len_delta,
        )
    }

    /// Five paragraphs separated by blank lines; edits in the middle
    /// paragraph stay under the 50% cap.
    fn five_paras() -> (String, Document) {
        let source = "aaaa\n\nbbbb\n\ncccc\n\ndddd\n\neeee\n".to_owned();
        let at = |needle: &str| source.find(needle).expect("needle");
        let document = doc(vec![
            para(at("aaaa"), at("aaaa") + 4, "aaaa"),
            para(at("bbbb"), at("bbbb") + 4, "bbbb"),
            para(at("cccc"), at("cccc") + 4, "cccc"),
            para(at("dddd"), at("dddd") + 4, "dddd"),
            para(at("eeee"), at("eeee") + 4, "eeee"),
        ]);
        (source, document)
    }

    #[test]
    fn middle_paragraph_edit_window_is_that_paragraph() {
        let (source, document) = five_paras();
        let start = source.find("cccc").expect("cccc");
        let window = expand_dirty_window(&document, &source, span(start + 1, start + 2, 0))
            .expect("safe window");
        assert_eq!(
            window,
            SourceRange::from_usize_pair(start, start + 6),
            "window covers the edited paragraph plus its trailing blank gap \
             (end = next block's start, per design step 5)"
        );
    }

    #[test]
    fn whole_document_window_hits_the_fifty_percent_cap() {
        let source = "only paragraph here\n".to_owned();
        let document = doc(vec![para(0, 19, "only paragraph here")]);
        assert_eq!(
            expand_dirty_window(&document, &source, span(2, 3, 0)),
            None,
            "editing the only block expands to (nearly) the whole source"
        );
    }

    #[test]
    fn list_items_expand_to_the_whole_run_and_beyond() {
        // A list between two paragraphs: editing an item must pull
        // in the whole list run (group rule) and the paragraph
        // before it (ListItem is not a safe start).
        let source =
            "intro\n\n- one\n- two\n\noutro padding here\n\nmore padding here\n".to_owned();
        let at = |needle: &str| source.find(needle).expect("needle");
        let mut one = block(
            BlockKind::ListItem {
                prefix: "- ".to_owned(),
            },
            at("- one"),
            at("- one") + 5,
            "one",
        );
        assert!(one.set_list_depth(1));
        let mut two = block(
            BlockKind::ListItem {
                prefix: "- ".to_owned(),
            },
            at("- two"),
            at("- two") + 5,
            "two",
        );
        assert!(two.set_list_depth(1));
        let document = doc(vec![
            para(0, 5, "intro"),
            one,
            two,
            para(at("outro"), at("outro") + 18, "outro padding here"),
            para(at("more"), at("more") + 17, "more padding here"),
        ]);
        let window = expand_dirty_window(&document, &source, span(at("two") + 3, at("two") + 4, 0))
            .expect("window including the list");
        assert_eq!(
            window.start,
            ByteOffset(0),
            "starts at the preceding paragraph"
        );
        assert_eq!(
            window.end,
            ByteOffset(at("outro")),
            "ends at the blank gap before the following paragraph"
        );
    }

    #[test]
    fn ref_definition_line_in_window_triggers_fallback() {
        let (mut source, mut document) = five_paras();
        // Turn the middle paragraph's window text into a definition
        // by editing "cccc" into "[c]: https://example.com" shape is
        // exercised via the trigger directly (expansion input here is
        // the post-edit source).
        let start = source.find("cccc").expect("cccc");
        source.replace_range(start..start + 4, "[c]: https://example.com");
        document.blocks[2] = para(start, start + 23, "\\[c\\]: https://example.com");
        assert!(
            window_has_global_trigger(
                &source,
                SourceRange::from_usize_pair(start, start + 23),
                &document,
                19,
            ),
            "definition line in window must trigger"
        );
        assert!(line_is_ref_definition("[c]: https://example.com"));
        assert!(line_is_ref_definition("  [^n]: note"));
        assert!(!line_is_ref_definition("    [c]: indented code, not a def"));
        assert!(!line_is_ref_definition("[c] not a definition"));
        assert!(!line_is_ref_definition("[]: empty label"));
    }

    #[test]
    fn details_tag_in_window_triggers_fallback_case_insensitively() {
        let source = "before\n\n<DETAILS>\n\nbody text here\n\nafter padding\n";
        let document = doc(vec![
            para(0, 6, "before"),
            para(
                source.find("body").expect("body"),
                source.find("body").expect("body") + 9,
                "body text",
            ),
        ]);
        assert!(window_has_global_trigger(
            source,
            SourceRange::from_usize_pair(8, 30),
            &document,
            0,
        ));
        assert!(!window_has_global_trigger(
            "plain <div>html</div> text\n",
            SourceRange::from_usize_pair(0, 6),
            &doc(vec![para(0, 5, "plain")]),
            0,
        ));
    }

    #[test]
    fn labelled_link_in_old_window_triggers_fallback() {
        // The kept definition is outside the window; substring
        // parsing the use would lose its destination.
        let source = "aaaa padding\n\n[hello][world] and more padding text here\n\nzzzz padding\n";
        let at = |needle: &str| source.find(needle).expect("needle");
        let mut use_block = para(
            at("[hello]"),
            at("[hello]") + 38,
            "[hello][world] and more padding text here",
        );
        use_block.inlines.push(InlineSpan {
            kind: InlineKind::Link,
            source: SourceRange::from_usize_pair(at("[hello]"), at("[hello]") + 14),
            text: "hello".to_owned(),
            destination: Some("https://example.com".to_owned()),
            title: None,
            label: Some("world".to_owned()),
        });
        let document = doc(vec![
            para(0, 12, "aaaa padding"),
            use_block.clone(),
            para(at("zzzz"), at("zzzz") + 12, "zzzz padding"),
        ]);
        assert!(window_has_global_trigger(
            source,
            SourceRange::from_usize_pair(at("[hello]"), at("[hello]") + 38),
            &document,
            0,
        ));
        // The same block outside the window (kept) does not trigger
        // on its own when the window carries no definition syntax.
        assert!(!window_has_global_trigger(
            source,
            SourceRange::from_usize_pair(at("zzzz"), at("zzzz") + 12),
            &document,
            0,
        ));
        let _ = use_block;
    }

    #[test]
    fn gap_and_line_start_helpers() {
        assert!(is_line_start("abc\ndef", 0));
        assert!(is_line_start("abc\ndef", 4));
        assert!(
            is_line_start("abc\n  def", 6),
            "indented content still a line start"
        );
        assert!(!is_line_start("abc\ndef", 5), "mid-word is not");
        assert!(!is_line_start("abc", 9), "out of bounds is not");
        assert!(gap_has_blank_line("\n\n"));
        assert!(gap_has_blank_line("\n  \n"));
        assert!(gap_has_blank_line("\r\n\r\n"));
        assert!(gap_has_blank_line("\n\r\n"));
        assert!(!gap_has_blank_line("\n"));
        assert!(!gap_has_blank_line(""));
        assert!(!gap_has_blank_line("\n  next"));
    }

    #[test]
    fn gap_edit_with_kept_reference_suspect_falls_back() {
        // The definition lives in the gap (no block). Editing its
        // URL overlaps no block while a kept block textually
        // references it (`[hello][world]` / shortcut `[b]` shape):
        // expansion must fall back (C1/Q2).
        let old_source = "[hello][world] via def\n\n[world]: https://old.example\n\npadding para here\n\nmore padding here\n";
        let source = old_source.replace("old.example", "new.example");
        let at = |needle: &str| old_source.find(needle).expect("needle");
        let pad_at = at("padding para here");
        let document = doc(vec![
            para(0, 23, "[hello][world] via def"),
            para(pad_at, pad_at + 17, "padding para here"),
            para(
                at("more padding"),
                at("more padding") + 17,
                "more padding here",
            ),
        ]);
        let url_at = at("old.example");
        assert_eq!(
            expand_dirty_window(&document, &source, span(url_at, url_at + 3, 0)),
            None,
            "editing a definition in the gap must fall back"
        );
        // An ordinary edit inside the padding paragraph stays
        // windowed: the kept reference is unaffected.
        let window = expand_dirty_window(&document, &source, span(pad_at + 1, pad_at + 2, 0))
            .expect("in-block prose edit stays windowed");
        assert_eq!(window.start, ByteOffset(pad_at));
    }

    #[test]
    fn trait_default_parse_windowed_declines() {
        // A parser implementing only `parse` gets the default
        // windowed behaviour: `Ok(None)` — callers whole-parse,
        // exactly as before this API existed (design §3.2).
        use crate::MarkdownParser as _;

        struct ParseOnly;
        impl crate::MarkdownParser for ParseOnly {
            fn parse(
                &self,
                _source: &str,
                revision: Revision,
            ) -> Result<Document, crate::ParseError> {
                Ok(Document::new(revision))
            }
        }
        let previous = Document::new(Revision::INITIAL);
        let req = crate::WindowedParseRequest {
            source: "hello\n",
            revision: Revision(1),
            window: SourceRange::from_usize_pair(0, 5),
            previous: &previous,
            len_delta: 0,
        };
        assert_eq!(
            ParseOnly.parse_windowed(req).expect("default windowed"),
            None
        );
        assert_eq!(
            ParseOnly
                .parse("hello\n", Revision(1))
                .expect("whole parse")
                .revision,
            Revision(1)
        );
    }

    #[test]
    fn incoherent_span_falls_back() {
        let (source, document) = five_paras();
        // len_delta inconsistent with the range: pre-edit end before start.
        assert_eq!(
            expand_dirty_window(&document, &source, span(10, 12, 5)),
            None
        );
        // Range past the end of the new source.
        assert_eq!(
            expand_dirty_window(&document, &source, span(0, source.len() + 4, 4)),
            None
        );
    }
}
