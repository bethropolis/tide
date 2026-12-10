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
}
