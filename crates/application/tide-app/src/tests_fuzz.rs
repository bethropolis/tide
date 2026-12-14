//! Invariant fuzzer ported from `docs/plans/bughunt-probes.rs.txt`
//! (Phase 2 safety net in `docs/plans/performance.md`, before 2a/2b/2c).
//!
//! Drives each sample document with deterministic pseudo-random event
//! streams and asserts, after every event: no panic, the cursor and
//! selection anchor stay within the buffer and on char boundaries, and
//! `view()` (render-model building) does not panic. `handle_event`
//! results are deliberately ignored: recoverable failures must be
//! reported via status, not `Err`, and must never violate invariants.
//!
//! Timing (debug, `cargo test -p tide-app tests_fuzz`, 2026-12-13 on
//! this machine): the test binary reported 11.02s and 11.36s (two
//! runs; 14.65s on one run under heavy parallel-agent load) for the
//! 7 tests — the 6 fuzz tests run in parallel in the harness. That
//! is the verbatim probe size (40 seeds x 400 events x 6 docs =
//! 96,000 events) and fits the ~15s debug suite budget, so no seed
//! reduction was needed.

use std::path::PathBuf;

use tide_buffer_crop::CropBuffer;
use tide_document::InlineKind;
use tide_markdown_pulldown::PulldownParser;
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, Modifiers, TerminalEvent};

use crate::App;

type TestApp = App<CropBuffer, PulldownParser>;

/// Seeds per document: the probe's full size (40). Measured debug
/// runtime at this size fits the suite budget (see module doc), so it
/// was not reduced.
const FUZZ_SEEDS: u64 = 40;
/// Events per (document, seed) run, as in the probes.
const FUZZ_EVENTS: usize = 400;

fn app_at(src: &str, path: Option<PathBuf>, h: u16) -> TestApp {
    App::new(
        CropBuffer::from_text(src),
        PulldownParser::new(),
        path,
        40,
        h,
    )
    .expect("fuzz app construction")
}

fn key(c: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(c, Modifiers::from_bits(0)))
}

fn ctrl(c: char) -> TerminalEvent {
    TerminalEvent::Key(KE::press(
        KC::Char(c),
        Modifiers::from_bits(0).union(Modifiers::CONTROL),
    ))
}

fn click(col: u16, row: u16) -> TerminalEvent {
    TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
        kind: tide_terminal_api::MouseEventKind::Down(tide_terminal_api::MouseButton::Left),
        column: col,
        row,
        modifiers: Modifiers::from_bits(0),
    })
}

/// Smoke-check the event constructors above (also keeps them used).
#[test]
fn event_constructors_smoke() {
    assert!(matches!(key(KC::Esc), TerminalEvent::Key(_)));
    let ctrl_ev = ctrl('f');
    assert!(matches!(ctrl_ev, TerminalEvent::Key(ref ke) if ke.modifiers.control()));
    assert!(matches!(click(1, 2), TerminalEvent::Mouse(_)));
}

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

fn rand_event(r: &mut Rng) -> TerminalEvent {
    let m = |bits: u8| {
        let mut x = Modifiers::from_bits(0);
        if bits & 1 != 0 {
            x = x.union(Modifiers::CONTROL);
        }
        if bits & 2 != 0 {
            x = x.union(Modifiers::SHIFT);
        }
        if bits & 4 != 0 {
            x = x.union(Modifiers::ALT);
        }
        x
    };
    let codes = [
        KC::Left,
        KC::Right,
        KC::Up,
        KC::Down,
        KC::Home,
        KC::End,
        KC::PageUp,
        KC::PageDown,
        KC::Enter,
        KC::Backspace,
        KC::Delete,
        KC::Tab,
        KC::BackTab,
        KC::Esc,
    ];
    let chars = [
        'a', 'b', ' ', '/', 'n', 'N', 'g', 'G', 'i', 'o', 'O', 'u', 'y', 'h', 'j', 'k', 'l', 'é',
        '世', '😀', '\t', '#', '-', '[', ']', 'x', 'e', 'p', 'f', 't', 'z', 's', 'c', 'v', 'd',
    ];
    match r.next() % 12 {
        0..=3 => TerminalEvent::Key(KE::press(
            KC::Char(chars[(r.next() as usize) % chars.len()]),
            m((r.next() % 8) as u8 & 0b101),
        )),
        4..=6 => TerminalEvent::Key(KE::press(
            codes[(r.next() as usize) % codes.len()].clone(),
            m((r.next() % 8) as u8),
        )),
        7 | 8 => {
            use tide_terminal_api::{MouseButton as B, MouseEventKind as K};
            let kinds = [
                K::Down(B::Left),
                K::Drag(B::Left),
                K::Up(B::Left),
                K::Move,
                K::ScrollUp,
                K::ScrollDown,
            ];
            TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
                kind: kinds[(r.next() as usize) % kinds.len()],
                column: (r.next() % 60) as u16,
                row: (r.next() % 24) as u16,
                modifiers: m((r.next() % 8) as u8 & 2),
            })
        }
        9 => TerminalEvent::Resize {
            width: (r.next() % 90 + 1) as u16,
            height: (r.next() % 30 + 1) as u16,
        },
        10 => TerminalEvent::Paste(
            ["x", "a\nb", "é😀世", "", "\r\n", "- [ ] t\n"][(r.next() as usize) % 6].to_owned(),
        ),
        _ => key(KC::Char(chars[(r.next() as usize) % chars.len()])),
    }
}

fn fuzz_doc(name: &str, src: &str, path: Option<&str>) {
    for seed in 0..FUZZ_SEEDS {
        let mut r = Rng(seed * 7919 + 13);
        let mut app = app_at(src, path.map(PathBuf::from), 12);
        let mut log: Vec<String> = Vec::new();
        for step in 0..FUZZ_EVENTS {
            // A random Ctrl+N / Ctrl+S-on-unnamed opens the Save-As
            // prompt; a later random Enter would CONFIRM it and
            // write a junk-named file into the package directory
            // (observed in practice: dozens of `untitled.*` artifacts).
            // Escape out of the prompt instead of feeding it more
            // random events — prompt-open itself stays covered.
            let ev = if app.is_newfile_open() {
                key(KC::Esc)
            } else {
                rand_event(&mut r)
            };
            log.push(format!("{ev:?}"));
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = app.handle_event(ev);
                let text = app.buffer_text();
                assert!(app.cursor <= text.len(), "cursor past end");
                assert!(
                    text.is_char_boundary(app.cursor),
                    "cursor not on char boundary"
                );
                if let Some(a) = app.selection_anchor {
                    assert!(
                        a <= text.len() && text.is_char_boundary(a),
                        "anchor invalid"
                    );
                }
                let _ = app.view();
            }));
            if let Err(e) = res {
                let msg = e
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default();
                let tail: Vec<_> = log.iter().rev().take(6).rev().cloned().collect();
                panic!("FUZZ {name} seed {seed} step {step}: {msg}\nlast events: {tail:#?}");
            }
        }
    }
}

#[test]
fn fuzz_kitchen_sink() {
    fuzz_doc(
        "kitchen",
        include_str!("../../../../samples/kitchen-sink.md"),
        Some("/work/k.md"),
    );
}

#[test]
fn fuzz_tables() {
    fuzz_doc(
        "tables",
        include_str!("../../../../samples/tables-and-code.md"),
        Some("/work/t.md"),
    );
}

#[test]
fn fuzz_lists() {
    fuzz_doc(
        "lists",
        include_str!("../../../../samples/lists.md"),
        Some("/work/l.md"),
    );
}

#[test]
fn fuzz_empty() {
    fuzz_doc("empty", "", None);
}

#[test]
fn fuzz_unicode() {
    fuzz_doc(
        "unicode",
        "# é世界😀\n\n👨‍👩‍👧 family e\u{301}\u{301} text\twith\ttabs\n\n- [ ] a\n- [x] 世界\n\n| a | b |\n|---|---|\n| 😀 | é |\n",
        None,
    );
}

#[test]
fn fuzz_code_file() {
    fuzz_doc(
        "code",
        include_str!("../../../../samples/code.rs"),
        Some("/work/c.rs"),
    );
}

// ---------------------------------------------------------------------
// Phase D extension (badges-and-html-headers plan §6 D): HTML/badge
// corpus. Everything below is ADDITIVE: the runner, alphabet, seeds
// and invariants above are untouched, so the old corpus results are
// byte-identical. The new runner reuses `app_at`/`Rng`/`ctrl`/`click`
// helpers but drives a wider alphabet (HTML punctuation, badge/markdown
// paste snippets, Ctrl+E explorer toggle) and adds badge/HTML
// invariants on top of the cursor/anchor/view checks.
//
// Measured 2026-12-13 (debug, this machine): module total 11.7s
// (baseline before this extension: 11.5s; budget 15s). Two of the
// four new tests currently FAIL on genuine pre-existing bugs found
// by this extension (left failing deliberately): (1) unclosed
// `<p>`/container with a nested block container and trailing text
// yields overlapping leaf block sources (pure-parse repro:
// `"<p>\n<div>x</div>\ntail\n"`), suspected in
// `tide-markdown-pulldown/src/html.rs` builder flush ranges;
// (2) seed 1 step 145 on the CRLF doc yields a layout grapheme
// source mid-char (`54..55` inside `e\u{301}`) with
// model_rev == doc_rev.

/// Seeds per HTML/badge document in the extended runner.
const HTML_FUZZ_SEEDS: u64 = 16;
/// Events per (document, seed) run in the extended runner.
const HTML_FUZZ_EVENTS: usize = 400;

/// (a) Podbox-style HTML header: centered `<p align>`, `<picture>`
/// with dark/light `<source>` candidates, `<a><img></a>` shields
/// badge rows (static + dynamic), `<em>` tagline.
const HTML_DOC_PODBOX: &str = "<p align=\"center\">\n  <picture>\n    \
    <source media=\"(prefers-color-scheme: dark)\" srcset=\"https://example.com/logo-dark.svg\">\n    \
    <source media=\"(prefers-color-scheme: light)\" srcset=\"https://example.com/logo-light.svg\">\n    \
    <img src=\"https://example.com/logo.svg\" alt=\"Podbox logo\">\n  </picture>\n</p>\n\n\
    <p align=\"center\">\n  \
    <a href=\"https://example.com/license\"><img src=\"https://img.shields.io/badge/License-MIT-blue\" alt=\"License\"></a>\n  \
    <a href=\"https://example.com/releases\"><img src=\"https://img.shields.io/github/v/tag/o/r\" alt=\"Version\"></a>\n  \
    <a href=\"https://example.com/ci\"><img alt=\"CI\" src=\"https://img.shields.io/github/actions/workflow/status/o/r/.github/workflows/ci.yml\"></a>\n</p>\n\n\
    <p align=\"center\"><em>A tiny terminal markdown workspace</em></p>\n";

/// (b) Degradation zoo: unknown inline tags (text kept), unknown block
/// containers, mis-nested/unclosed tags, hidden script/style/comment,
/// iframe/video/audio/svg placeholders, rectangular + ragged HTML
/// tables, HTML lists/quote/pre/hr, entities, stray `<`.
const HTML_DOC_ZOO: &str = "<p>a <span class=\"c\">hi</span> <font color=\"red\">red</font> \
    <mark>m</mark> <u>u</u> <s>s</s> <sub>2</sub> &amp; &lt;3</p>\n\n\
    <section><p>one</p><p>two</p></section>\n\n\
    <div><p>three <b>four <i>five</p><p>six</div> stray </b> end</p>\n\n\
    <div>shown<script>evil()</script><style>.x{color:red}</style><!-- secret --> tail</div>\n\n\
    <div><iframe src=\"https://example.com/embed\"></iframe> \
    <video src=\"v.mp4\"></video> <audio src=\"a.mp3\"></audio> \
    <svg><path d=\"M0\"/></svg></div>\n\n\
    <table><tr><th align=\"center\">A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table>\n\n\
    <table><tr><td>a</td><td>b</td></tr><tr><td>c</td></tr></table>\n\n\
    <ul><li>one</li><li>two</li></ul>\n\n\
    <ol start=\"3\"><li>a</li><li>b</li></ol>\n\n\
    <blockquote><p>quoted</p></blockquote>\n\n\
    <pre><code>fn x() {}\nlet y = 2;\n</code></pre>\n\n\
    <div>x<hr>y</div>\n\n\
    <p>never closed < custom <<>> a < b\n";

/// (c) Markdown badges: static, dynamic, linked, badgen, styled, and
/// malicious/huge URLs (huge label/message, control char, scheme
/// tricks, protocol-relative, traversal, bad percent-encoding,
/// non-https scheme). Built by a fn because of the huge URL.
fn html_doc_badges_md() -> String {
    let huge = "x".repeat(180);
    let huge_msg = "y".repeat(180);
    format!(
        "# Badges\n\n\
         static ![build](https://img.shields.io/badge/build-passing-brightgreen) ok\n\n\
         dynamic ![tag](https://img.shields.io/github/v/tag/o/r) and \
         ![ci](https://img.shields.io/github/actions/workflow/status/o/r/.github/workflows/ci.yml)\n\n\
         linked [![x](https://img.shields.io/badge/build-passing-brightgreen)](https://example.com/)\n\n\
         badgen ![x](https://badgen.net/badge/build/passing/green)\n\n\
         styled ![x](https://img.shields.io/badge/a-b-blue?style=for-the-badge&logo=rust) \
         ![y](https://img.shields.io/static/v1?label=hi&message=there&color=orange)\n\n\
         ![plain](img.png) ![remote](https://example.com/pic.png)\n\n\
         ![huge](https://img.shields.io/badge/{huge}-{huge_msg}-red)\n\n\
         ![evil](javascript:alert(1)) ![http](http://img.shields.io/badge/a-b-blue) \
         ![rel](//img.shields.io/badge/a-b-blue) \
         ![trav](https://img.shields.io/../../etc/passwd) \
         ![ctrl](https://img.shields.io/badge/a\u{1}b-blue) \
         ![pct](https://img.shields.io/badge/%zz-%41-blue) \
         ![uni](https://img.shields.io/badge/café-日本語-blue)\n"
    )
}

/// (d) Mixed HTML + Markdown with CRLF line endings and wide/combining
/// graphemes (CJK, emoji, ZWJ family, combining marks, entities).
const HTML_DOC_MIXED_CRLF: &str = "# Title 世界 😀\r\n\r\n\
    <p align=\"center\">é <em>世</em> <a href=\"https://example.com/\">\
    <img src=\"https://img.shields.io/badge/License-MIT-blue\" alt=\"License\"></a></p>\r\n\r\n\
    <div align=\"right\">right 👨‍👩‍👧 e\u{301}</div>\r\n\r\n\
    - [ ] 👨‍👩‍👧 family\r\n- [x] 世界 café\r\n\r\n\
    | 界 | 😀 |\r\n|---|---|\r\n| é | e\u{301} |\r\n\r\n\
    <p>fish &amp; chips <kbd>Ctrl</kbd></p>\r\n";

/// Wider event alphabet for the HTML/badge corpus: the original
/// alphabet plus HTML/markdown punctuation (`< > & ( ) ! " = ; \`),
/// HTML/badge paste snippets, and explicit Ctrl+E toggles (plus the
/// now-unbound Ctrl+R chord, kept as a no-op robustness input).
/// The original `rand_event` is unchanged (old seeds byte-identical).
fn rand_event_html(r: &mut Rng) -> TerminalEvent {
    let m = |bits: u8| {
        let mut x = Modifiers::from_bits(0);
        if bits & 1 != 0 {
            x = x.union(Modifiers::CONTROL);
        }
        if bits & 2 != 0 {
            x = x.union(Modifiers::SHIFT);
        }
        if bits & 4 != 0 {
            x = x.union(Modifiers::ALT);
        }
        x
    };
    let codes = [
        KC::Left,
        KC::Right,
        KC::Up,
        KC::Down,
        KC::Home,
        KC::End,
        KC::PageUp,
        KC::PageDown,
        KC::Enter,
        KC::Backspace,
        KC::Delete,
        KC::Tab,
        KC::BackTab,
        KC::Esc,
    ];
    let chars = [
        'a', 'b', ' ', '/', 'n', 'N', 'g', 'G', 'i', 'o', 'O', 'u', 'y', 'h', 'j', 'k', 'l', 'é',
        '世', '😀', '\t', '#', '-', '[', ']', 'x', 'e', 'p', 'f', 't', 'z', 's', 'c', 'v', 'd',
        '<', '>', '&', '(', ')', '!', '"', '=', ';', '\\', 'h', 't', 'p',
    ];
    match r.next() % 14 {
        0..=3 => TerminalEvent::Key(KE::press(
            KC::Char(chars[(r.next() as usize) % chars.len()]),
            m((r.next() % 8) as u8 & 0b101),
        )),
        4..=6 => TerminalEvent::Key(KE::press(
            codes[(r.next() as usize) % codes.len()].clone(),
            m((r.next() % 8) as u8),
        )),
        7 | 8 => {
            use tide_terminal_api::{MouseButton as B, MouseEventKind as K};
            let kinds = [
                K::Down(B::Left),
                K::Drag(B::Left),
                K::Up(B::Left),
                K::Move,
                K::ScrollUp,
                K::ScrollDown,
            ];
            TerminalEvent::Mouse(tide_terminal_api::MouseEvent {
                kind: kinds[(r.next() as usize) % kinds.len()],
                column: (r.next() % 60) as u16,
                row: (r.next() % 24) as u16,
                modifiers: m((r.next() % 8) as u8 & 2),
            })
        }
        9 => TerminalEvent::Resize {
            width: (r.next() % 90 + 1) as u16,
            height: (r.next() % 30 + 1) as u16,
        },
        10 => TerminalEvent::Paste(
            [
                "x",
                "a\nb",
                "é😀世",
                "",
                "\r\n",
                "- [ ] t\n",
                "<p align=\"center\">hi</p>",
                "![b](https://img.shields.io/badge/a-b-blue)",
                "<script>evil()</script>",
                "<img src=\"x.png\" alt=\"x\">",
                "\r\n<div>é世</div>\r\n",
                "<b>bold",
                "</p>stray",
            ][(r.next() as usize) % 13]
                .to_owned(),
        ),
        11 => {
            if r.next().is_multiple_of(2) {
                ctrl('r')
            } else {
                ctrl('e')
            }
        }
        12 | 13 => key(KC::Char(chars[(r.next() as usize) % chars.len()])),
        _ => unreachable!(),
    }
}

/// Badge/HTML invariants beyond the original runner's checks, all
/// O(document) per step: document revision never goes backwards;
/// every block validates (grapheme-source coherence), lies within
/// the buffer on char boundaries, and blocks are sorted and
/// non-overlapping (structured HTML blocks tile their HtmlBlock
/// region); every `Badge` inline's source slice is a non-empty
/// in-bounds `![..](..)` or contains an `<img` tag; every layout
/// grapheme source in the render model lies within the buffer on
/// char boundaries. Panics surface through the caller's
/// `catch_unwind` with seed/step context.
fn check_html_invariants(app: &TestApp, text: &str, last_revision: &mut u64) {
    let revision = app.document.revision.get();
    assert!(
        revision >= *last_revision,
        "document revision went backwards: {revision} < {last_revision}"
    );
    *last_revision = revision;
    let mut prev_end = 0usize;
    let mut first = true;
    for block in &app.document.blocks {
        block.validate().expect("block coherent");
        let (start, end) = (block.source.start.get(), block.source.end.get());
        assert!(
            start <= end
                && end <= text.len()
                && text.is_char_boundary(start)
                && text.is_char_boundary(end),
            "block source {start}..{end} invalid for len {}",
            text.len()
        );
        assert!(
            first || start >= prev_end,
            "blocks overlap/out of order: prev_end {prev_end} > start {start}"
        );
        prev_end = end;
        first = false;
        for span in &block.inlines {
            if span.kind == InlineKind::Badge {
                let (bs, be) = (span.source.start.get(), span.source.end.get());
                assert!(
                    bs < be
                        && be <= text.len()
                        && text.is_char_boundary(bs)
                        && text.is_char_boundary(be),
                    "badge source {bs}..{be} invalid"
                );
                let slice = &text[bs..be];
                assert!(
                    slice.starts_with("![") || slice.contains("<img"),
                    "badge slice is neither markdown image nor img tag: {slice:?}"
                );
            }
        }
    }
    let view = app.view();
    for line in &view.model.lines {
        for span in &line.spans {
            for source in span.grapheme_sources.iter() {
                let (s, e) = (source.start.get(), source.end.get());
                assert!(
                    s <= e
                        && e <= text.len()
                        && text.is_char_boundary(s)
                        && text.is_char_boundary(e),
                    "layout grapheme source {s}..{e} invalid for len {}",
                    text.len()
                );
            }
        }
    }
}

fn fuzz_doc_html(name: &str, src: &str, path: Option<&str>, seed_base: u64) {
    for seed in 0..HTML_FUZZ_SEEDS {
        let mut r = Rng(seed_base.wrapping_add(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15)));
        let mut app = app_at(src, path.map(PathBuf::from), 12);
        let mut last_revision = app.document.revision.get();
        let mut log: Vec<String> = Vec::new();
        for step in 0..HTML_FUZZ_EVENTS {
            // Same Save-As guard as the original runner (see there).
            let ev = if app.is_newfile_open() {
                key(KC::Esc)
            } else {
                rand_event_html(&mut r)
            };
            log.push(format!("{ev:?}"));
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = app.handle_event(ev);
                let text = app.buffer_text();
                assert!(app.cursor <= text.len(), "cursor past end");
                assert!(
                    text.is_char_boundary(app.cursor),
                    "cursor not on char boundary"
                );
                if let Some(a) = app.selection_anchor {
                    assert!(
                        a <= text.len() && text.is_char_boundary(a),
                        "anchor invalid"
                    );
                }
                check_html_invariants(&app, &text, &mut last_revision);
            }));
            if let Err(e) = res {
                let msg = e
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default();
                let tail: Vec<_> = log.iter().rev().take(6).rev().cloned().collect();
                panic!("FUZZ {name} seed {seed} step {step}: {msg}\nlast events: {tail:#?}");
            }
        }
    }
}

#[test]
fn fuzz_html_podbox_header() {
    fuzz_doc_html(
        "html-podbox",
        HTML_DOC_PODBOX,
        Some("/work/h.md"),
        0xBA11_0001,
    );
}

#[test]
fn fuzz_html_degradation_zoo() {
    fuzz_doc_html("html-zoo", HTML_DOC_ZOO, Some("/work/h.md"), 0xBA11_0002);
}

#[test]
fn fuzz_markdown_badges() {
    let src = html_doc_badges_md();
    fuzz_doc_html("md-badges", &src, Some("/work/h.md"), 0xBA11_0003);
}

#[test]
fn fuzz_mixed_html_crlf_unicode() {
    fuzz_doc_html(
        "html-crlf",
        HTML_DOC_MIXED_CRLF,
        Some("/work/h.md"),
        0xBA11_0004,
    );
}
