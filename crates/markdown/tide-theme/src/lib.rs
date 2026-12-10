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
            "footnote",
            Style {
                foreground: Some((203, 166, 247)),
                italic: true,
                ..Style::default()
            },
        );
        put(
            "table_header",
            Style {
                foreground: Some(text),
                bold: true,
                ..Style::default()
            },
        );
        put("task_checked", Style::fg((166, 227, 161)));
        put("task_unchecked", Style::fg((249, 226, 175)));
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

    /// Style for a semantic style name, if this theme defines one.
    ///
    /// Unlike [`Theme::style`] this does not fall back, so callers can
    /// distinguish "not themed" from "themed as the default".
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Style> {
        self.styles.get(name).copied()
    }

    /// All semantic style names defined by this theme, sorted.
    #[must_use]
    pub fn style_names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.styles.keys().map(String::as_str).collect();
        names.sort_unstable();
        names
    }

    /// Whether this theme defines a style for `name`.
    #[must_use]
    pub fn has_style(&self, name: &str) -> bool {
        self.styles.contains_key(name)
    }

    /// Returns this theme with `name` mapped to `style` (builder style;
    /// the receiver is consumed and overwritten, not shared).
    #[must_use]
    pub fn with_style(mut self, name: impl Into<String>, style: Style) -> Self {
        self.styles.insert(name.into(), style);
        self
    }

    /// Style for a heading of `level` (clamped to 1–6), e.g. `1 -> "heading1"`.
    #[must_use]
    pub fn heading_style(&self, level: u8) -> Style {
        self.style(&format!("heading{}", level.clamp(1, 6)))
    }

    /// The `"selection"` style.
    #[must_use]
    pub fn selection_style(&self) -> Style {
        self.style("selection")
    }

    /// The built-in light theme: the dark theme's semantic/syntax names
    /// with darker foregrounds suited to a light terminal background.
    /// The `"selection"` style is inherited unchanged from [`Theme::dark`],
    /// matching how renderers already combine it with a reversed style.
    #[must_use]
    pub fn light() -> Self {
        let text = (64, 64, 64);
        let mut theme = Self::dark();
        theme.name = "light".to_owned();
        theme.default_style = Style::fg(text);
        let mut put = |name: &str, style: Style| {
            theme.styles.insert(name.to_owned(), style);
        };
        put("text", Style::fg(text));
        put(
            "heading1",
            Style {
                foreground: Some((32, 80, 180)),
                bold: true,
                ..Style::default()
            },
        );
        put(
            "heading2",
            Style {
                foreground: Some((32, 80, 180)),
                bold: true,
                ..Style::default()
            },
        );
        put(
            "heading3",
            Style {
                foreground: Some((30, 120, 70)),
                bold: true,
                ..Style::default()
            },
        );
        put(
            "heading4",
            Style {
                foreground: Some((30, 120, 70)),
                ..Style::default()
            },
        );
        put(
            "heading5",
            Style {
                foreground: Some((160, 110, 20)),
                ..Style::default()
            },
        );
        put(
            "heading6",
            Style {
                foreground: Some((160, 110, 20)),
                ..Style::default()
            },
        );
        put("code", Style::fg((30, 120, 70)));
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
                foreground: Some((110, 110, 110)),
                italic: true,
                ..Style::default()
            },
        );
        put("list_marker", Style::fg((32, 80, 180)));
        put("table", Style::fg(text));
        put(
            "link",
            Style {
                foreground: Some((32, 80, 180)),
                underline: true,
                ..Style::default()
            },
        );
        put(
            "footnote",
            Style {
                foreground: Some((130, 60, 190)),
                italic: true,
                ..Style::default()
            },
        );
        put(
            "table_header",
            Style {
                foreground: Some(text),
                bold: true,
                ..Style::default()
            },
        );
        put("task_checked", Style::fg((30, 120, 70)));
        put("task_unchecked", Style::fg((160, 110, 20)));
        put(
            "rule",
            Style {
                foreground: Some((140, 140, 140)),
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
        put(
            "keyword",
            Style {
                foreground: Some((130, 60, 190)),
                bold: true,
                ..Style::default()
            },
        );
        put("string", Style::fg((30, 130, 60)));
        put(
            "comment",
            Style {
                foreground: Some((110, 110, 110)),
                italic: true,
                dim: true,
                ..Style::default()
            },
        );
        put("number", Style::fg((190, 70, 140)));
        put("function", Style::fg((40, 90, 200)));
        put("type", Style::fg((170, 110, 20)));
        put("variable", Style::fg(text));
        put("operator", Style::fg((20, 140, 130)));
        put(
            "punctuation",
            Style {
                foreground: Some(text),
                dim: true,
                ..Style::default()
            },
        );
        put("constant", Style::fg((200, 110, 40)));
        put("plain", Style::fg(text));
        theme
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

    #[test]
    fn accessors_distinguish_missing_styles() {
        let theme = Theme::dark();
        assert_eq!(theme.get("code"), Some(theme.style("code")));
        assert_eq!(theme.get("no_such_style"), None);
        assert!(theme.has_style("selection"));
        assert!(!theme.has_style("no_such_style"));

        let names = theme.style_names();
        assert!(names.windows(2).all(|w| w[0] < w[1]), "sorted: {names:?}");
        assert!(names.contains(&"heading1") && names.contains(&"keyword"));

        assert_eq!(theme.selection_style(), theme.style("selection"));
        assert_eq!(theme.heading_style(1), theme.style("heading1"));
        assert_eq!(theme.heading_style(0), theme.style("heading1"));
        assert_eq!(theme.heading_style(9), theme.style("heading6"));
    }

    #[test]
    fn with_style_overrides_without_touching_the_original() {
        let custom = Style {
            foreground: Some((1, 2, 3)),
            underline: true,
            ..Style::default()
        };
        let theme = Theme::dark().with_style("text", custom);
        assert_eq!(theme.style("text"), custom);
        assert_eq!(
            Theme::dark().style("text").foreground,
            Some((205, 214, 244))
        );
    }

    #[test]
    fn wave3_rendering_styles_exist_in_both_themes() {
        let dark = Theme::dark();
        let light = Theme::light();
        // Exact style-name parity (light mirrors dark), including the
        // wave-3 rendering names.
        assert_eq!(dark.style_names(), light.style_names());
        for name in [
            "link",
            "footnote",
            "table_header",
            "task_checked",
            "task_unchecked",
        ] {
            assert!(dark.has_style(name), "dark missing {name}");
            assert!(light.has_style(name), "light missing {name}");
        }
        // Link is underlined in both themes; table headers are bold.
        assert!(dark.style("link").underline);
        assert!(light.style("link").underline);
        assert!(dark.style("table_header").bold);
        assert!(light.style("table_header").bold);
        assert_ne!(
            dark.style("task_checked").foreground,
            dark.style("task_unchecked").foreground
        );
        assert_ne!(
            light.style("task_checked").foreground,
            light.style("task_unchecked").foreground
        );
    }

    #[test]
    fn light_theme_covers_dark_names_with_dark_foregrounds_for_text() {
        let light = Theme::light();
        let dark = Theme::dark();
        assert_eq!(light.name(), "light");
        for name in dark.style_names() {
            assert!(light.has_style(name), "light theme missing {name}");
        }
        assert_eq!(light.style("text").foreground, Some((64, 64, 64)));
        assert!(light.heading_style(1).bold);
        assert_eq!(light.selection_style(), dark.selection_style());
    }

    #[test]
    fn style_names_sorted_unique_and_resolvable() {
        for theme in [Theme::dark(), Theme::light(), Theme::default()] {
            let names = theme.style_names();
            assert!(!names.is_empty(), "builtin themes define styles");
            // Strictly increasing implies both sorted and duplicate-free;
            // assert uniqueness explicitly so the invariant is named.
            let mut deduped = names.clone();
            deduped.dedup();
            assert_eq!(
                deduped.len(),
                names.len(),
                "no duplicate style names: {names:?}"
            );
            for window in names.windows(2) {
                assert!(window[0] < window[1], "sorted ascending: {names:?}");
            }
            // Every advertised name resolves through get()/style() and
            // agrees between the two accessors.
            for name in &names {
                assert!(theme.has_style(name), "{name}");
                assert_eq!(theme.get(name), Some(theme.style(name)), "{name}");
            }
            assert_eq!(theme.get("definitely_not_a_style"), None);
            assert!(!theme.has_style("definitely_not_a_style"));
            assert_eq!(theme.style("definitely_not_a_style"), theme.default_style());
        }
    }

    #[test]
    fn with_style_adds_and_overwrites_without_duplicates() {
        let base = Theme::dark();
        let before = base.style_names();
        let custom = Style {
            foreground: Some((9, 9, 9)),
            bold: true,
            ..Style::default()
        };
        // Adding a brand-new name: appears once, list stays sorted.
        let added = base.clone().with_style("brand_new", custom);
        assert!(added.has_style("brand_new"));
        assert_eq!(added.get("brand_new"), Some(custom));
        assert_eq!(added.style_names().len(), before.len() + 1);
        assert!(added.style_names().windows(2).all(|w| w[0] < w[1]));
        assert!(
            !base.has_style("brand_new"),
            "with_style consumes; the original is untouched"
        );
        // Overwriting an existing name changes the style, not the count.
        let overwritten = base.clone().with_style("text", custom);
        assert_eq!(overwritten.style_names(), before);
        assert_eq!(overwritten.style("text"), custom);
        assert_eq!(overwritten.get("text"), Some(custom));
        // Overwriting twice still yields a single entry.
        let twice = base
            .clone()
            .with_style(String::from("code"), custom)
            .with_style("code", Style::default());
        assert_eq!(twice.style_names().len(), before.len());
        assert_eq!(twice.style("code"), Style::default());
        assert_eq!(twice.get("code"), Some(Style::default()));
    }

    #[test]
    fn heading_style_clamps_all_out_of_range_levels() {
        for theme in [Theme::dark(), Theme::light()] {
            for level in 1_u8..=6 {
                assert_eq!(
                    theme.heading_style(level),
                    theme.style(&format!("heading{level}")),
                    "level {level}"
                );
            }
            assert_eq!(theme.heading_style(0), theme.style("heading1"));
            assert_eq!(theme.heading_style(7), theme.style("heading6"));
            assert_eq!(theme.heading_style(u8::MAX), theme.style("heading6"));
        }
    }

    #[test]
    fn style_default_is_plain() {
        let style = Style::default();
        assert_eq!(style.foreground, None);
        assert!(!style.bold && !style.italic && !style.dim && !style.underline && !style.reversed);
    }
}
