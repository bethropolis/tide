//! `tide_theme::Style` → Ratatui style conversion. The only place
//! theme attributes become `Modifier`s / `Color`s.

use ratatui::style::{Color, Modifier, Style as RatatuiStyle};
use tide_theme::{Attributes, Style};

/// Converts a theme style to a Ratatui style: foreground/background
/// map to `Color::Rgb` when set, attributes map 1:1 onto modifiers.
pub fn to_ratatui(style: Style) -> RatatuiStyle {
    let mut out = RatatuiStyle::default();
    if let Some((r, g, b)) = style.foreground {
        out = out.fg(Color::Rgb(r, g, b));
    }
    if let Some((r, g, b)) = style.background {
        out = out.bg(Color::Rgb(r, g, b));
    }
    let attrs = style.attributes;
    if attrs.contains(Attributes::BOLD) {
        out = out.add_modifier(Modifier::BOLD);
    }
    if attrs.contains(Attributes::ITALIC) {
        out = out.add_modifier(Modifier::ITALIC);
    }
    if attrs.contains(Attributes::DIM) {
        out = out.add_modifier(Modifier::DIM);
    }
    if attrs.contains(Attributes::UNDERLINED) {
        out = out.add_modifier(Modifier::UNDERLINED);
    }
    if attrs.contains(Attributes::STRIKETHROUGH) {
        out = out.add_modifier(Modifier::CROSSED_OUT);
    }
    if let Some((r, g, b)) = style.underline_color {
        out = out.underline_color(Color::Rgb(r, g, b));
    }
    // underline_style (Curly/Dotted/Dashed/Double) has no Ratatui
    // equivalent; it degrades to the plain underline above.
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_attributes_and_colours_map_through() {
        let style = Style::new(
            Some((10, 20, 30)),
            Some((200, 210, 220)),
            Attributes::BOLD
                | Attributes::ITALIC
                | Attributes::DIM
                | Attributes::UNDERLINED
                | Attributes::STRIKETHROUGH,
        )
        .with_underline_color((1, 2, 3));
        let out = to_ratatui(style);
        assert_eq!(out.fg, Some(Color::Rgb(10, 20, 30)));
        assert_eq!(out.bg, Some(Color::Rgb(200, 210, 220)));
        assert_eq!(out.underline_color, Some(Color::Rgb(1, 2, 3)));
        for m in [
            Modifier::BOLD,
            Modifier::ITALIC,
            Modifier::DIM,
            Modifier::UNDERLINED,
            Modifier::CROSSED_OUT,
        ] {
            assert!(out.add_modifier.contains(m), "missing {m:?}");
        }
        assert!(!out.add_modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn plain_style_is_ratatui_default() {
        let out = to_ratatui(Style::plain());
        assert_eq!(out.fg, None);
        assert_eq!(out.bg, None);
        assert!(out.add_modifier.is_empty());
    }
}
