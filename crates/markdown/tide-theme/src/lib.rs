//! Theme and visual-style definitions.
//!
//! A `Style` is a framework-independent description (true-colour foreground
//! plus text attributes). Render adapters (e.g. `tide-render-ratatui`) map
//! these onto their own style types; nothing here depends on Ratatui.

use std::collections::HashMap;

/// A framework-independent text style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    /// Foreground colour as `(r, g, b)`, or `None` for the terminal default.
    pub foreground: Option<(u8, u8, u8)>,
    /// Bold text.
    pub bold: bool,
    /// Italic text.
    pub italic: bool,
    /// Dimmed text.
    pub dim: bool,
    /// Underlined text.
    pub underline: bool,
}

impl Style {
    fn fg(hex: (u8, u8, u8)) -> Self {
        Self {
            foreground: Some(hex),
            ..Self::default()
        }
    }
}

/// A named collection of styles keyed by semantic style name
/// (`"heading1"`, `"code"`, `"blockquote"`, `"source"`, ...).
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    name: String,
    styles: HashMap<String, Style>,
    default_style: Style,
}

impl Theme {
    /// The built-in dark theme.
    #[must_use]
    pub fn dark() -> Self {
        let text = (205, 214, 244);
        let mut styles: HashMap<String, Style> = HashMap::new();
        let mut put = |name: &str, style: Style| {
            styles.insert(name.to_owned(), style);
        };
        put("text", Style::fg(text));
        put(
            "heading1",
            Style {
                foreground: Some((137, 180, 250)),
                bold: true,
                ..Style::default()
            },
        );
        put(
            "heading2",
            Style {
                foreground: Some((137, 180, 250)),
                bold: true,
                ..Style::default()
            },
        );
        put(
            "heading3",
            Style {
                foreground: Some((166, 227, 161)),
                bold: true,
                ..Style::default()
            },
        );
        put(
            "heading4",
            Style {
                foreground: Some((166, 227, 161)),
                ..Style::default()
            },
        );
        put(
            "heading5",
            Style {
                foreground: Some((249, 226, 175)),
                ..Style::default()
            },
        );
        put(
            "heading6",
            Style {
                foreground: Some((249, 226, 175)),
                ..Style::default()
            },
        );
        put("code", Style::fg((166, 227, 161)));
        put(
            "source",
            Style {
                foreground: Some(text),
                dim: true,
                ..Style::default()
            },
        );
        put(
            "blockquote",
            Style {
                foreground: Some((108, 112, 134)),
                italic: true,
                ..Style::default()
            },
        );
        put("list_marker", Style::fg((137, 180, 250)));
        put("table", Style::fg(text));
        put(
            "link",
            Style {
                foreground: Some((137, 180, 250)),
                underline: true,
                ..Style::default()
            },
        );
        put(
            "rule",
            Style {
                foreground: Some((108, 112, 134)),
                ..Style::default()
            },
        );
        put(
            "statusbar",
            Style {
                foreground: Some(text),
                ..Style::default()
            },
        );
        Self {
            name: "dark".to_owned(),
            styles,
            default_style: Style::fg(text),
        }
    }

    /// Theme name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Style for a semantic style name; unknown names yield the default style.
    #[must_use]
    pub fn style(&self, name: &str) -> Style {
        self.styles.get(name).copied().unwrap_or(self.default_style)
    }

    /// The fallback style used for unknown names.
    #[must_use]
    pub fn default_style(&self) -> Style {
        self.default_style
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_styles() {
        let theme = Theme::dark();
        assert!(theme.style("heading1").bold);
        assert_eq!(theme.style("code").foreground, Some((166, 227, 161)));
        assert_eq!(theme.style("nope"), theme.default_style());
    }
}
