//! Phase 0 profiling benches (dev-only `criterion` — see
//! `docs/architecture/perf-budget.md`): full
//! parse/layout/refresh cost per keystroke on generated documents.
//! Documents are generated in-process (no fixture files bundled).
//!
//! Run: `cargo bench -p tide-app --bench perf_refresh`

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use tide_app::App;
use tide_buffer_crop::CropBuffer;
use tide_layout::{LayoutOptions, layout_with_syntax};
use tide_markdown_api::{CachingParser, MarkdownParser, Revision, SourceFingerprint};
use tide_markdown_pulldown::PulldownParser;
use tide_terminal_api::{KeyCode, KeyEvent, Modifiers, TerminalEvent};

/// Bytes in one generated block (see `generated_doc`).
const BLOCK_BYTES: usize = 138;

/// Blocks needed for a document of about `mib` MiB (labels are real sizes).
const fn blocks_for_mib_x10(mib_x10: usize) -> usize {
    mib_x10 * 1024 * 1024 / 10 / BLOCK_BYTES
}

fn generated_doc(paragraphs: usize) -> String {
    // 138 bytes per block incl. heading/list/table variety so parse
    // and layout both do representative work.
    let block = "# Heading\n\nSome prose with **bold** and a [link](https://example.com) \
                 plus `code`.\n\n- item one\n- item two\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n";
    block.repeat(paragraphs)
}

fn key(code: KeyCode) -> TerminalEvent {
    TerminalEvent::Key(KeyEvent::press(code, Modifiers::from_bits(0)))
}

fn bench_insert(c: &mut Criterion) {
    let mut group = c.benchmark_group("insert_char_refresh");
    for (label, paragraphs) in [
        ("0.5MiB", blocks_for_mib_x10(5)),
        ("2.5MiB", blocks_for_mib_x10(25)),
        ("10MiB", blocks_for_mib_x10(100)),
    ] {
        let source = generated_doc(paragraphs);
        let mut app = App::new(
            CropBuffer::from_text(&source),
            PulldownParser::new(),
            None,
            140,
            40,
        )
        .expect("bench app");
        group.bench_function(label, |b| {
            b.iter(|| {
                // Insert mode (unnamed buffer): one typed char runs a
                // full edit+refresh.
                app.handle_event(key(KeyCode::Char('x'))).expect("insert");
                std::hint::black_box(app.buffer_text().len());
            });
        });
    }
    group.finish();
}

// Offloaded twin of `bench_insert` (2f slice 2): same docs/setup, but
// the App is built with the production opt-in
// `with_render_offload(true)` (as `tide-bootstrap` builds it). Each
// iteration is `handle_event(Char)` only — the submit path returns
// early and the depth-1 outbox supersedes, so no result is drained or
// applied in the loop; this measures UI-thread keystroke cost. The
// adoption cost equals the sync leg's render cost paid on the worker
// thread; end-to-end thread application is covered by the CLI pump
// integration test (`tests_render_offload`/pump test), not this leg.
fn bench_insert_offloaded(c: &mut Criterion) {
    let mut group = c.benchmark_group("insert_char_refresh_offloaded_ui");
    for (label, paragraphs) in [
        ("5MiB", blocks_for_mib_x10(50)),
        ("10MiB", blocks_for_mib_x10(100)),
    ] {
        let source = generated_doc(paragraphs);
        let mut app = App::new(
            CropBuffer::from_text(&source),
            PulldownParser::new(),
            None,
            140,
            40,
        )
        .expect("bench app")
        .with_render_offload(true);
        group.bench_function(label, |b| {
            b.iter(|| {
                app.handle_event(key(KeyCode::Char('x'))).expect("insert");
                std::hint::black_box(app.cursor_byte());
            });
        });
    }
    group.finish();
}

fn bench_cursor_down(c: &mut Criterion) {
    let mut group = c.benchmark_group("cursor_down_refresh");
    for (label, paragraphs) in [
        ("0.5MiB", blocks_for_mib_x10(5)),
        ("2.5MiB", blocks_for_mib_x10(25)),
    ] {
        let source = generated_doc(paragraphs);
        let mut app = App::new(
            CropBuffer::from_text(&source),
            PulldownParser::new(),
            None,
            140,
            40,
        )
        .expect("bench app");
        group.bench_function(label, |b| {
            b.iter(|| {
                app.handle_event(key(KeyCode::Down)).expect("down");
                std::hint::black_box(app.cursor_byte());
            });
        });
    }
    group.finish();
}

// ---------------------------------------------------------------------------
// Slice-0 parse/layout isolation benches (2d gate: `incremental-reparse.md`
// §1/§5, shared with `off-thread.md` §6 slice 0). These decompose what
// `insert_char_refresh` bundles together: buffer snapshot + edit, an
// O(n) source fingerprint on *every* `parse_cached` call, a full
// pulldown parse on a cache miss, cache retention clones, layout, and
// the hit-test index build. Sizes match the existing benches (0.5/2.5
// MB); the 10 MB legs are omitted here — the existing insert bench
// already covers that size and parse/layout scale ~linearly.
//
// Honesty notes per leg:
// - `parse_direct`: stateless `PulldownParser::parse`, fresh revision
//   stamped per iteration (revision only tags the returned document;
//   pulldown has no revision-keyed shortcut to defeat).
// - `parse_cached_miss`: one long-lived `CachingParser`, *incrementing*
//   revision per iteration on the same source. The fingerprint changes
//   with the revision, so every iteration is a guaranteed miss — this
//   mirrors the edit path (each keystroke mints a new revision). The
//   cache-insert path (retention clone + FIFO eviction, `cache.rs`)
//   is therefore included, as it is in `refresh`. A fresh parser per
//   iteration would skip that retention work and understate the miss.
// - `parse_cached_hit`: primed once outside the timed region with the
//   exact (source, revision) pair then re-presented unchanged. Pays
//   the O(n) fingerprint + lock + whole-`Document` clone on every call,
//   which is the floor a cursor-only refresh sees from the parse cache.
// - `fingerprint_only`: `SourceFingerprint::new` alone — the SipHash
//   over the whole source that `CachingParser::parse_cached` computes
//   before it can even look anything up.
// - `layout_only`: full `layout_with_syntax` over a document parsed
//   once outside the timed region, at the options `refresh` uses for
//   an insert-mode edit at width 140 (see `view.rs`: padding 1/1,
//   reveal on, tab width 4 = `LayoutOptions::new` default). This is
//   the *full-document* layout term (the pre-windowed-layout miss
//   cost); it bypasses `LayoutCache` key hashing and the retention
//   clone, so it slightly understates a `layout_cached` miss.
// - `parse_cached_mid_edit`: `iter_batched` — setup (untimed) builds a
//   fresh `CachingParser`, primes it with the original source at
//   rev 0, and builds the edited source (one byte flipped at 50 %;
//   generated docs are ASCII so the flip is on a char boundary). The
//   timed leg then times only `parse_cached(edited, rev 1)`: a
//   guaranteed miss against a cache holding the pre-edit revision,
//   i.e. exactly the parse a one-byte mid-document keystroke pays
//   today and the number incremental reparse (2d) would eliminate.

const SLICE0_SIZES: [(&str, usize); 2] = [
    ("0.5MiB", blocks_for_mib_x10(5)),
    ("2.5MiB", blocks_for_mib_x10(25)),
];

fn bench_parse_direct(c: &mut Criterion) {
    let mut group = c.benchmark_group("parse_direct");
    let parser = PulldownParser::new();
    for (label, paragraphs) in SLICE0_SIZES {
        let source = generated_doc(paragraphs);
        let mut rev = 0_u64;
        group.bench_function(label, |b| {
            b.iter(|| {
                rev = rev.saturating_add(1);
                let doc = parser.parse(&source, Revision(rev)).expect("parse");
                std::hint::black_box(doc.blocks.len());
            });
        });
    }
    group.finish();
}

fn bench_parse_cached_miss(c: &mut Criterion) {
    let mut group = c.benchmark_group("parse_cached_miss");
    for (label, paragraphs) in SLICE0_SIZES {
        let source = generated_doc(paragraphs);
        let mut parser = CachingParser::new(PulldownParser::new());
        let mut rev = 0_u64;
        group.bench_function(label, |b| {
            b.iter(|| {
                // New revision per iteration ⇒ fingerprint key differs
                // ⇒ miss (plus retention clone + eviction), as on edit.
                rev = rev.saturating_add(1);
                let doc = parser
                    .parse_cached(&source, Revision(rev))
                    .expect("parse_cached");
                std::hint::black_box(doc.blocks.len());
            });
        });
    }
    group.finish();
}

fn bench_parse_cached_hit(c: &mut Criterion) {
    let mut group = c.benchmark_group("parse_cached_hit");
    for (label, paragraphs) in SLICE0_SIZES {
        let source = generated_doc(paragraphs);
        let mut parser = CachingParser::new(PulldownParser::new());
        // Prime outside the timed region; every timed iteration then
        // presents the identical (source, revision) pair and hits.
        let _primed = parser
            .parse_cached(&source, Revision::INITIAL)
            .expect("prime parse cache");
        group.bench_function(label, |b| {
            b.iter(|| {
                let doc = parser
                    .parse_cached(&source, Revision::INITIAL)
                    .expect("parse_cached hit");
                std::hint::black_box(doc.blocks.len());
            });
        });
    }
    group.finish();
}

fn bench_fingerprint_only(c: &mut Criterion) {
    let mut group = c.benchmark_group("fingerprint_only");
    for (label, paragraphs) in SLICE0_SIZES {
        let source = generated_doc(paragraphs);
        let mut rev = 0_u64;
        group.bench_function(label, |b| {
            b.iter(|| {
                rev = rev.saturating_add(1);
                let fp = SourceFingerprint::new(&source, Revision(rev));
                std::hint::black_box(fp.source_hash());
            });
        });
    }
    group.finish();
}

fn bench_layout_only(c: &mut Criterion) {
    let mut group = c.benchmark_group("layout_only");
    for (label, paragraphs) in SLICE0_SIZES {
        let source = generated_doc(paragraphs);
        // Parsed once, outside the timed region; the document is only
        // borrowed per iteration, so iterations are side-effect free.
        let document = PulldownParser::new()
            .parse(&source, Revision::INITIAL)
            .expect("pre-parse for layout bench");
        // Mirror `refresh`'s insert-mode options at the bench width.
        let mut options = LayoutOptions::new(140);
        options.left_padding = 1;
        options.right_padding = 1;
        options.reveal_active_block = true;
        group.bench_function(label, |b| {
            b.iter(|| {
                let model = layout_with_syntax(&document, &source, Some(0), options.clone(), None);
                std::hint::black_box(model.lines.len() + model.virtual_line_count);
            });
        });
    }
    group.finish();
}

fn bench_parse_cached_mid_edit(c: &mut Criterion) {
    let mut group = c.benchmark_group("parse_cached_mid_edit");
    for (label, paragraphs) in SLICE0_SIZES {
        let source = generated_doc(paragraphs);
        group.bench_function(label, |b| {
            // Setup is untimed: fresh cache primed at rev 0 with the
            // original source + the one-byte-mid-edit source string.
            // The timed leg is a guaranteed rev-1 miss each sample —
            // no cross-iteration cache residue can turn it into a hit.
            b.iter_batched(
                || {
                    let mut parser = CachingParser::new(PulldownParser::new());
                    let _primed = parser
                        .parse_cached(&source, Revision::INITIAL)
                        .expect("prime parse cache");
                    let mut mid = source.len() / 2;
                    while !source.is_char_boundary(mid) {
                        mid += 1;
                    }
                    let replacement = if source.as_bytes()[mid] == b'x' {
                        "y"
                    } else {
                        "x"
                    };
                    let mut edited = source.clone();
                    edited.replace_range(mid..mid + 1, replacement);
                    (parser, edited)
                },
                |(mut parser, edited)| {
                    let doc = parser
                        .parse_cached(&edited, Revision(1))
                        .expect("mid-edit parse_cached");
                    std::hint::black_box(doc.blocks.len());
                },
                BatchSize::PerIteration,
            );
        });
    }
    group.finish();
}

criterion_group!(
    benches,
    bench_insert,
    bench_insert_offloaded,
    bench_cursor_down,
    bench_parse_direct,
    bench_parse_cached_miss,
    bench_parse_cached_hit,
    bench_fingerprint_only,
    bench_layout_only,
    bench_parse_cached_mid_edit
);
criterion_main!(benches);
