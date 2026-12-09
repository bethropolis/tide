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
}
