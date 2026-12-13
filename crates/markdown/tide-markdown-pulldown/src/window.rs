//! Windowed reparse for [`PulldownParser`](crate::PulldownParser)
//! (design §3.4): parse the window substring from empty state,
//! rebase its offsets into full-source coordinates, verify
//! resynchronisation against the pre-edit document's suffix, then
//! splice the window blocks into a clone of the previous document
//! (§3.4 step 6) so the result is the full document a
//! whole-document parse would produce.
//!
//! Safety first: every check that cannot be proven returns
//! `Ok(None)` ("fall back to a whole-document parse"). The checks
//! re-derive the §2.2 safe-start predicate and the §3.1a global
//! triggers from `req.previous` instead of trusting the caller's
//! expansion, and the resync verification at the end catches
//! windows whose substring parse disagrees with the expected
//! boundary blocks (the fence-swallow case, C7, is caught here:
//! the substring parse runs to the window end, so the gap before
//! the suffix block is not blank and verification fails).

use tide_document::{Block, Document};
use tide_markdown_api::{
    ByteOffset, ParseError, SourceRange, WindowedParseRequest, gap_has_blank_line,
    gap_has_blank_line_between, is_line_start, is_safe_start_block, text_has_ref_definition_line,
    window_has_global_trigger,
};

use crate::events::{self, WindowSeed};

fn shift_range(range: &mut SourceRange, by: usize) {
    range.start = ByteOffset(range.start.get() + by);
    range.end = ByteOffset(range.end.get() + by);
}

/// Rebases every offset of `block` by `by` bytes (window blocks are
/// rebased into full-source coordinates here; suffix shifting by
/// `len_delta` happens inside `Document::splice_window`).
fn shift_block(block: &mut Block, by: usize) {
    shift_range(&mut block.source, by);
    for grapheme in &mut block.grapheme_sources {
        shift_range(grapheme, by);
    }
    for span in &mut block.inlines {
        shift_range(&mut span.source, by);
    }
}

/// §3.4 step 6: clone `previous` and splice the rebased window
/// blocks `[lo, hi)` (pre-edit indexing) in, shifting the suffix
/// by `len_delta` and renumbering suffix table/details ids.
/// `None` from `splice_window` (incoherent range/shift) becomes
/// the windowed fallback signal.
///
/// The returned [`tide_document::SpliceInfo`] remap is discarded:
/// the §3.1a global trigger declines every window containing a
/// `<details>` tag, so any splice that reaches here has no window
/// `Open` blocks and Δ_details = 0 — the remap is the identity and
/// a collapsed set carries over unchanged. Relaxing the details
/// trigger (slice 5) would need splice-in-App to surface a
/// non-identity remap to the caller.
fn splice_into(
    previous: &Document,
    lo: usize,
    hi: usize,
    new_blocks: Vec<Block>,
    len_delta: isize,
    revision: tide_markdown_api::Revision,
) -> Option<Document> {
    let mut document = previous.clone();
    document.splice_window(lo, hi, new_blocks, len_delta, revision)?;
    Some(document)
}

/// Implements `MarkdownParser::parse_windowed` for the pulldown
/// parser. See the module docs for the verification contract.
pub(crate) fn parse_windowed(
    req: WindowedParseRequest<'_>,
    options: pulldown_cmark::Options,
    badge_endpoint_host: &str,
) -> Result<Option<Document>, ParseError> {
    let source = req.source;
    let (window_start, window_end) = (req.window.start.get(), req.window.end.get());
    let Some(text) = source.get(window_start..window_end) else {
        return Ok(None);
    };
    if !is_line_start(source, window_start) {
        return Ok(None);
    }
    // Global triggers (reference definitions, details tags, the
    // 50% cap, definition-dependent spans): re-checked here, never
    // trusted from the caller.
    if window_has_global_trigger(source, req.window, req.previous, req.len_delta) {
        return Ok(None);
    }

    let blocks = &req.previous.blocks;
    if blocks.is_empty() {
        // No prefix to seed from and no suffix to resync against:
        // only a whole-source window is provably a substring parse
        // (and then the substring parse *is* the full document —
        // no splice needed).
        if window_start != 0 || window_end != source.len() {
            return Ok(None);
        }
        return Ok(Some(events::run(
            text,
            req.revision,
            options,
            WindowSeed::default(),
            badge_endpoint_host,
        )));
    }

    // The block at the window start (pre-edit coordinates; a valid
    // window start is prefix-unshifted) must exist exactly there
    // and pass the safe-start predicate, including a blank-line
    // gap after the previous block in the new source.
    let lo_idx = blocks
        .iter()
        .position(|b| b.source.start.get() >= window_start)
        .unwrap_or(blocks.len());
    if lo_idx >= blocks.len() || blocks[lo_idx].source.start.get() != window_start {
        return Ok(None);
    }
    if !is_safe_start_block(&blocks[lo_idx]) {
        return Ok(None);
    }
    if lo_idx > 0 {
        let prev_end = blocks[lo_idx - 1].source.end.get();
        let Some(gap) = source.get(prev_end..window_start) else {
            return Ok(None);
        };
        if !gap_has_blank_line_between(source, prev_end, window_start) {
            return Ok(None);
        }
        // The gap immediately before the window is where an edited
        // reference definition would hide (definitions have no
        // blocks, so expansion may have started the window after
        // them). If it now carries a definition line — or a
        // mid-paragraph `]:` while any prefix block could
        // reference a definition — a kept destination may have
        // changed invisibly: fall back.
        if text_has_ref_definition_line(gap) {
            return Ok(None);
        }
        if gap.contains("]:")
            && blocks[..lo_idx].iter().any(|b| {
                b.text.contains('[')
                    || b.inlines
                        .iter()
                        .any(|s| s.kind == tide_document::InlineKind::Link && s.label.is_some())
            })
        {
            return Ok(None);
        }
    }

    // The next old suffix block is the first whose shifted start
    // reaches the window end; it must land exactly there (or the
    // window must run to EOF) and itself be a safe start.
    let end_pre = window_end as i64 - req.len_delta as i64;
    if end_pre < 0 {
        return Ok(None);
    }
    let hi_idx = blocks
        .iter()
        .position(|b| (b.source.start.get() as i64) >= end_pre)
        .unwrap_or(blocks.len());
    if hi_idx < blocks.len() {
        let shifted_start = blocks[hi_idx].source.start.get() as i64 + req.len_delta as i64;
        if shifted_start != window_end as i64 || !is_safe_start_block(&blocks[hi_idx]) {
            return Ok(None);
        }
    } else if window_end != source.len() {
        return Ok(None);
    }

    // Seed parse-local counters from the prefix blocks so table and
    // details ordinals continue the whole-parse sequence.
    let next_table_id = blocks[..lo_idx]
        .iter()
        .filter_map(|b| b.table_cell.map(|c| c.table_id))
        .max()
        .map_or(0, |max| max.saturating_add(1));
    let details_next_id = blocks[..lo_idx]
        .iter()
        .filter_map(|b| b.details_id)
        .max()
        .map_or(1, |m| m.saturating_add(1));

    let mut document = events::run(
        text,
        req.revision,
        options,
        WindowSeed {
            next_table_id,
            details_next_id,
        },
        badge_endpoint_host,
    );
    for block in &mut document.blocks {
        shift_block(block, window_start);
    }
    if document.blocks.iter().any(|b| b.validate().is_err()) {
        return Ok(None);
    }

    // Resync verification: the windowed parse must start exactly
    // where the old window block started, end by the window end,
    // and leave a blank-line gap before the (shifted) suffix block.
    if document.blocks.is_empty() {
        // An empty result is only credible for a whitespace-only
        // window (e.g. the edited blocks were deleted outright);
        // non-whitespace that produced no blocks means the
        // substring parse disagreed with a whole parse (link
        // definitions are trigger-guarded above, anything else is
        // doubt).
        if !text.trim().is_empty() {
            return Ok(None);
        }
        if hi_idx < blocks.len() && !text.is_empty() && !gap_has_blank_line(text) {
            return Ok(None);
        }
        // Empty window blocks: splice deletes [lo, hi) outright
        // (e.g. delete-all over an empty source).
        return Ok(splice_into(
            req.previous,
            lo_idx,
            hi_idx,
            document.blocks,
            req.len_delta,
            req.revision,
        ));
    }
    if document.blocks[0].source.start.get() != window_start {
        return Ok(None);
    }
    let last_end = document
        .blocks
        .last()
        .expect("non-empty checked above")
        .source
        .end
        .get();
    if last_end > window_end {
        return Ok(None);
    }
    if hi_idx < blocks.len() && !gap_has_blank_line_between(source, last_end, window_end) {
        return Ok(None);
    }
    // Resync verified: produce the full spliced document (§3.4
    // step 6). A splice rejection is a plain fallback.
    Ok(splice_into(
        req.previous,
        lo_idx,
        hi_idx,
        document.blocks,
        req.len_delta,
        req.revision,
    ))
}

#[cfg(test)]
mod tests {
    use std::ops::Range;

    use tide_document::Document;
    use tide_markdown_api::{
        EditSpan, MarkdownParser as _, Revision, SourceRange, WindowedParseRequest,
        expand_dirty_window,
    };

    use super::super::PulldownParser;

    /// Three filler paragraphs: enough bulk that a one-block window
    /// stays under the 50% cap, with safe neighbours on both sides.
    const PAD: &str = "filler paragraph one\n\nfiller paragraph two\n\nfiller paragraph three\n\n";
    const PAD_AFTER: &str = "filler closing one\n\nfiller closing two\n\nfiller closing three\n";

    fn parse(source: &str, revision: Revision) -> Document {
        parse_with(&PulldownParser::new(), source, revision)
    }

    fn parse_with(parser: &PulldownParser, source: &str, revision: Revision) -> Document {
        parser.parse(source, revision).expect("parse")
    }

    /// Applies a single replacement to `old` and returns the new
    /// source plus its post-edit `EditSpan`.
    fn edited(old: &str, at: Range<usize>, replacement: &str) -> (String, EditSpan) {
        let mut new = old.to_owned();
        new.replace_range(at.clone(), replacement);
        let delta = replacement.len() as isize - (at.end - at.start) as isize;
        (
            new,
            EditSpan::new(
                SourceRange::from_usize_pair(at.start, at.start + replacement.len()),
                delta,
            ),
        )
    }

    fn find(old: &str, needle: &str) -> Range<usize> {
        let start = old.find(needle).expect("needle present");
        start..start + needle.len()
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Outcome {
        /// Windowed parse succeeded and equals the full parse.
        Equal,
        /// Expansion declined (whole parse).
        FallbackExpand,
        /// Expansion produced a window but the implementor declined.
        FallbackParse,
    }

    /// The §4 oracle for one edit: if a windowed result is
    /// produced at all, it must equal the whole parse of the new
    /// source exactly (derived `PartialEq` on the whole document,
    /// ids included — slice 3 splices inside the implementor, so
    /// `Some` is a full document, not a window slice). The
    /// per-block loop names the first divergence before the
    /// whole-document equality assert. `Ok(None)` at either level
    /// is acceptable.
    fn run_case(name: &str, old: &str, new: &str, span: EditSpan) -> Outcome {
        run_case_with(&PulldownParser::new(), name, old, new, span)
    }

    fn run_case_with(
        parser: &PulldownParser,
        name: &str,
        old: &str,
        new: &str,
        span: EditSpan,
    ) -> Outcome {
        let previous = parse_with(parser, old, Revision::INITIAL);
        let full = parse_with(parser, new, Revision(1));
        let Some(window) = expand_dirty_window(&previous, new, span) else {
            return Outcome::FallbackExpand;
        };
        let req = WindowedParseRequest {
            source: new,
            revision: Revision(1),
            window,
            previous: &previous,
            len_delta: span.len_delta,
        };
        let Some(windowed) = parser.parse_windowed(req).expect("windowed parse") else {
            return Outcome::FallbackParse;
        };
        assert_eq!(windowed.revision, Revision(1), "{name}: revision");
        assert_eq!(
            windowed.blocks.len(),
            full.blocks.len(),
            "{name}: window {:?} block count differs (windowed {:?} vs full {:?})",
            window,
            windowed
                .blocks
                .iter()
                .map(|b| (b.source, b.kind.clone(), b.text.clone()))
                .collect::<Vec<_>>(),
            full.blocks
                .iter()
                .map(|b| (b.source, b.kind.clone(), b.text.clone()))
                .collect::<Vec<_>>()
        );
        for (index, (got, want)) in windowed.blocks.iter().zip(&full.blocks).enumerate() {
            assert_eq!(
                got, want,
                "{name}: block {index} differs\n got: {got:?}\nwant: {want:?}"
            );
            got.validate().expect("spliced block is coherent");
        }
        assert_eq!(windowed, full, "{name}: spliced document != full parse");
        Outcome::Equal
    }

    fn case(old: String, at: Range<usize>, replacement: &str, name: &str) -> Outcome {
        case_with(&PulldownParser::new(), old, at, replacement, name)
    }

    fn case_with(
        parser: &PulldownParser,
        old: String,
        at: Range<usize>,
        replacement: &str,
        name: &str,
    ) -> Outcome {
        let (new, span) = edited(&old, at, replacement);
        run_case_with(parser, name, &old, &new, span)
    }

    #[test]
    fn oracle_prose_heading_and_emphasis_edits() {
        let old = format!("{PAD}alpha bravo charlie\n\n{PAD_AFTER}");
        assert_eq!(
            case(old.clone(), find(&old, "bravo"), "BRAVO", "prose"),
            Outcome::Equal
        );
        let old = format!("{PAD}# Old Title\n\n{PAD_AFTER}");
        assert_eq!(
            case(old.clone(), find(&old, "Old"), "New", "heading"),
            Outcome::Equal
        );
        let old = format!("{PAD}some *emphasis* here now\n\n{PAD_AFTER}");
        assert_eq!(
            case(old.clone(), find(&old, "emphasis"), "stress", "emphasis"),
            Outcome::Equal
        );
    }

    #[test]
    fn oracle_lists_renumber_and_task_flip() {
        let old = format!("{PAD}- one\n- two\n- three\n\n{PAD_AFTER}");
        assert_eq!(
            case(old.clone(), find(&old, "two"), "TWO", "list item"),
            Outcome::Equal
        );
        let old = format!("{PAD}1. a\n2. b\n3. c\n\n{PAD_AFTER}");
        let at = find(&old, "2. b");
        assert_eq!(
            case(
                old.clone(),
                at.start..at.start,
                "2. inserted\n",
                "renumber insert"
            ),
            Outcome::Equal
        );
        let old = format!("{PAD}- [ ] todo\n- [x] done\n\n{PAD_AFTER}");
        let at = find(&old, "[ ]");
        assert_eq!(case(old.clone(), at, "[x]", "task flip"), Outcome::Equal);
    }

    #[test]
    fn oracle_loose_tight_blank_line_toggle() {
        let old = format!("{PAD}- one\n- two\n\n{PAD_AFTER}");
        let at = find(&old, "- two");
        assert_eq!(
            case(old.clone(), at.start..at.start, "\n", "tight to loose"),
            Outcome::Equal
        );
    }

    #[test]
    fn oracle_tables_seed_ids_and_alignments() {
        // Editing the second table exercises WindowSeed: its cells
        // must carry table_id 1, as in the whole parse.
        let old = format!(
            "{PAD}| A |\n|---|\n| 1 |\n\nmiddle para here\n\n| B | C |\n|---|---|\n| 2 | 3 |\n\n{PAD_AFTER}"
        );
        let at = find(&old, "| 2 |");
        assert_eq!(
            case(
                old.clone(),
                (at.start + 2)..(at.start + 3),
                "two",
                "second table cell"
            ),
            Outcome::Equal
        );
        let old = format!("{PAD}| A | B |\n|:--|--:|\n| 1 | 2 |\n\n{PAD_AFTER}");
        assert_eq!(
            case(old.clone(), find(&old, ":--"), ":--:", "align edit"),
            Outcome::Equal
        );
        // A paragraph that becomes a table when the delimiter row
        // is inserted under it (C4/C8 handled by expansion).
        let old = format!("{PAD}A | B\n\n{PAD_AFTER}");
        let at = find(&old, "A | B");
        assert_eq!(
            case(
                old.clone(),
                at.end..at.end,
                "\n|---|---|\n| 1 | 2 |",
                "para to table"
            ),
            Outcome::Equal
        );
    }

    #[test]
    fn oracle_suffix_shift_and_table_insert_splice() {
        // Slice 3: every Equal below now asserts spliced == full
        // parse over the *whole* document, so suffix blocks
        // (shifted sources, renumbered table ids) are proven, not
        // just the window slice.
        // Positive len_delta in a paragraph before a trailing table.
        let old = format!("{PAD}alpha bravo\n\n| A |\n|---|\n| 1 |\n\n{PAD_AFTER}");
        assert_eq!(
            case(
                old.clone(),
                find(&old, "bravo"),
                "BRAVO!!",
                "shift +2 before table"
            ),
            Outcome::Equal
        );
        // Negative len_delta before a trailing table.
        let old = format!("{PAD}alpha BRAVOBRAVO\n\n| A |\n|---|\n| 1 |\n\n{PAD_AFTER}");
        assert_eq!(
            case(
                old.clone(),
                find(&old, "BRAVOBRAVO"),
                "x",
                "shift -9 before table"
            ),
            Outcome::Equal
        );
        // Growing the second table's cell before trailing prose:
        // seeded table_id 1 must stay unique/sequential post-splice.
        let old = format!(
            "{PAD}| A |\n|---|\n| 1 |\n\nmiddle para here\n\n| B | C |\n|---|---|\n| 2 | 3 |\n\n{PAD_AFTER}"
        );
        let at = find(&old, "| 2 |");
        assert_eq!(
            case(
                old.clone(),
                (at.start + 2)..(at.start + 3),
                "two-two",
                "second table grow"
            ),
            Outcome::Equal
        );
        // A paragraph becoming a table before an existing table:
        // the following table renumbers after the inserted one.
        let old = format!("{PAD}A | B\n\n| C |\n|---|\n| 9 |\n\n{PAD_AFTER}");
        let at = find(&old, "A | B");
        assert_eq!(
            case(
                old.clone(),
                at.end..at.end,
                "\n|---|---|\n| 1 | 2 |",
                "table insert before table"
            ),
            Outcome::Equal
        );
    }

    #[test]
    fn oracle_fence_quote_alert_and_lazy_continuation() {
        let old = format!("{PAD}```rust\nlet a = 1;\n```\n\n{PAD_AFTER}");
        assert_eq!(
            case(old.clone(), find(&old, "1;"), "2;", "fence body"),
            Outcome::Equal
        );
        let old = format!("{PAD}> quoted text here\n\n{PAD_AFTER}");
        assert_eq!(
            case(old.clone(), find(&old, "quoted"), "changed", "quote text"),
            Outcome::Equal
        );
        let old = format!("{PAD}> [!NOTE]\n> Heads up\n\n{PAD_AFTER}");
        assert_eq!(
            case(old.clone(), find(&old, "NOTE"), "TIP", "alert flip"),
            Outcome::Equal
        );
        let old = format!("{PAD}> quoted line one\nlazy continuation\n\n{PAD_AFTER}");
        assert_eq!(
            case(old.clone(), find(&old, "one"), "1", "lazy continuation"),
            Outcome::Equal
        );
    }

    #[test]
    fn oracle_setext_edits() {
        let old = format!("{PAD}Old Title\n=========\n\n{PAD_AFTER}");
        assert_eq!(
            case(old.clone(), find(&old, "Old"), "New", "setext title"),
            Outcome::Equal
        );
        let old = format!("{PAD}Title Candidate\n\n{PAD_AFTER}");
        let at = find(&old, "Title Candidate");
        assert_eq!(
            case(old.clone(), at.end..at.end, "\n=========", "setext insert"),
            Outcome::Equal
        );
    }

    #[test]
    fn oracle_crlf_and_combining_grapheme_edits() {
        let pad_crlf = PAD.replace('\n', "\r\n");
        let after_crlf = PAD_AFTER.replace('\n', "\r\n");
        let old = format!("{pad_crlf}alpha bravo\r\n\r\n{after_crlf}");
        assert_eq!(
            case(old.clone(), find(&old, "bravo"), "BRAVO", "crlf prose"),
            Outcome::Equal
        );
        let old = format!("{PAD}cafe\u{301} word here\n\n{PAD_AFTER}");
        assert_eq!(
            case(
                old.clone(),
                find(&old, "word"),
                "term",
                "combining grapheme neighbour"
            ),
            Outcome::Equal
        );
    }

    #[test]
    fn oracle_html_block_edit() {
        let old = format!("{PAD}<div>\nraw content here\n</div>\n\n{PAD_AFTER}");
        let outcome = case(old.clone(), find(&old, "raw"), "cooked", "html block");
        assert_eq!(outcome, Outcome::Equal);
    }

    #[test]
    fn oracle_custom_endpoint_badge_edit() {
        // The windowed path must thread the parser's configured
        // badge endpoint exactly like the whole parse: editing prose
        // around a custom-endpoint badge windows successfully and
        // reproduces the full custom-endpoint parse (Badge inline,
        // not Image) byte-for-byte.
        let parser = PulldownParser::new().with_endpoint_host("badges.example.com");
        let old = format!(
            "{PAD}![x](https://badges.example.com/badge/build-passing-green) here now\n\n{PAD_AFTER}"
        );
        let full_old = parse_with(&parser, &old, Revision::INITIAL);
        assert!(
            full_old.blocks.iter().any(|block| block
                .inlines
                .iter()
                .any(|span| span.kind == tide_document::InlineKind::Badge)),
            "custom badge in whole parse: {:?}",
            full_old.blocks
        );
        assert_eq!(
            case_with(
                &parser,
                old.clone(),
                find(&old, "here"),
                "there",
                "custom endpoint badge prose"
            ),
            Outcome::Equal
        );
    }

    #[test]
    fn oracle_structured_html_block_and_table_id_seed() {
        // Phase A2: a structured HTML paragraph is a safe window
        // start and the substring parse must reproduce it exactly.
        let old = format!("{PAD}<p align=\"center\">hello world</p>\n\n{PAD_AFTER}");
        assert_eq!(
            case(old.clone(), find(&old, "hello"), "HELLO", "structured html"),
            Outcome::Equal
        );
        // An HTML table before a Markdown table: editing the
        // Markdown table must seed its id after the HTML table's
        // (WindowSeed from prefix table ids), matching the full
        // parse — HTML tables allocate through the same counter.
        let old = format!(
            "{PAD}<table><tr><th>A</th></tr><tr><td>1</td></tr></table>\n\n\
             | B |\n|---|\n| 2 |\n\n{PAD_AFTER}"
        );
        assert_eq!(
            case(
                old.clone(),
                find(&old, "| 2 |"),
                "| two |",
                "markdown table after html table"
            ),
            Outcome::Equal
        );
    }

    #[test]
    fn oracle_structured_html_crlf_edit() {
        // Structured HTML over CRLF line endings: the substring
        // (windowed) parse builds its offset map from the window
        // substring's own raw slice, so it must reproduce the
        // whole-document parse exactly.
        let pad_crlf = PAD.replace('\n', "\r\n");
        let after_crlf = PAD_AFTER.replace('\n', "\r\n");
        let old = format!("{pad_crlf}<div>\r\nhello world\r\n</div>\r\n\r\n{after_crlf}");
        assert_eq!(
            case(
                old.clone(),
                find(&old, "hello"),
                "HELLO",
                "structured html crlf"
            ),
            Outcome::Equal
        );
    }

    #[test]
    fn oracle_edit_at_document_edges() {
        let old = format!("# Title here\n\n{PAD}{PAD_AFTER}");
        assert_eq!(
            case(old.clone(), find(&old, "Title"), "Heading", "edit at 0"),
            Outcome::Equal
        );
        // Delete-everything collapses to the empty window over the
        // empty source — trivially the whole parse. Insert-into-
        // empty expands past the 50% cap: always a whole parse.
        let old = "one para\n\ntwo para\n";
        let (new, span) = edited(old, 0..old.len(), "");
        assert_eq!(run_case("delete all", old, &new, span), Outcome::Equal);
        let (new, span) = edited("", 0..0, "hello para\n");
        assert_eq!(
            run_case("insert into empty", "", &new, span),
            Outcome::FallbackExpand
        );
    }

    #[test]
    fn fallback_reference_definition_edits() {
        // C1: editing the definition URL (in the gap, no block).
        let old =
            format!("{PAD}[hello][world] link\n\n[world]: https://old.example\n\n{PAD_AFTER}");
        assert_eq!(
            case(
                old.clone(),
                find(&old, "old.example"),
                "new.example",
                "def url"
            ),
            Outcome::FallbackExpand
        );
        // C1: editing the use's label.
        assert_eq!(
            case(old.clone(), find(&old, "[hello]"), "[hallo]", "use label"),
            Outcome::FallbackExpand
        );
        // Prose elsewhere in a reference-link document: the kept
        // destination is untouched, so the window is provably fine.
        let at = find(&old, "paragraph two");
        assert_eq!(
            case(
                old.clone(),
                (at.start + 10)..(at.start + 13),
                "2",
                "prose elsewhere"
            ),
            Outcome::Equal
        );
    }

    #[test]
    fn fallback_shortcut_ref_suspect() {
        // Q2: inserting a definition that would turn the kept
        // shortcut `[b]` (plain text, no span) into a link.
        let old = format!("{PAD}See [b] here now\n\n{PAD_AFTER}");
        let at = find(&old, "See [b] here now");
        assert_eq!(
            case(
                old.clone(),
                (at.end + 2)..(at.end + 2),
                "[b]: https://x.example\n\n",
                "shortcut def insert"
            ),
            Outcome::FallbackExpand
        );
    }

    #[test]
    fn fallback_details_constructs() {
        // C5 v1: any details tag in the window declines.
        let old = format!(
            "{PAD}<details>\n<summary>T</summary>\n\nBody text here.\n\n</details>\n\n{PAD_AFTER}"
        );
        assert_eq!(
            case(old.clone(), find(&old, "Body"), "Changed", "details body"),
            Outcome::FallbackExpand
        );
        // Inserting a details element before a paragraph inserts
        // content the following-block window would exclude.
        let old = format!("{PAD}target para here\n\n{PAD_AFTER}");
        let at = find(&old, "target");
        let outcome = case(
            old.clone(),
            at.start..at.start,
            "<details>\n<summary>T</summary>\n\n",
            "details insert",
        );
        assert_ne!(outcome, Outcome::Equal, "details insert must not window");
    }

    #[test]
    fn fallback_footnote_constructs() {
        // C9: renaming the definition label.
        let old = format!("{PAD}Text[^n] here.\n\n[^n]: note text\n\n{PAD_AFTER}");
        let at = find(&old, "[^n]: note");
        assert_eq!(
            case(
                old.clone(),
                (at.start + 2)..(at.start + 3),
                "m",
                "footnote rename"
            ),
            Outcome::FallbackExpand
        );
        // Editing prose in the referencing paragraph: the
        // reference's definition may live outside the window (Q1),
        // so v1 declines whenever the old window holds a reference.
        assert_eq!(
            case(
                old.clone(),
                find(&old, "here"),
                "there",
                "footnote ref prose"
            ),
            Outcome::FallbackExpand
        );
    }

    #[test]
    fn fallback_fence_swallow_and_heading_insert() {
        // C7: a fence inserted before a paragraph with a blank gap
        // after it — resync must refuse rather than lose the
        // swallowed blocks.
        let old = format!("{PAD}before para\n\ntarget para\n\n{PAD_AFTER}");
        let at = find(&old, "target");
        let outcome = case(old.clone(), at.start..at.start, "```\n", "fence insert");
        assert_ne!(outcome, Outcome::Equal);
        // C7 inside a multi-line paragraph: the substring parse
        // runs to the window end, so the suffix gap check refuses.
        let old = format!("{PAD}first line\nsecond line\n\n{PAD_AFTER}");
        let at = find(&old, "second");
        let outcome = case(old.clone(), at.start..at.start, "```\n", "mid-para fence");
        assert_ne!(outcome, Outcome::Equal);
        // C8: inserting a heading before a paragraph — the window
        // starts exactly at the insertion point (the following
        // block's pre-edit start), so the substring parse includes
        // the inserted heading and matches the full parse.
        let old = format!("{PAD}first part here\n\nsecond part here\n\n{PAD_AFTER}");
        let at = find(&old, "second");
        assert_eq!(
            case(
                old.clone(),
                at.start..at.start,
                "# Inserted\n\n",
                "heading insert"
            ),
            Outcome::Equal
        );
    }

    #[test]
    fn implementor_rechecks_hand_made_windows() {
        // A caller-supplied window starting mid-list, at a quote,
        // or over a definition line must be refused even though
        // expansion was bypassed (design §3.2: expansion is not
        // trusted).
        let old = format!(
            "{PAD}- one\n- two\n\n> quoted text\n\n[hello][world]\n\n[world]: https://x.example\n\n{PAD_AFTER}"
        );
        let previous = parse(&old, Revision::INITIAL);
        let try_window = |window: SourceRange| {
            PulldownParser::new()
                .parse_windowed(WindowedParseRequest {
                    source: &old,
                    revision: Revision(1),
                    window,
                    previous: &previous,
                    len_delta: 0,
                })
                .expect("windowed parse")
        };
        let mid_list = find(&old, "- two");
        assert_eq!(
            try_window(SourceRange::from_usize_pair(
                mid_list.start,
                mid_list.end + 2
            )),
            None,
            "mid-list start is not a parser-safe reset"
        );
        let quote = find(&old, "> quoted");
        assert_eq!(
            try_window(SourceRange::from_usize_pair(quote.start, quote.end + 6)),
            None,
            "quoted block start is not a parser-safe reset"
        );
        let use_at = find(&old, "[hello][world]");
        let def_at = find(&old, "[world]: https://x.example");
        assert_eq!(
            try_window(SourceRange::from_usize_pair(use_at.start, def_at.end)),
            None,
            "window containing a definition line declines"
        );
        // A mid-paragraph window start is not a line start.
        let word = find(&old, "quoted");
        assert_eq!(
            try_window(SourceRange::from_usize_pair(word.start, word.end)),
            None
        );
    }

    #[test]
    fn caching_parser_windowed_end_to_end() {
        use tide_markdown_api::CachingParser;

        let old = format!("{PAD}alpha bravo charlie\n\n{PAD_AFTER}");
        let (new, span) = edited(&old, find(&old, "bravo"), "BRAVO");
        let previous = parse(&old, Revision::INITIAL);
        let window = expand_dirty_window(&previous, &new, span).expect("safe window");
        let mut parser = CachingParser::new(PulldownParser::new());
        let windowed = parser
            .parse_cached_windowed(WindowedParseRequest {
                source: &new,
                revision: Revision(1),
                window,
                previous: &previous,
                len_delta: span.len_delta,
            })
            .expect("windowed parse")
            .expect("windowed result");
        let full = parse(&new, Revision(1));
        // Slice 3: the windowed result is the full spliced
        // document, retained under the whole-parse key.
        assert_eq!(windowed, full);
        assert_eq!(
            parser.stats().entries,
            1,
            "spliced result retained as a whole document"
        );
        assert_eq!(parser.windowed_stats().misses, 1);
        // The whole read for the same key hits the retained
        // spliced document instead of re-parsing.
        assert_eq!(parser.parse_cached(&new, Revision(1)).expect("whole"), full);
        assert_eq!(parser.stats().hits, 1);
        assert_eq!(parser.stats().misses, 0);
        assert_eq!(parser.stats().entries, 1);
    }

    #[test]
    fn fixture_battery_fallback_rate_is_bounded() {
        // Representative slice-2 battery: count how often the
        // windowed path actually succeeds. The ship criterion in
        // the design is about correctness (`Some` ⇒ equal on every
        // fixture above); this asserts the path is exercised at a
        // useful rate so the dormant code cannot silently rot.
        let edits: Vec<(String, &str, &str)> = vec![
            (format!("{PAD}alpha bravo\n\n{PAD_AFTER}"), "bravo", "BRAVO"),
            (format!("{PAD}- one\n- two\n\n{PAD_AFTER}"), "two", "TWO"),
            (
                format!("{PAD}| A |\n|---|\n| 1 |\n\n{PAD_AFTER}"),
                "| 1 |",
                "| one |",
            ),
            (
                format!("{PAD}> quoted text\n\n{PAD_AFTER}"),
                "quoted",
                "changed",
            ),
        ];
        let mut equal = 0usize;
        for (old, needle, replacement) in &edits {
            let (new, span) = edited(old, find(old, needle), replacement);
            if run_case("battery", old, &new, span) == Outcome::Equal {
                equal += 1;
            }
        }
        eprintln!(
            "windowed fixture battery: {equal}/{} edits windowed successfully",
            edits.len()
        );
        assert!(equal >= 3, "battery: only {equal} windowed successes");
    }
}
