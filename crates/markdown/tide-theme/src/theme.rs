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
    red: Rgb,
    code_bg: Rgb,
    image_backdrop: Rgb,
    search_match_bg: Rgb,
    search_current_bg: Rgb,
    search_fg: Rgb,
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
    let entries: [(&str, Style); 74] = [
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
        // Document / UI vocabulary beyond the original 27 entries
        // (guide §5.1 token set, landed together here): colours are
        // reused palette roles so both built-ins stay harmonious.
        (n::EMPHASIS, fga(p.text, italic)),
        (n::STRONG, fga(p.text, bold)),
        (n::STRIKETHROUGH, fga(p.text, Attributes::STRIKETHROUGH)),
        (n::INLINE_CODE, fg(p.purple).with_background(p.code_bg)),
        (n::IMAGE, fga(p.purple, italic | Attributes::UNDERLINED)),
        // Partial-alpha image edges blend over this colour: an
        // approximation of the (unknown) terminal background — the
        // same bases the contrast tests assume. Carried in both
        // fg and bg so either read finds it.
        (
            n::IMAGE_BACKDROP,
            Style::new(
                Some(p.image_backdrop),
                Some(p.image_backdrop),
                Attributes::empty(),
            ),
        ),
        (n::QUOTE_BAR, fga(p.purple, bold)),
        (n::ALERT_NOTE, fga(p.blue, bold)),
        (n::ALERT_TIP, fga(p.green, bold)),
        (n::ALERT_IMPORTANT, fga(p.purple, bold)),
        (n::ALERT_WARNING, fga(p.yellow, bold)),
        (n::ALERT_CAUTION, fga(p.red, bold)),
        (n::CODE_BORDER, fg(p.muted)),
        (n::CODE_BG, fg(p.text).with_background(p.code_bg)),
        (n::CODE_LANG, fga(p.muted, italic)),
        (n::TABLE_BORDER, fg(p.muted)),
        (n::DETAILS_SUMMARY, fga(p.text, bold)),
        (n::DETAILS_BORDER, fg(p.muted)),
        (n::KBD, fga(p.blue, bold).with_background(p.code_bg)),
        (n::UNDERLINE, fga(p.text, Attributes::UNDERLINED)),
        (n::PANE_BORDER, fg(p.muted)),
        (n::PANE_BORDER_ACTIVE, fga(p.blue, bold)),
        (n::MODE_NORMAL, fga(p.blue, bold)),
        (n::MODE_INSERT, fga(p.green, bold)),
        (
            n::SEARCH_MATCH,
            Style::new(
                Some(p.search_fg),
                Some(p.search_match_bg),
                Attributes::empty(),
            ),
        ),
        (
            n::SEARCH_CURRENT,
            Style::new(Some(p.search_fg), Some(p.search_current_bg), bold),
        ),
        (n::EXPLORER_HEADER, fga(p.text, bold)),
        (n::EXPLORER_DIR, fga(p.blue, bold)),
        (n::EXPLORER_ACTIVE_FILE, fga(p.purple, bold)),
        (n::EXPLORER_MODIFIED, fga(p.yellow, bold)),
        (n::EXPLORER_GUIDE, fga(p.muted, dim)),
        (n::EXPLORER_HOVER, fg(p.text).with_background(p.code_bg)),
        // The explorer/viewer divider is deliberately quieter than a
        // solid bright rule: a dim, muted hairline when unfocused and a
        // plain muted tone (no bold, no accent colour) when focused.
        (n::EXPLORER_DIVIDER, fga(p.code_bg, dim)),
        (n::EXPLORER_DIVIDER_FOCUSED, fg(p.muted)),
        (n::LINE_NUMBER, fga(p.muted, dim)),
        (n::ICON_RUST, fg(p.orange)),
        (n::ICON_MARKDOWN, fg(p.blue)),
        (n::ICON_CODE, fg(p.green)),
        (n::ICON_CONFIG, fg(p.yellow)),
        (n::ICON_GIT, fg(p.red)),
        (n::ICON_IMAGE, fg(p.pink)),
        (n::ICON_DOC, fg(p.teal)),
        (n::ICON_DEFAULT, fg(p.muted)),
        (n::EMPTY_TITLE, fga(p.blue, bold)),
        (n::EMPTY_TAGLINE, fga(p.muted, italic)),
        (n::EMPTY_KEY, fga(p.blue, bold)),
        (n::EMPTY_HINT, fg(p.muted)),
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

/// One 8-bit sRGB channel linearized (WCAG 2.x relative-luminance
/// definition): at or below the `0.04045` knee the transfer is the
/// linear segment, above it the `2.4` gamma segment.
fn linearize_channel(c: u8) -> f64 {
    let s = f64::from(c) / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG relative luminance of an sRGB colour, in `0.0..=1.0`
/// (0 for black, 1 for white): the Rec. 709 weighted sum of the
/// linearized channels.
fn wcag_relative_luminance((r, g, b): Rgb) -> f64 {
    0.2126 * linearize_channel(r) + 0.7152 * linearize_channel(g) + 0.0722 * linearize_channel(b)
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
                // Lightened from (108, 112, 134): that value is only
                // ~3.4:1 on the dark base (30, 30, 46), below the
                // 4.5:1 text-token contrast floor (see tests).
                muted: (140, 145, 170),
                teal: (148, 226, 213),
                orange: (250, 179, 135),
                pink: (245, 194, 231),
                red: (243, 139, 168),
                code_bg: (49, 50, 68),
                // Dark terminal base ((30, 30, 46) is also the
                // assumed dark background in the contrast tests).
                image_backdrop: (30, 30, 46),
                search_match_bg: (249, 226, 175),
                search_current_bg: (250, 179, 135),
                search_fg: (30, 30, 46),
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
                // Darkened from (160, 110, 20): that value is only
                // ~4.4:1 on white, below the 4.5:1 text-token floor.
                yellow: (150, 100, 15),
                purple: (130, 60, 190),
                muted: (110, 110, 110),
                teal: (20, 140, 130),
                orange: (200, 110, 40),
                pink: (190, 70, 140),
                red: (190, 40, 50),
                code_bg: (242, 242, 242),
                // Light terminal base: white (see contrast tests).
                image_backdrop: (255, 255, 255),
                search_match_bg: (251, 231, 170),
                search_current_bg: (250, 195, 150),
                search_fg: (64, 64, 64),
                selection_fg: (255, 255, 255),
                selection_bg: (32, 80, 180),
            },
        )
    }

    /// The built-in theme for a configuration name, if one exists.
    ///
    /// The comparison trims surrounding whitespace and folds ASCII
    /// case, mirroring the composition root's theme selection
    /// (`tide-bootstrap`'s `theme_for_config`): `"light"` selects
    /// [`Theme::light`]; `"dark"` and `"default"` select
    /// [`Theme::dark`]. Every other name — including the empty
    /// string — is unknown and yields `None`; callers fall back to
    /// the dark default, exactly as the renderer does for names no
    /// built-in claims. (No custom theme-file loading exists today:
    /// a name that is not a built-in has no theme behind it.)
    #[must_use]
    pub fn by_name(name: &str) -> Option<Theme> {
        let name = name.trim();
        if name.eq_ignore_ascii_case("light") {
            Some(Self::light())
        } else if name.eq_ignore_ascii_case("dark") || name.eq_ignore_ascii_case("default") {
            Some(Self::dark())
        } else {
            None
        }
    }

    /// Whether this is a light theme, derived from the luminance of
    /// the theme's editor background colour.
    ///
    /// The renderer paints no editor background of its own (cells
    /// reset to the terminal default), so the background a theme
    /// declares for the editor surface is the [`n::IMAGE_BACKDROP`]
    /// token: both built-ins set it to their assumed editor base
    /// (dark `(30, 30, 46)`, light white — the same bases the
    /// contrast tests use), carried in the style's background with
    /// the foreground as fallback, which is exactly the order the
    /// renderer reads it in. A theme defining no such colour is
    /// dark (the renderer likewise falls back to black there).
    ///
    /// Classification: the background is light when its WCAG
    /// relative luminance sits past the contrast midpoint between
    /// black and white — the luminance `L*` whose contrast ratio
    /// against black equals its ratio against white,
    /// `(L* + 0.05) / 0.05 = 1.05 / (L* + 0.05)`, i.e.
    /// `sqrt(0.0525) - 0.05 ≈ 0.179`. A background at the midpoint
    /// is equidistant (in contrast terms) from both poles, so this
    /// threshold is the least surprising split: near-white
    /// backgrounds classify light, near-black dark, and mid greys
    /// fall out by the same rule rather than by a magic `0.5`
    /// luminance cut (which would call most mid greys dark).
    #[must_use]
    pub fn is_light(&self) -> bool {
        let Some(background) = self
            .get(n::IMAGE_BACKDROP)
            .and_then(|style| style.background.or(style.foreground))
        else {
            return false;
        };
        let midpoint = 0.0525_f64.sqrt() - 0.05;
        wcag_relative_luminance(background) > midpoint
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
    fn image_backdrop_approximates_terminal_background_in_both_themes() {
        // Dark: the assumed dark terminal base (30, 30, 46). Light:
        // white. The colour is carried in fg and bg so renderers may
        // read either (they prefer bg).
        for (theme, want) in [
            (Theme::dark(), (30, 30, 46)),
            (Theme::light(), (255, 255, 255)),
        ] {
            let style = theme.style(sn::IMAGE_BACKDROP);
            assert_eq!(style.background, Some(want), "{}", theme.name());
            assert_eq!(style.foreground, Some(want), "{}", theme.name());
            assert!(style.attributes.is_empty(), "{}", theme.name());
            assert_eq!(
                theme.get(sn::IMAGE_BACKDROP),
                Some(style),
                "{}",
                theme.name()
            );
        }
        assert_ne!(
            Theme::dark().style(sn::IMAGE_BACKDROP),
            Theme::light().style(sn::IMAGE_BACKDROP)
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
        // Set equality against the full expected vocabulary:
        // 20 original UI tokens + 39 guide §5.1 tokens (the Phase 3
        // `UNDERLINE` token joins the earlier 38) + 11 syntax
        // tokens + 2 Phase 5 explorer-divider tokens + the plain-text
        // line-number token + the `image_backdrop` token + the four
        // empty-state tokens = 78 names in each built-in.
        let mut expected: Vec<&str> = vec![
            sn::TEXT,
            sn::HEADING1,
            sn::HEADING2,
            sn::HEADING3,
            sn::HEADING4,
            sn::HEADING5,
            sn::HEADING6,
            sn::CODE,
            sn::SOURCE,
            sn::BLOCKQUOTE,
            sn::LIST_MARKER,
            sn::TABLE,
            sn::TABLE_HEADER,
            sn::LINK,
            sn::FOOTNOTE,
            sn::TASK_CHECKED,
            sn::TASK_UNCHECKED,
            sn::RULE,
            sn::STATUS_BAR,
            sn::SELECTION,
            sn::EMPHASIS,
            sn::STRONG,
            sn::STRIKETHROUGH,
            sn::INLINE_CODE,
            sn::IMAGE,
            sn::IMAGE_BACKDROP,
            sn::QUOTE_BAR,
            sn::ALERT_NOTE,
            sn::ALERT_TIP,
            sn::ALERT_IMPORTANT,
            sn::ALERT_WARNING,
            sn::ALERT_CAUTION,
            sn::CODE_BORDER,
            sn::CODE_BG,
            sn::CODE_LANG,
            sn::TABLE_BORDER,
            sn::DETAILS_SUMMARY,
            sn::DETAILS_BORDER,
            sn::KBD,
            sn::UNDERLINE,
            sn::PANE_BORDER,
            sn::PANE_BORDER_ACTIVE,
            sn::MODE_NORMAL,
            sn::MODE_INSERT,
            sn::SEARCH_MATCH,
            sn::SEARCH_CURRENT,
            sn::EXPLORER_HEADER,
            sn::EXPLORER_DIR,
            sn::EXPLORER_ACTIVE_FILE,
            sn::EXPLORER_MODIFIED,
            sn::EXPLORER_GUIDE,
            sn::EXPLORER_HOVER,
            sn::EXPLORER_DIVIDER,
            sn::EXPLORER_DIVIDER_FOCUSED,
            sn::LINE_NUMBER,
            sn::ICON_RUST,
            sn::ICON_MARKDOWN,
            sn::ICON_CODE,
            sn::ICON_CONFIG,
            sn::ICON_GIT,
            sn::ICON_IMAGE,
            sn::ICON_DOC,
            sn::ICON_DEFAULT,
            sn::EMPTY_TITLE,
            sn::EMPTY_TAGLINE,
            sn::EMPTY_KEY,
            sn::EMPTY_HINT,
        ];
        expected.extend(sn::SYNTAX.iter().copied());
        expected.sort_unstable();
        assert_eq!(expected.len(), 78);
        assert_eq!(dark.style_names(), expected);
        assert_eq!(dark.style_names().len(), 78);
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
        // UNDERLINE mirrors LINK's treatment: text fg + UNDERLINED.
        for theme in [&dark, &light] {
            let underline = theme.style(sn::UNDERLINE);
            assert!(
                underline.attributes.contains(Attributes::UNDERLINED),
                "{} UNDERLINE: {underline:?}",
                theme.name()
            );
            assert_eq!(
                underline.foreground,
                theme.style(sn::TEXT).foreground,
                "{} UNDERLINE takes the text foreground",
                theme.name()
            );
        }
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
        assert_eq!(added.style_names().len(), 79);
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
        // Guide §5.1 additions follow the same snake_case convention.
        assert_eq!(sn::EMPHASIS, "emphasis");
        assert_eq!(sn::INLINE_CODE, "inline_code");
        assert_eq!(sn::MODE_NORMAL, "mode_normal");
        assert_eq!(sn::MODE_INSERT, "mode_insert");
        assert_eq!(sn::EXPLORER_ACTIVE_FILE, "explorer_active_file");
        assert_eq!(sn::ICON_RUST, "icon_rust");
        assert_eq!(sn::ALERT_CAUTION, "alert_caution");
        assert_eq!(sn::UNDERLINE, "underline");
        assert_eq!(sn::KBD, "kbd");
        assert_eq!(sn::IMAGE_BACKDROP, "image_backdrop");
        assert_eq!(sn::EMPTY_TITLE, "empty_title");
        assert_eq!(sn::EMPTY_TAGLINE, "empty_tagline");
        assert_eq!(sn::EMPTY_KEY, "empty_key");
        assert_eq!(sn::EMPTY_HINT, "empty_hint");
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

    #[test]
    fn guide_tokens_carry_intended_semantics() {
        for theme in [Theme::dark(), Theme::light()] {
            let label = theme.name();
            assert!(
                theme
                    .style(sn::EMPHASIS)
                    .attributes
                    .contains(Attributes::ITALIC),
                "{label} EMPHASIS"
            );
            assert!(
                theme
                    .style(sn::STRONG)
                    .attributes
                    .contains(Attributes::BOLD),
                "{label} STRONG"
            );
            assert!(
                theme
                    .style(sn::STRIKETHROUGH)
                    .attributes
                    .contains(Attributes::STRIKETHROUGH),
                "{label} STRIKETHROUGH"
            );
            let inline_code = theme.style(sn::INLINE_CODE);
            assert!(inline_code.background.is_some(), "{label} INLINE_CODE bg");
            assert_ne!(
                inline_code.foreground,
                theme.style(sn::CODE).foreground,
                "{label} INLINE_CODE fg distinct from CODE"
            );
            for alert in [
                sn::ALERT_NOTE,
                sn::ALERT_TIP,
                sn::ALERT_IMPORTANT,
                sn::ALERT_WARNING,
                sn::ALERT_CAUTION,
            ] {
                assert!(
                    theme.style(alert).attributes.contains(Attributes::BOLD),
                    "{label} {alert} bold"
                );
            }
            assert!(
                theme.style(sn::CODE_BG).background.is_some(),
                "{label} CODE_BG"
            );
            assert_ne!(
                theme.style(sn::MODE_NORMAL).foreground,
                theme.style(sn::MODE_INSERT).foreground,
                "{label} MODE_NORMAL vs MODE_INSERT accents"
            );
            let search_match = theme.style(sn::SEARCH_MATCH);
            let search_current = theme.style(sn::SEARCH_CURRENT);
            assert!(
                search_current.attributes.contains(Attributes::BOLD),
                "{label} SEARCH_CURRENT bold"
            );
            assert_ne!(
                search_current.background, search_match.background,
                "{label} SEARCH_CURRENT stronger than SEARCH_MATCH"
            );
            assert!(
                theme
                    .style(sn::EXPLORER_ACTIVE_FILE)
                    .attributes
                    .contains(Attributes::BOLD),
                "{label} EXPLORER_ACTIVE_FILE bold accent"
            );
        }
    }

    fn linear_channel(c: u8) -> f64 {
        let s = f64::from(c) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }

    fn relative_luminance((r, g, b): Rgb) -> f64 {
        0.2126 * linear_channel(r) + 0.7152 * linear_channel(g) + 0.0722 * linear_channel(b)
    }

    fn contrast_ratio(a: Rgb, b: Rgb) -> f64 {
        let (la, lb) = (relative_luminance(a), relative_luminance(b));
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn builtin_themes_classify_by_name_and_luminance() {
        assert!(Theme::light().is_light(), "light builtin is light");
        assert!(!Theme::dark().is_light(), "dark builtin is dark");
        assert!(!Theme::default().is_light(), "default theme is dark");
    }

    #[test]
    fn by_name_resolves_builtins_with_folding_and_rejects_unknown() {
        for name in ["light", "Light", "LIGHT", " light "] {
            assert_eq!(
                Theme::by_name(name).map(|t| t.name().to_owned()),
                Some("light".to_owned()),
                "{name:?}"
            );
        }
        for name in ["dark", "Dark", "DARK", " dark ", "default", "Default"] {
            assert_eq!(
                Theme::by_name(name).map(|t| t.name().to_owned()),
                Some("dark".to_owned()),
                "{name:?}"
            );
        }
        for name in ["", "   ", "solarized-dark", "no-such-theme"] {
            assert!(Theme::by_name(name).is_none(), "{name:?}");
        }
    }

    fn theme_with_backdrop(color: Rgb) -> Theme {
        Theme::dark().with_style(
            sn::IMAGE_BACKDROP,
            Style::new(Some(color), Some(color), Attributes::empty()),
        )
    }

    #[test]
    fn is_light_thresholds_on_editor_background_luminance() {
        assert!(theme_with_backdrop((255, 255, 255)).is_light(), "white");
        assert!(!theme_with_backdrop((0, 0, 0)).is_light(), "black");
        // Mid grey 128: relative luminance ≈ 0.216, past the
        // contrast midpoint (≈ 0.179) — light by the documented rule.
        assert!(theme_with_backdrop((128, 128, 128)).is_light(), "grey 128");
        // Grey 90: relative luminance ≈ 0.102, below the midpoint — dark.
        assert!(!theme_with_backdrop((90, 90, 90)).is_light(), "grey 90");
    }

    #[test]
    fn is_light_reads_foreground_fallback_and_missing_token_is_dark() {
        // Foreground-only backdrop token: the renderer prefers the
        // background and falls back to the foreground; mirror it.
        let fg_only = Theme::dark().with_style(sn::IMAGE_BACKDROP, Style::fg((255, 255, 255)));
        assert!(fg_only.is_light(), "fg-only white backdrop");
        // Token present but colourless -> dark.
        let colourless = Theme::dark().with_style(sn::IMAGE_BACKDROP, Style::plain());
        assert!(!colourless.is_light(), "colourless backdrop");
        // No backdrop token at all -> dark (documented fallback).
        let bare = Theme {
            name: "bare".to_owned(),
            styles: HashMap::new(),
            fallback_style: Style::plain(),
        };
        assert!(!bare.is_light(), "missing backdrop token");
    }

    #[test]
    fn text_tokens_meet_wcag_aa_contrast_on_effective_background() {
        // Effective background: a style's own background when set,
        // otherwise the assumed terminal background for the built-in
        // (dark base (30, 30, 46) — also the dark selection
        // foreground — and white for light). Threshold is WCAG AA
        // normal-text 4.5:1; colours that failed it were adjusted
        // (dark muted, light yellow), never the threshold.
        let cases: [(Theme, Rgb); 2] = [
            (Theme::dark(), (30, 30, 46)),
            (Theme::light(), (255, 255, 255)),
        ];
        let tokens = [
            sn::TEXT,
            sn::HEADING1,
            sn::HEADING2,
            sn::HEADING3,
            sn::HEADING4,
            sn::HEADING5,
            sn::HEADING6,
            sn::BLOCKQUOTE,
            sn::LINK,
            sn::EMPHASIS,
            sn::STRONG,
            sn::INLINE_CODE,
            sn::CODE,
        ];
        for (theme, theme_bg) in &cases {
            for token in tokens {
                let style = theme.style(token);
                let foreground = style
                    .foreground
                    .unwrap_or_else(|| panic!("{token} has no foreground in {}", theme.name()));
                let effective_bg = style.background.unwrap_or(*theme_bg);
                let ratio = contrast_ratio(foreground, effective_bg);
                assert!(
                    ratio >= 4.5,
                    "{} token {token}: fg {foreground:?} on bg {effective_bg:?} \
                     is only {ratio:.2}:1 (< 4.5:1)",
                    theme.name()
                );
            }
        }
    }
}
