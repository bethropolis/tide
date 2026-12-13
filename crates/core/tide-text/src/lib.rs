//! Text positions, ranges, and coordinate conversion concepts.
//!
//! Tide keeps three coordinate systems strictly separate:
//! - **source offsets**: UTF-8 byte offsets ([`ByteOffset`]);
//! - **logical cursor positions**: grapheme-cluster indexes ([`GraphemeIndex`]);
//! - **screen positions**: terminal cell columns ([`CellColumn`]).
//!
//! This crate converts between byte offsets and grapheme indexes
//! ([`grapheme`]) and measures display width / converts to cell columns
//! ([`width`]). It never conflates them: a grapheme may be several bytes
//! wide and zero, one, or two terminal cells wide.

#![forbid(unsafe_code)]

pub mod grapheme;
pub mod width;

pub use grapheme::{
    byte_range_of_graphemes, byte_to_grapheme, grapheme_at_byte, grapheme_count, grapheme_to_byte,
    next_grapheme_boundary, prev_grapheme_boundary, snap_down_to_grapheme_boundary,
};
pub use tide_types::{ByteOffset, CellColumn, GraphemeIndex};
pub use width::{
    byte_to_display_col, char_display_width, display_col_to_byte, display_width,
    grapheme_display_width, is_private_use,
};
