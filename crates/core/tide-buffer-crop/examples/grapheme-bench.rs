//! Manual before/after harness for `grapheme_before`/`grapheme_after`.
//!
//! Path A replicates the original correctness-first implementation
//! (full `text()` snapshot + full grapheme scan per call). Path B is
//! the trait API under test. Run:
//!
//!     cargo run --release -p tide-buffer-crop --example grapheme-bench

use std::hint::black_box;
use std::time::Instant;

use tide_buffer_api::{ByteOffset, TextBuffer};
use tide_buffer_crop::CropBuffer;
use unicode_segmentation::UnicodeSegmentation;

fn snap_down(text: &str, at: ByteOffset) -> usize {
    let mut at = at.get().min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn old_before(buf: &CropBuffer, at: ByteOffset) -> Option<ByteOffset> {
    let text = buf.text();
    let snapped = snap_down(&text, at);
    if snapped == 0 {
        return None;
    }
    text.grapheme_indices(true)
        .rev()
        .map(|(start, _)| start)
        .find(|&start| start < snapped)
        .map(ByteOffset)
}

fn old_after(buf: &CropBuffer, at: ByteOffset) -> Option<ByteOffset> {
    let text = buf.text();
    let snapped = snap_down(&text, at);
    if snapped >= text.len() {
        return None;
    }
    text.grapheme_indices(true).find_map(|(start, cluster)| {
        let end = start + cluster.len();
        (end > snapped).then_some(ByteOffset(end))
    })
}

fn corpus() -> String {
    // Markdown-ish lines with combining marks, ZWJ emoji, flag
    // pairs and CRLF mixed in, repeated to several MiB.
    let line = "# Heading e\u{301} combined \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} family \
                \u{1F1FA}\u{1F1F8} flag plain tail text for width 0123456789 abcdefghij\n";
    let crlf = "crlf line with e\u{301}\u{301} marks\r\n";
    let mut s = String::new();
    while s.len() < 4 * 1024 * 1024 {
        s.push_str(line);
        s.push_str(crlf);
    }
    s
}

fn main() {
    let text = corpus();
    let buf = CropBuffer::from_text(text.clone());
    let len = text.len();
    println!("corpus bytes: {len}");

    // Sample offsets: start, mid-line, line starts deep in the
    // document, at the end, and past EOF.
    let mut samples = vec![
        0,
        1,
        7,
        len / 3,
        len / 2,
        len / 2 + 13,
        len - 1,
        len,
        len + 99,
    ];
    // A line start roughly two-thirds in (byte after a '\n').
    if let Some(pos) = text[len / 3..].find('\n') {
        samples.push(len / 3 + pos + 1);
    }
    for &at in &samples {
        let off = ByteOffset(at);
        assert_eq!(
            buf.grapheme_before(off),
            old_before(&buf, off),
            "before mismatch at {at}"
        );
        assert_eq!(
            buf.grapheme_after(off),
            old_after(&buf, off),
            "after mismatch at {at}"
        );
    }
    println!("sample offsets agree: {}", samples.len());

    const ITERS: usize = 400;
    let time = |label: &str, mut f: Box<dyn FnMut(ByteOffset) -> Option<ByteOffset>>| {
        // Warm-up.
        for &at in &samples {
            black_box(f(ByteOffset(at)));
        }
        let start = Instant::now();
        let mut acc = 0usize;
        for i in 0..ITERS {
            let at = samples[i % samples.len()];
            acc += f(ByteOffset(at)).map(|b| b.get()).unwrap_or(0);
        }
        let elapsed = start.elapsed();
        println!(
            "{label}: {:.2} us/op ({ITERS} iters in {:?}, checksum {acc})",
            elapsed.as_micros() as f64 / ITERS as f64,
            elapsed
        );
    };

    time(
        "A old before (text()+scan)",
        Box::new(|at| old_before(&buf, at)),
    );
    time(
        "B api before (grapheme_before)",
        Box::new(|at| buf.grapheme_before(at)),
    );
    time(
        "A old after  (text()+scan)",
        Box::new(|at| old_after(&buf, at)),
    );
    time(
        "B api after  (grapheme_after)",
        Box::new(|at| buf.grapheme_after(at)),
    );
}
