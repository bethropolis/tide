# Phase 6 — windowed grapheme navigation, no full-buffer clone on cursor paths (2026-12-12)

Source revision: branch `agent/p6-grapheme-window` from `dev` @ `ea889a0`
(guide §10.1, slice (2) of the Phase 6 brief). Owned crates:
`tide-buffer-crop` and `tide-app` (`src/input.rs` cursor paths only).
No public API, contract, dependency, root-manifest, or CI changes: the
`TextBuffer::grapheme_before`/`grapheme_after` contract already
existed — this slice makes its `CropBuffer` implementation actually
cheap (its own comment deferred exactly this) and finally calls it
from the app.

## Problem

Guide §10.1 names left/right movement and backspace/delete as hot
cursor paths that must not clone the whole buffer. At `ea889a0` every
one of those keystrokes in `tide-app/src/input.rs` did:

```rust
prev_grapheme_boundary(&self.buffer.text(), ByteOffset(self.cursor))
```

i.e. one full `String` materialisation of the document plus a
document-length grapheme scan, per keystroke. The trait already
offered `grapheme_before`/`grapheme_after` for precisely this, but
with zero production callers — and `CropBuffer`'s implementations
were themselves a full `self.text()` clone plus a full scan (the
`before` variant scanning via `.rev()` over the whole document), so
merely swapping the app call sites would have moved the clone, not
removed it.

A second clone remains on the same keystrokes: `after_cursor_move`
(and the edit paths) call `refresh()`, which materialises
`buffer.text()` to feed the parse-cache fingerprint and layout.
That one cannot be removed from inside these crates without a
contract change (see Limitations), so this slice eliminates the
grapheme-navigation clone and its O(document) scan, and is explicit
about the one that remains: per Left/Right keystroke, full
materialisations go from two to one.

## Change

### `tide-buffer-crop`: windowed segmentation from a true boundary

`grapheme_before`/`grapheme_after` now segment a **line-sized
window** instead of the document (guide §10.5's "does not scan from
the first line", applied to the buffer):

- Both methods snap the offset down to a char boundary by probing
  the rope (`rope.is_char_boundary`), never by snapshot.
- The window anchors at the start of the snapped offset's rope
  line (`line_of_byte`/`byte_of_line`, both already inherent,
  rope-native helpers). A line start is byte 0 or just after a
  `'\n'` — a grapheme break by UAX #29 GB4 — i.e. a true grapheme
  boundary. Segmenting from a true boundary reproduces full-text
  segmentation from there on: regional-indicator parity, ZWJ
  sequences, and Hangul jamo composition never span a line break,
  so their state resets exactly as it does in the full scan.
- `grapheme_before` windows `[line_start, snapped)`. When
  `snapped` is exactly at a line start the previous grapheme lives
  on the previous line, so the anchor steps back one line.
- `grapheme_after` windows `[line_start, snapped + forward)` with
  `forward` starting at 64 bytes and doubling until the containing
  cluster ends strictly inside the window (or the window reaches
  EOF), so a cluster truncated by the window edge is never
  reported. This covers pathological clusters (e.g. a base char
  with hundreds of combining marks) with a few re-slices.

Degradation is bounded and documented in the code: a document
whose current line is the whole buffer segments that line's
prefix — never more copying than the old full scan, and `before`
never copies past the offset.

### `tide-app`: cursor paths use the trait methods

The four call sites (`Backspace`, `Delete`, `MoveLeft`,
`MoveRight` in `EditorAction` handling) now call
`buffer.grapheme_before`/`grapheme_after`. Sentinel mapping is
preserved exactly: the trait returns `None` where the former
`tide_text` helpers returned `0` (before) / `len` (after), so the
sites use `.unwrap_or(0)` / `.unwrap_or_else(|| byte_len())` and
every downstream guard behaves identically, including the
unreachable-in-practice inside-first-grapheme cases. The now-unused
`prev_grapheme_boundary` import is dropped (`next_grapheme_boundary`
remains for the Normal-mode `a` key, see Limitations).

## Measurements (before / after)

Committed harness: `crates/core/tide-buffer-crop/examples/grapheme-bench.rs`
(`cargo run --release -p tide-buffer-crop --example grapheme-bench`).
It builds a 4,194,325-byte corpus (Markdown-ish lines with combining
marks, a ZWJ family, flag pairs, CRLF), asserts the API matches a
replica of the old full-snapshot algorithm at sampled offsets
(start, mid-line, mid-document, line starts, EOF, past EOF), then
times both paths over 400 iterations. Path A (old replica) is
recomputed in-process, so A-vs-B in one run is a paired comparison.

Pre-change run (API == old implementation, as expected):

| Path | A old replica | B trait API |
|---|---|---|
| `grapheme_before` | 225.2 ms/op | 244.0 ms/op |
| `grapheme_after` | 28.4 ms/op | 24.0 ms/op |

Post-change run (same process, paired):

| Path | A old replica | B trait API (windowed) |
|---|---|---|
| `grapheme_before` | 88.9 ms/op | **1.21 µs/op** |
| `grapheme_after` | 15.0 ms/op | **1.88 µs/op** |

Checksums identical on both paths in both runs, and the example
asserts equality at the sample offsets before timing. Path A
varies between runs (shared machine); the API path is ~µs in both
its post-change measurements. Paired ratios: ~7×10⁴× for
`before`, ~8×10³× for `after` — reported as orders of magnitude,
not precise claims. At the app level the accounting is simpler
and exact: Left/Right/Backspace/Delete performed two full
materialisations per keystroke (grapheme step + `refresh()`); they
now perform one (`refresh()` only, see Limitations).

## Tests

- `tide-buffer-crop`: `windowed_grapheme_boundaries_match_full_scan_oracle`
  — replicates the former full-snapshot algorithm as an oracle and
  asserts the windowed methods match it at **every** byte offset
  (inside scalars, past EOF) over 13 corpora: empty, lone LF/CRLF,
  CR-only lines, ZWJ family, skin tone, keycap, flags, an odd
  regional-indicator run at a line start and mid-line (anchor
  parity), Hangul jamo, combining sequences, a 300-char line, a
  ~400-byte single grapheme (forces forward-window expansion),
  no trailing newline. 17/17 pass in the crate.
- `tide-app`: `cursor_grapheme_navigation_across_clusters_lines_and_edges`
  — drives Left/Right/Backspace/Delete through a ZWJ family, a
  CRLF at a line start (backspace must delete it as one grapheme
  via the previous-line anchor), a combining sequence deleted as
  one grapheme, and both document edges (Left at 0, Right/Delete
  at EOF no-ops, Backspace at EOF removes the final newline).
  All 111 pre-existing `tide-app` tests pass unchanged (112 total).

## Limitations / follow-ups (proposed, not in this slice)

1. **`refresh()` still materialises the full source per cursor
   move** (`view.rs`: `let source = self.buffer.text()`), feeding
   `CachingParser::parse_cached(&source, revision)` (which
   fingerprints the source on every call, hit or miss) and
   `LayoutCache::layout_cached(&document, &source, …)`. Removing
   this needs an integrator-owned contract change; the smallest
   honest options: (a) revision-only cache-hit probes —
   `parse_cached_for_revision(revision) -> Option<Document>` and
   the layout equivalent — so `source` is materialised only on a
   miss; or (b) `TextBuffer::text_cow() -> Cow<'_, str>` with a
   `Cow::Owned(text())` default, which only helps if caches key
   on revision alone. (a) is recommended; neither is invented
   here, per the brief.
2. **Remaining `buffer.text()` sites in `tide-app`** (audited at
   `ea889a0`, none on the per-keystroke navigation paths fixed
   here): `input.rs` Normal-mode `a`/`I`/`A`/`o`/`O` (mode entry,
   via `source_line_bounds`), `edit.rs` reload-compare and
   task-toggle, save write, `session.rs` open, `app.rs` accessor.
   The `input.rs` five could use a proposed additive trait method
   `line_bounds_at(byte) -> Option<SourceRange>` (default via
   `line_range` binary search; `CropBuffer` via
   `line_of_byte`/`byte_of_line`) — integrator decision.
3. **Single-line documents** (large generated Markdown, minified
   text) still cost O(line prefix) per navigation: the anchor is
   the line start, i.e. byte 0. Correct, and no worse than the
   old scan, but a rope-native backward grapheme walk (windowed
   from the offset with proven-boundary expansion) would bound
   that too. Deferred until a real workload needs it.
4. The `tide_text` boundary helpers remain used by the `a`-key
   path above and by `snap_to_grapheme_boundary` in `refresh`;
   once limitation 1's contract lands, `refresh`'s snap can also
   go through `grapheme_before` (snap-down = containing cluster
   start), retiring the last snapshot-based snap on that path.

## Verification (this branch)

- `cargo fmt --all -- --check` — pass
- `cargo test -p tide-buffer-crop -p tide-app` — pass (17 + 112)
- `cargo clippy -p tide-buffer-crop -p tide-app --all-targets -- -D warnings` — pass
- `cargo check -p tide-bootstrap` — pass (composition root unchanged)
- `bash scripts/check-dependency-boundaries.sh` — pass
- Bench before/after (above) — old path 15–225 ms/op depending on
  direction/run; windowed path ~1–2 µs/op, results identical.
