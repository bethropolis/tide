//! Draws the Tide render model using Ratatui.
//!
//! This is an output adapter only: it owns no document or layout
//! state. All it does is translate [`tide_render_model::RenderModel`]
//! spans (styled via [`tide_theme::Theme`]) into terminal cells,
//! reserving the last row for a status line supplied by the
//! application.
//!
//! Selection highlighting is layout's job for document text: spans
//! intersecting the selection already carry the `"selection"` style
//! (an explicit background in the theme) by the time they reach this
//! adapter. Overlay rows (sidebar/palette/outline/help) get the
//! `selection_row` style merged over their base style here — one
//! rule everywhere, replacing the former ad-hoc
//! `Modifier::REVERSED` toggling.
//!
//! Overlay geometry (`sidebar_width`, `palette_box`,
//! `visible_window`) is computed by `tide-render-model` functions
//! shared with app hit-testing.
//!
//! Block-image slots (`RenderModel::images`) are overlaid after the
//! body text and before the palette: half-blocks from decoded
//! pixels, or a bordered card labelled with alt/destination when a
//! slot has no pixels. [`link_runs`] reports the visible hyperlink
//! runs (absolute terminal cells) for a presenter such as OSC 8;
//! this crate emits no terminal escapes itself.

mod draw;
mod help;
mod outline;
mod palette;
mod style;

pub use draw::{
    FrameParams, LinkRun, NativeImage, body_rect, body_rect_with_width, draw, draw_with_images,
    link_runs, sidebar_avatar_images,
};
