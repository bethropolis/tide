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
mod tabs;

pub use model::{
    DecodedPixels, GraphemeSources, GraphemeSourcesIter, ImageSlot, Line, RenderModel, Rgb, Span,
};
pub use overlay::{
    AVATAR_COL, AVATAR_COLS, AVATAR_ROWS, EmptyStateData, EmptyStateVariant, FindBarData, HelpData,
    NewFilePromptData, OutlineData, OutlineItem, OverlayData, PaletteBox, PaletteData,
    SIDEBAR_MIN_WIDTH, SidebarAvatar, SidebarCell, SidebarRow, help_box, palette_box,
    sidebar_cell_at, sidebar_cells, sidebar_inset, sidebar_split, sidebar_width,
    sidebar_width_sized, visible_window,
};

pub use tabs::{TabHit, TabItem, TabSlot, tab_hit, tab_layout};

/// Blank row above the editor and explorer content on taller terminals.
#[must_use]
pub const fn pane_top(terminal_rows: usize) -> usize {
    if terminal_rows >= 20 { 1 } else { 0 }
}

/// Rows above the editor and explorer content: the tab bar row plus one blank
/// margin row (taller terminals only). `pane_top` stays the 1-row inset used
/// for padding; this is where the body actually starts.
#[must_use]
pub const fn body_top(terminal_rows: usize) -> usize {
    2 * pane_top(terminal_rows)
}

/// Rows reserved for the footer: its text row, plus a blank row above and
/// below it on terminals tall enough for the pane gutter (the bottom row also
/// keeps terminals that extend edge colours into their padding from
/// stretching the mode pill).
#[must_use]
pub const fn status_rows(terminal_rows: usize) -> usize {
    if terminal_rows <= 1 {
        0
    } else {
        1 + 2 * pane_top(terminal_rows)
    }
}

/// Rows the sidebar spans: it starts at the 1-row `pane_top` inset (not under
/// the tab bar's extra margin row, which only the editor pane needs), so the
/// tree header lines up with the tab bar instead of floating below a gap.
#[must_use]
pub const fn sidebar_rows(terminal_rows: usize) -> usize {
    body_rows(terminal_rows) + body_top(terminal_rows) - pane_top(terminal_rows)
}

/// Number of document rows available between the top gutter and footer.
#[must_use]
pub const fn body_rows(terminal_rows: usize) -> usize {
    terminal_rows - body_top(terminal_rows) - status_rows(terminal_rows)
}
