//! The Tide-owned text buffer contract.

use tide_types::{ByteOffset, Revision, SourceRange};

use crate::error::BufferError;
use crate::outcome::EditOutcome;

/// The Tide-owned text buffer contract.
///
/// All positions are [`ByteOffset`]s / [`SourceRange`]s (UTF-8 byte
/// coordinates); lengths returned by [`byte_len`](Self::byte_len) are
/// plain byte counts. Implementations must not leak provider types.
pub trait TextBuffer: Send {
    /// Current buffer revision; increments on every successful edit.
    fn revision(&self) -> Revision;

    /// Buffer length in bytes (a length, not an offset).
    fn byte_len(&self) -> usize;

    /// A snapshot of the full buffer contents.
    fn text(&self) -> String;

    /// Reads the text in `range`.
    fn slice(&self, range: SourceRange) -> Result<String, BufferError>;

    /// Inserts `text` at byte offset `at`.
    fn insert(&mut self, at: ByteOffset, text: &str) -> Result<EditOutcome, BufferError>;

    /// Deletes the text in `range`.
    fn delete(&mut self, range: SourceRange) -> Result<EditOutcome, BufferError>;

    /// Replaces the text in `range` with `text` as a single edit.
    fn replace(&mut self, range: SourceRange, text: &str) -> Result<EditOutcome, BufferError>;

    /// The range covering the whole buffer, `[0, byte_len)`.
    #[must_use]
    fn full_range(&self) -> SourceRange {
        SourceRange {
            start: ByteOffset::ZERO,
            end: ByteOffset(self.byte_len()),
        }
    }

    /// Whether the buffer holds no bytes.
    #[must_use]
    fn is_empty(&self) -> bool {
        self.byte_len() == 0
    }

    /// Number of lines in the buffer (a plain count, not a position).
    ///
    /// Semantics mirror the `crop` rope helpers (`CropBuffer::line_len`):
    /// an empty buffer has **0** lines, a single unterminated segment
    /// has 1 (`"abc"`), and a trailing newline does **not** start an
    /// extra counted line (`"a\n"` is 1 line, `"a\nb\n"` is 2). Line
    /// terminators are LF, optionally preceded by CR; a CRLF is part
    /// of the line it terminates.
    ///
    /// The default implementation scans a [`text`](Self::text)
    /// snapshot; implementations with a cheaper line index should
    /// override it.
    #[must_use]
    fn line_count(&self) -> usize {
        snapshot_line_count(&self.text())
    }

    /// Byte range of line `line`, including its trailing line break
    /// (`\n` or `\r\n`) when present.
    ///
    /// Mirrors `CropBuffer::line_range`: valid indexes are
    /// `0..=line_count()` inclusive. The index `line_count()` itself
    /// yields the empty range at [`byte_len`](Self::byte_len) (for an
    /// empty buffer that is `0..0` at line 0), so the position after a
    /// final newline stays addressable even though it is not a
    /// counted line. Indexes above `line_count()` return `None`.
    ///
    /// The default implementation scans a [`text`](Self::text)
    /// snapshot; implementations with a cheaper line index should
    /// override it.
    #[must_use]
    fn line_range(&self, line: usize) -> Option<SourceRange> {
        let text = self.text();
        let count = snapshot_line_count(&text);
        if line > count {
            return None;
        }
        if line == count {
            return Some(SourceRange::point(ByteOffset(text.len())));
        }
        // `line < count`: skip `line` LF-terminated lines to find the
        // start, then run to just past the next LF (or to EOF). The
        // LF search includes any preceding CR in this line's range.
        let mut start = 0usize;
        for _ in 0..line {
            let rel = text[start..].find('\n')?;
            start += rel + 1;
        }
        let end = match text[start..].find('\n') {
            Some(rel) => start + rel + 1,
            None => text.len(),
        };
        Some(SourceRange {
            start: ByteOffset(start),
            end: ByteOffset(end),
        })
    }

    /// A byte window of `radius` bytes either side of `at`, clamped to
    /// the buffer and aligned outward to char boundaries.
    ///
    /// `radius` is a byte count, not a grapheme or cell count. The raw
    /// window is `[at - radius, at + radius)` computed with saturating
    /// arithmetic, clamped to `[0, byte_len]`, then aligned outward:
    /// the start snaps **down** to the nearest char boundary and the
    /// end snaps **up** to the nearest char boundary. The result
    /// therefore always satisfies
    /// `0 <= start <= end <= byte_len` with both ends on char
    /// boundaries, so [`slice`](Self::slice) accepts it. Consequences:
    ///
    /// - `radius == 0` at a char boundary yields the empty point at
    ///   `at`; inside a char it yields that whole char.
    /// - `at` past the end clamps towards EOF (a huge `radius` yields
    ///   the full buffer; a small one yields the empty EOF point).
    /// - On an empty buffer the result is `0..0`.
    ///
    /// The default implementation aligns against a
    /// [`text`](Self::text) snapshot; implementations that can test
    /// char boundaries without cloning the buffer should override it.
    #[must_use]
    fn slice_around(&self, at: ByteOffset, radius: usize) -> SourceRange {
        let text = self.text();
        let len = text.len();
        let mut start = at.get().saturating_sub(radius).min(len);
        let mut end = at.get().saturating_add(radius).min(len);
        while start > 0 && !text.is_char_boundary(start) {
            start -= 1;
        }
        while end < len && !text.is_char_boundary(end) {
            end += 1;
        }
        SourceRange {
            start: ByteOffset(start),
            end: ByteOffset(end.max(start)),
        }
    }

    /// Previous grapheme-cluster boundary strictly before `at`, or
    /// `None` when there is none.
    ///
    /// `at` is a UTF-8 [`ByteOffset`] and need not be a grapheme (or
    /// even a char) boundary. Snap semantics, matching
    /// `tide_text::prev_grapheme_boundary`: `at` is first clamped to
    /// `byte_len` and snapped **down** to the nearest char boundary;
    /// the result is then the greatest grapheme start strictly less
    /// than that snapped offset. Consequences:
    ///
    /// - At a grapheme boundary `> 0` this returns the start of the
    ///   previous grapheme (the cursor-left target).
    /// - Inside a grapheme (at an interior char boundary, or snapped
    ///   down from inside a scalar) it returns that grapheme's start:
    ///   the boundary preceding the grapheme containing `at`.
    /// - `None` when the snapped offset is 0 — `at == 0`, an empty
    ///   buffer, or `at` inside the first char — i.e. exactly where
    ///   `tide_text`'s sentinel `0` would have been ambiguous.
    ///
    /// Required (no default): correct results need grapheme
    /// segmentation (UAX #29), which the snapshot methods cannot
    /// provide on their own.
    #[must_use]
    fn grapheme_before(&self, at: ByteOffset) -> Option<ByteOffset>;

    /// Next grapheme-cluster boundary strictly after `at`, or `None`
    /// when there is none.
    ///
    /// Snap semantics mirror [`grapheme_before`](Self::grapheme_before)
    /// / `tide_text::next_grapheme_boundary`: `at` is clamped to
    /// `byte_len` and snapped **down** to the nearest char boundary;
    /// the result is the smallest grapheme end strictly greater than
    /// that snapped offset. Consequences:
    ///
    /// - At a grapheme boundary this returns the end of the grapheme
    ///   starting at `at` (the cursor-right target).
    /// - Inside a grapheme it returns that grapheme's end.
    /// - `None` at or past EOF (including an empty buffer), i.e.
    ///   exactly where `tide_text`'s sentinel `byte_len` would have
    ///   been ambiguous.
    ///
    /// Required (no default): see [`grapheme_before`](Self::grapheme_before).
    #[must_use]
    fn grapheme_after(&self, at: ByteOffset) -> Option<ByteOffset>;
}

/// Line count of a text snapshot under the rope semantics documented
/// on [`TextBuffer::line_count`].
fn snapshot_line_count(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let newlines = text.bytes().filter(|&b| b == b'\n').count();
    newlines + usize::from(!text.ends_with('\n'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validation::validate_point;

    /// Minimal in-memory [`TextBuffer`] used to pin the *default*
    /// implementations (implementations overriding them, e.g.
    /// `CropBuffer`, are pinned in their own crates). Its
    /// `grapheme_*` methods fall back to char boundaries purely to
    /// satisfy the required methods; grapheme-cluster semantics are
    /// pinned in `tide-buffer-crop`, which has the segmentation.
    struct StringBuffer {
        text: String,
        revision: Revision,
    }

    impl StringBuffer {
        fn new(text: &str) -> Self {
            Self {
                text: text.to_owned(),
                revision: Revision::INITIAL,
            }
        }
        fn bump(&mut self) -> Revision {
            self.revision = self.revision.next();
            self.revision
        }
        fn check(&self, range: SourceRange) -> Result<(), BufferError> {
            crate::validate_range(self.text.len(), |i| self.text.is_char_boundary(i), range)
        }
        fn snap_down(&self, at: ByteOffset) -> usize {
            let mut at = at.get().min(self.text.len());
            while at > 0 && !self.text.is_char_boundary(at) {
                at -= 1;
            }
            at
        }
    }

    impl TextBuffer for StringBuffer {
        fn revision(&self) -> Revision {
            self.revision
        }
        fn byte_len(&self) -> usize {
            self.text.len()
        }
        fn text(&self) -> String {
            self.text.clone()
        }
        fn slice(&self, range: SourceRange) -> Result<String, BufferError> {
            self.check(range)?;
            Ok(self.text[range.to_std_range()].to_owned())
        }
        fn insert(&mut self, at: ByteOffset, text: &str) -> Result<EditOutcome, BufferError> {
            validate_point(self.text.len(), |i| self.text.is_char_boundary(i), at)?;
            self.text.insert_str(at.get(), text);
            Ok(EditOutcome {
                revision: self.bump(),
                range: SourceRange::point(at),
                deleted: String::new(),
                inserted_len: text.len(),
            })
        }
        fn delete(&mut self, range: SourceRange) -> Result<EditOutcome, BufferError> {
            let deleted = self.slice(range)?;
            self.check(range)?;
            self.text.replace_range(range.to_std_range(), "");
            Ok(EditOutcome {
                revision: self.bump(),
                range,
                deleted,
                inserted_len: 0,
            })
        }
        fn replace(&mut self, range: SourceRange, text: &str) -> Result<EditOutcome, BufferError> {
            let deleted = self.slice(range)?;
            self.check(range)?;
            self.text.replace_range(range.to_std_range(), text);
            Ok(EditOutcome {
                revision: self.bump(),
                range,
                deleted,
                inserted_len: text.len(),
            })
        }
        fn grapheme_before(&self, at: ByteOffset) -> Option<ByteOffset> {
            // Test-fake fallback only: previous char boundary.
            let snapped = self.snap_down(at);
            if snapped == 0 {
                return None;
            }
            let mut prev = snapped - 1;
            while prev > 0 && !self.text.is_char_boundary(prev) {
                prev -= 1;
            }
            Some(ByteOffset(prev))
        }
        fn grapheme_after(&self, at: ByteOffset) -> Option<ByteOffset> {
            // Test-fake fallback only: next char boundary.
            let snapped = self.snap_down(at);
            if snapped >= self.text.len() {
                return None;
            }
            let mut next = snapped + 1;
            while next < self.text.len() && !self.text.is_char_boundary(next) {
                next += 1;
            }
            Some(ByteOffset(next))
        }
    }

    fn range(start: usize, end: usize) -> SourceRange {
        SourceRange {
            start: ByteOffset(start),
            end: ByteOffset(end),
        }
    }

    #[test]
    fn default_line_count_and_range_empty_and_single_line() {
        let empty = StringBuffer::new("");
        assert_eq!(empty.line_count(), 0, "empty buffer has zero lines");
        assert_eq!(
            empty.line_range(0),
            Some(range(0, 0)),
            "line_count itself is the empty EOF range"
        );
        assert_eq!(empty.line_range(1), None);

        let buf = StringBuffer::new("abc");
        assert_eq!(buf.line_count(), 1);
        assert_eq!(buf.line_range(0), Some(range(0, 3)));
        assert_eq!(buf.line_range(1), Some(range(3, 3)));
        assert_eq!(buf.line_range(2), None);
        assert_eq!(buf.line_range(usize::MAX), None);
    }

    #[test]
    fn default_line_count_and_range_trailing_newline() {
        // Rope semantics: a trailing newline starts no extra line.
        let buf = StringBuffer::new("a\n");
        assert_eq!(buf.line_count(), 1);
        assert_eq!(buf.line_range(0), Some(range(0, 2)));
        assert_eq!(buf.line_range(1), Some(range(2, 2)));
        assert_eq!(buf.line_range(2), None);

        let buf = StringBuffer::new("a\nb\n");
        assert_eq!(buf.line_count(), 2);
        assert_eq!(buf.line_range(0), Some(range(0, 2)));
        assert_eq!(buf.line_range(1), Some(range(2, 4)));
        assert_eq!(buf.line_range(2), Some(range(4, 4)));
        assert_eq!(buf.line_range(3), None);

        let buf = StringBuffer::new("\n");
        assert_eq!(buf.line_count(), 1);
        assert_eq!(buf.line_range(0), Some(range(0, 1)));
        assert_eq!(buf.line_range(1), Some(range(1, 1)));
    }

    #[test]
    fn default_line_range_lf_and_crlf() {
        // Mirrors the crop rope helper tests byte for byte.
        let buf = StringBuffer::new("foo\nbär\r\nbaz");
        assert_eq!(buf.line_count(), 3);
        assert_eq!(buf.line_range(0), Some(range(0, 4)), "foo\\n");
        assert_eq!(buf.line_range(1), Some(range(4, 10)), "bär\\r\\n");
        assert_eq!(buf.line_range(2), Some(range(10, 13)), "baz");
        assert_eq!(buf.line_range(3), Some(range(13, 13)));
        assert_eq!(buf.line_range(4), None);
        assert_eq!(
            buf.slice(buf.line_range(1).expect("line 1"))
                .expect("slice"),
            "bär\r\n"
        );
    }

    #[test]
    fn default_slice_around_clamps_and_aligns_outward() {
        // "aé€b": a=0..1, é=1..3, €=3..6, b=6..7 (len 7).
        let buf = StringBuffer::new("aé€b");
        assert_eq!(buf.byte_len(), 7);
        // Radius 0 at a boundary is the empty point; inside é it is é.
        assert_eq!(buf.slice_around(ByteOffset(3), 0), range(3, 3));
        assert_eq!(buf.slice_around(ByteOffset(2), 0), range(1, 3));
        // Start clamps at 0; end 0+2 lands inside é and snaps up to 3.
        assert_eq!(buf.slice_around(ByteOffset(0), 2), range(0, 3));
        // End clamps at EOF; start 7-2=5 lands inside € and snaps down to 3.
        assert_eq!(buf.slice_around(ByteOffset(7), 2), range(3, 7));
        // Both ends snap outward across multibyte chars.
        assert_eq!(buf.slice_around(ByteOffset(3), 1), range(1, 6));
        // Past-the-end `at`: small radius collapses to the EOF point,
        // a radius reaching back into the buffer keeps its start.
        assert_eq!(buf.slice_around(ByteOffset(100), 3), range(7, 7));
        assert_eq!(buf.slice_around(ByteOffset(100), 95), range(3, 7));
        // Huge radius saturates instead of overflowing.
        assert_eq!(buf.slice_around(ByteOffset(1), usize::MAX), range(0, 7));
        // Every result is sliceable (char boundaries within bounds).
        for (at, radius) in [(0, 0), (2, 0), (0, 2), (7, 2), (3, 1), (100, 3)] {
            let window = buf.slice_around(ByteOffset(at), radius);
            assert!(
                buf.slice(window).is_ok(),
                "window {window:?} for at={at} radius={radius} must slice"
            );
        }
        assert_eq!(
            buf.slice(buf.slice_around(ByteOffset(3), 1))
                .expect("slice"),
            "é€"
        );
    }

    #[test]
    fn default_slice_around_empty_and_eof() {
        let empty = StringBuffer::new("");
        assert_eq!(empty.slice_around(ByteOffset(0), 5), range(0, 0));
        assert_eq!(empty.slice_around(ByteOffset(99), 5), range(0, 0));
        assert_eq!(empty.slice_around(ByteOffset(0), usize::MAX), range(0, 0));

        let buf = StringBuffer::new("abc");
        assert_eq!(buf.slice_around(ByteOffset(3), 0), range(3, 3));
        assert_eq!(buf.slice_around(ByteOffset(3), 10), range(0, 3));
    }
}
