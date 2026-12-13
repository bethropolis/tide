//! Grapheme-cluster counting and byte-offset <-> grapheme-index conversion.

use tide_types::{ByteOffset, GraphemeIndex, SourceRange};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// Number of grapheme clusters in `text` (a count, not a position).
#[must_use]
pub fn grapheme_count(text: &str) -> usize {
    text.graphemes(true).count()
}

/// Converts a byte offset to a grapheme index (a cursor position).
///
/// The byte offset is clamped to the text length and snapped *down* to the
/// nearest grapheme boundary, so the result is always a valid cursor index.
#[must_use]
pub fn byte_to_grapheme(text: &str, byte: ByteOffset) -> GraphemeIndex {
    let byte = snap_to_char_boundary(text, byte.get().min(text.len()));
    // Count whole graphemes in the snapped prefix. A byte inside a
    // multi-scalar grapheme snaps to a char boundary inside the cluster;
    // the partial trailing cluster then counts as one grapheme, which
    // is the documented "snap down" behaviour of this conversion.
    // (`grapheme_at_byte` instead returns the containing cluster.)
    GraphemeIndex(text[..byte].graphemes(true).count())
}

/// Converts a grapheme index to the byte offset where that grapheme starts.
///
/// Indexes at or past the end map to `text.len()` (the position after the
/// last grapheme, where a cursor rests at EOF).
#[must_use]
pub fn grapheme_to_byte(text: &str, grapheme: GraphemeIndex) -> ByteOffset {
    match text.grapheme_indices(true).nth(grapheme.get()) {
        Some((byte, _)) => ByteOffset(byte),
        None => ByteOffset(text.len()),
    }
}

/// Byte offset of the next grapheme boundary strictly after `byte`.
///
/// Returns `text.len()` when `byte` is at or past the last grapheme.
///
/// Windowed: [`GraphemeCursor`] walks forward only to the next
/// boundary (plus the bounded pre-context a regional-indicator /
/// emoji / Indic-conjunct decision may scan back over), instead of
/// segmenting from the start of `text`. The former from-start loop
/// is retained as a fallback if the cursor ever reports an error
/// for a full-text chunk, so the result is unchanged either way.
#[must_use]
pub fn next_grapheme_boundary(text: &str, byte: ByteOffset) -> ByteOffset {
    let byte = snap_to_char_boundary(text, byte.get().min(text.len()));
    if byte >= text.len() {
        return ByteOffset(text.len());
    }
    let mut cursor = GraphemeCursor::new(byte, text.len(), true);
    match cursor.next_boundary(text, 0) {
        Ok(Some(end)) => ByteOffset(end),
        Ok(None) => ByteOffset(text.len()),
        Err(_) => {
            for (start, cluster) in text.grapheme_indices(true) {
                if start + cluster.len() > byte {
                    return ByteOffset(start + cluster.len());
                }
            }
            ByteOffset(text.len())
        }
    }
}

/// Byte offset of the grapheme boundary immediately before `byte`.
///
/// Returns `0` when `byte` is at the start of the text.
///
/// Windowed like [`next_grapheme_boundary`]: the cursor walks
/// backward only over the grapheme containing `byte` (plus bounded
/// pre-context), with the former from-start loop as fallback.
#[must_use]
pub fn prev_grapheme_boundary(text: &str, byte: ByteOffset) -> ByteOffset {
    let byte = snap_to_char_boundary(text, byte.get().min(text.len()));
    if byte == 0 {
        return ByteOffset(0);
    }
    let mut cursor = GraphemeCursor::new(byte, text.len(), true);
    match cursor.prev_boundary(text, 0) {
        Ok(Some(start)) => ByteOffset(start),
        Ok(None) => ByteOffset(0),
        Err(_) => {
            let mut prev = 0;
            for (start, _) in text.grapheme_indices(true) {
                if start >= byte {
                    break;
                }
                prev = start;
            }
            ByteOffset(prev)
        }
    }
}

/// First backward window tried by [`snap_down_to_grapheme_boundary`]
/// (bytes before the snapped offset).
const SNAP_BACKWARD_INITIAL_WINDOW: usize = 64;

/// Largest backward window [`snap_down_to_grapheme_boundary`] tries
/// before falling back to the from-start scan (bytes).
const SNAP_BACKWARD_MAX_WINDOW: usize = 1024;

/// Snaps `byte` *down* to the nearest grapheme boundary at or before
/// it (the start of the grapheme containing it); `0` and offsets at
/// or past the end stay at `0` / `text.len()`.
///
/// Windowed so a cursor snap after a text change is not an O(n)
/// from-start segmentation: a [`GraphemeCursor`] is asked whether
/// the char-snapped offset is itself a boundary and, if not, walks
/// backward to the containing cluster's start, over a chunk that
/// begins at most [`SNAP_BACKWARD_MAX_WINDOW`] bytes before the
/// offset (doubling from [`SNAP_BACKWARD_INITIAL_WINDOW`]). The
/// cursor is only trusted when its decision was made inside the
/// chunk: pair decisions (GB3–GB9b) need only the neighbouring
/// scalars, and the context-dependent decisions (regional-indicator
/// parity GB12/13, emoji GB11, Indic conjunct GB9c) report
/// `PreContext`/`PrevChunk` rather than guessing when their
/// lookbehind reaches the chunk edge — the window then doubles.
///
/// Worst case: a cluster (or RI/Extend/ZWJ/GB11 pre-context run)
/// longer than the maximum window (e.g. thousands of combining
/// marks in one cluster) exhausts the windows and falls back to
/// the former from-start [`grapheme_at_byte`] + [`grapheme_to_byte`]
/// scan — O(n) for that pathological input only, never for
/// ordinary text whose containing cluster is short.
#[must_use]
pub fn snap_down_to_grapheme_boundary(text: &str, byte: ByteOffset) -> ByteOffset {
    let len = text.len();
    let at = snap_to_char_boundary(text, byte.get().min(len));
    if at == 0 || at == len {
        return ByteOffset(at);
    }
    // The boundary decision at `at` needs the scalar starting there.
    let after_end = (at + text[at..].chars().next().map_or(1, char::len_utf8)).min(len);
    let mut window = SNAP_BACKWARD_INITIAL_WINDOW;
    loop {
        let start = snap_to_char_boundary(text, at.saturating_sub(window));
        let chunk = &text[start..after_end];
        let mut cursor = GraphemeCursor::new(at, len, true);
        match cursor.is_boundary(chunk, start) {
            Ok(true) => return ByteOffset(at),
            Ok(false) => {
                let mut prev_cursor = GraphemeCursor::new(at, len, true);
                match prev_cursor.prev_boundary(chunk, start) {
                    Ok(Some(found)) => return ByteOffset(found.min(at)),
                    Ok(None) => return ByteOffset(0),
                    // The containing cluster starts before this
                    // chunk: retry with a wider window (or fall
                    // back below once the widest window is tried).
                    Err(_) => {}
                }
            }
            // Pre-context (RI parity / GB11 emoji / InCB lookbehind)
            // reaches before this chunk: widen and retry.
            Err(_) => {}
        }
        if start == 0 || window >= SNAP_BACKWARD_MAX_WINDOW {
            break;
        }
        window = (window.saturating_mul(2)).min(SNAP_BACKWARD_MAX_WINDOW);
    }
    // Pathological cluster/run longer than the widest window: the
    // former from-start scan, correct for every input.
    grapheme_to_byte(text, grapheme_at_byte(text, ByteOffset(at)))
}

/// Index of the grapheme containing `byte`.
///
/// `byte` is clamped and snapped down to a char boundary first, so a
/// byte inside a grapheme (or past the end) yields the last grapheme
/// that starts at or before it. Empty text has no grapheme at any
/// byte; the index is then `0` by convention (the only valid cursor
/// index for empty text).
#[must_use]
pub fn grapheme_at_byte(text: &str, byte: ByteOffset) -> GraphemeIndex {
    let byte = snap_to_char_boundary(text, byte.get().min(text.len()));
    let mut index = 0;
    for (i, (start, _)) in text.grapheme_indices(true).enumerate() {
        if start > byte {
            break;
        }
        index = i;
    }
    GraphemeIndex(index)
}

/// Half-open byte range covering graphemes `[start, end)`.
///
/// Both indexes clamp through [`grapheme_to_byte`] (past-the-end maps
/// to `text.len()`); an inverted selection yields an empty range at
/// the clamped start rather than panicking.
#[must_use]
pub fn byte_range_of_graphemes(
    text: &str,
    start: GraphemeIndex,
    end: GraphemeIndex,
) -> SourceRange {
    let start_byte = grapheme_to_byte(text, start);
    let end_byte = grapheme_to_byte(text, end.max(start));
    SourceRange::from_usize_pair(start_byte.get(), end_byte.get().max(start_byte.get()))
}

/// Snaps `byte` down to the nearest UTF-8 char boundary of `text`.
pub(crate) fn snap_to_char_boundary(text: &str, byte: usize) -> usize {
    let mut byte = byte.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::width::{byte_to_display_col, display_col_to_byte, display_width};
    use tide_types::CellColumn;
    fn sr(a: usize, b: usize) -> SourceRange {
        SourceRange::try_new(ByteOffset(a), ByteOffset(b)).expect("valid")
    }

    #[test]
    fn ascii_round_trip() {
        let s = "hello";
        assert_eq!(grapheme_count(s), 5);
        for i in 0..=5 {
            assert_eq!(grapheme_to_byte(s, GraphemeIndex(i)), ByteOffset(i));
            assert_eq!(byte_to_grapheme(s, ByteOffset(i)), GraphemeIndex(i));
        }
    }
    #[test]
    fn combining_mark_is_one_grapheme() {
        // "e" + combining acute accent (U+0301): 2 chars, 3 bytes, 1 grapheme.
        let s = "e\u{301}x";
        assert_eq!(s.len(), 4);
        assert_eq!(grapheme_count(s), 2);
        assert_eq!(grapheme_to_byte(s, GraphemeIndex(1)), ByteOffset(3));
        assert_eq!(byte_to_grapheme(s, ByteOffset(3)), GraphemeIndex(1));
        assert_eq!(next_grapheme_boundary(s, ByteOffset(0)), ByteOffset(3));
        assert_eq!(prev_grapheme_boundary(s, ByteOffset(3)), ByteOffset(0));
    }
    #[test]
    fn emoji_zwnj_sequence() {
        // Family emoji: one grapheme cluster, multiple scalar values.
        let s = "👨‍👩‍👧";
        assert_eq!(grapheme_count(s), 1);
        assert_eq!(
            next_grapheme_boundary(s, ByteOffset(0)),
            ByteOffset(s.len())
        );
    }
    #[test]
    fn out_of_range_clamps() {
        let s = "ab";
        assert_eq!(byte_to_grapheme(s, ByteOffset(99)), GraphemeIndex(2));
        assert_eq!(grapheme_to_byte(s, GraphemeIndex(99)), ByteOffset(2));
        assert_eq!(next_grapheme_boundary(s, ByteOffset(2)), ByteOffset(2));
        assert_eq!(prev_grapheme_boundary(s, ByteOffset(0)), ByteOffset(0));
        assert_eq!(prev_grapheme_boundary(s, ByteOffset(1)), ByteOffset(0));
    }
    #[test]
    fn mid_char_byte_snaps_down() {
        // "é" precomposed is 2 bytes; byte 1 is not a char boundary.
        let s = "é!";
        assert_eq!(byte_to_grapheme(s, ByteOffset(1)), GraphemeIndex(0));
        assert_eq!(byte_to_grapheme(s, ByteOffset(2)), GraphemeIndex(1));
        assert_eq!(byte_to_display_col(s, ByteOffset(1), 4), CellColumn(0));
    }
    #[test]
    fn grapheme_at_byte_and_byte_range() {
        let s = "e\u{301}x€"; // graphemes: [0..3, 3..4, 4..7]
        assert_eq!(grapheme_at_byte(s, ByteOffset(0)), GraphemeIndex(0));
        assert_eq!(
            grapheme_at_byte(s, ByteOffset(2)),
            GraphemeIndex(0),
            "mid-grapheme byte"
        );
        assert_eq!(grapheme_at_byte(s, ByteOffset(3)), GraphemeIndex(1));
        assert_eq!(grapheme_at_byte(s, ByteOffset(6)), GraphemeIndex(2));
        assert_eq!(
            grapheme_at_byte(s, ByteOffset(99)),
            GraphemeIndex(2),
            "past end clamps to last"
        );
        assert_eq!(grapheme_at_byte("", ByteOffset(5)), GraphemeIndex(0));
        assert_eq!(
            byte_range_of_graphemes(s, GraphemeIndex(0), GraphemeIndex(2)),
            sr(0, 4)
        );
        assert_eq!(
            byte_range_of_graphemes(s, GraphemeIndex(1), GraphemeIndex(99)),
            sr(3, 7)
        );
        assert_eq!(
            byte_range_of_graphemes(s, GraphemeIndex(2), GraphemeIndex(1)),
            sr(4, 4),
            "inverted is empty"
        );
    }
    #[test]
    fn next_prev_boundary_at_cluster_edges() {
        let s = "é!";
        assert_eq!(next_grapheme_boundary(s, ByteOffset(2)), ByteOffset(3));
        assert_eq!(next_grapheme_boundary(s, ByteOffset(1)), ByteOffset(2));
        assert_eq!(prev_grapheme_boundary(s, ByteOffset(2)), ByteOffset(0));
        assert_eq!(prev_grapheme_boundary(s, ByteOffset(3)), ByteOffset(2));
        assert_eq!(next_grapheme_boundary("", ByteOffset(0)), ByteOffset(0));
        assert_eq!(prev_grapheme_boundary("", ByteOffset(9)), ByteOffset(0));
    }
    #[test]
    fn byte_range_of_graphemes_clamped_and_inverted() {
        let s = "e\u{301}x€"; // graphemes at bytes 0..3, 3..4, 4..7
        assert_eq!(
            byte_range_of_graphemes(s, GraphemeIndex(0), GraphemeIndex(0)),
            sr(0, 0),
            "empty selection at start"
        );
        assert_eq!(
            byte_range_of_graphemes(s, GraphemeIndex(1), GraphemeIndex(1)),
            sr(3, 3),
            "empty selection mid-text"
        );
        assert_eq!(
            byte_range_of_graphemes(s, GraphemeIndex(3), GraphemeIndex(3)),
            sr(7, 7),
            "empty selection at EOF grapheme index == count"
        );
        assert_eq!(
            byte_range_of_graphemes(s, GraphemeIndex(99), GraphemeIndex(99)),
            sr(7, 7),
            "both indexes past the end"
        );
        assert_eq!(
            byte_range_of_graphemes(s, GraphemeIndex(99), GraphemeIndex(150)),
            sr(7, 7)
        );
        assert_eq!(
            byte_range_of_graphemes(s, GraphemeIndex(2), GraphemeIndex(0)),
            sr(4, 4),
            "inverted collapses to clamped start"
        );
        assert_eq!(
            byte_range_of_graphemes("", GraphemeIndex(0), GraphemeIndex(0)),
            sr(0, 0)
        );
        assert_eq!(
            byte_range_of_graphemes("", GraphemeIndex(5), GraphemeIndex(9)),
            sr(0, 0),
            "empty text clamps to the origin"
        );
        assert_eq!(
            byte_range_of_graphemes(s, GraphemeIndex(0), GraphemeIndex(99)),
            sr(0, 7)
        );
    }
    #[test]
    fn grapheme_at_byte_and_boundaries_inside_clusters() {
        // ZWJ family emoji: one grapheme spanning several scalars. Bytes
        // at char boundaries inside the cluster still belong to grapheme 0.
        let fam = "👨\u{200d}👩\u{200d}👧x";
        assert_eq!(grapheme_count(fam), 2);
        let man_len = "👨".len();
        let zwj_end = man_len + "\u{200d}".len();
        assert_eq!(grapheme_at_byte(fam, ByteOffset(0)), GraphemeIndex(0));
        assert_eq!(
            grapheme_at_byte(fam, ByteOffset(man_len)),
            GraphemeIndex(0),
            "byte after first scalar, still inside cluster"
        );
        assert_eq!(
            grapheme_at_byte(fam, ByteOffset(zwj_end)),
            GraphemeIndex(0),
            "byte after the ZWJ, still inside cluster"
        );
        assert_eq!(
            grapheme_at_byte(fam, ByteOffset(fam.len() - 1)),
            GraphemeIndex(1),
            "the trailing x"
        );
        assert_eq!(
            grapheme_at_byte(fam, ByteOffset(fam.len())),
            GraphemeIndex(1)
        );
        // Interior bytes (even non-char-boundaries) snap/find the cluster.
        assert_eq!(
            next_grapheme_boundary(fam, ByteOffset(1)),
            ByteOffset(fam.len() - 1),
            "interior of first scalar -> cluster end"
        );
        assert_eq!(
            next_grapheme_boundary(fam, ByteOffset(man_len)),
            ByteOffset(fam.len() - 1)
        );
        assert_eq!(
            prev_grapheme_boundary(fam, ByteOffset(man_len)),
            ByteOffset(0)
        );
        assert_eq!(
            prev_grapheme_boundary(fam, ByteOffset(zwj_end)),
            ByteOffset(0)
        );
        assert_eq!(
            prev_grapheme_boundary(fam, ByteOffset(fam.len() - 1)),
            ByteOffset(0)
        );
        assert_eq!(
            next_grapheme_boundary(fam, ByteOffset(fam.len() - 1)),
            ByteOffset(fam.len())
        );

        // Combining cluster interiors: byte 1 is a char boundary inside
        // the grapheme, byte 2 is inside the combining char itself.
        let comb = "e\u{301}x";
        assert_eq!(next_grapheme_boundary(comb, ByteOffset(1)), ByteOffset(3));
        assert_eq!(next_grapheme_boundary(comb, ByteOffset(2)), ByteOffset(3));
        assert_eq!(prev_grapheme_boundary(comb, ByteOffset(1)), ByteOffset(0));
        assert_eq!(prev_grapheme_boundary(comb, ByteOffset(2)), ByteOffset(0));
        assert_eq!(grapheme_at_byte(comb, ByteOffset(1)), GraphemeIndex(0));
    }
    #[test]
    fn empty_text_conversions() {
        assert_eq!(grapheme_count(""), 0);
        assert_eq!(byte_to_grapheme("", ByteOffset(0)), GraphemeIndex(0));
        assert_eq!(byte_to_grapheme("", ByteOffset(9)), GraphemeIndex(0));
        assert_eq!(grapheme_to_byte("", GraphemeIndex(0)), ByteOffset(0));
        assert_eq!(grapheme_to_byte("", GraphemeIndex(9)), ByteOffset(0));
        assert_eq!(display_width(""), 0);
        assert_eq!(byte_to_display_col("", ByteOffset(0), 4), CellColumn(0));
        assert_eq!(byte_to_display_col("", ByteOffset(9), 4), CellColumn(0));
        assert_eq!(display_col_to_byte("", CellColumn(0), 4), ByteOffset(0));
    }

    /// Former from-start implementations, kept as test oracles so the
    /// windowed cursor paths must match them at every byte offset.
    fn oracle_snap_down(text: &str, byte: usize) -> ByteOffset {
        let byte = byte.min(text.len());
        if byte == text.len() || text.is_empty() {
            return ByteOffset(byte);
        }
        grapheme_to_byte(text, grapheme_at_byte(text, ByteOffset(byte)))
    }

    fn oracle_next(text: &str, byte: usize) -> ByteOffset {
        let byte = snap_to_char_boundary(text, byte.min(text.len()));
        for (start, cluster) in text.grapheme_indices(true) {
            if start + cluster.len() > byte {
                return ByteOffset(start + cluster.len());
            }
        }
        ByteOffset(text.len())
    }

    fn oracle_prev(text: &str, byte: usize) -> ByteOffset {
        let byte = snap_to_char_boundary(text, byte.min(text.len()));
        let mut prev = 0;
        for (start, _) in text.grapheme_indices(true) {
            if start >= byte {
                break;
            }
            prev = start;
        }
        ByteOffset(prev)
    }

    #[test]
    fn windowed_boundaries_match_from_start_oracles() {
        // Clusters/runs wider than the snap window (1024 bytes) are
        // included so the documented fallback path is exercised:
        // a ~1600-byte combining cluster, a 400-RI run (1600 bytes)
        // and a long ZWJ emoji chain.
        let giant_combining = format!("xe{}y\nnext\n", "\u{301}".repeat(800));
        let giant_ri = "\u{1F1E6}".repeat(400);
        let giant_zwj = format!("{}\u{200D}{}x", "\u{1F600}".repeat(300), "\u{1F600}");
        let corpora: Vec<String> = vec![
            String::new(),
            "a".to_owned(),
            "hello\nworld\r\n".to_owned(),
            "e\u{301}x€".to_owned(),
            "👨\u{200d}👩\u{200d}👧x".to_owned(),
            "\u{1F1E6}\u{1F1E7}\u{1F1E8}\u{1F1E9}\u{1F1EA}\nmid".to_owned(),
            "\u{1100}\u{1161}\u{11A8}\u{AC00}\u{3099}".to_owned(),
            "हिन्दी\n".to_owned(),
            giant_combining,
            giant_ri,
            giant_zwj,
        ];
        for text in &corpora {
            for at in 0..=text.len() + 2 {
                assert_eq!(
                    snap_down_to_grapheme_boundary(text, ByteOffset(at)),
                    oracle_snap_down(text, at),
                    "snap_down mismatch at {at} in {text:?}"
                );
                assert_eq!(
                    next_grapheme_boundary(text, ByteOffset(at)),
                    oracle_next(text, at),
                    "next mismatch at {at} in {text:?}"
                );
                assert_eq!(
                    prev_grapheme_boundary(text, ByteOffset(at)),
                    oracle_prev(text, at),
                    "prev mismatch at {at} in {text:?}"
                );
            }
        }
    }

    #[test]
    fn snap_down_edges() {
        assert_eq!(
            snap_down_to_grapheme_boundary("", ByteOffset(0)),
            ByteOffset(0)
        );
        assert_eq!(
            snap_down_to_grapheme_boundary("", ByteOffset(9)),
            ByteOffset(0)
        );
        // Mid-scalar and mid-cluster offsets floor to the cluster start.
        let s = "e\u{301}x";
        assert_eq!(
            snap_down_to_grapheme_boundary(s, ByteOffset(1)),
            ByteOffset(0)
        );
        assert_eq!(
            snap_down_to_grapheme_boundary(s, ByteOffset(2)),
            ByteOffset(0)
        );
        assert_eq!(
            snap_down_to_grapheme_boundary(s, ByteOffset(3)),
            ByteOffset(3)
        );
        assert_eq!(
            snap_down_to_grapheme_boundary(s, ByteOffset(99)),
            ByteOffset(3 + 1)
        );
    }
}
