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
//! adapter. Overlay rows (sidebar/palette) get that same selection
//! style merged over their base style here — one rule everywhere,
//! replacing the former ad-hoc `Modifier::REVERSED` toggling.
//!
//! Overlay geometry (`sidebar_width`, `palette_box`,
//! `visible_window`) is computed by `tide-render-model` functions
//! shared with app hit-testing.

mod draw;
mod palette;
mod style;

pub use draw::{FrameParams, draw};
