//! Concrete text-buffer implementation backed by `crop`.
//!
//! The `crop` rope never appears in public signatures beyond this crate:
//! callers see only [`tide_buffer_api`] types. Validation happens before
//! every rope call because `crop` panics on out-of-bounds offsets.

use crop::Rope;
use tide_buffer_api::{BufferError, EditOutcome, Revision, SourceRange, TextBuffer};

/// A [`TextBuffer`] backed by a `crop` rope.
pub struct CropBuffer {
    rope: Rope,
    revision: Revision,
}

impl CropBuffer {
    /// Creates an empty buffer.
    #[must_use]
    pub fn new() -> Self {
        Self {
            rope: Rope::new(),
            revision: Revision::INITIAL,
        }
    }

    /// Creates a buffer containing `text`.
    #[must_use]
    pub fn from_text(text: impl Into<String>) -> Self {
        Self {
            rope: Rope::from(text.into()),
            revision: Revision::INITIAL,
        }
    }

    fn bump(&mut self) -> Revision {
        self.revision = self.revision.next();
        self.revision
    }

    fn check(&self, range: SourceRange) -> Result<(), BufferError> {
        tide_buffer_api::validate_range(self.byte_len(), |i| self.rope.is_char_boundary(i), range)
    }

    fn check_point(&self, at: usize) -> Result<(), BufferError> {
        self.check(SourceRange::point(at))
    }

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
    pub fn line_of_byte(&self, byte: usize) -> Option<usize> {
        self.check_point(byte).ok()?;
        Some(self.rope.line_of_byte(byte))
    }

    /// Byte offset where line `line` starts.
    ///
    /// `line == line_len()` maps to the buffer length (the position
    /// after the last line, mirroring the rope); larger indexes
    /// return `None` instead of panicking.
    #[must_use]
    pub fn byte_of_line(&self, line: usize) -> Option<usize> {
        if line > self.rope.line_len() {
            return None;
        }
        Some(self.rope.byte_of_line(line))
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
            None => self.byte_len(),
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

impl Default for CropBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl TextBuffer for CropBuffer {
    fn revision(&self) -> Revision {
        self.revision
    }

    fn byte_len(&self) -> usize {
        self.rope.byte_len()
    }

    fn text(&self) -> String {
        self.rope.chunks().collect()
    }

    fn slice(&self, range: SourceRange) -> Result<String, BufferError> {
        self.check(range)?;
        Ok(self
            .rope
            .byte_slice(range.start..range.end)
            .chunks()
            .collect())
    }

    fn insert(&mut self, at: usize, text: &str) -> Result<EditOutcome, BufferError> {
        self.check_point(at)?;
        self.rope.insert(at, text);
        Ok(EditOutcome {
            revision: self.bump(),
            range: SourceRange::point(at),
            deleted: String::new(),
            inserted_len: text.len(),
        })
    }

    fn delete(&mut self, range: SourceRange) -> Result<EditOutcome, BufferError> {
        self.check(range)?;
        let deleted: String = self
            .rope
            .byte_slice(range.start..range.end)
            .chunks()
            .collect();
        self.rope.delete(range.start..range.end);
        Ok(EditOutcome {
            revision: self.bump(),
            range,
            deleted,
            inserted_len: 0,
        })
    }

    fn replace(&mut self, range: SourceRange, text: &str) -> Result<EditOutcome, BufferError> {
        self.check(range)?;
        let deleted: String = self
            .rope
            .byte_slice(range.start..range.end)
            .chunks()
            .collect();
        self.rope.replace(range.start..range.end, text);
        Ok(EditOutcome {
            revision: self.bump(),
            range,
            deleted,
            inserted_len: text.len(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf8_range(start: usize, end: usize) -> SourceRange {
        SourceRange { start, end }
    }

    #[test]
    fn insert_delete_replace_and_revision() {
        let mut buf = CropBuffer::from_text("hello world");
        assert_eq!(buf.revision(), Revision::INITIAL);

        let out = buf.insert(5, ",").expect("insert");
        assert_eq!(out.revision, Revision(1));
        assert_eq!(buf.text(), "hello, world");

        let out = buf.delete(utf8_range(0, 6)).expect("delete");
        assert_eq!(out.deleted, "hello,");
        assert_eq!(buf.text(), " world");

        let out = buf.replace(utf8_range(0, 6), "tide").expect("replace");
        assert_eq!(out.deleted, " world");
        assert_eq!(buf.text(), "tide");
        assert_eq!(buf.revision(), Revision(3));
    }

    #[test]
    fn slice_and_errors() {
        let buf = CropBuffer::from_text("é!");
        assert_eq!(buf.slice(utf8_range(0, 2)).expect("slice"), "é");
        assert_eq!(
            buf.slice(utf8_range(0, 1)),
            Err(BufferError::NotCharBoundary { index: 1 })
        );
        assert_eq!(
            buf.slice(utf8_range(0, 9)),
            Err(BufferError::OutOfBounds { index: 9, len: 3 })
        );
    }

    #[test]
    fn failed_edit_does_not_bump_revision() {
        let mut buf = CropBuffer::from_text("abc");
        assert!(buf.insert(99, "x").is_err());
        assert_eq!(buf.revision(), Revision::INITIAL);
        assert_eq!(buf.text(), "abc");
    }

    #[test]
    fn line_helpers_validate_instead_of_panicking() {
        let buf = CropBuffer::from_text("foo\nbär\r\nbaz");
        assert_eq!(buf.line_len(), 3);
        assert_eq!(buf.line_of_byte(0), Some(0));
        assert_eq!(
            buf.line_of_byte(3),
            Some(0),
            "byte of '\\n' is still line 0"
        );
        assert_eq!(buf.line_of_byte(4), Some(1));
        assert_eq!(buf.line_of_byte(buf.byte_len()), Some(2));
        assert_eq!(buf.line_of_byte(buf.byte_len() + 1), None);
        // Byte 6 is inside 'ä' (2 bytes at 5..7): not a char boundary.
        assert_eq!(buf.line_of_byte(6), None);

        assert_eq!(buf.byte_of_line(0), Some(0));
        assert_eq!(buf.byte_of_line(1), Some(4));
        assert_eq!(buf.byte_of_line(2), Some(10));
        assert_eq!(buf.byte_of_line(3), Some(buf.byte_len()));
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
    fn trait_defaults() {
        use tide_buffer_api::TextBuffer as _;
        let buf = CropBuffer::from_text("héllo");
        assert!(!buf.is_empty());
        assert_eq!(buf.full_range(), utf8_range(0, buf.byte_len()));
        assert_eq!(buf.text_via_slice().expect("slice"), "héllo");
        assert!(CropBuffer::new().is_empty());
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
        assert_eq!(buf.line_of_byte(0), Some(0));
        assert_eq!(buf.line_of_byte(1), None);
        assert_eq!(buf.byte_of_line(0), Some(0));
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
        assert_eq!(buf.byte_of_line(1), Some(2));
        assert_eq!(buf.line_range(1), Some(utf8_range(2, 2)));
        assert_eq!(buf.line_text(1).as_deref(), Some(""));
        assert_eq!(buf.line_range(2), None);

        let buf = CropBuffer::from_text("a\nb\n");
        assert_eq!(buf.line_len(), 2);
        assert_eq!(buf.byte_of_line(2), Some(4));
        assert_eq!(
            buf.line_of_byte(4),
            Some(2),
            "byte just past final newline is on the last counted line"
        );

        // Without a trailing newline the counted lines agree with an
        // editor model, and line_len still maps to the empty EOF range.
        let buf = CropBuffer::from_text("abc");
        assert_eq!(buf.line_len(), 1);
        assert_eq!(buf.byte_of_line(1), Some(3));
        assert_eq!(buf.line_range(1), Some(utf8_range(3, 3)));
        assert_eq!(buf.line_text(1).as_deref(), Some(""));
        assert_eq!(buf.line_range(2), None);
    }

    #[test]
    fn insert_delete_at_boundaries() {
        // Insert at the very start and at EOF of an empty buffer.
        let mut buf = CropBuffer::new();
        let out = buf.insert(0, "ab").expect("insert into empty");
        assert_eq!(out.range, SourceRange::point(0));
        assert_eq!(out.inserted_len, 2);
        assert_eq!(buf.text(), "ab");
        buf.insert(2, "cd").expect("insert at EOF");
        assert_eq!(buf.text(), "abcd");
        buf.insert(0, "Z").expect("insert at start");
        assert_eq!(buf.text(), "Zabcd");

        // Delete the whole buffer, then re-insert at the (new) EOF.
        let out = buf.delete(utf8_range(0, 5)).expect("delete all");
        assert_eq!(out.deleted, "Zabcd");
        assert_eq!(buf.text(), "");
        assert_eq!(buf.line_len(), 0);
        buf.insert(0, "again").expect("insert after clearing");
        assert_eq!(buf.text(), "again");

        // Deleting a trailing newline merges the rope line count.
        let mut buf = CropBuffer::from_text("a\nb");
        assert_eq!(buf.line_len(), 2);
        buf.delete(utf8_range(1, 2)).expect("delete newline");
        assert_eq!(buf.text(), "ab");
        assert_eq!(buf.line_len(), 1);
        assert_eq!(buf.line_text(0).as_deref(), Some("ab"));
    }

    #[test]
    fn edits_at_non_boundary_and_out_of_range_do_not_mutate() {
        let mut buf = CropBuffer::from_text("é!");
        let rev = buf.revision();
        // Byte 1 is inside 'é'.
        assert_eq!(
            buf.insert(1, "x"),
            Err(BufferError::NotCharBoundary { index: 1 })
        );
        assert_eq!(
            buf.delete(utf8_range(0, 1)),
            Err(BufferError::NotCharBoundary { index: 1 })
        );
        assert_eq!(
            buf.replace(utf8_range(1, 3), "x"),
            Err(BufferError::NotCharBoundary { index: 1 })
        );
        // Past EOF, and an inverted range built from the public fields.
        assert!(buf.insert(4, "x").is_err());
        assert_eq!(
            buf.delete(utf8_range(3, 0)),
            Err(BufferError::InvalidRange { start: 3, end: 0 })
        );
        assert_eq!(buf.revision(), rev, "failed edits never bump the revision");
        assert_eq!(buf.text(), "é!");
        // line_of_byte follows the same validation (None, never a panic).
        assert_eq!(buf.line_of_byte(1), None);
        assert_eq!(buf.line_of_byte(999), None);
        assert_eq!(buf.byte_of_line(usize::MAX), None);
        assert_eq!(buf.line_range(usize::MAX), None);
    }

    #[test]
    fn replace_at_eof_and_empty_range_outcomes() {
        let mut buf = CropBuffer::from_text("hi");
        // Replacing the empty range at EOF is an append.
        let out = buf.replace(utf8_range(2, 2), "!").expect("replace at EOF");
        assert_eq!(out.deleted, "");
        assert_eq!(out.inserted_len, 1);
        assert_eq!(buf.text(), "hi!");
        // Deleting an empty range succeeds at the buffer level (history
        // is responsible for filtering such noops) and reports it.
        let out = buf.delete(utf8_range(1, 1)).expect("delete empty");
        assert!(out.is_noop());
        assert_eq!(out.len_delta(), 0);
        assert_eq!(buf.text(), "hi!");
    }
}
