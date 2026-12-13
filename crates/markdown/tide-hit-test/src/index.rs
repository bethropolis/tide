//! Per-line binary-search index for the snapped source -> cell
//! lookup ([`SourceIndex::position_of_source_snapped_indexed`]).
//!
//! The linear [`crate::position_of_source_snapped`] scans every line
//! from line 0. This index instead stores, per line that carries at
//! least one grapheme source, the first source start and last
//! source end in scan order plus the model's line index, and uses
//! `partition_point` over the first starts to jump straight to the
//! candidate line(s). The candidate line is then interpreted with
//! the very same per-line helpers the linear scan is built from
//! (`exact_position_in_line` and `first_position_after_in_line`
//! in [`crate::position`]), so grapheme
//! containment, zero-length point sources, wide/zero-width
//! graphemes, sourceless graphemes and end-of-line positions mean
//! exactly what they mean in the linear function.

use tide_render_model::RenderModel;

use crate::CellPosition;
use crate::position::{
    exact_position_in_line, first_position_after_in_line, position_of_source_snapped,
};

/// One indexed line: the scan-order first/last source bounds of a
/// model line carrying at least one grapheme source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LineEntry {
    /// Start byte of the line's first grapheme source in scan order.
    first_start_byte: usize,
    /// End byte of the line's last grapheme source in scan order
    /// (the same source the linear end-of-line check reads).
    last_end_byte: usize,
    /// Slice index of the line in [`RenderModel::lines`] (the
    /// per-line helpers translate it to an absolute line via the
    /// model's `line_offset` on return).
    line_index: usize,
}

/// Binary-search index over a [`RenderModel`]'s lines for snapped
/// source -> cell lookups. Build with [`SourceIndex::build`] from
/// the model that will be queried, and query with
/// [`SourceIndex::position_of_source_snapped_indexed`]; the index
/// stores no reference to the model, so the pairing is by
/// convention (the app rebuilds the index from the model it just
/// laid out, in the same `refresh`).
///
/// Guarantee: when built from the model passed to the query, the
/// indexed result equals [`crate::position_of_source_snapped`] for
/// every byte offset — including markup-gap bytes, bytes inside a
/// multi-byte grapheme, shared line-boundary bytes, past-the-end
/// offsets (`None`) and empty models. When the model's sources are
/// not monotonic in scan order (see [`SourceIndex::build`]), every
/// query falls back to the linear function, which makes the
/// guarantee hold by construction for those shapes too.
///
/// Windowed models (windowed-layout §3.2): entries store slice
/// indexes and returned lines are absolute (`line_offset` added by
/// the shared per-line helpers), so indexed == linear still holds
/// *on the slice*. For a byte in an unmaterialized unit both
/// return the next materialized grapheme after it — the slice
/// semantics of the linear function — not the byte's true cursor
/// position in the full document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceIndex {
    entries: Vec<LineEntry>,
    /// Whether the model's grapheme sources were monotonic enough
    /// in scan order for the binary search to be provably
    /// equivalent to the linear scan. `false` means every query
    /// delegates to the linear function.
    monotonic: bool,
}

impl SourceIndex {
    /// Builds the index from `model`, storing one entry per line
    /// that carries at least one grapheme source. Lines with no
    /// spans at all, spans without sources, and placeholder lines
    /// (e.g. block-image slots) have no source to index and are
    /// skipped; their model `line_index` gap is preserved in the
    /// neighbouring entries.
    ///
    /// The build also validates the monotonicity the binary search
    /// relies on, over the flat scan-order sequence of every
    /// grapheme source in the model:
    ///
    /// - every source has `start <= end`;
    /// - source starts and source ends are each non-decreasing in
    ///   scan order (within lines and across lines);
    /// - consecutive indexed lines do not overlap or go backwards:
    ///   the previous line's last end is at most the next line's
    ///   first start.
    ///
    /// Real layouts can break these conditions with synthetic
    /// zero-length sources anchored at a block start and repeated
    /// after higher sources — bordered-table borders (every border
    /// grapheme points at the first cell's start, interleaved with
    /// cell sources), code-card borders and per-line prefixes
    /// (points at `block.source.start` on the top border, every
    /// body line and the bottom border), and repeated block
    /// prefixes on wrapped continuation lines. Any such violation
    /// flips the index to linear fallback for every query
    /// ([`SourceIndex::uses_linear_fallback`]); collapsed
    /// `<details>` bodies (lines omitted entirely) and block-image
    /// placeholder lines (spanless, skipped above) do not by
    /// themselves break monotonicity.
    ///
    /// Cost is one pass over the grapheme sources (no grapheme
    /// segmentation): O(lines + sources).
    #[must_use]
    pub fn build(model: &RenderModel) -> Self {
        let mut entries = Vec::with_capacity(model.lines.len());
        let mut monotonic = true;
        let mut previous_start: Option<usize> = None;
        let mut previous_end: Option<usize> = None;
        let mut previous_line_last_end: Option<usize> = None;
        for (line_index, line) in model.lines.iter().enumerate() {
            let mut first_start_byte: Option<usize> = None;
            let mut last_end_byte: Option<usize> = None;
            for source in line
                .spans
                .iter()
                .flat_map(|span| span.grapheme_sources.iter())
            {
                let start = source.start.get();
                let end = source.end.get();
                if start > end {
                    monotonic = false;
                }
                if previous_start.is_some_and(|previous| start < previous) {
                    monotonic = false;
                }
                if previous_end.is_some_and(|previous| end < previous) {
                    monotonic = false;
                }
                previous_start = Some(start);
                previous_end = Some(end);
                if first_start_byte.is_none() {
                    first_start_byte = Some(start);
                }
                last_end_byte = Some(end);
            }
            if let (Some(first_start_byte), Some(last_end_byte)) = (first_start_byte, last_end_byte)
            {
                if previous_line_last_end.is_some_and(|previous| previous > first_start_byte) {
                    monotonic = false;
                }
                entries.push(LineEntry {
                    first_start_byte,
                    last_end_byte,
                    line_index,
                });
                previous_line_last_end = Some(last_end_byte);
            }
        }
        Self { entries, monotonic }
    }

    /// Number of indexed lines (lines carrying at least one
    /// grapheme source). This is the index's own line count, not
    /// the model's: spanless/sourceless lines are not counted.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Number of indexed lines; alias of [`SourceIndex::len`],
    /// mirroring `RenderModel::line_count` naming.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.len()
    }

    /// Whether the index holds no lines.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether this index's queries delegate to the linear
    /// [`crate::position_of_source_snapped`] because the model it
    /// was built from violated the monotonicity conditions in
    /// [`SourceIndex::build`].
    #[must_use]
    pub fn uses_linear_fallback(&self) -> bool {
        !self.monotonic
    }

    /// Snapped visual position of source byte `byte` in `model`,
    /// identical to [`crate::position_of_source_snapped`].
    ///
    /// `model` must be the model this index was built from (see
    /// the type-level docs). In the monotonic case the entry with
    /// the last `first_start_byte <= byte` (found with
    /// `partition_point`) is the candidate line: every earlier
    /// line's sources end at or before that first start, so no
    /// earlier grapheme can contain `byte`, be a point at `byte`,
    /// or end at `byte` — except when `byte` is exactly a shared
    /// boundary, where a suffix of lines may all end at `byte`;
    /// the search therefore walks back to the first line of that
    /// suffix and takes its exact (per-line) result, which is the
    /// linear scan's winner (a containing/point grapheme there, or
    /// its end-of-line position, beats every later line). If no
    /// exact result exists, the snapped target is the first
    /// grapheme starting after `byte`: searched in the candidate
    /// line first (a markup gap inside that line), then forwards
    /// through the following indexed lines (spanless lines carry
    /// no grapheme source and can never be the target). If
    /// monotonicity fails — or the per-line result contradicts a
    /// walked-back boundary the index promised — the query falls
    /// back to the linear function for that byte.
    #[must_use]
    pub fn position_of_source_snapped_indexed(
        &self,
        model: &RenderModel,
        byte: usize,
    ) -> Option<CellPosition> {
        if !self.monotonic {
            return position_of_source_snapped(model, byte);
        }
        // First entry whose first source starts after `byte`;
        // the entry before it is the candidate line. The
        // predicate is monotone because validation made the
        // first starts non-decreasing.
        let next_index = self
            .entries
            .partition_point(|entry| entry.first_start_byte <= byte);
        if next_index > 0 {
            // Earliest line that could win the exact scan: walk
            // back over the suffix of lines ending exactly at
            // `byte` (shared-boundary chains), then apply the
            // linear per-line logic to that one line.
            let mut candidate = next_index - 1;
            while candidate > 0 && self.entries[candidate - 1].last_end_byte == byte {
                candidate -= 1;
            }
            let candidate_entry = self.entries[candidate];
            if let Some(position) = exact_position_in_line(model, candidate_entry.line_index, byte)
            {
                return Some(position);
            }
            if candidate_entry.last_end_byte == byte {
                // The index promised this line ends exactly at
                // `byte`, so the linear per-line logic should
                // have produced its end-of-line position. A miss
                // means `model` is not the model this index was
                // built from; fall back rather than guess.
                return position_of_source_snapped(model, byte);
            }
        }
        // Snapping: first grapheme starting after `byte`, in the
        // candidate line if it has one (markup gap within the
        // line), else in the following indexed lines in order.
        if next_index > 0 {
            let previous = self.entries[next_index - 1];
            if let Some(position) = first_position_after_in_line(model, previous.line_index, byte) {
                return Some(position);
            }
        }
        for entry in &self.entries[next_index..] {
            if let Some(position) = first_position_after_in_line(model, entry.line_index, byte) {
                return Some(position);
            }
        }
        None
    }
}
