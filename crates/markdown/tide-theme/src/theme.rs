//! A named collection of [`Style`]s keyed by [`crate::style_name`].

use std::collections::HashMap;

use crate::style::{Attributes, Rgb, Style};
use crate::style_name as n;

/// A named collection of styles keyed by semantic style name.
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    name: String,
    styles: HashMap<String, Style>,
    fallback_style: Style,
}

/// Colour roles a built-in theme is assembled from. One entry table
/// (see [`build`]) serves both built-ins; the former `light()` copied
/// `dark()` then overwrote ~27 entries by hand.
struct Palette {
    text: Rgb,
    blue: Rgb,
    green: Rgb,
    yellow: Rgb,
    purple: Rgb,
    muted: Rgb,
    teal: Rgb,
    orange: Rgb,
    pink: Rgb,
    selection_fg: Rgb,
    selection_bg: Rgb,
}

fn fg(color: Rgb) -> Style {
    Style::fg(color)
}

fn fga(color: Rgb, attributes: Attributes) -> Style {
    Style::fg(color).with_attributes(attributes)
}

fn build(name: &str, p: &Palette) -> Theme {
    let bold = Attributes::BOLD;
    let italic = Attributes::ITALIC;
    let dim = Attributes::DIM;
    let entries: [(&str, Style); 27] = [
        (n::TEXT, fg(p.text)),
        (n::HEADING1, fga(p.blue, bold)),
        (n::HEADING2, fga(p.blue, bold)),
        (n::HEADING3, fga(p.green, bold)),
        (n::HEADING4, fg(p.green)),
        (n::HEADING5, fg(p.yellow)),
        (n::HEADING6, fg(p.yellow)),
        (n::CODE, fg(p.green)),
        (n::SOURCE, fga(p.text, dim)),
        (n::BLOCKQUOTE, fga(p.muted, italic)),
        (n::LIST_MARKER, fg(p.blue)),
        (n::TABLE, fg(p.text)),
        (n::TABLE_HEADER, fga(p.text, bold)),
        (n::LINK, fga(p.blue, Attributes::UNDERLINED)),
        (n::FOOTNOTE, fga(p.purple, italic)),
        (n::TASK_CHECKED, fg(p.green)),
        (n::TASK_UNCHECKED, fg(p.yellow)),
        (n::RULE, fg(p.muted)),
        (n::STATUS_BAR, fg(p.text)),
        (
            n::SELECTION,
            Style::new(
                Some(p.selection_fg),
                Some(p.selection_bg),
                Attributes::empty(),
            ),
        ),
        (n::KEYWORD, fga(p.purple, bold)),
        (n::STRING, fg(p.green)),
        (n::COMMENT, fga(p.muted, italic | dim)),
        (n::NUMBER, fg(p.pink)),
        (n::FUNCTION, fg(p.blue)),
        (n::TYPE, fg(p.yellow)),
        (n::VARIABLE, fg(p.text)),
    ];
    // NOTE: OPERATOR/PUNCTUATION/CONSTANT/PLAIN are inserted below by
    // extending the table conceptually — kept as separate inserts so
    // the array stays the *Markdown/UI* vocabulary and the syntax
    // tail is visibly the tide-syntax-api vocabulary.
    let mut styles: std::collections::HashMap<String, Style> = entries
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
    for &(name, style) in &[
        (n::OPERATOR, fg(p.teal)),
        (n::PUNCTUATION, fga(p.text, dim)),
        (n::CONSTANT, fg(p.orange)),
        (n::PLAIN, fg(p.text)),
    ] {
        styles.insert(name.to_owned(), style);
    }
    Theme {
        name: name.to_owned(),
        styles,
        fallback_style: fg(p.text),
    }
}

impl Theme {
    /// The built-in dark theme.
    #[must_use]
    pub fn dark() -> Self {
        build(
            "dark",
            &Palette {
                text: (205, 214, 244),
                blue: (137, 180, 250),
                green: (166, 227, 161),
                yellow: (249, 226, 175),
                purple: (203, 166, 247),
                muted: (108, 112, 134),
                teal: (148, 226, 213),
                orange: (250, 179, 135),
                pink: (245, 194, 231),
                // Explicit dark-on-light selection (was: dark fg +
                // REVERSED, i.e. a dark block with terminal-default
                // coloured text).
                selection_fg: (30, 30, 46),
                selection_bg: (137, 180, 250),
            },
        )
    }

    /// The built-in light theme: same semantic/syntax names, darker
    /// foregrounds, and its own light-on-dark selection (formerly it
    /// silently inherited the dark theme's selection style).
    #[must_use]
    pub fn light() -> Self {
        build(
            "light",
            &Palette {
                text: (64, 64, 64),
                blue: (32, 80, 180),
                green: (30, 120, 70),
                yellow: (160, 110, 20),
                purple: (130, 60, 190),
                muted: (110, 110, 110),
                teal: (20, 140, 130),
                orange: (200, 110, 40),
                pink: (190, 70, 140),
                selection_fg: (255, 255, 255),
                selection_bg: (32, 80, 180),
            },
        )
    }

    /// Theme name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Style for a semantic style name; unknown names yield the
    /// fallback style ([`Theme::get`] distinguishes missing names).
    #[must_use]
    pub fn style(&self, name: &str) -> Style {
        self.styles
            .get(name)
            .copied()
            .unwrap_or(self.fallback_style)
    }

    /// Style for `name`, if this theme defines one.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Style> {
        self.styles.get(name).copied()
    }

    /// Fallback style for unknown names.
    #[must_use]
    pub fn fallback_style(&self) -> Style {
        self.fallback_style
    }

    /// All semantic style names defined by this theme, sorted.
    #[must_use]
    pub fn style_names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.styles.keys().map(String::as_str).collect();
        names.sort_unstable();
        names
    }

    /// Returns this theme with `name` mapped to `style`.
    #[must_use]
    pub fn with_style(mut self, name: impl Into<String>, style: Style) -> Self {
        self.styles.insert(name.into(), style);
        self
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
    use crate::style_name as sn;

    #[test]
    fn builtin_styles_and_fallback() {
        let theme = Theme::dark();
        assert!(
            theme
                .style(sn::HEADING1)
                .attributes
                .contains(Attributes::BOLD)
        );
        assert_eq!(theme.style(sn::CODE).foreground, Some((166, 227, 161)));
        assert_eq!(theme.style("nope"), theme.fallback_style());
        assert_eq!(theme.get("no_such_style"), None);
        assert_eq!(theme.get(sn::CODE), Some(theme.style(sn::CODE)));
    }

    #[test]
    fn selection_is_explicit_background_not_reversed() {
        for theme in [Theme::dark(), Theme::light()] {
            let sel = theme.style(sn::SELECTION);
            assert!(sel.background.is_some(), "{sel:?}");
            assert!(sel.attributes.is_empty(), "{sel:?}");
        }
        assert_eq!(
            Theme::dark().style(sn::SELECTION).background,
            Some((137, 180, 250))
        );
        assert_ne!(
            Theme::dark().style(sn::SELECTION),
            Theme::light().style(sn::SELECTION),
            "light theme no longer inherits dark selection"
        );
    }

    #[test]
    fn syntax_token_styles() {
        let theme = Theme::dark();
        let text = (205, 214, 244);
        assert!(
            theme
                .style(sn::KEYWORD)
                .attributes
                .contains(Attributes::BOLD)
        );
        assert_eq!(theme.style(sn::KEYWORD).foreground, Some((203, 166, 247)));
        assert_eq!(theme.style(sn::STRING).foreground, Some((166, 227, 161)));
        let comment = theme.style(sn::COMMENT);
        assert!(
            comment
                .attributes
                .contains(Attributes::ITALIC | Attributes::DIM)
        );
        assert_eq!(theme.style(sn::NUMBER).foreground, Some((245, 194, 231)));
        assert_eq!(theme.style(sn::FUNCTION).foreground, Some((137, 180, 250)));
        assert_eq!(theme.style(sn::TYPE).foreground, Some((249, 226, 175)));
        assert_eq!(theme.style(sn::VARIABLE).foreground, Some(text));
        assert_eq!(theme.style(sn::PLAIN).foreground, Some(text));
        assert_eq!(theme.style(sn::OPERATOR).foreground, Some((148, 226, 213)));
        assert!(
            theme
                .style(sn::PUNCTUATION)
                .attributes
                .contains(Attributes::DIM)
        );
        assert_eq!(theme.style(sn::CONSTANT).foreground, Some((250, 179, 135)));
    }

    #[test]
    fn dark_light_name_parity_and_heading_names() {
        let dark = Theme::dark();
        let light = Theme::light();
        assert_eq!(dark.style_names(), light.style_names());
        assert_eq!(dark.style_names().len(), 31);
        assert!(
            dark.style(sn::LINK)
                .attributes
                .contains(Attributes::UNDERLINED)
        );
        assert!(
            light
                .style(sn::LINK)
                .attributes
                .contains(Attributes::UNDERLINED)
        );
        assert!(
            dark.style(sn::TABLE_HEADER)
                .attributes
                .contains(Attributes::BOLD)
        );
        assert_ne!(
            dark.style(sn::TASK_CHECKED).foreground,
            dark.style(sn::TASK_UNCHECKED).foreground
        );
        // heading() replaces heading_style(level): same clamp, no alloc.
        for (level, want) in [
            (0, sn::HEADING1),
            (1, sn::HEADING1),
            (6, sn::HEADING6),
            (9, sn::HEADING6),
            (u8::MAX, sn::HEADING6),
        ] {
            assert_eq!(sn::heading(level), want);
            assert_eq!(dark.style(sn::heading(level)), dark.style(want));
        }
        assert_eq!(light.style(sn::TEXT).foreground, Some((64, 64, 64)));
    }

    #[test]
    fn with_style_adds_and_overwrites() {
        let custom = Style::fg((1, 2, 3)).with_attributes(Attributes::UNDERLINED);
        let theme = Theme::dark().with_style(sn::TEXT, custom);
        assert_eq!(theme.style(sn::TEXT), custom);
        let added = Theme::dark().with_style("brand_new", custom);
        assert_eq!(added.style_names().len(), 32);
        assert!(added.style_names().windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn style_name_values_are_the_legacy_strings() {
        // Producers outside this crate still emit these literals;
        // the constants must not change spelling in wave 1.
        assert_eq!(sn::HEADING1, "heading1");
        assert_eq!(sn::STATUS_BAR, "statusbar");
        assert_eq!(sn::SELECTION, "selection");
        assert_eq!(sn::TABLE_HEADER, "table_header");
        assert_eq!(sn::HEADINGS.len(), 6);
        assert_eq!(sn::SYNTAX.len(), 11);
    }

    #[test]
    fn syntax_names_cover_tide_syntax_api_vocabulary() {
        // Parity guard against drift between this crate's syntax
        // keys and tide-syntax-api's stable names (dev-dependency).
        for theme in [Theme::dark(), Theme::light()] {
            for name in tide_syntax_api::style::ALL {
                assert!(
                    theme.get(name).is_some(),
                    "{name} missing from {}",
                    theme.name()
                );
            }
        }
        assert_eq!(sn::SYNTAX, tide_syntax_api::style::ALL);
    }
}
