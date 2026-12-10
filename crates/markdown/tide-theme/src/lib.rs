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
    /// Reversed video: foreground and background are swapped when drawn.
    pub reversed: bool,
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
        // Selection: reversed video over a dark foreground, so the
        // highlight renders as a dark block with light (terminal
        // default background) text swapped in by the renderer.
        put(
            "selection",
            Style {
                foreground: Some((30, 30, 46)),
                reversed: true,
                ..Style::default()
            },
        );
        // Semantic syntax token styles (names emitted by
        // `tide-syntax-api` implementations such as the syntect one).
        put(
            "keyword",
            Style {
                foreground: Some((203, 166, 247)),
                bold: true,
                ..Style::default()
            },
        );
        put("string", Style::fg((166, 227, 161)));
        put(
            "comment",
            Style {
                foreground: Some((108, 112, 134)),
                italic: true,
                dim: true,
                ..Style::default()
            },
        );
        put("number", Style::fg((245, 194, 231)));
        put("function", Style::fg((137, 180, 250)));
        put("type", Style::fg((249, 226, 175)));
        put("variable", Style::fg(text));
        put("operator", Style::fg((148, 226, 213)));
        put(
            "punctuation",
            Style {
                foreground: Some(text),
                dim: true,
                ..Style::default()
            },
        );
        put("constant", Style::fg((250, 179, 135)));
        put("plain", Style::fg(text));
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

    #[test]
    fn selection_style_is_reversed_dark() {
        let theme = Theme::dark();
        let selection = theme.style("selection");
        assert!(selection.reversed, "{selection:?}");
        assert_eq!(selection.foreground, Some((30, 30, 46)));
        assert!(!selection.bold);
        assert!(!selection.italic);
    }

    #[test]
    fn syntax_token_styles() {
        let theme = Theme::dark();
        let text = (205, 214, 244);

        let keyword = theme.style("keyword");
        assert!(keyword.bold, "{keyword:?}");
        assert_eq!(keyword.foreground, Some((203, 166, 247)));

        assert_eq!(theme.style("string").foreground, Some((166, 227, 161)));

        let comment = theme.style("comment");
        assert!(comment.italic, "{comment:?}");
        assert!(comment.dim, "{comment:?}");
        assert_eq!(comment.foreground, Some((108, 112, 134)));

        assert_eq!(theme.style("number").foreground, Some((245, 194, 231)));
        assert_eq!(theme.style("function").foreground, Some((137, 180, 250)));
        assert_eq!(theme.style("type").foreground, Some((249, 226, 175)));

        // `variable` and `plain` fall back to the default text colour;
        // the remaining tokens get distinct colours.
        assert_eq!(theme.style("variable").foreground, Some(text));
        assert_eq!(theme.style("plain").foreground, Some(text));
        assert_eq!(theme.style("operator").foreground, Some((148, 226, 213)));
        let punctuation = theme.style("punctuation");
        assert_eq!(punctuation.foreground, Some(text));
        assert!(punctuation.dim, "{punctuation:?}");
        assert_eq!(theme.style("constant").foreground, Some((250, 179, 135)));

        // Syntax styles are not reversed and unknown names still
        // resolve to the default style.
        for name in [
            "keyword",
            "string",
            "comment",
            "number",
            "function",
            "type",
            "variable",
            "operator",
            "punctuation",
            "constant",
            "plain",
        ] {
            assert!(!theme.style(name).reversed, "{name}");
        }
        assert!(!Style::default().reversed);
    }
}
