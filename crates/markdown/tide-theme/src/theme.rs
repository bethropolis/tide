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

/// Colour roles the single built-in theme is assembled from. One
/// entry table (see [`build`]) serves it.
struct Palette {
    text: Rgb,
    // "Soft Ink / Purple" accent roles (visual-refresh plan §B):
    // `accent` is the primary purple replacing blue for links,
    // markers and active chrome; `accent2` is the stronger/deeper
    // violet reserved for H1. `border` is the dedicated hairline
    // colour, `secondary` the readable stepped-down text tier
    // (headings H5/H6, checked tasks), and `sidebar_bg` the
    // sidebar/status/overlay surface fill: the `sidebar_bg` and
    // `surface` style names both resolve to it this wave.
    accent: Rgb,
    accent2: Rgb,
    border: Rgb,
    secondary: Rgb,
    sidebar_bg: Rgb,
    // Explorer hover wash: the midpoint of `sidebar_bg` and
    // `selection_bg` per theme, so a hovered (non-selected) row
    // is visibly at rest between the sidebar surface and the
    // selected row instead of aliasing the selection colour
    // (which made hover and selected indistinguishable).
    hover_bg: Rgb,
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
    let entries: [(&str, Style); 87] = [
        (n::TEXT, fg(p.text)),
        // Heading ladder (plan §B): H1 strong violet bold, H2 accent
        // bold, H3 the lighter/desaturated purple tier at regular
        // weight, H4 body text bold, H5 secondary bold, H6 secondary
        // dimmed. H6 uses `secondary` + DIM rather than the brief's
        // decorative `muted` (#6C7086, ~3.4:1 on the dark base) so
        // headings keep the 4.5:1 floor (see contrast tests).
        (n::HEADING1, fga(p.accent2, bold)),
        (n::HEADING2, fga(p.accent, bold)),
        (n::HEADING3, fg(p.purple)),
        (n::HEADING4, fga(p.text, bold)),
        (n::HEADING5, fga(p.secondary, bold)),
        (n::HEADING6, fga(p.secondary, dim)),
        (n::CODE, fg(p.green)),
        (n::SOURCE, fga(p.text, dim)),
        (n::BLOCKQUOTE, fga(p.muted, italic)),
        (n::LIST_MARKER, fg(p.accent)),
        // Per-depth unordered-list marker ladder: layout emits
        // these for unordered bullets (plain `list_marker` stays
        // accent for ordered prefixes): depth 1 accent, depth 2 the
        // lighter-purple tier, depth >=3 the readable secondary
        // tier (clamped).
        (n::LIST_MARKER_1, fg(p.accent)),
        (n::LIST_MARKER_2, fg(p.purple)),
        (n::LIST_MARKER_3, fg(p.secondary)),
        (n::TABLE, fg(p.text)),
        (n::TABLE_HEADER, fga(p.text, bold)),
        (n::LINK, fga(p.accent, Attributes::UNDERLINED)),
        (n::FOOTNOTE, fga(p.purple, italic)),
        // Checked tasks recede to the readable secondary tier;
        // unchecked tasks take the purple accent.
        (n::TASK_CHECKED, fg(p.secondary)),
        (n::TASK_UNCHECKED, fg(p.accent)),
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
        // Status-line segments + overlay surface vocabulary
        // (Wave-2 F consumes these): the file segment mirrors the
        // status bar text, the `[+]` marker takes the accent bold
        // (mirroring MODE_NORMAL), the position segment recedes
        // to the readable secondary tier, and transient messages
        // reuse the syntax green/yellow/red semantic roles.
        (n::STATUS_FILE, fg(p.text)),
        (n::STATUS_MODIFIED, fga(p.accent, bold)),
        (n::STATUS_POSITION, fg(p.secondary)),
        (n::STATUS_MSG_OK, fg(p.green)),
        (n::STATUS_MSG_WARN, fg(p.yellow)),
        (n::STATUS_MSG_ERR, fg(p.red)),
        // Selected row in overlay/sidebar lists: mirrors
        // SELECTION (text-coloured foreground — `selection_fg`
        // equals `text` in the built-in — on the soft violet
        // selection wash).
        (
            n::SELECTION_ROW,
            Style::new(
                Some(p.selection_fg),
                Some(p.selection_bg),
                Attributes::empty(),
            ),
        ),
        // Surface fills: `sidebar_bg` and `surface` share the
        // palette's sidebar surface field this wave — sidebar,
        // status and overlay surfaces use one fill until a
        // dedicated surface field is justified. The text
        // foreground rides along (mirroring CODE_BG) so a cell
        // painted with the style stays readable.
        (n::SURFACE, fg(p.text).with_background(p.sidebar_bg)),
        (n::SIDEBAR_BG, fg(p.text).with_background(p.sidebar_bg)),
        (n::OVERLAY_BORDER, fg(p.border)),
        (n::KEYWORD, fga(p.purple, bold)),
        (n::STRING, fg(p.green)),
        (n::COMMENT, fga(p.muted, italic | dim)),
        (n::NUMBER, fg(p.pink)),
        (n::FUNCTION, fg(p.blue)),
        (n::TYPE, fg(p.yellow)),
        (n::VARIABLE, fg(p.text)),
        // Document / UI vocabulary beyond the original 27 entries
        // (guide §5.1 token set, landed together here): colours are
        // reused palette roles so the built-in stays harmonious.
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
        (n::CODE_BORDER, fg(p.border)),
        (n::CODE_BG, fg(p.text).with_background(p.code_bg)),
        (n::CODE_LANG, fga(p.muted, italic)),
        (n::TABLE_BORDER, fg(p.border)),
        (n::DETAILS_SUMMARY, fga(p.text, bold)),
        (n::DETAILS_BORDER, fg(p.border)),
        (n::KBD, fga(p.accent, bold).with_background(p.code_bg)),
        (n::UNDERLINE, fga(p.text, Attributes::UNDERLINED)),
        (n::PANE_BORDER, fg(p.border)),
        (n::PANE_BORDER_ACTIVE, fga(p.accent, bold)),
        (n::MODE_NORMAL, fga(p.accent, bold)),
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
        (n::EXPLORER_DIR, fga(p.accent, bold)),
        (n::EXPLORER_ACTIVE_FILE, fga(p.purple, bold)),
        (n::EXPLORER_MODIFIED, fga(p.yellow, bold)),
        (n::EXPLORER_GUIDE, fga(p.muted, dim)),
        // Subtle accent-tinted hover wash: `hover_bg`, the
        // midpoint of the sidebar surface and the selection
        // wash, deliberately distinct from `selection_bg` /
        // `selection_row` so hover never aliases the selected
        // row. There is no separate `explorer_selected` token
        // in this wave (selected rows use `selection_row`).
        (n::EXPLORER_HOVER, fg(p.text).with_background(p.hover_bg)),
        // The explorer/viewer divider is deliberately quieter than a
        // solid bright rule: a dim, muted hairline when unfocused and a
        // plain muted tone (no bold, no accent colour) when focused.
        (n::EXPLORER_DIVIDER, fga(p.code_bg, dim)),
        (n::EXPLORER_DIVIDER_FOCUSED, fg(p.border)),
        (n::LINE_NUMBER, fga(p.muted, dim)),
        (n::ICON_RUST, fg(p.orange)),
        (n::ICON_MARKDOWN, fg(p.blue)),
        (n::ICON_CODE, fg(p.green)),
        (n::ICON_CONFIG, fg(p.yellow)),
        (n::ICON_GIT, fg(p.red)),
        (n::ICON_IMAGE, fg(p.pink)),
        (n::ICON_DOC, fg(p.teal)),
        (n::ICON_DEFAULT, fg(p.muted)),
        (n::EMPTY_TITLE, fga(p.accent, bold)),
        (n::EMPTY_TAGLINE, fga(p.muted, italic)),
        (n::EMPTY_KEY, fga(p.accent, bold)),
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
                // "Soft Ink / Purple" dark accents: primary accent
                // #B4A0F5, stronger H1 violet #9D7BEB, hairline
                // border #45435F, readable secondary tier #A6ADC8,
                // and the sidebar surface #181825.
                accent: (180, 160, 245),
                accent2: (157, 123, 235),
                border: (69, 67, 95),
                secondary: (166, 173, 200),
                sidebar_bg: (24, 24, 37),
                // #28243C: midpoint of sidebar_bg (24, 24, 37)
                // and selection_bg (57, 48, 83).
                hover_bg: (40, 36, 60),
                // Blue survives only for syntax `function`, the
                // info alert and the Markdown file icon; the hue
                // is desaturated toward grey-blue (#96B6EB).
                blue: (150, 182, 235),
                // Syntax hues are desaturated ~25% toward their
                // channel mean (kept bright enough for >= 4.5:1 on
                // the dark base and on `code_bg`).
                green: (170, 216, 166),
                yellow: (241, 224, 182),
                // Lighter lavender aligned to the accent family
                // (keyword, footnote, quote bar, inline code, image,
                // active explorer file, and the H3 tier).
                purple: (205, 185, 245),
                // Brief muted #6C7086 by decision (plan Open
                // decision 2 / bridge §4): only ~3.4:1 on the dark
                // base, so the contrast tests exempt the
                // muted/decorative tokens that use it (comment,
                // line_number, explorer_guide, rule, borders);
                // readable text uses `text`/`secondary` instead.
                muted: (108, 112, 134),
                teal: (160, 219, 208),
                orange: (235, 182, 147),
                pink: (240, 201, 228),
                red: (228, 150, 174),
                code_bg: (36, 34, 54),
                // Dark terminal base ((30, 30, 46) is also the
                // assumed dark background in the contrast tests).
                image_backdrop: (30, 30, 46),
                search_match_bg: (241, 224, 182),
                search_current_bg: (235, 182, 147),
                search_fg: (30, 30, 46),
                // Soft violet selection: text-coloured foreground
                // on #393053 (was: dark fg on loud blue).
                selection_fg: (205, 214, 244),
                selection_bg: (57, 48, 83),
            },
        )
    }

    /// The built-in theme for a configuration name, if one exists.
    ///
    /// There is exactly one built-in theme: [`Theme::dark`]. The
    /// comparison trims surrounding whitespace and folds ASCII
    /// case, mirroring the composition root's theme selection
    /// (`tide-bootstrap`'s `theme_for_config`): `"dark"` and
    /// `"default"` select [`Theme::dark`]. Every other name —
    /// including `"light"` (in any casing/whitespace) and the empty
    /// string — is unknown and yields `None`; callers fall back to
    /// the dark default, exactly as they do for any other
    /// unrecognised name. (No custom theme-file loading exists
    /// today: a name that is not a built-in has no theme behind it.)
    #[must_use]
    pub fn by_name(name: &str) -> Option<Theme> {
        let name = name.trim();
        if name.eq_ignore_ascii_case("dark") || name.eq_ignore_ascii_case("default") {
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
    /// token: the built-in dark theme sets it to its assumed editor
    /// base `(30, 30, 46)` (the same base the contrast tests use),
    /// carried in the style's background with the foreground as
    /// fallback, which is exactly the order the renderer reads it
    /// in. A theme defining no such colour is dark (the renderer
    /// likewise falls back to black there). Constructed/custom
    /// themes can still classify light or dark by this rule.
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
        assert_eq!(theme.style(sn::CODE).foreground, Some((170, 216, 166)));
        assert_eq!(theme.style("nope"), theme.fallback_style());
        assert_eq!(theme.get("no_such_style"), None);
        assert_eq!(theme.get(sn::CODE), Some(theme.style(sn::CODE)));
    }

    #[test]
    fn selection_is_explicit_background_not_reversed() {
        let theme = Theme::dark();
        let sel = theme.style(sn::SELECTION);
        assert!(sel.background.is_some(), "{sel:?}");
        assert!(sel.attributes.is_empty(), "{sel:?}");
        assert_eq!(sel.background, Some((57, 48, 83)));
        assert_eq!(
            sel.foreground,
            Some((205, 214, 244)),
            "dark selection text is the text colour on the soft violet wash"
        );
    }

    #[test]
    fn image_backdrop_approximates_terminal_background() {
        // The assumed dark terminal base (30, 30, 46). The colour
        // is carried in fg and bg so renderers may read either
        // (they prefer bg).
        let theme = Theme::dark();
        let want = (30, 30, 46);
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
        assert_eq!(theme.style(sn::KEYWORD).foreground, Some((205, 185, 245)));
        assert_eq!(theme.style(sn::STRING).foreground, Some((170, 216, 166)));
        let comment = theme.style(sn::COMMENT);
        assert!(
            comment
                .attributes
                .contains(Attributes::ITALIC | Attributes::DIM)
        );
        assert_eq!(theme.style(sn::NUMBER).foreground, Some((240, 201, 228)));
        assert_eq!(theme.style(sn::FUNCTION).foreground, Some((150, 182, 235)));
        assert_eq!(theme.style(sn::TYPE).foreground, Some((241, 224, 182)));
        assert_eq!(theme.style(sn::VARIABLE).foreground, Some(text));
        assert_eq!(theme.style(sn::PLAIN).foreground, Some(text));
        assert_eq!(theme.style(sn::OPERATOR).foreground, Some((160, 219, 208)));
        assert!(
            theme
                .style(sn::PUNCTUATION)
                .attributes
                .contains(Attributes::DIM)
        );
        assert_eq!(theme.style(sn::CONSTANT).foreground, Some((235, 182, 147)));
    }

    #[test]
    fn builtin_name_vocabulary_and_heading_names() {
        let dark = Theme::dark();
        // Set equality against the full expected vocabulary:
        // 20 original UI tokens + 39 guide §5.1 tokens (the Phase 3
        // `UNDERLINE` token joins the earlier 38) + 11 syntax
        // tokens + 2 Phase 5 explorer-divider tokens + the plain-text
        // line-number token + the `image_backdrop` token + the four
        // empty-state tokens + 13 wave-2 integration tokens (10
        // overlay/status names + 3 per-depth list markers) = 91
        // names.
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
            sn::SURFACE,
            sn::SIDEBAR_BG,
            sn::OVERLAY_BORDER,
            sn::STATUS_FILE,
            sn::STATUS_MODIFIED,
            sn::STATUS_POSITION,
            sn::STATUS_MSG_OK,
            sn::STATUS_MSG_WARN,
            sn::STATUS_MSG_ERR,
            sn::SELECTION_ROW,
            sn::LIST_MARKER_1,
            sn::LIST_MARKER_2,
            sn::LIST_MARKER_3,
        ];
        expected.extend(sn::SYNTAX.iter().copied());
        expected.sort_unstable();
        assert_eq!(expected.len(), 91);
        assert_eq!(dark.style_names(), expected);
        assert_eq!(dark.style_names().len(), 91);
        assert!(
            dark.style(sn::LINK)
                .attributes
                .contains(Attributes::UNDERLINED)
        );
        // UNDERLINE mirrors LINK's treatment: text fg + UNDERLINED.
        let theme = &dark;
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
    }

    #[test]
    fn with_style_adds_and_overwrites() {
        let custom = Style::fg((1, 2, 3)).with_attributes(Attributes::UNDERLINED);
        let theme = Theme::dark().with_style(sn::TEXT, custom);
        assert_eq!(theme.style(sn::TEXT), custom);
        let added = Theme::dark().with_style("brand_new", custom);
        assert_eq!(added.style_names().len(), 92);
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
        // Wave-2 integration additions follow the same convention.
        assert_eq!(sn::SURFACE, "surface");
        assert_eq!(sn::SIDEBAR_BG, "sidebar_bg");
        assert_eq!(sn::OVERLAY_BORDER, "overlay_border");
        assert_eq!(sn::STATUS_FILE, "status_file");
        assert_eq!(sn::STATUS_MODIFIED, "status_modified");
        assert_eq!(sn::STATUS_POSITION, "status_position");
        assert_eq!(sn::STATUS_MSG_OK, "status_msg_ok");
        assert_eq!(sn::STATUS_MSG_WARN, "status_msg_warn");
        assert_eq!(sn::STATUS_MSG_ERR, "status_msg_err");
        assert_eq!(sn::SELECTION_ROW, "selection_row");
        assert_eq!(sn::LIST_MARKER_1, "list_marker_1");
        assert_eq!(sn::LIST_MARKER_2, "list_marker_2");
        assert_eq!(sn::LIST_MARKER_3, "list_marker_3");
    }

    #[test]
    fn syntax_names_cover_tide_syntax_api_vocabulary() {
        // Parity guard against drift between this crate's syntax
        // keys and tide-syntax-api's stable names (dev-dependency).
        for theme in [Theme::dark()] {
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
        let theme = Theme::dark();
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
    fn builtin_theme_classifies_by_name_and_luminance() {
        assert!(!Theme::dark().is_light(), "dark builtin is dark");
        assert!(!Theme::default().is_light(), "default theme is dark");
    }

    #[test]
    fn by_name_resolves_builtins_with_folding_and_rejects_unknown() {
        for name in ["dark", "Dark", "DARK", " dark ", "default", "Default"] {
            assert_eq!(
                Theme::by_name(name).map(|t| t.name().to_owned()),
                Some("dark".to_owned()),
                "{name:?}"
            );
        }
        for name in [
            "",
            "   ",
            "solarized-dark",
            "no-such-theme",
            "light",
            "Light",
            "LIGHT",
            " light ",
        ] {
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
    fn soft_ink_purple_palette_remap() {
        // Dark accent family (brief #B4A0F5 / #9D7BEB) replaces blue
        // for link, list marker, mode, active pane, explorer dir and
        // the empty-state title/keys.
        let dark = Theme::dark();
        let accent = (180, 160, 245);
        for token in [
            sn::LINK,
            sn::LIST_MARKER,
            sn::MODE_NORMAL,
            sn::PANE_BORDER_ACTIVE,
            sn::EXPLORER_DIR,
            sn::EMPTY_TITLE,
            sn::EMPTY_KEY,
            sn::TASK_UNCHECKED,
        ] {
            assert_eq!(
                dark.style(token).foreground,
                Some(accent),
                "dark {token} takes the purple accent"
            );
        }
        // Heading ladder: H1 accent2 bold, H2 accent bold, H3 lighter
        // purple regular, H4 text bold, H5 secondary bold, H6
        // secondary dim.
        assert_eq!(dark.style(sn::HEADING1).foreground, Some((157, 123, 235)));
        assert_eq!(dark.style(sn::HEADING2).foreground, Some(accent));
        assert_eq!(dark.style(sn::HEADING3).foreground, Some((205, 185, 245)));
        assert_eq!(dark.style(sn::HEADING4).foreground, Some((205, 214, 244)));
        assert_eq!(dark.style(sn::HEADING5).foreground, Some((166, 173, 200)));
        assert_eq!(dark.style(sn::HEADING6).foreground, Some((166, 173, 200)));
        assert!(
            dark.style(sn::HEADING6)
                .attributes
                .contains(Attributes::DIM)
        );
        assert!(
            !dark
                .style(sn::HEADING3)
                .attributes
                .contains(Attributes::BOLD)
        );
        // Dedicated border colour and code panel.
        for token in [
            sn::CODE_BORDER,
            sn::TABLE_BORDER,
            sn::DETAILS_BORDER,
            sn::PANE_BORDER,
        ] {
            assert_eq!(
                dark.style(token).foreground,
                Some((69, 67, 95)),
                "dark {token} takes the border colour"
            );
        }
        assert_eq!(
            dark.style(sn::CODE_BG).background,
            Some((36, 34, 54)),
            "dark code_bg is #242236"
        );
        // Blue survives only for syntax function / info alert.
        assert_eq!(dark.style(sn::FUNCTION).foreground, Some((150, 182, 235)));
        assert_eq!(dark.style(sn::ALERT_NOTE).foreground, Some((150, 182, 235)));
        assert_eq!(
            dark.style(sn::TASK_CHECKED).foreground,
            Some((166, 173, 200)),
            "dark checked tasks use the readable secondary tier"
        );
    }

    #[test]
    fn text_tokens_meet_wcag_aa_contrast_on_effective_background() {
        // Effective background: a style's own background when set,
        // otherwise the assumed terminal background for the built-in
        // dark theme (base (30, 30, 46)).
        //
        // RELAXED FLOOR (visual-refresh decision 2, bridge §4 —
        // revertible alone with the brief muted hex): the brief's
        // muted #6C7086 is only ~3.4:1 on the dark base, so the 4.5:1
        // WCAG AA floor is relaxed ONLY for the muted/decorative
        // tokens below. There is no style literally named `muted` —
        // muted is a palette role; its carriers here are BLOCKQUOTE
        // (body text), COMMENT, LINE_NUMBER, EXPLORER_GUIDE and RULE,
        // plus the four border tokens. Everything else — body,
        // headings, links, status, tasks, selection, syntax — keeps
        // the 4.5:1 assertion.
        //
        // On the dark base, both muted tokens (~3.4:1) and borders
        // (~1.7:1) are relaxed to a >1.5:1 sanity floor.
        let cases: [(Theme, Rgb); 1] = [(Theme::dark(), (30, 30, 46))];
        let strict_tokens = [
            sn::TEXT,
            sn::HEADING1,
            sn::HEADING2,
            sn::HEADING3,
            sn::HEADING4,
            sn::HEADING5,
            sn::HEADING6,
            sn::LINK,
            sn::LIST_MARKER,
            sn::LIST_MARKER_1,
            sn::LIST_MARKER_2,
            sn::LIST_MARKER_3,
            sn::EMPHASIS,
            sn::STRONG,
            sn::INLINE_CODE,
            sn::CODE,
            sn::STATUS_BAR,
            sn::STATUS_FILE,
            sn::STATUS_MODIFIED,
            sn::STATUS_POSITION,
            sn::STATUS_MSG_OK,
            sn::STATUS_MSG_WARN,
            sn::STATUS_MSG_ERR,
            sn::SELECTION,
            sn::TASK_CHECKED,
            sn::TASK_UNCHECKED,
            sn::FOOTNOTE,
            sn::QUOTE_BAR,
            sn::KEYWORD,
            sn::STRING,
            sn::NUMBER,
            sn::FUNCTION,
            sn::TYPE,
            sn::VARIABLE,
            sn::OPERATOR,
            sn::PUNCTUATION,
            sn::CONSTANT,
            sn::PLAIN,
        ];
        // Muted-role tokens (palette `muted` foreground).
        let muted_tokens = [
            sn::BLOCKQUOTE,
            sn::COMMENT,
            sn::LINE_NUMBER,
            sn::EXPLORER_GUIDE,
            sn::RULE,
        ];
        let border_tokens = [
            sn::CODE_BORDER,
            sn::TABLE_BORDER,
            sn::DETAILS_BORDER,
            sn::PANE_BORDER,
        ];
        for (theme, theme_bg) in &cases {
            for token in strict_tokens {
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
            // Muted role: relaxed to a sanity floor on the dark base.
            for token in muted_tokens.iter().chain(border_tokens.iter()) {
                let style = theme.style(token);
                let foreground = style
                    .foreground
                    .unwrap_or_else(|| panic!("{token} has no foreground in {}", theme.name()));
                let effective_bg = style.background.unwrap_or(*theme_bg);
                let ratio = contrast_ratio(foreground, effective_bg);
                assert!(
                    ratio > 1.5,
                    "{} relaxed token {token}: fg {foreground:?} on bg \
                     {effective_bg:?} is only {ratio:.2}:1 (sanity floor)",
                    theme.name()
                );
            }
        }
    }
}
