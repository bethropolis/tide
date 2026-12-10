//! Byte-offset line index over a text snapshot.

use tide_types::{ByteOffset, SourceRange};

/// Byte-offset line index over a text snapshot.
///
/// `line_of_byte` / `line_range` are in UTF-8 byte offsets (source
/// coordinates), never grapheme or cell coordinates. Lines are split
/// after each `\n` (so a `\r\n` terminator belongs to the line it
/// ends); a trailing newline starts a final empty line, matching
/// how editors count lines in `"a\n"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineIndex {
    starts: Vec<ByteOffset>,
    content_ends: Vec<ByteOffset>,
    len: usize,
}

impl LineIndex {
    /// Builds an index over `text`.
    #[must_use]
    pub fn from_text(text: &str) -> Self {
        let mut starts = vec![ByteOffset::ZERO];
        let mut content_ends = Vec::new();
        for (byte, ch) in text.char_indices() {
            if ch == '\n' {
                let crlf = byte > 0 && text.as_bytes()[byte - 1] == b'\r';
                content_ends.push(ByteOffset(if crlf { byte - 1 } else { byte }));
                starts.push(ByteOffset(byte + 1));
            }
        }
        content_ends.push(ByteOffset(text.len()));
        Self {
            starts,
            content_ends,
            len: text.len(),
        }
    }

    /// Byte length of the text this index was built from (a length).
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the indexed text was empty. An empty text still has one
    /// (empty) line: [`line_count`](Self::line_count) returns 1.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Number of lines, including a final empty line after a trailing newline.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    /// Zero-based line containing byte offset `byte`.
    ///
    /// Offsets past the end clamp to the last line; the byte of a
    /// `\n` itself belongs to the line it terminates.
    #[must_use]
    pub fn line_of_byte(&self, byte: ByteOffset) -> usize {
        let byte = ByteOffset(byte.get().min(self.len));
        match self.starts.binary_search(&byte) {
            Ok(line) => line,
            Err(next) => next - 1,
        }
    }

    /// Byte offset where line `line` starts. Out-of-range lines clamp
    /// to the last line.
    #[must_use]
    pub fn byte_of_line(&self, line: usize) -> ByteOffset {
        let index = line.min(self.starts.len() - 1);
        self.starts[index]
    }

    /// Byte range of line `line`, including its trailing line break.
    #[must_use]
    pub fn line_range(&self, line: usize) -> SourceRange {
        let line = line.min(self.starts.len() - 1);
        let end = self
            .starts
            .get(line + 1)
            .copied()
            .unwrap_or(ByteOffset(self.len));
        SourceRange {
            start: self.starts[line],
            end,
        }
    }

    /// Byte range of line `line` without its trailing `\n` or `\r\n`.
    #[must_use]
    pub fn line_content_range(&self, line: usize) -> SourceRange {
        let line = line.min(self.starts.len() - 1);
        SourceRange {
            start: self.starts[line],
            end: self.content_ends[line],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tide_types::ByteOffset;
    #[test]
    fn line_index_offsets() {
        let text = "foo\nbär\r\nbaz\n"; // lines: 0:"foo\n" 1:"bär\r\n" 2:"baz\n" 3:""
        let index = LineIndex::from_text(text);
        assert_eq!(index.len(), text.len());
        assert!(!index.is_empty());
        assert_eq!(index.line_count(), 4);
        assert_eq!(index.line_of_byte(ByteOffset(0)), 0);
        assert_eq!(
            index.line_of_byte(ByteOffset(3)),
            0,
            "the '\\n' byte belongs to line 0"
        );
        assert_eq!(index.line_of_byte(ByteOffset(4)), 1);
        assert_eq!(
            index.line_of_byte(ByteOffset(9)),
            1,
            "byte of '\\n' in CRLF"
        );
        assert_eq!(index.line_of_byte(ByteOffset(10)), 2);
        assert_eq!(index.line_of_byte(ByteOffset(text.len())), 3);
        assert_eq!(
            index.line_of_byte(ByteOffset(999)),
            3,
            "clamps to the last line"
        );

        assert_eq!(index.byte_of_line(0), ByteOffset(0));
        assert_eq!(index.byte_of_line(1), ByteOffset(4));
        assert_eq!(index.byte_of_line(2), ByteOffset(10));
        assert_eq!(index.byte_of_line(3), ByteOffset(text.len()));
        assert_eq!(
            index.byte_of_line(99),
            ByteOffset(text.len()),
            "clamps to the last line start"
        );

        assert_eq!(
            index.line_range(1),
            SourceRange {
                start: ByteOffset(4),
                end: ByteOffset(10)
            }
        );
        assert_eq!(
            &text[4..10],
            "bär\r\n",
            "line_range includes the terminator"
        );
        let content = index.line_content_range(1);
        assert_eq!(&text[content.to_std_range()], "bär");
        let lf = index.line_content_range(0);
        assert_eq!(&text[lf.to_std_range()], "foo");
        let last = index.line_content_range(3);
        assert!(last.is_empty() && last.start == ByteOffset(text.len()));
    }
    #[test]
    fn line_index_empty_and_unterminated() {
        let empty = LineIndex::from_text("");
        assert!(empty.is_empty());
        assert_eq!(empty.line_count(), 1);
        assert_eq!(empty.line_of_byte(ByteOffset(5)), 0);
        assert_eq!(empty.line_range(0), SourceRange::point(ByteOffset(0)));

        let index = LineIndex::from_text("a\nb");
        assert_eq!(index.line_count(), 2);
        assert_eq!(
            index.line_range(1),
            SourceRange {
                start: ByteOffset(2),
                end: ByteOffset(3)
            }
        );
        assert_eq!(
            index.line_content_range(1),
            SourceRange {
                start: ByteOffset(2),
                end: ByteOffset(3)
            }
        );
        assert_eq!(index.line_of_byte(ByteOffset(3)), 1);
    }
    #[test]
    fn line_index_crlf_only_and_blank_line_edges() {
        // CRLF alone: the terminator belongs to line 0, and a final
        // empty line starts at EOF.
        let crlf = LineIndex::from_text("\r\n");
        assert_eq!(crlf.len(), 2);
        assert_eq!(crlf.line_count(), 2);
        assert_eq!(
            crlf.line_of_byte(ByteOffset(0)),
            0,
            "'\\r' belongs to line 0"
        );
        assert_eq!(
            crlf.line_of_byte(ByteOffset(1)),
            0,
            "'\\n' belongs to line 0"
        );
        assert_eq!(crlf.line_of_byte(ByteOffset(2)), 1);
        assert_eq!(crlf.byte_of_line(1), ByteOffset(2));
        assert_eq!(
            crlf.line_range(0),
            SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(2)
            }
        );
        assert_eq!(
            crlf.line_content_range(0),
            SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(0)
            },
            "content excludes the whole CRLF terminator"
        );
        assert_eq!(
            crlf.line_content_range(1),
            SourceRange {
                start: ByteOffset(2),
                end: ByteOffset(2)
            }
        );

        // Consecutive LF-only terminators produce an empty middle line.
        let blanks = LineIndex::from_text("\n\n");
        assert_eq!(blanks.line_count(), 3);
        assert_eq!(blanks.line_of_byte(ByteOffset(0)), 0);
        assert_eq!(blanks.line_of_byte(ByteOffset(1)), 1);
        assert_eq!(blanks.line_of_byte(ByteOffset(2)), 2);
        assert_eq!(
            blanks.line_range(1),
            SourceRange {
                start: ByteOffset(1),
                end: ByteOffset(2)
            }
        );
        assert!(blanks.line_content_range(1).is_empty());

        // A lone CR is not a terminator: content keeps it verbatim.
        let lone_cr = LineIndex::from_text("\r");
        assert_eq!(lone_cr.line_count(), 1);
        assert_eq!(
            lone_cr.line_content_range(0),
            SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(1)
            }
        );

        // CRLF blank line in the middle: content range is empty
        // between the two terminators.
        let text = "a\r\n\r\nb";
        let mixed = LineIndex::from_text(text);
        assert_eq!(mixed.line_count(), 3);
        let middle = mixed.line_content_range(1);
        assert_eq!(&text[middle.to_std_range()], "");
        assert_eq!(
            middle,
            SourceRange {
                start: ByteOffset(3),
                end: ByteOffset(3)
            }
        );
        assert_eq!(&text[mixed.line_range(1).to_std_range()], "\r\n");
    }
}
