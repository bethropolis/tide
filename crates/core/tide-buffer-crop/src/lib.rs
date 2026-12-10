//! Concrete text-buffer implementation backed by `crop`.
//!
//! The `crop` rope never appears in public signatures beyond this crate:
//! callers see only [`tide_buffer_api`] types. Validation happens before
//! every rope call because `crop` panics on out-of-bounds offsets.
//! Line-index helpers live in [`lines`].

#![forbid(unsafe_code)]

use crop::Rope;
use tide_buffer_api::{BufferError, ByteOffset, EditOutcome, Revision, SourceRange, TextBuffer};

pub mod lines;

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

    fn check_point(&self, at: ByteOffset) -> Result<(), BufferError> {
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
            .byte_slice(range.to_std_range())
            .chunks()
            .collect())
    }

    fn insert(&mut self, at: ByteOffset, text: &str) -> Result<EditOutcome, BufferError> {
        self.check_point(at)?;
        self.rope.insert(at.get(), text);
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
            .byte_slice(range.to_std_range())
            .chunks()
            .collect();
        self.rope.delete(range.to_std_range());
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
            .byte_slice(range.to_std_range())
            .chunks()
            .collect();
        self.rope.replace(range.to_std_range(), text);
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
        SourceRange {
            start: ByteOffset(start),
            end: ByteOffset(end),
        }
    }
    #[test]
    fn insert_delete_replace_and_revision() {
        let mut buf = CropBuffer::from_text("hello world");
        assert_eq!(buf.revision(), Revision::INITIAL);

        let out = buf.insert(ByteOffset(5), ",").expect("insert");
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
            Err(BufferError::NotCharBoundary {
                index: ByteOffset(1)
            })
        );
        assert_eq!(
            buf.slice(utf8_range(0, 9)),
            Err(BufferError::OutOfBounds {
                index: ByteOffset(9),
                len: 3
            })
        );
    }
    #[test]
    fn failed_edit_does_not_bump_revision() {
        let mut buf = CropBuffer::from_text("abc");
        assert!(buf.insert(ByteOffset(99), "x").is_err());
        assert_eq!(buf.revision(), Revision::INITIAL);
        assert_eq!(buf.text(), "abc");
    }
    #[test]
    fn trait_defaults() {
        use tide_buffer_api::TextBuffer as _;
        let buf = CropBuffer::from_text("héllo");
        assert!(!buf.is_empty());
        assert_eq!(buf.full_range(), utf8_range(0, buf.byte_len()));
        assert_eq!(buf.slice(buf.full_range()).expect("slice"), "héllo");
        assert!(CropBuffer::new().is_empty());
    }
    #[test]
    fn insert_delete_at_boundaries() {
        // Insert at the very start and at EOF of an empty buffer.
        let mut buf = CropBuffer::new();
        let out = buf.insert(ByteOffset(0), "ab").expect("insert into empty");
        assert_eq!(out.range, SourceRange::point(ByteOffset(0)));
        assert_eq!(out.inserted_len, 2);
        assert_eq!(buf.text(), "ab");
        buf.insert(ByteOffset(2), "cd").expect("insert at EOF");
        assert_eq!(buf.text(), "abcd");
        buf.insert(ByteOffset(0), "Z").expect("insert at start");
        assert_eq!(buf.text(), "Zabcd");

        // Delete the whole buffer, then re-insert at the (new) EOF.
        let out = buf.delete(utf8_range(0, 5)).expect("delete all");
        assert_eq!(out.deleted, "Zabcd");
        assert_eq!(buf.text(), "");
        assert_eq!(buf.line_len(), 0);
        buf.insert(ByteOffset(0), "again")
            .expect("insert after clearing");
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
            buf.insert(ByteOffset(1), "x"),
            Err(BufferError::NotCharBoundary {
                index: ByteOffset(1)
            })
        );
        assert_eq!(
            buf.delete(utf8_range(0, 1)),
            Err(BufferError::NotCharBoundary {
                index: ByteOffset(1)
            })
        );
        assert_eq!(
            buf.replace(utf8_range(1, 3), "x"),
            Err(BufferError::NotCharBoundary {
                index: ByteOffset(1)
            })
        );
        // Past EOF, and an inverted range built from the public fields.
        assert!(buf.insert(ByteOffset(4), "x").is_err());
        assert_eq!(
            buf.delete(utf8_range(3, 0)),
            Err(BufferError::InvalidRange {
                start: ByteOffset(3),
                end: ByteOffset(0)
            })
        );
        assert_eq!(buf.revision(), rev, "failed edits never bump the revision");
        assert_eq!(buf.text(), "é!");
        // line_of_byte follows the same validation (None, never a panic).
        assert_eq!(buf.line_of_byte(ByteOffset(1)), None);
        assert_eq!(buf.line_of_byte(ByteOffset(999)), None);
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
