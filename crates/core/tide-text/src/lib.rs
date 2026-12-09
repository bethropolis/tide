//! Text positions, ranges, and coordinate conversion concepts.
//!
//! Tide keeps three coordinate systems strictly separate:
//! - **source offsets**: UTF-8 byte offsets into the canonical buffer;
//! - **logical cursor positions**: grapheme-cluster indexes, used for
//!   navigation and editing;
//! - **screen positions**: terminal cell columns, used for rendering and
//!   hit-testing (see `tide-layout` / `tide-hit-test`).
//!
//! This crate converts between byte offsets and grapheme indexes and
//! measures display width. It never conflates them: a grapheme may be
//! several bytes wide and zero, one, or two terminal cells wide.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Number of grapheme clusters in `text`.
#[must_use]
pub fn grapheme_count(text: &str) -> usize {
    text.graphemes(true).count()
}

/// Converts a byte offset to a grapheme index.
///
/// The byte offset is clamped to the text length and snapped *down* to the
/// nearest grapheme boundary, so the result is always a valid cursor index.
#[must_use]
pub fn byte_to_grapheme(text: &str, byte: usize) -> usize {
    let byte = snap_to_char_boundary(text, byte.min(text.len()));
    text[..byte].graphemes(true).count()
}

/// Converts a grapheme index to the byte offset where that grapheme starts.
///
/// Indexes at or past the end map to `text.len()` (the position after the
/// last grapheme, where a cursor rests at EOF).
#[must_use]
pub fn grapheme_to_byte(text: &str, grapheme: usize) -> usize {
    match text.grapheme_indices(true).nth(grapheme) {
        Some((byte, _)) => byte,
        None => text.len(),
    }
}

/// Byte offset of the next grapheme boundary strictly after `byte`.
///
/// Returns `text.len()` when `byte` is at or past the last grapheme.
#[must_use]
pub fn next_grapheme_boundary(text: &str, byte: usize) -> usize {
    let byte = snap_to_char_boundary(text, byte.min(text.len()));
    for (start, cluster) in text.grapheme_indices(true) {
        if start > byte {
            return start;
        }
        if start + cluster.len() > byte && start == byte {
            return start + cluster.len();
        }
        if start + cluster.len() > byte {
            return start + cluster.len();
        }
    }
    text.len()
}

/// Byte offset of the grapheme boundary immediately before `byte`.
///
/// Returns `0` when `byte` is at the start of the text.
#[must_use]
pub fn prev_grapheme_boundary(text: &str, byte: usize) -> usize {
    let byte = snap_to_char_boundary(text, byte.min(text.len()));
    let mut prev = 0;
    for (start, _) in text.grapheme_indices(true) {
        if start >= byte {
            break;
        }
        prev = start;
    }
    prev
}

/// Display width of `text` in terminal cells.
///
/// Control characters (other than tab, which callers expand themselves)
/// measure as zero width.
#[must_use]
pub fn display_width(text: &str) -> usize {
    text.chars().map(char_display_width).sum()
}

/// Display width of a single character in terminal cells.
#[must_use]
pub fn char_display_width(ch: char) -> usize {
    if ch == '\t' {
        0
    } else {
        UnicodeWidthChar::width(ch).unwrap_or(0)
    }
}

/// Display column (in terminal cells) of the grapheme at or before `byte`
/// within a single line of text.
///
/// Width is measured over the prefix `text[..byte]` (snapped to a char
/// boundary); tab characters count as `tab_width` cells each. Callers doing
/// tab-stop arithmetic should use `tide-layout` instead.
#[must_use]
pub fn byte_to_display_col(line: &str, byte: usize, tab_width: usize) -> usize {
    let byte = snap_to_char_boundary(line, byte.min(line.len()));
    let mut col = 0;
    for ch in line[..byte].chars() {
        if ch == '\t' {
            col += tab_width;
        } else {
            col += UnicodeWidthStr::width(ch.to_string().as_str());
        }
    }
    col
}

/// Snaps `byte` down to the nearest UTF-8 char boundary of `text`.
fn snap_to_char_boundary(text: &str, byte: usize) -> usize {
    let mut byte = byte.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_round_trip() {
        let s = "hello";
        assert_eq!(grapheme_count(s), 5);
        for i in 0..=5 {
            assert_eq!(grapheme_to_byte(s, i), i);
            assert_eq!(byte_to_grapheme(s, i), i);
        }
    }

    #[test]
    fn combining_mark_is_one_grapheme() {
        // "e" + combining acute accent (U+0301): 2 chars, 3 bytes, 1 grapheme.
        let s = "e\u{301}x";
        assert_eq!(s.len(), 4);
        assert_eq!(grapheme_count(s), 2);
        assert_eq!(grapheme_to_byte(s, 1), 3);
        assert_eq!(byte_to_grapheme(s, 3), 1);
        assert_eq!(next_grapheme_boundary(s, 0), 3);
        assert_eq!(prev_grapheme_boundary(s, 3), 0);
    }

    #[test]
    fn cjk_width() {
        // Each CJK ideograph: 3 bytes, 1 grapheme, 2 terminal cells.
        let s = "你好";
        assert_eq!(grapheme_count(s), 2);
        assert_eq!(display_width(s), 4);
        assert_eq!(grapheme_to_byte(s, 1), 3);
        assert_eq!(byte_to_display_col(s, 3, 4), 2);
    }

    #[test]
    fn emoji_zwnj_sequence() {
        // Family emoji: one grapheme cluster, multiple scalar values.
        let s = "👨‍👩‍👧";
        assert_eq!(grapheme_count(s), 1);
        assert_eq!(next_grapheme_boundary(s, 0), s.len());
    }

    #[test]
    fn out_of_range_clamps() {
        let s = "ab";
        assert_eq!(byte_to_grapheme(s, 99), 2);
        assert_eq!(grapheme_to_byte(s, 99), 2);
        assert_eq!(next_grapheme_boundary(s, 2), 2);
        assert_eq!(prev_grapheme_boundary(s, 0), 0);
        assert_eq!(prev_grapheme_boundary(s, 1), 0);
    }

    #[test]
    fn mid_char_byte_snaps_down() {
        // "é" precomposed is 2 bytes; byte 1 is not a char boundary.
        let s = "é!";
        assert_eq!(byte_to_grapheme(s, 1), 0);
        assert_eq!(byte_to_grapheme(s, 2), 1);
        assert_eq!(byte_to_display_col(s, 1, 4), 0);
    }
}
