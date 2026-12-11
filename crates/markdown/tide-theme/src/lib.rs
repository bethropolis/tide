//! Theme and visual-style definitions.
//!
//! A [`Style`] is a framework-independent description (true-colour
//! foreground/background plus text attributes). Render adapters
//! (e.g. `tide-render-ratatui`) map these onto their own style types;
//! nothing here depends on Ratatui.
//!
//! Semantic style *names* are owned by [`style_name`]: producers
//! (layout, syntax highlighters) and this crate both refer to that
//! module instead of duplicating string literals, so a renamed key
//! cannot drift between emitter and theme. The string values are the
//! long-standing wire values (`"heading1"`, `"keyword"`, ...).

mod style;
pub mod style_name;
mod theme;
pub use style::{Attributes, Rgb, Style, UnderlineStyle};
pub use theme::Theme;
