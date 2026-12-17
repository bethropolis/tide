//! End-to-end off-thread render cost: one keystroke, the worker's parse +
//! layout (`RenderService`, the same code the worker thread runs), and
//! applying the result. `tide-app`'s `insert_char_refresh_offloaded_ui`
//! bench only times the UI-thread submit; this adds the rest.
//!
//! Run: `cargo bench -p tide-bootstrap --bench perf_offload`

use criterion::{Criterion, criterion_group, criterion_main};
use tide_app::App;
use tide_bootstrap::{RenderResult, render_service};
use tide_buffer_crop::CropBuffer;
use tide_markdown_pulldown::PulldownParser;
use tide_terminal_api::{KeyCode, KeyEvent, Modifiers, TerminalEvent};

/// Bytes in one generated block.
const BLOCK_BYTES: usize = 138;

fn generated_doc(mib_x10: usize) -> String {
    let block = "# Heading\n\nSome prose with **bold** and a [link](https://example.com) \
                 plus `code`.\n\n- item one\n- item two\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n";
    block.repeat(mib_x10 * 1024 * 1024 / 10 / BLOCK_BYTES)
}

fn bench_offload_end_to_end(c: &mut Criterion) {
    let mut group = c.benchmark_group("insert_char_offloaded_end_to_end");
    group.sample_size(10);
    for (label, mib_x10) in [("5MiB", 50), ("10MiB", 100)] {
        let source = generated_doc(mib_x10);
        let mut app = App::new(
            CropBuffer::from_text(&source),
            PulldownParser::new(),
            None,
            140,
            40,
        )
        .expect("bench app")
        .with_render_offload(true);
        let mut service = render_service();
        group.bench_function(label, |b| {
            b.iter(|| {
                app.handle_event(TerminalEvent::Key(KeyEvent::press(
                    KeyCode::Char('x'),
                    Modifiers::from_bits(0),
                )))
                .expect("insert");
                let request = app.drain_render_request().expect("offloaded request");
                let result = RenderResult {
                    request_id: request.request_id,
                    revision: request.revision,
                    result: service.render(&request),
                };
                app.apply_render_result(result).expect("apply");
            });
        });
    }
    group.finish();
}

criterion_group!(benches, bench_offload_end_to_end);
criterion_main!(benches);
