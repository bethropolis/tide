//! Display widths in terminal cells, and byte-offset <-> cell-column conversion.

use tide_types::{ByteOffset, CellColumn};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::grapheme::snap_to_char_boundary;

/// Display width of one grapheme cluster in terminal cells (a measure).
#[must_use]
pub fn grapheme_display_width(grapheme: &str) -> usize {
    grapheme.chars().map(char_display_width).max().unwrap_or(0)
}

/// Display width of `text` in terminal cells (a measure).
///
/// Width is summed per grapheme cluster (see [`grapheme_display_width`]).
/// Control characters (other than tab, which callers expand themselves)
/// measure as zero width, as does tab itself here.
#[must_use]
pub fn display_width(text: &str) -> usize {
    text.graphemes(true).map(grapheme_display_width).sum()
}

/// Display width of a single character in terminal cells (a measure).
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
pub fn byte_to_display_col(line: &str, byte: ByteOffset, tab_width: usize) -> CellColumn {
    let byte = snap_to_char_boundary(line, byte.get().min(line.len()));
    let mut col = 0;
    for ch in line[..byte].chars() {
        if ch == '\t' {
            col += tab_width;
        } else {
            col += UnicodeWidthStr::width(ch.to_string().as_str());
        }
    }
    CellColumn(col)
}

/// Byte offset of the grapheme at display column `col` (terminal
/// cells) within a single line of text.
///
/// Inverse of [`byte_to_display_col`]: walks graphemes accumulating
/// [`grapheme_display_width`] (tab counts as a flat `tab_width` cells,
/// matching `byte_to_display_col`, not tab-stop arithmetic) and
/// returns the byte offset where the grapheme that reaches or passes
/// `col` starts. A column at or past the end of the line maps to
/// `line.len()`.
#[must_use]
pub fn display_col_to_byte(line: &str, col: CellColumn, tab_width: usize) -> ByteOffset {
    let col = col.get();
    let mut current = 0_usize;
    for (byte, cluster) in line.grapheme_indices(true) {
        if current >= col {
            return ByteOffset(byte);
        }
        let width = if cluster == "\t" {
            tab_width
        } else {
            grapheme_display_width(cluster)
        };
        current += width;
    }
    ByteOffset(line.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grapheme::{grapheme_count, grapheme_to_byte, next_grapheme_boundary};
    use tide_types::{ByteOffset, GraphemeIndex};

    #[test]
    fn cjk_width() {
        // Each CJK ideograph: 3 bytes, 1 grapheme, 2 terminal cells.
        let s = "你好";
        assert_eq!(grapheme_count(s), 2);
        assert_eq!(display_width(s), 4);
        assert_eq!(grapheme_to_byte(s, GraphemeIndex(1)), ByteOffset(3));
        assert_eq!(byte_to_display_col(s, ByteOffset(3), 4), CellColumn(2));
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
        for byte in [
            ByteOffset(0),
            ByteOffset(1),
            ByteOffset(2),
            ByteOffset(3),
            ByteOffset(6),
            ByteOffset(7),
        ] {
            let col = byte_to_display_col(s, byte, 4);
            assert_eq!(
                display_col_to_byte(s, col, 4),
                byte,
                "byte {byte} -> col {col} -> byte"
            );
        }
        assert_eq!(
            display_col_to_byte(s, CellColumn(999), 4),
            ByteOffset(s.len())
        );
        assert_eq!(display_col_to_byte("", CellColumn(3), 4), ByteOffset(0));
        // Combining cluster: col 1 lands after the whole cluster.
        assert_eq!(
            display_col_to_byte("e\u{301}x", CellColumn(1), 4),
            ByteOffset(3)
        );
    }
    #[test]
    fn display_col_to_byte_at_wide_cjk_boundaries() {
        // "a" (col 0..1), CJK (cols 1..3, bytes 1..4), "b" (col 3, byte 4).
        let s = "a\u{4e16}b";
        assert_eq!(s.len(), 5);
        assert_eq!(byte_to_display_col(s, ByteOffset(0), 4), CellColumn(0));
        assert_eq!(byte_to_display_col(s, ByteOffset(1), 4), CellColumn(1));
        assert_eq!(byte_to_display_col(s, ByteOffset(4), 4), CellColumn(3));
        assert_eq!(byte_to_display_col(s, ByteOffset(5), 4), CellColumn(4));
        // The second cell of the wide grapheme is not a grapheme-start
        // column; the inverse walk has already passed the wide grapheme
        // by then, so it resolves forward to the next grapheme's byte.
        // (tide-hit-test, by contrast, resolves inside a wide grapheme
        // back to its start.)
        assert_eq!(display_col_to_byte(s, CellColumn(0), 4), ByteOffset(0));
        assert_eq!(display_col_to_byte(s, CellColumn(1), 4), ByteOffset(1));
        assert_eq!(
            display_col_to_byte(s, CellColumn(2), 4),
            ByteOffset(4),
            "second cell of wide grapheme resolves forward"
        );
        // The column exactly after the wide grapheme is the next grapheme.
        assert_eq!(display_col_to_byte(s, CellColumn(3), 4), ByteOffset(4));
        assert_eq!(
            display_col_to_byte(s, CellColumn(4), 4),
            ByteOffset(5),
            "past end maps to len"
        );
        assert_eq!(display_col_to_byte(s, CellColumn(99), 4), ByteOffset(5));
    }
    #[test]
    fn tab_width_exact_column_boundaries() {
        // Flat tab width here (not layout tab stops): a tab at col 1 with
        // width 4 occupies cols 1..5, so col 5 is the grapheme after it.
        let s = "a\tb";
        assert_eq!(byte_to_display_col(s, ByteOffset(2), 4), CellColumn(5));
        assert_eq!(byte_to_display_col(s, ByteOffset(3), 4), CellColumn(6));
        assert_eq!(
            display_col_to_byte(s, CellColumn(1), 4),
            ByteOffset(1),
            "column at the tab itself"
        );
        assert_eq!(
            display_col_to_byte(s, CellColumn(2), 4),
            ByteOffset(2),
            "first column inside the flat tab span resolves forward"
        );
        assert_eq!(
            display_col_to_byte(s, CellColumn(4), 4),
            ByteOffset(2),
            "inside the flat tab span"
        );
        assert_eq!(
            display_col_to_byte(s, CellColumn(5), 4),
            ByteOffset(2),
            "exactly tab_width past the tab start"
        );
        // tab_width 1: tab occupies exactly one cell.
        assert_eq!(byte_to_display_col(s, ByteOffset(2), 1), CellColumn(2));
        assert_eq!(display_col_to_byte(s, CellColumn(2), 1), ByteOffset(2));
        assert_eq!(display_col_to_byte(s, CellColumn(1), 1), ByteOffset(1));
        // tab_width 8: tab occupies cols 1..9.
        assert_eq!(byte_to_display_col(s, ByteOffset(2), 8), CellColumn(9));
        assert_eq!(
            display_col_to_byte(s, CellColumn(8), 8),
            ByteOffset(2),
            "inside the flat tab span resolves forward, as at width 4"
        );
        assert_eq!(display_col_to_byte(s, CellColumn(9), 8), ByteOffset(2));
        // A leading tab occupies cols 0..width.
        assert_eq!(display_col_to_byte("\tb", CellColumn(0), 8), ByteOffset(0));
        assert_eq!(display_col_to_byte("\tb", CellColumn(8), 8), ByteOffset(1));
        assert_eq!(byte_to_display_col("\tb", ByteOffset(1), 8), CellColumn(8));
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
        let mut byte = ByteOffset(0);
        while byte.get() < s.len() {
            let col = byte_to_display_col(s, byte, 4);
            assert_eq!(
                display_col_to_byte(s, col, 4),
                byte,
                "byte {byte} via col {col}"
            );
            byte = next_grapheme_boundary(s, byte);
        }
        assert_eq!(
            display_col_to_byte(s, byte_to_display_col(s, ByteOffset(s.len()), 4), 4),
            ByteOffset(s.len())
        );
    }
}
