//! Framework-independent text style.

/// An `(r, g, b)` true-colour triple.
pub type Rgb = (u8, u8, u8);

/// Text attributes carried by a [`Style`]. Bitflags, mirroring how
/// render backends (Ratatui `Modifier`) represent the same concept —
/// one conversion site, no per-attribute `if` chains at call sites.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Attributes(u8);

impl Attributes {
    /// Bold.
    pub const BOLD: Self = Self(0b0001);
    /// Italic.
    pub const ITALIC: Self = Self(0b0010);
    /// Dimmed.
    pub const DIM: Self = Self(0b0100);
    /// Underlined.
    pub const UNDERLINED: Self = Self(0b1000);
    /// Struck through.
    pub const STRIKETHROUGH: Self = Self(0b10000);

    /// No attributes.
    #[must_use]
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Raw bits (backend adapters / tests).
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Whether `other`'s bits are all present.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Union of two attribute sets.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether no attributes are set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for Attributes {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}

impl std::ops::BitOrAssign for Attributes {
    fn bitor_assign(&mut self, rhs: Self) {
        *self = self.union(rhs);
    }
}

/// How an underline is drawn, when [`Attributes::UNDERLINED`] is set.
///
/// Rendering backends degrade to a plain underline when the terminal
/// cannot do styled underlines (capability gating is Phase 4); the
/// theme vocabulary carries the intent regardless.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UnderlineStyle {
    /// Terminal-default (plain) underline.
    #[default]
    Plain,
    /// Curly/wavy underline.
    Curly,
    /// Dotted underline.
    Dotted,
    /// Dashed underline.
    Dashed,
    /// Double underline.
    Double,
}

/// A framework-independent text style: optional true-colour
/// foreground *and* background, plus attributes.
///
/// There is deliberately no `reversed` flag: selection is expressed
/// with an explicit background colour ([`crate::style_name::SELECTION`]),
/// which renders identically on every terminal. (Formerly `reversed`
/// plus a dark foreground relied on terminal-default swap semantics.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    /// Foreground colour, or `None` for the terminal default.
    pub foreground: Option<Rgb>,
    /// Background colour, or `None` for the terminal default.
    pub background: Option<Rgb>,
    /// Text attributes (bold/italic/dim/underlined/strikethrough).
    pub attributes: Attributes,
    /// Underline colour, or `None` for the foreground/terminal
    /// default. Only meaningful with [`Attributes::UNDERLINED`].
    pub underline_color: Option<Rgb>,
    /// Underline style for underlined text; plain by default.
    pub underline_style: UnderlineStyle,
}

impl Style {
    /// Plain style: terminal-default colours, no attributes.
    #[must_use]
    pub const fn plain() -> Self {
        Self {
            foreground: None,
            background: None,
            attributes: Attributes::empty(),
            underline_color: None,
            underline_style: UnderlineStyle::Plain,
        }
    }

    /// Style with only a foreground colour.
    #[must_use]
    pub const fn fg(foreground: Rgb) -> Self {
        Self {
            foreground: Some(foreground),
            background: None,
            attributes: Attributes::empty(),
            underline_color: None,
            underline_style: UnderlineStyle::Plain,
        }
    }

    /// Style with foreground, background, and attributes.
    ///
    /// Underline colour/style default (`None` / `Plain`); use
    /// [`Style::with_underline_color`] /
    /// [`Style::with_underline_style`] to set them. Keeping this
    /// constructor's arity stable avoids breaking existing callers
    /// when the underline fields were added.
    #[must_use]
    pub const fn new(
        foreground: Option<Rgb>,
        background: Option<Rgb>,
        attributes: Attributes,
    ) -> Self {
        Self {
            foreground,
            background,
            attributes,
            underline_color: None,
            underline_style: UnderlineStyle::Plain,
        }
    }

    /// Returns this style with `foreground` set.
    #[must_use]
    pub const fn with_foreground(mut self, foreground: Rgb) -> Self {
        self.foreground = Some(foreground);
        self
    }

    /// Returns this style with `background` set.
    #[must_use]
    pub const fn with_background(mut self, background: Rgb) -> Self {
        self.background = Some(background);
        self
    }

    /// Returns this style with attributes added (union).
    #[must_use]
    pub const fn with_attributes(mut self, attributes: Attributes) -> Self {
        self.attributes = self.attributes.union(attributes);
        self
    }

    /// Returns this style with `underline_color` set.
    #[must_use]
    pub const fn with_underline_color(mut self, underline_color: Rgb) -> Self {
        self.underline_color = Some(underline_color);
        self
    }

    /// Returns this style with `underline_style` set.
    #[must_use]
    pub const fn with_underline_style(mut self, underline_style: UnderlineStyle) -> Self {
        self.underline_style = underline_style;
        self
    }

    /// Layers `over` on top of `self`: `over`'s foreground/background
    /// win when set, attributes are unioned. This is how a selected
    /// row keeps its base attributes/colours except where the
    /// selection style overrides them — one merge rule for document
    /// selection, sidebar, and palette instead of ad-hoc
    /// `REVERSED`-modifier toggling in the renderer.
    ///
    /// Underline fields follow the same inherit-when-unset rule:
    /// `over`'s underline colour wins when set, and a non-`Plain`
    /// underline style in `over` wins over `self`'s (`Plain` is the
    /// unset default, so an overlay cannot force a styled underline
    /// back to plain — mirroring how `None` colours inherit).
    #[must_use]
    pub const fn overlay(self, over: Self) -> Self {
        Self {
            foreground: match over.foreground {
                Some(fg) => Some(fg),
                None => self.foreground,
            },
            background: match over.background {
                Some(bg) => Some(bg),
                None => self.background,
            },
            attributes: self.attributes.union(over.attributes),
            underline_color: match over.underline_color {
                Some(color) => Some(color),
                None => self.underline_color,
            },
            underline_style: match over.underline_style {
                UnderlineStyle::Plain => self.underline_style,
                style => style,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_default_is_terminal_default() {
        let style = Style::default();
        assert_eq!(style, Style::plain());
        assert_eq!(style.foreground, None);
        assert_eq!(style.background, None);
        assert!(style.attributes.is_empty());
        assert_eq!(style.underline_color, None);
        assert_eq!(style.underline_style, UnderlineStyle::Plain);
        assert_eq!(UnderlineStyle::default(), UnderlineStyle::Plain);
    }

    #[test]
    fn overlay_lets_selection_recolour_without_losing_attributes() {
        let base = Style::fg((200, 200, 200)).with_attributes(Attributes::BOLD);
        let selected = Style::new(
            Some((10, 10, 10)),
            Some((137, 180, 250)),
            Attributes::empty(),
        );
        let merged = base.overlay(selected);
        assert_eq!(merged.foreground, Some((10, 10, 10)));
        assert_eq!(merged.background, Some((137, 180, 250)));
        assert!(merged.attributes.contains(Attributes::BOLD));
        // A fully-plain overlay changes nothing.
        assert_eq!(base.overlay(Style::plain()), base);
        // Attributes union, never subtract.
        let dimmed = base.overlay(Style::plain().with_attributes(Attributes::DIM));
        assert!(
            dimmed
                .attributes
                .contains(Attributes::BOLD | Attributes::DIM)
        );
        assert_eq!(dimmed.foreground, base.foreground);
    }

    #[test]
    fn attributes_bits_and_or() {
        let attrs = Attributes::BOLD | Attributes::ITALIC;
        assert!(attrs.contains(Attributes::BOLD));
        assert!(!attrs.contains(Attributes::DIM));
        assert_ne!(Attributes::BOLD.bits(), Attributes::ITALIC.bits());
        // Strikethrough is the next free bit and distinct from all others.
        assert_eq!(Attributes::STRIKETHROUGH.bits(), 0b10000);
        assert!(!attrs.contains(Attributes::STRIKETHROUGH));
        assert!(
            (Attributes::BOLD
                | Attributes::ITALIC
                | Attributes::DIM
                | Attributes::UNDERLINED
                | Attributes::STRIKETHROUGH)
                .contains(Attributes::STRIKETHROUGH)
        );
        for other in [
            Attributes::BOLD,
            Attributes::ITALIC,
            Attributes::DIM,
            Attributes::UNDERLINED,
        ] {
            assert_ne!(Attributes::STRIKETHROUGH.bits(), other.bits());
        }
    }

    #[test]
    fn overlay_inherits_underline_fields_when_unset() {
        let base = Style::fg((200, 200, 200))
            .with_attributes(Attributes::UNDERLINED)
            .with_underline_color((255, 0, 0))
            .with_underline_style(UnderlineStyle::Curly);
        // Plain overlay changes nothing, underline fields included.
        assert_eq!(base.overlay(Style::plain()), base);
        // Unset underline colour/style in `over` inherits from base.
        let recoloured = base.overlay(Style::fg((10, 10, 10)));
        assert_eq!(recoloured.underline_color, Some((255, 0, 0)));
        assert_eq!(recoloured.underline_style, UnderlineStyle::Curly);
        // Set fields in `over` win.
        let restyled = base.overlay(
            Style::plain()
                .with_underline_color((0, 255, 0))
                .with_underline_style(UnderlineStyle::Double),
        );
        assert_eq!(restyled.underline_color, Some((0, 255, 0)));
        assert_eq!(restyled.underline_style, UnderlineStyle::Double);
        assert!(restyled.attributes.contains(Attributes::UNDERLINED));
    }
}
