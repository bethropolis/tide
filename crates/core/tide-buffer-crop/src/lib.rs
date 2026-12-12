//! Concrete text-buffer implementation backed by `crop`.
//!
//! The `crop` rope never appears in public signatures beyond this crate:
//! callers see only [`tide_buffer_api`] types. Validation happens before
//! every rope call because `crop` panics on out-of-bounds offsets.
//! Line-index helpers live in [`lines`].

#![forbid(unsafe_code)]

use crop::Rope;
use tide_buffer_api::{BufferError, ByteOffset, EditOutcome, Revision, SourceRange, TextBuffer};
use unicode_segmentation::UnicodeSegmentation;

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

    /// Clamps `at` to the buffer length and snaps it down to the
    /// nearest char boundary (the snap step of the `grapheme_*`
    /// contract), probing the rope only — no text snapshot.
    fn snap_down_to_char_boundary(&self, at: ByteOffset) -> usize {
        let mut at = at.get().min(self.byte_len());
        while at > 0 && !self.rope.is_char_boundary(at) {
            at -= 1;
        }
        at
    }
}

/// Bytes examined past the snapped offset on the first
/// `grapheme_after` probe; doubled until the containing cluster is
/// fully inside the window.
const GRAPHEME_FORWARD_WINDOW: usize = 64;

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

    fn line_count(&self) -> usize {
        self.line_len()
    }

    fn line_range(&self, line: usize) -> Option<SourceRange> {
        // Inherent rope helper (preferred over this trait method).
        self.line_range(line)
    }

    fn slice_around(&self, at: ByteOffset, radius: usize) -> SourceRange {
        // Rope-native alignment: char-boundary probes only, no text clone.
        let len = self.byte_len();
        let mut start = at.get().saturating_sub(radius).min(len);
        let mut end = at.get().saturating_add(radius).min(len);
        while start > 0 && !self.rope.is_char_boundary(start) {
            start -= 1;
        }
        while end < len && !self.rope.is_char_boundary(end) {
            end += 1;
        }
        SourceRange {
            start: ByteOffset(start),
            end: ByteOffset(end.max(start)),
        }
    }

    // Windowed segmentation instead of a full-buffer snapshot +
    // scan. Both methods segment from a true grapheme boundary:
    // the start of the snapped offset's rope line, which is 0 or
    // just after a '\n' (a break by UAX #29 GB4). Segmentation
    // restarted at a true boundary reproduces full-text
    // segmentation from there on — regional-indicator parity and
    // ZWJ sequences never span a line break, so their state resets
    // with the anchor. `before` windows the offset's line (the
    // previous line when the offset is exactly at a line start);
    // `after` starts there too and doubles its forward window
    // until the containing cluster ends strictly inside it, so a
    // cluster truncated by the window edge is never reported. A
    // document whose line is the whole buffer degrades to
    // segmenting that line's prefix — never more copying than the
    // former full scan, and `before` never copies past the offset.
    fn grapheme_before(&self, at: ByteOffset) -> Option<ByteOffset> {
        let snapped = self.snap_down_to_char_boundary(at);
        if snapped == 0 {
            return None;
        }
        let line = self.line_of_byte(ByteOffset(snapped))?;
        let mut anchor = self.byte_of_line(line)?.get();
        if anchor == snapped && line > 0 {
            anchor = self.byte_of_line(line - 1)?.get();
        }
        let window = self
            .slice(SourceRange {
                start: ByteOffset(anchor),
                end: ByteOffset(snapped),
            })
            .expect("line bounds and snapped offset are char boundaries");
        window
            .grapheme_indices(true)
            .map(|(start, _)| anchor + start)
            .rfind(|&start| start < snapped)
            .map(ByteOffset)
    }

    fn grapheme_after(&self, at: ByteOffset) -> Option<ByteOffset> {
        let len = self.byte_len();
        let snapped = self.snap_down_to_char_boundary(at);
        if snapped >= len {
            return None;
        }
        let line = self.line_of_byte(ByteOffset(snapped))?;
        let anchor = self.byte_of_line(line)?.get();
        let mut forward = GRAPHEME_FORWARD_WINDOW;
        loop {
            let mut end = snapped.saturating_add(forward).min(len);
            while end < len && !self.rope.is_char_boundary(end) {
                end += 1;
            }
            let window = self
                .slice(SourceRange {
                    start: ByteOffset(anchor),
                    end: ByteOffset(end),
                })
                .expect("line bounds and char-aligned end are char boundaries");
            let found = window.grapheme_indices(true).find_map(|(start, cluster)| {
                let cluster_end = anchor + start + cluster.len();
                (cluster_end > snapped).then_some(cluster_end)
            });
            if end == len || found.is_some_and(|cluster_end| cluster_end < end) {
                return found.map(ByteOffset);
            }
            forward = forward.saturating_mul(2);
        }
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
    #[test]
    fn trait_line_accessors_mirror_rope_helpers() {
        // Trait entry points (fully qualified, bypassing the inherent
        // helpers) must agree with the rope helpers pinned in lines.rs.
        for text in ["", "abc", "a\n", "a\nb\n", "foo\nbär\r\nbaz", "\n"] {
            let buf = CropBuffer::from_text(text);
            assert_eq!(
                <CropBuffer as TextBuffer>::line_count(&buf),
                buf.line_len(),
                "line_count for {text:?}"
            );
            for line in 0..=buf.line_len() + 1 {
                assert_eq!(
                    <CropBuffer as TextBuffer>::line_range(&buf, line),
                    buf.line_range(line),
                    "line_range({line}) for {text:?}"
                );
            }
            assert_eq!(
                <CropBuffer as TextBuffer>::line_range(&buf, usize::MAX),
                None
            );
        }
        // Pinned rope semantics, stated directly:
        // empty = 0 lines but line 0 is the empty EOF range;
        // trailing newline starts no extra counted line.
        let empty = CropBuffer::new();
        assert_eq!(<CropBuffer as TextBuffer>::line_count(&empty), 0);
        assert_eq!(
            <CropBuffer as TextBuffer>::line_range(&empty, 0),
            Some(utf8_range(0, 0))
        );
        assert_eq!(<CropBuffer as TextBuffer>::line_range(&empty, 1), None);
        let trailing = CropBuffer::from_text("a\nb\n");
        assert_eq!(<CropBuffer as TextBuffer>::line_count(&trailing), 2);
        assert_eq!(
            <CropBuffer as TextBuffer>::line_range(&trailing, 1),
            Some(utf8_range(2, 4))
        );
        assert_eq!(
            <CropBuffer as TextBuffer>::line_range(&trailing, 2),
            Some(utf8_range(4, 4))
        );
        assert_eq!(<CropBuffer as TextBuffer>::line_range(&trailing, 3), None);
    }
    #[test]
    fn trait_grapheme_boundaries_ascii_and_edges() {
        let buf = CropBuffer::from_text("abc");
        assert_eq!(buf.grapheme_before(ByteOffset(0)), None);
        assert_eq!(buf.grapheme_before(ByteOffset(1)), Some(ByteOffset(0)));
        assert_eq!(buf.grapheme_before(ByteOffset(2)), Some(ByteOffset(1)));
        assert_eq!(buf.grapheme_before(ByteOffset(3)), Some(ByteOffset(2)));
        // Past EOF clamps to EOF before snapping.
        assert_eq!(buf.grapheme_before(ByteOffset(99)), Some(ByteOffset(2)));
        assert_eq!(buf.grapheme_after(ByteOffset(0)), Some(ByteOffset(1)));
        assert_eq!(buf.grapheme_after(ByteOffset(2)), Some(ByteOffset(3)));
        assert_eq!(buf.grapheme_after(ByteOffset(3)), None, "at EOF");
        assert_eq!(buf.grapheme_after(ByteOffset(99)), None, "past EOF");

        let empty = CropBuffer::new();
        assert_eq!(empty.grapheme_before(ByteOffset(0)), None);
        assert_eq!(empty.grapheme_before(ByteOffset(99)), None);
        assert_eq!(empty.grapheme_after(ByteOffset(0)), None);
        assert_eq!(empty.grapheme_after(ByteOffset(99)), None);
    }
    #[test]
    fn trait_grapheme_boundaries_combining_mark() {
        // "e" + combining acute U+0301 is one grapheme (bytes 0..3),
        // then "x" (3..4).
        let buf = CropBuffer::from_text("e\u{301}x");
        assert_eq!(buf.byte_len(), 4);
        assert_eq!(buf.grapheme_after(ByteOffset(0)), Some(ByteOffset(3)));
        // Interior char boundary inside the cluster -> cluster end/start.
        assert_eq!(buf.grapheme_after(ByteOffset(1)), Some(ByteOffset(3)));
        assert_eq!(buf.grapheme_before(ByteOffset(1)), Some(ByteOffset(0)));
        // Byte 2 is inside the combining char: snaps down to 1 first.
        assert_eq!(buf.grapheme_after(ByteOffset(2)), Some(ByteOffset(3)));
        assert_eq!(buf.grapheme_before(ByteOffset(2)), Some(ByteOffset(0)));
        // At the "x" boundary, before is the combined grapheme's start.
        assert_eq!(buf.grapheme_before(ByteOffset(3)), Some(ByteOffset(0)));
        assert_eq!(buf.grapheme_after(ByteOffset(3)), Some(ByteOffset(4)));
        assert_eq!(buf.grapheme_before(ByteOffset(4)), Some(ByteOffset(3)));
        assert_eq!(buf.grapheme_after(ByteOffset(4)), None);
        assert_eq!(buf.grapheme_before(ByteOffset(0)), None);
    }
    #[test]
    fn trait_grapheme_boundaries_zwj_family_emoji() {
        // Family ZWJ sequence is one grapheme; "x" follows it.
        let fam = "👨\u{200d}👩\u{200d}👧x";
        let buf = CropBuffer::from_text(fam);
        let fam_end = fam.len() - 1; // start of "x"
        let man_len = "👨".len();
        assert_eq!(buf.grapheme_after(ByteOffset(0)), Some(ByteOffset(fam_end)));
        assert_eq!(
            buf.grapheme_after(ByteOffset(man_len)),
            Some(ByteOffset(fam_end)),
            "char boundary inside the ZWJ cluster"
        );
        assert_eq!(
            buf.grapheme_before(ByteOffset(man_len)),
            Some(ByteOffset(0))
        );
        // Byte 1 is inside the first scalar: snaps down to 0, so
        // before is None and after is the whole cluster's end.
        assert_eq!(buf.grapheme_before(ByteOffset(1)), None);
        assert_eq!(buf.grapheme_after(ByteOffset(1)), Some(ByteOffset(fam_end)));
        assert_eq!(
            buf.grapheme_before(ByteOffset(fam_end)),
            Some(ByteOffset(0)),
            "start of x: previous grapheme is the whole family"
        );
        assert_eq!(
            buf.grapheme_after(ByteOffset(fam_end)),
            Some(ByteOffset(fam.len()))
        );
        assert_eq!(
            buf.grapheme_before(ByteOffset(fam.len())),
            Some(ByteOffset(fam_end))
        );
        assert_eq!(buf.grapheme_after(ByteOffset(fam.len())), None);
        assert_eq!(buf.grapheme_before(ByteOffset(0)), None);
    }
    #[test]
    fn trait_slice_around_clamps_and_aligns_outward() {
        // "aé€b": a=0..1, é=1..3, €=3..6, b=6..7 (len 7); the crop
        // override aligns via rope char-boundary probes.
        let buf = CropBuffer::from_text("aé€b");
        assert_eq!(buf.slice_around(ByteOffset(3), 0), utf8_range(3, 3));
        assert_eq!(buf.slice_around(ByteOffset(2), 0), utf8_range(1, 3));
        assert_eq!(buf.slice_around(ByteOffset(0), 2), utf8_range(0, 3));
        assert_eq!(buf.slice_around(ByteOffset(7), 2), utf8_range(3, 7));
        assert_eq!(buf.slice_around(ByteOffset(3), 1), utf8_range(1, 6));
        assert_eq!(buf.slice_around(ByteOffset(100), 3), utf8_range(7, 7));
        assert_eq!(buf.slice_around(ByteOffset(100), 95), utf8_range(3, 7));
        assert_eq!(
            buf.slice_around(ByteOffset(1), usize::MAX),
            utf8_range(0, 7)
        );
        assert_eq!(
            buf.slice(buf.slice_around(ByteOffset(3), 1))
                .expect("slice"),
            "é€"
        );

        let empty = CropBuffer::new();
        assert_eq!(empty.slice_around(ByteOffset(0), 5), utf8_range(0, 0));
        assert_eq!(empty.slice_around(ByteOffset(99), 5), utf8_range(0, 0));
        let abc = CropBuffer::from_text("abc");
        assert_eq!(abc.slice_around(ByteOffset(3), 10), utf8_range(0, 3));
    }

    /// Reference oracle: the former full-snapshot scan, replicated
    /// over `text` so the windowed implementation must match it at
    /// every byte offset (including inside scalars and past EOF).
    fn oracle_before(text: &str, at: usize) -> Option<ByteOffset> {
        let mut snapped = at.min(text.len());
        while snapped > 0 && !text.is_char_boundary(snapped) {
            snapped -= 1;
        }
        if snapped == 0 {
            return None;
        }
        text.grapheme_indices(true)
            .map(|(start, _)| start)
            .rfind(|&start| start < snapped)
            .map(ByteOffset)
    }

    fn oracle_after(text: &str, at: usize) -> Option<ByteOffset> {
        let mut snapped = at.min(text.len());
        while snapped > 0 && !text.is_char_boundary(snapped) {
            snapped -= 1;
        }
        if snapped >= text.len() {
            return None;
        }
        text.grapheme_indices(true).find_map(|(start, cluster)| {
            let end = start + cluster.len();
            (end > snapped).then_some(ByteOffset(end))
        })
    }

    #[test]
    fn windowed_grapheme_boundaries_match_full_scan_oracle() {
        // A grapheme far larger than the first forward window
        // (200 combining marks): forces window expansion in
        // `grapheme_after`.
        let giant_cluster = format!("xe{}y\nnext\n", "\u{301}".repeat(200));
        let corpora: Vec<String> = vec![
            String::new(),
            "a".to_owned(),
            "\n".to_owned(),
            "a\nb\n".to_owned(),
            "ab\r\ncd\ref\n".to_owned(),
            "\r\n\r\n".to_owned(),
            // ZWJ family, skin tone, keycap, flag, on one line.
            "a\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}b\u{1F44B}\u{1F3FD}1\u{FE0F}\u{20E3}\u{1F1FA}\u{1F1F8}c\n"
                .to_owned(),
            // Odd regional-indicator run at a line start (parity
            // must count from the line start, not a window edge
            // inside the run) and again mid-line.
            "\u{1F1E6}\u{1F1E7}\u{1F1E8}\u{1F1E9}\u{1F1EA}\nmid \u{1F1E6}\u{1F1E7}\u{1F1E8} tail\n"
                .to_owned(),
            // Hangul jamo syllable plus precomposed syllable.
            "\u{1100}\u{1161}\u{11A8}\u{AC00}\n".to_owned(),
            // Combining marks on a short line, then a long line.
            "e\u{301}\u{302}x\n".to_owned(),
            format!("{}\u{1F600}\nsecond line\n", "a".repeat(300)),
            giant_cluster,
            // No trailing newline; cursor at EOF is exercised by
            // the +2 offsets below.
            "last line e\u{301}".to_owned(),
        ];
        for text in &corpora {
            let buf = CropBuffer::from_text(text.clone());
            for at in 0..=text.len() + 2 {
                assert_eq!(
                    buf.grapheme_before(ByteOffset(at)),
                    oracle_before(text, at),
                    "before mismatch at {at} in {text:?}"
                );
                assert_eq!(
                    buf.grapheme_after(ByteOffset(at)),
                    oracle_after(text, at),
                    "after mismatch at {at} in {text:?}"
                );
            }
        }
    }
}
