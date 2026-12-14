//! Slice-4 app-level incremental-reparse oracle tests (design
//! `docs/architecture/incremental-reparse.md` §4/§4.3-lite, §5
//! slice 4).
//!
//! Oracle pattern (§4): after each scripted edit, the edited
//! app's `document` must be *exactly* equal (derived `PartialEq`:
//! every block field including table/details ids, grapheme
//! sources and inline destinations/labels) to a fresh app opened
//! from the same source text, which necessarily took the whole
//! `parse_cached` path (a fresh app has no pending span). The
//! fresh app's document revision legitimately differs (it never
//! edited), so it is normalised to the edited app's revision
//! before comparing; all block content is compared exactly.
//! There is no "ignore renumbered ids" — renumbering in the
//! splice exists to make this equality hold.

use std::ops::Range;
use std::path::PathBuf;

use tide_buffer_crop::CropBuffer;
use tide_markdown_api::{
    Document, MarkdownParser, ParseError, ParserCapabilities, Revision, WindowedParseRequest,
};
use tide_markdown_pulldown::PulldownParser;
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, Modifiers, TerminalEvent};
use tide_types::{ByteOffset, SourceRange};

use crate::App;

type TestApp = App<CropBuffer, PulldownParser>;

fn make_app(source: &str) -> TestApp {
    App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        None,
        40,
        10,
    )
    .expect("app")
}

fn make_named_app(source: &str, path: PathBuf) -> TestApp {
    App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        Some(path),
        40,
        10,
    )
    .expect("named app")
}

fn ctrl_key(c: char) -> TerminalEvent {
    TerminalEvent::Key(KE::press(
        KC::Char(c),
        Modifiers::from_bits(0).union(Modifiers::CONTROL),
    ))
}

fn filler_paragraphs(start: usize, count: usize) -> String {
    (start..start + count)
        .map(|i| {
            format!(
                "Filler paragraph {i:02} lorem ipsum dolor sit amet consectetur adipiscing elit.\n\n"
            )
        })
        .collect()
}

/// Large multi-construct source: headings, prose with an inline
/// link, a reference link + definition, filler prose (so most
/// windows are far under the 50% cap), an ordered list, task and
/// unordered lists, two tables, a fenced code block and a quote.
fn rich_doc() -> String {
    format!(
        "# Heading Alpha\n\n\
         Alpha prose paragraph with [inline link](https://example.com/inline) and *emphasis* here.\n\n\
         {}\
         Ordered list intro paragraph here.\n\n\
         1. first ordered item\n\
         2. second ordered item\n\
         3. third ordered item\n\n\
         Task list intro paragraph here.\n\n\
         - [ ] taskone pending item\n\
         - [x] tasktwo done item\n\n\
         - unordered one item\n\
         - unordered two item\n\n\
         | A | B |\n\
         |---|---|\n\
         | a1 | b1 |\n\n\
         {}\
         | C | D |\n\
         |---|---|\n\
         | c1 | delta-cell |\n\n\
         ```rust\n\
         let answer = 1;\n\
         ```\n\n\
         > quoted text here for the quote case\n\n\
         Reference paragraph uses [the ref][refa] inside prose here.\n\n\
         [refa]: https://example.com/alpha-url\n\n\
         {}",
        filler_paragraphs(0, 24),
        filler_paragraphs(24, 12),
        filler_paragraphs(36, 24),
    )
}

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "tide-app-test-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn offset_of(text: &str, needle: &str) -> usize {
    text.find(needle)
        .unwrap_or_else(|| panic!("needle {needle:?} not in rich doc"))
}

fn find_from(text: &str, from: usize, needle: &str) -> Range<usize> {
    let start = text[from..]
        .find(needle)
        .unwrap_or_else(|| panic!("needle {needle:?} not found from {from}"))
        + from;
    start..start + needle.len()
}

/// The §4 oracle: edited app's document vs a fresh whole-parse
/// app over the same text (revision normalised, blocks exact).
fn assert_oracle(app: &TestApp) {
    let fresh = make_app(&app.buffer_text());
    let mut expected = fresh.document.clone();
    expected.revision = app.document.revision;
    assert_documents_equal(&app.document, &expected, &app.buffer_text());
}

fn assert_documents_equal(got: &Document, expected: &Document, buffer_text: &str) {
    if got == expected {
        return;
    }
    let detail = match got
        .blocks
        .iter()
        .zip(expected.blocks.iter())
        .position(|(a, b)| a != b)
    {
        Some(index) => format!(
            "first differing block {index}:\n got: {:?}\nwant: {:?}",
            got.blocks[index], expected.blocks[index]
        ),
        None => format!(
            "block counts differ (got {}, want {})",
            got.blocks.len(),
            expected.blocks.len()
        ),
    };
    panic!("oracle divergence: {detail}\nbuffer:\n{buffer_text}");
}

/// Successful delegated windowed parses so far (`misses` counts
/// every delegation; `fallbacks` the declined subset).
fn windowed_successes(app: &TestApp) -> u64 {
    let stats = app.windowed_parse_stats();
    stats.misses.saturating_sub(stats.fallbacks)
}

fn place_cursor(app: &mut TestApp, at: usize) {
    app.end_edit_group();
    app.cursor = at;
    app.selection_anchor = None;
}

fn insert_at(app: &mut TestApp, at: usize, text: &str) {
    place_cursor(app, at);
    app.insert_text(text).expect("insert edit");
    assert!(
        app.pending_edit.is_none(),
        "slice-4 refresh must consume its span"
    );
}

fn replace_range(app: &mut TestApp, range: Range<usize>, text: &str) {
    app.end_edit_group();
    app.cursor = range.end;
    app.selection_anchor = Some(range.start);
    app.insert_text(text).expect("replace edit");
    assert!(
        app.pending_edit.is_none(),
        "slice-4 refresh must consume its span"
    );
}

fn delete_range(app: &mut TestApp, range: Range<usize>) {
    app.end_edit_group();
    app.cursor = range.start;
    app.selection_anchor = None;
    app.delete_selection(SourceRange {
        start: ByteOffset(range.start),
        end: ByteOffset(range.end),
    })
    .expect("delete edit");
    assert!(
        app.pending_edit.is_none(),
        "slice-4 refresh must consume its span"
    );
}

/// Offset inside `Filler paragraph NN` (the `consectetur` word
/// end): a plain prose paragraph surrounded by blank lines, the
/// canonical safe-window edit site in this fixture.
fn filler_edit_point(source: &str, filler: usize) -> usize {
    let para = offset_of(source, &format!("Filler paragraph {filler:02}"));
    find_from(source, para, "consectetur").end
}

#[test]
fn single_char_insert_mid_prose_matches_fresh_parse() {
    let source = rich_doc();
    let mut app = make_app(&source);
    let successes_before = windowed_successes(&app);
    let at = filler_edit_point(&app.buffer_text(), 10);
    insert_at(&mut app, at, "X");
    assert!(
        app.buffer_text().contains("consecteturX adipiscing"),
        "insert must land mid-prose"
    );
    assert_eq!(
        windowed_successes(&app),
        successes_before + 1,
        "a plain-paragraph edit must take (and succeed on) the windowed path"
    );
    assert_oracle(&app);
}

#[test]
fn insert_at_zero_matches_fresh_parse() {
    let mut app = make_app(&rich_doc());
    insert_at(&mut app, 0, "Extra lead paragraph.\n\n");
    assert!(
        app.buffer_text()
            .starts_with("Extra lead paragraph.\n\n# Heading")
    );
    assert_oracle(&app);
}

#[test]
fn delete_all_then_retype_matches_fresh_parse() {
    let mut app = make_app(&rich_doc());
    let len = app.buffer_text().len();
    delete_range(&mut app, 0..len);
    assert_eq!(app.buffer_text(), "");
    assert_oracle(&app);
    insert_at(
        &mut app,
        0,
        "# Retyped heading\n\nRetyped body paragraph with enough text in it.\n",
    );
    assert_oracle(&app);
}

/// Expand-fallback class (§3.1a step 4): editing a reference
/// definition's URL must decline at expansion (the definition
/// has no block; the window would carry a def line), so the
/// parser's windowed counters do not move and exactly one whole
/// parse happens — oracle-equal throughout.
#[test]
fn ref_def_url_edit_is_expand_fallback_and_oracle_equal() {
    let mut app = make_app(&rich_doc());
    let windowed_before = app.windowed_parse_stats();
    let parse_before = app.parse_cache_stats();
    let url = find_from(
        &app.buffer_text(),
        offset_of(&app.buffer_text(), "[refa]:"),
        "alpha-url",
    );
    replace_range(&mut app, url, "beta-url-longer");
    assert_eq!(
        app.windowed_parse_stats(),
        windowed_before,
        "expand must decline before the parser is consulted"
    );
    assert_eq!(
        app.parse_cache_stats().misses,
        parse_before.misses + 1,
        "expand fallback is exactly one whole parse"
    );
    assert_oracle(&app);
}

#[test]
fn link_label_edit_matches_fresh_parse() {
    let mut app = make_app(&rich_doc());
    let label = find_from(
        &app.buffer_text(),
        offset_of(&app.buffer_text(), "Reference paragraph"),
        "[the ref]",
    );
    replace_range(&mut app, label, "[a ref]");
    assert_oracle(&app);
}

#[test]
fn second_table_cell_edit_matches_fresh_parse() {
    let mut app = make_app(&rich_doc());
    let successes_before = windowed_successes(&app);
    let cell = find_from(
        &app.buffer_text(),
        offset_of(&app.buffer_text(), "| C | D |"),
        "delta-cell",
    );
    replace_range(&mut app, cell, "delta-cell-longer");
    assert_eq!(
        windowed_successes(&app),
        successes_before + 1,
        "second-table edit must window with table_id seeded from the prefix"
    );
    assert_oracle(&app);
}

#[test]
fn ordered_list_renumber_insert_matches_fresh_parse() {
    let mut app = make_app(&rich_doc());
    let successes_before = windowed_successes(&app);
    let at = offset_of(&app.buffer_text(), "2. second ordered item");
    insert_at(&mut app, at, "2. inserted item\n");
    assert_eq!(
        windowed_successes(&app),
        successes_before + 1,
        "whole-list window must renumber exactly like a whole parse"
    );
    assert_oracle(&app);
}

#[test]
fn task_toggle_matches_fresh_parse() {
    let mut app = make_app(&rich_doc());
    let at = offset_of(&app.buffer_text(), "- [ ] taskone");
    place_cursor(&mut app, at);
    app.toggle_task_at_cursor().expect("toggle task");
    assert!(
        app.pending_edit.is_none(),
        "toggle refresh consumes its span"
    );
    assert!(
        app.buffer_text().contains("- [x] taskone"),
        "task must flip"
    );
    assert_oracle(&app);
}

#[test]
fn fence_body_edit_matches_fresh_parse() {
    let mut app = make_app(&rich_doc());
    let successes_before = windowed_successes(&app);
    let digit = find_from(
        &app.buffer_text(),
        offset_of(&app.buffer_text(), "let answer"),
        "1",
    );
    replace_range(&mut app, digit, "2");
    assert_eq!(
        windowed_successes(&app),
        successes_before + 1,
        "fence-body edit must take the windowed path"
    );
    assert_oracle(&app);
}

/// Parse-fallback class at the implementor (§3.4 resync): a fence
/// inserted before a paragraph swallows blocks past the window
/// end, so expansion (which sees a safe paragraph start) admits
/// the window but the implementor's resync verification declines
/// (`Ok(None)` → `fallbacks` moves) and the app whole-parses —
/// oracle-equal.
#[test]
fn fence_insert_is_parse_fallback_and_oracle_equal() {
    let mut app = make_app(&rich_doc());
    let windowed_before = app.windowed_parse_stats();
    let at = offset_of(&app.buffer_text(), "Filler paragraph 05");
    insert_at(&mut app, at, "```\n");
    let windowed_after = app.windowed_parse_stats();
    assert_eq!(
        (windowed_after.misses, windowed_after.fallbacks),
        (windowed_before.misses + 1, windowed_before.fallbacks + 1),
        "fence insert must delegate once and decline once (Ok(None)): \
         {windowed_before:?} -> {windowed_after:?}"
    );
    assert_oracle(&app);
}

/// Parse-fallback (`Ok(None)`) driven deterministically: a parser
/// whose `parse_windowed` always declines (the trait default, as
/// any non-windowed parser behaves). A mid-prose edit whose
/// expansion admits a window must delegate once, count one
/// fallback, whole-parse, and stay oracle-equal against a fresh
/// app on the same parser.
#[derive(Debug)]
struct DecliningWindowedParser {
    inner: PulldownParser,
}

impl MarkdownParser for DecliningWindowedParser {
    fn parse(&self, source: &str, revision: Revision) -> Result<Document, ParseError> {
        self.inner.parse(source, revision)
    }

    fn parse_windowed(
        &self,
        _req: WindowedParseRequest<'_>,
    ) -> Result<Option<Document>, ParseError> {
        Ok(None)
    }

    fn capabilities(&self) -> ParserCapabilities {
        self.inner.capabilities()
    }
}

type DecliningApp = App<CropBuffer, DecliningWindowedParser>;

fn make_declining_app(source: &str) -> DecliningApp {
    App::new(
        CropBuffer::from_text(source),
        DecliningWindowedParser {
            inner: PulldownParser::new(),
        },
        None,
        40,
        10,
    )
    .expect("declining app")
}

#[test]
fn declining_parser_is_parse_fallback_and_oracle_equal() {
    let mut app = make_declining_app(&rich_doc());
    let at = filler_edit_point(&app.buffer_text(), 12);
    // Same edit helpers, spelled out for the declining parser type.
    app.end_edit_group();
    app.cursor = at;
    app.selection_anchor = None;
    app.insert_text("X").expect("insert edit");
    assert!(app.pending_edit.is_none(), "refresh must consume its span");
    let stats = app.windowed_parse_stats();
    assert_eq!(
        (stats.hits, stats.misses, stats.fallbacks),
        (0, 1, 1),
        "expansion admitted the window; the parser declined exactly once"
    );
    let fresh = make_declining_app(&app.buffer_text());
    let mut expected = fresh.document.clone();
    expected.revision = app.document.revision;
    assert_documents_equal(&app.document, &expected, &app.buffer_text());
}

#[test]
fn undo_then_redo_across_windowed_edit_matches_fresh_parse() {
    let source = rich_doc();
    let mut app = make_app(&source);
    let at = filler_edit_point(&app.buffer_text(), 15);
    insert_at(&mut app, at, "X");
    let edited_text = app.buffer_text();
    assert_oracle(&app);

    app.handle_event(ctrl_key('z')).expect("undo");
    assert_eq!(app.buffer_text(), source, "undo must revert the insert");
    assert!(app.pending_edit.is_none(), "undo refresh consumes its span");
    assert_oracle(&app);

    app.handle_event(ctrl_key('Z')).expect("redo");
    assert_eq!(
        app.buffer_text(),
        edited_text,
        "redo must reapply the insert"
    );
    assert!(app.pending_edit.is_none(), "redo refresh consumes its span");
    assert_oracle(&app);
}

/// After a wholesale external-change reload the pending span is
/// reset (whole parse) and subsequent edits window against the
/// reloaded document — oracle-equal at every step.
#[test]
fn edit_after_external_change_reload_matches_fresh_parse() {
    let dir = unique_temp_dir("inc-reload");
    let path = dir.join("main.md");
    std::fs::write(&path, rich_doc()).expect("write initial");
    let mut app = make_named_app(&rich_doc(), path.clone());

    let at = filler_edit_point(&app.buffer_text(), 20);
    insert_at(&mut app, at, "X");
    assert_oracle(&app);
    app.save().expect("save");

    let external = app.buffer_text().replace(
        "Filler paragraph 05",
        "Externally replaced paragraph five with longer text",
    );
    assert_ne!(external.len(), app.buffer_text().len());
    std::fs::write(&path, &external).expect("write external");
    app.handle_external_change().expect("reload");
    assert_eq!(app.buffer_text(), external);
    assert!(
        app.pending_edit.is_none(),
        "wholesale reload must reset the pending span"
    );
    assert_oracle(&app);

    let at = filler_edit_point(&app.buffer_text(), 30);
    insert_at(&mut app, at, "Y");
    assert_oracle(&app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Deterministic LCG mirroring `tests_fuzz` (design §4.3: same
/// constants and `>>33` shift), so the differential stream is
/// reproducible without any new dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

fn snap_down(text: &str, at: usize) -> usize {
    let at = at.min(text.len());
    if at == text.len() {
        return at;
    }
    tide_text::snap_down_to_grapheme_boundary(text, ByteOffset(at)).get()
}

/// §4.3-lite differential sequence: ~200 seeded pseudo-random
/// insert/delete/replace ops at random grapheme-snapped offsets
/// on the rich source, oracle-compared every 25 ops and at the
/// end. Any `Some(wrong)` windowed splice diverges from the
/// fresh whole parse and fails here; fallbacks are safe.
#[test]
fn differential_random_edits_match_fresh_parse() {
    const SNIPPETS: [&str; 12] = [
        "x",
        "word ",
        "\n",
        "é",
        "# ",
        "- selkey ",
        "[link](https://example.com/d) ",
        "| cell | ",
        "```\ncode\n```\n",
        "> quote\n",
        "*em* ",
        "  ",
    ];
    let mut app = make_app(&rich_doc());
    let mut rng = Rng(4242 * 7919 + 13);
    for step in 0..200 {
        let text = app.buffer_text();
        let len = text.len();
        let at = snap_down(&text, (rng.next() as usize) % (len + 1));
        let snippet = SNIPPETS[(rng.next() as usize) % SNIPPETS.len()];
        match rng.next() % 3 {
            0 => insert_at(&mut app, at, snippet),
            1 => {
                let want = 1 + (rng.next() as usize) % 8;
                let end = snap_down(&text, (at + want).min(len));
                if end > at {
                    delete_range(&mut app, at..end);
                } else {
                    insert_at(&mut app, at, snippet);
                }
            }
            _ => {
                let want = 1 + (rng.next() as usize) % 8;
                let end = snap_down(&text, (at + want).min(len));
                if end > at {
                    replace_range(&mut app, at..end, snippet);
                } else {
                    insert_at(&mut app, at, snippet);
                }
            }
        }
        if step % 25 == 24 {
            assert_oracle(&app);
        }
    }
    assert_oracle(&app);
    let stats = app.windowed_parse_stats();
    assert!(
        stats.misses > 0,
        "differential run must exercise the windowed path (non-vacuous): {stats:?}"
    );
    assert!(
        stats.misses > stats.fallbacks,
        "differential run must include successful windowed splices: {stats:?}"
    );
}
