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

/// Index of the grapheme containing `byte`.
///
/// `byte` is clamped and snapped down to a char boundary first, so a
/// byte inside a grapheme (or past the end) yields the last grapheme
/// that starts at or before it. Empty text has no grapheme at any
/// byte; the index is then `0` by convention (the only valid cursor
/// index for empty text).
#[must_use]
pub fn grapheme_at_byte(text: &str, byte: usize) -> usize {
    // Not `byte_to_grapheme`: that counts graphemes in the snapped
    // prefix slice, so a byte inside a multi-scalar grapheme (snapped
    // to a char boundary inside the cluster) would count the partial
    // cluster as a whole preceding grapheme.
    let byte = snap_to_char_boundary(text, byte.min(text.len()));
    let mut index = 0;
    for (i, (start, _)) in text.grapheme_indices(true).enumerate() {
        if start > byte {
            break;
        }
        index = i;
    }
    index
}

/// Half-open byte range covering graphemes `[start, end)`.
///
/// Both indexes clamp through [`grapheme_to_byte`] (past-the-end maps
/// to `text.len()`); an inverted selection yields an empty range at
/// the clamped start rather than panicking.
#[must_use]
pub fn byte_range_of_graphemes(text: &str, start: usize, end: usize) -> (usize, usize) {
    let start_byte = grapheme_to_byte(text, start);
    let end_byte = grapheme_to_byte(text, end.max(start));
    (start_byte, end_byte.max(start_byte))
}

/// Display width of one grapheme cluster in terminal cells.
///
/// The cluster's width is the maximum width of its scalars: combining
/// marks and ZWJ sequences add no width beyond their base character,
/// so a family emoji measures as one wide grapheme (2 cells), not as
/// the sum of its members.
#[must_use]
pub fn grapheme_display_width(grapheme: &str) -> usize {
    grapheme.chars().map(char_display_width).max().unwrap_or(0)
}

/// Display width of `text` in terminal cells.
///
/// Width is summed per grapheme cluster (see
/// [`grapheme_display_width`]). Control characters (other than tab,
/// which callers expand themselves) measure as zero width, as does
/// tab itself here.
#[must_use]
pub fn display_width(text: &str) -> usize {
    text.graphemes(true).map(grapheme_display_width).sum()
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

/// Byte offset of the grapheme at display column `col` (terminal
/// cells) within a single line of text.
///
/// Inverse of [`byte_to_display_col`]: walks graphemes accumulating
/// [`grapheme_display_width`] (tab counts as a flat `tab_width` cells,
/// matching `byte_to_display_col`, not tab-stop arithmetic) and
/// returns the byte offset where the grapheme that reaches or passes
/// `col` starts. A column at or past the end of the line maps to
/// `line.len()`. Zero-width graphemes at the target column are
/// skipped over together with their base grapheme because width is
/// accumulated per cluster.
#[must_use]
pub fn display_col_to_byte(line: &str, col: usize, tab_width: usize) -> usize {
    let mut current = 0_usize;
    for (byte, cluster) in line.grapheme_indices(true) {
        if current >= col {
            return byte;
        }
        let width = if cluster == "\t" {
            tab_width
        } else {
            grapheme_display_width(cluster)
        };
        current += width;
    }
    line.len()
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

    #[test]
    fn grapheme_at_byte_and_byte_range() {
        let s = "e\u{301}x€"; // graphemes: [0..3, 3..4, 4..7]
        assert_eq!(grapheme_at_byte(s, 0), 0);
        assert_eq!(grapheme_at_byte(s, 2), 0, "mid-grapheme byte");
        assert_eq!(grapheme_at_byte(s, 3), 1);
        assert_eq!(grapheme_at_byte(s, 6), 2);
        assert_eq!(grapheme_at_byte(s, 99), 2, "past end clamps to last");
        assert_eq!(grapheme_at_byte("", 5), 0);
        assert_eq!(byte_range_of_graphemes(s, 0, 2), (0, 4));
        assert_eq!(byte_range_of_graphemes(s, 1, 99), (3, 7));
        assert_eq!(
            byte_range_of_graphemes(s, 2, 1),
            (4, 4),
            "inverted is empty"
        );
    }

    #[test]
    fn grapheme_width_is_cluster_width() {
        assert_eq!(grapheme_display_width("e\u{301}"), 1);
        assert_eq!(grapheme_display_width(""), 0);
        assert_eq!(display_width("e\u{301}x"), 2);
        // Not asserted here: ZWJ family emoji width depends on the
        // scalar widths reported by unicode-width; cluster counting
        // (1 grapheme) is covered by emoji_zwnj_sequence.
        assert_eq!(grapheme_count("👨‍👩‍👧"), 1);
    }

    #[test]
    fn display_col_round_trips_with_byte_col() {
        let s = "a\tb你c"; // a(1) tab(4) b(1) 你(2) c(1) by byte_to_display_col rules
        for byte in [0_usize, 1, 2, 3, 6, 7] {
            let col = byte_to_display_col(s, byte, 4);
            assert_eq!(
                display_col_to_byte(s, col, 4),
                byte,
                "byte {byte} -> col {col} -> byte"
            );
        }
        assert_eq!(display_col_to_byte(s, 999, 4), s.len());
        assert_eq!(display_col_to_byte("", 3, 4), 0);
        // Combining cluster: col 1 lands after the whole cluster.
        assert_eq!(display_col_to_byte("e\u{301}x", 1, 4), 3);
    }

    #[test]
    fn next_prev_boundary_at_cluster_edges() {
        let s = "é!";
        assert_eq!(next_grapheme_boundary(s, 2), 3);
        assert_eq!(next_grapheme_boundary(s, 1), 2);
        assert_eq!(prev_grapheme_boundary(s, 2), 0);
        assert_eq!(prev_grapheme_boundary(s, 3), 2);
        assert_eq!(next_grapheme_boundary("", 0), 0);
        assert_eq!(prev_grapheme_boundary("", 9), 0);
    }

    #[test]
    fn display_col_to_byte_at_wide_cjk_boundaries() {
        // "a" (col 0..1), CJK (cols 1..3, bytes 1..4), "b" (col 3, byte 4).
        let s = "a\u{4e16}b";
        assert_eq!(s.len(), 5);
        assert_eq!(byte_to_display_col(s, 0, 4), 0);
        assert_eq!(byte_to_display_col(s, 1, 4), 1);
        assert_eq!(byte_to_display_col(s, 4, 4), 3);
        assert_eq!(byte_to_display_col(s, 5, 4), 4);
        // The second cell of the wide grapheme is not a grapheme-start
        // column; the inverse walk has already passed the wide grapheme
        // by then, so it resolves forward to the next grapheme's byte.
        // (tide-hit-test, by contrast, resolves inside a wide grapheme
        // back to its start.)
        assert_eq!(display_col_to_byte(s, 0, 4), 0);
        assert_eq!(display_col_to_byte(s, 1, 4), 1);
        assert_eq!(
            display_col_to_byte(s, 2, 4),
            4,
            "second cell of wide grapheme resolves forward"
        );
        // The column exactly after the wide grapheme is the next grapheme.
        assert_eq!(display_col_to_byte(s, 3, 4), 4);
        assert_eq!(display_col_to_byte(s, 4, 4), 5, "past end maps to len");
        assert_eq!(display_col_to_byte(s, 99, 4), 5);
    }

    #[test]
    fn tab_width_exact_column_boundaries() {
        // Flat tab width here (not layout tab stops): a tab at col 1 with
        // width 4 occupies cols 1..5, so col 5 is the grapheme after it.
        let s = "a\tb";
        assert_eq!(byte_to_display_col(s, 2, 4), 5);
        assert_eq!(byte_to_display_col(s, 3, 4), 6);
        assert_eq!(display_col_to_byte(s, 1, 4), 1, "column at the tab itself");
        assert_eq!(
            display_col_to_byte(s, 2, 4),
            2,
            "first column inside the flat tab span resolves forward"
        );
        assert_eq!(display_col_to_byte(s, 4, 4), 2, "inside the flat tab span");
        assert_eq!(
            display_col_to_byte(s, 5, 4),
            2,
            "exactly tab_width past the tab start"
        );
        // tab_width 1: tab occupies exactly one cell.
        assert_eq!(byte_to_display_col(s, 2, 1), 2);
        assert_eq!(display_col_to_byte(s, 2, 1), 2);
        assert_eq!(display_col_to_byte(s, 1, 1), 1);
        // tab_width 8: tab occupies cols 1..9.
        assert_eq!(byte_to_display_col(s, 2, 8), 9);
        assert_eq!(
            display_col_to_byte(s, 8, 8),
            2,
            "inside the flat tab span resolves forward, as at width 4"
        );
        assert_eq!(display_col_to_byte(s, 9, 8), 2);
        // A leading tab occupies cols 0..width.
        assert_eq!(display_col_to_byte("\tb", 0, 8), 0);
        assert_eq!(display_col_to_byte("\tb", 8, 8), 1);
        assert_eq!(byte_to_display_col("\tb", 1, 8), 8);
    }

    #[test]
    fn byte_range_of_graphemes_clamped_and_inverted() {
        let s = "e\u{301}x€"; // graphemes at bytes 0..3, 3..4, 4..7
        assert_eq!(
            byte_range_of_graphemes(s, 0, 0),
            (0, 0),
            "empty selection at start"
        );
        assert_eq!(
            byte_range_of_graphemes(s, 1, 1),
            (3, 3),
            "empty selection mid-text"
        );
        assert_eq!(
            byte_range_of_graphemes(s, 3, 3),
            (7, 7),
            "empty selection at EOF grapheme index == count"
        );
        assert_eq!(
            byte_range_of_graphemes(s, 99, 99),
            (7, 7),
            "both indexes past the end"
        );
        assert_eq!(byte_range_of_graphemes(s, 99, 150), (7, 7));
        assert_eq!(
            byte_range_of_graphemes(s, 2, 0),
            (4, 4),
            "inverted collapses to clamped start"
        );
        assert_eq!(byte_range_of_graphemes("", 0, 0), (0, 0));
        assert_eq!(
            byte_range_of_graphemes("", 5, 9),
            (0, 0),
            "empty text clamps to the origin"
        );
        assert_eq!(byte_range_of_graphemes(s, 0, 99), (0, 7));
    }

    #[test]
    fn grapheme_at_byte_and_boundaries_inside_clusters() {
        // ZWJ family emoji: one grapheme spanning several scalars. Bytes
        // at char boundaries inside the cluster still belong to grapheme 0.
        let fam = "👨\u{200d}👩\u{200d}👧x";
        assert_eq!(grapheme_count(fam), 2);
        let man_len = "👨".len();
        let zwj_end = man_len + "\u{200d}".len();
        assert_eq!(grapheme_at_byte(fam, 0), 0);
        assert_eq!(
            grapheme_at_byte(fam, man_len),
            0,
            "byte after first scalar, still inside cluster"
        );
        assert_eq!(
            grapheme_at_byte(fam, zwj_end),
            0,
            "byte after the ZWJ, still inside cluster"
        );
        assert_eq!(grapheme_at_byte(fam, fam.len() - 1), 1, "the trailing x");
        assert_eq!(grapheme_at_byte(fam, fam.len()), 1);
        // Interior bytes (even non-char-boundaries) snap/find the cluster.
        assert_eq!(
            next_grapheme_boundary(fam, 1),
            fam.len() - 1,
            "interior of first scalar -> cluster end"
        );
        assert_eq!(next_grapheme_boundary(fam, man_len), fam.len() - 1);
        assert_eq!(prev_grapheme_boundary(fam, man_len), 0);
        assert_eq!(prev_grapheme_boundary(fam, zwj_end), 0);
        assert_eq!(prev_grapheme_boundary(fam, fam.len() - 1), 0);
        assert_eq!(next_grapheme_boundary(fam, fam.len() - 1), fam.len());

        // Combining cluster interiors: byte 1 is a char boundary inside
        // the grapheme, byte 2 is inside the combining char itself.
        let comb = "e\u{301}x";
        assert_eq!(next_grapheme_boundary(comb, 1), 3);
        assert_eq!(next_grapheme_boundary(comb, 2), 3);
        assert_eq!(prev_grapheme_boundary(comb, 1), 0);
        assert_eq!(prev_grapheme_boundary(comb, 2), 0);
        assert_eq!(grapheme_at_byte(comb, 1), 0);
    }

    #[test]
    fn empty_text_conversions() {
        assert_eq!(grapheme_count(""), 0);
        assert_eq!(byte_to_grapheme("", 0), 0);
        assert_eq!(byte_to_grapheme("", 9), 0);
        assert_eq!(grapheme_to_byte("", 0), 0);
        assert_eq!(grapheme_to_byte("", 9), 0);
        assert_eq!(display_width(""), 0);
        assert_eq!(byte_to_display_col("", 0, 4), 0);
        assert_eq!(byte_to_display_col("", 9, 4), 0);
        assert_eq!(display_col_to_byte("", 0, 4), 0);
    }

    #[test]
    fn width_of_zwj_and_control_graphemes() {
        // Cluster width is the max scalar width: the family emoji is one
        // wide grapheme (2 cells), not the sum of its members.
        assert_eq!(grapheme_display_width("👨\u{200d}👩\u{200d}👧"), 2);
        assert_eq!(display_width("👨\u{200d}👩\u{200d}👧x"), 3);
        // Tabs and controls measure zero at this layer (callers expand tabs).
        assert_eq!(char_display_width('\t'), 0);
        assert_eq!(display_width("a\tb"), 2);
        assert_eq!(
            grapheme_display_width("\u{301}"),
            0,
            "lone combining mark has no cell width"
        );
    }

    #[test]
    fn display_col_byte_inverse_at_grapheme_starts() {
        // For every grapheme-start byte, col -> byte must round-trip, for
        // a mix of narrow, wide, combining, and tab graphemes.
        let s = "a\u{4e16}e\u{301}\tb\u{1f600}";
        let mut byte = 0;
        while byte < s.len() {
            let col = byte_to_display_col(s, byte, 4);
            assert_eq!(
                display_col_to_byte(s, col, 4),
                byte,
                "byte {byte} via col {col}"
            );
            byte = next_grapheme_boundary(s, byte);
        }
        assert_eq!(
            display_col_to_byte(s, byte_to_display_col(s, s.len(), 4), 4),
            s.len()
        );
    }
}
