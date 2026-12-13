//! Framework-independent description of terminal content to draw.
//!
//! A [`RenderModel`] is a list of lines laid out for a specific terminal
//! width. Each [`Span`] carries its text, the semantic style name to
//! resolve through the theme, and — per grapheme — the source byte
//! range it came from. That per-grapheme mapping is what lets
//! hit-testing and cursor placement round-trip between screen cells
//! and source edits.
//!
//! This crate must not expose Ratatui (or any renderer) types. Overlay
//! geometry shared by the renderer and app hit-testing lives in
//! [`overlay`], so the two cannot drift apart.

mod model;
mod overlay;

pub use model::{
    DecodedPixels, GraphemeSources, GraphemeSourcesIter, ImageSlot, Line, RenderModel, Rgb, Span,
};
pub use overlay::{
    EmptyStateData, EmptyStateVariant, FindBarData, HelpData, NewFilePromptData, OutlineData,
    OutlineItem, OverlayData, PaletteBox, PaletteData, SIDEBAR_MIN_WIDTH, SidebarRow, palette_box,
    sidebar_width, sidebar_width_sized, visible_window,
};
