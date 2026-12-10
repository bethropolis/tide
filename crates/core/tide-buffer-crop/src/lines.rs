//! Line-index helpers for [`CropBuffer`](super::CropBuffer).
//!
//! Line *indexes* are plain `usize` (counts); line starts/ends are
//! [`ByteOffset`]s / [`SourceRange`]s. Note the rope semantics differ
//! from `tide-document`'s `LineIndex` for trailing newlines (pinned by
//! the tests in this module).

use tide_buffer_api::{ByteOffset, SourceRange, TextBuffer};

use super::CropBuffer;

impl CropBuffer {
    /// Number of lines, as counted by the rope (a trailing newline
    /// does not start an extra line; an empty buffer has zero lines).
    #[must_use]
    pub fn line_len(&self) -> usize {
        self.rope.line_len()
    }

    /// Zero-based line index containing byte offset `byte`.
    ///
    /// Returns `None` instead of panicking (as the rope would) when
    /// `byte` is past the end or not a char boundary.
    #[must_use]
    pub fn line_of_byte(&self, byte: ByteOffset) -> Option<usize> {
        self.check_point(byte).ok()?;
        Some(self.rope.line_of_byte(byte.get()))
    }

    /// Byte offset where line `line` starts.
    ///
    /// `line == line_len()` maps to the buffer length (the position
    /// after the last line, mirroring the rope); larger indexes
    /// return `None` instead of panicking.
    #[must_use]
    pub fn byte_of_line(&self, line: usize) -> Option<ByteOffset> {
        if line > self.rope.line_len() {
            return None;
        }
        Some(ByteOffset(self.rope.byte_of_line(line)))
    }

    /// Byte range of line `line`, including its trailing line break
    /// (`\n` or `\r\n`) when present.
    ///
    /// `line == line_len()` yields the empty range at the buffer
    /// end; larger indexes return `None`.
    #[must_use]
    pub fn line_range(&self, line: usize) -> Option<SourceRange> {
        let start = self.byte_of_line(line)?;
        let end = match self.byte_of_line(line + 1) {
            Some(next) => next,
            None => ByteOffset(self.byte_len()),
        };
        Some(SourceRange { start, end })
    }

    /// Text of line `line` including any trailing line break.
    ///
    /// Returns `None` for an out-of-range line (see
    /// [`line_range`](Self::line_range)).
    #[must_use]
    pub fn line_text(&self, line: usize) -> Option<String> {
        let range = self.line_range(line)?;
        self.slice(range).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn utf8_range(start: usize, end: usize) -> SourceRange {
        SourceRange {
            start: ByteOffset(start),
            end: ByteOffset(end),
        }
    }
    #[test]
    fn line_helpers_validate_instead_of_panicking() {
        let buf = CropBuffer::from_text("foo\nbär\r\nbaz");
        assert_eq!(buf.line_len(), 3);
        assert_eq!(buf.line_of_byte(ByteOffset(0)), Some(0));
        assert_eq!(
            buf.line_of_byte(ByteOffset(3)),
            Some(0),
            "byte of '\\n' is still line 0"
        );
        assert_eq!(buf.line_of_byte(ByteOffset(4)), Some(1));
        assert_eq!(buf.line_of_byte(ByteOffset(buf.byte_len())), Some(2));
        assert_eq!(buf.line_of_byte(ByteOffset(buf.byte_len() + 1)), None);
        // Byte 6 is inside 'ä' (2 bytes at 5..7): not a char boundary.
        assert_eq!(buf.line_of_byte(ByteOffset(6)), None);

        assert_eq!(buf.byte_of_line(0), Some(ByteOffset(0)));
        assert_eq!(buf.byte_of_line(1), Some(ByteOffset(4)));
        assert_eq!(buf.byte_of_line(2), Some(ByteOffset(10)));
        assert_eq!(buf.byte_of_line(3), Some(ByteOffset(buf.byte_len())));
        assert_eq!(buf.byte_of_line(4), None);

        assert_eq!(buf.line_range(1), Some(utf8_range(4, 10)));
        assert_eq!(buf.line_text(0).as_deref(), Some("foo\n"));
        assert_eq!(buf.line_text(1).as_deref(), Some("bär\r\n"));
        assert_eq!(buf.line_text(2).as_deref(), Some("baz"));
        assert_eq!(buf.line_text(99), None);
    }
    #[test]
    fn trailing_newline_line_range() {
        let buf = CropBuffer::from_text("a\nb\n");
        assert_eq!(buf.line_len(), 2);
        assert_eq!(buf.line_text(1).as_deref(), Some("b\n"));
        assert_eq!(buf.line_range(2), Some(utf8_range(4, 4)));
        assert_eq!(buf.line_range(3), None);
    }
    #[test]
    fn empty_buffer_line_helpers() {
        // Rope semantics: an empty buffer has zero lines (no line 0 is
        // counted), even though byte_of_line(0) still resolves to the
        // origin. This differs from tide-document's LineIndex, where an
        // empty text has exactly one (empty) line; both are pinned here
        // as documented so neither drifts into the other silently.
        let buf = CropBuffer::new();
        assert_eq!(buf.line_len(), 0);
        assert_eq!(buf.byte_len(), 0);
        assert_eq!(buf.line_of_byte(ByteOffset(0)), Some(0));
        assert_eq!(buf.line_of_byte(ByteOffset(1)), None);
        assert_eq!(buf.byte_of_line(0), Some(ByteOffset(0)));
        assert_eq!(buf.byte_of_line(1), None);
        assert_eq!(buf.line_range(0), Some(utf8_range(0, 0)));
        assert_eq!(buf.line_range(1), None);
        assert_eq!(buf.line_text(0).as_deref(), Some(""));
        assert_eq!(buf.line_text(1), None);
    }
    #[test]
    fn trailing_newline_rope_semantics_vs_line_index() {
        // Documented difference, regression-guarded (not a bug to fix):
        // the crop rope does not count a final empty line after a
        // trailing newline ("a\n" is 1 rope line), while
        // tide-document's LineIndex counts it ("a\n" is 2 lines, the
        // last empty). byte_of_line(line_len) still maps to EOF so the
        // position after the final newline stays addressable.
        let buf = CropBuffer::from_text("a\n");
        assert_eq!(buf.line_len(), 1);
        assert_eq!(buf.byte_of_line(1), Some(ByteOffset(2)));
        assert_eq!(buf.line_range(1), Some(utf8_range(2, 2)));
        assert_eq!(buf.line_text(1).as_deref(), Some(""));
        assert_eq!(buf.line_range(2), None);

        let buf = CropBuffer::from_text("a\nb\n");
        assert_eq!(buf.line_len(), 2);
        assert_eq!(buf.byte_of_line(2), Some(ByteOffset(4)));
        assert_eq!(
            buf.line_of_byte(ByteOffset(4)),
            Some(2),
            "byte just past final newline is on the last counted line"
        );

        // Without a trailing newline the counted lines agree with an
        // editor model, and line_len still maps to the empty EOF range.
        let buf = CropBuffer::from_text("abc");
        assert_eq!(buf.line_len(), 1);
        assert_eq!(buf.byte_of_line(1), Some(ByteOffset(3)));
        assert_eq!(buf.line_range(1), Some(utf8_range(3, 3)));
        assert_eq!(buf.line_text(1).as_deref(), Some(""));
        assert_eq!(buf.line_range(2), None);
    }
}
