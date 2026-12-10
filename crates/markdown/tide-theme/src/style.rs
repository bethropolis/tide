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
    /// Text attributes (bold/italic/dim/underlined).
    pub attributes: Attributes,
}

impl Style {
    /// Plain style: terminal-default colours, no attributes.
    #[must_use]
    pub const fn plain() -> Self {
        Self {
            foreground: None,
            background: None,
            attributes: Attributes::empty(),
        }
    }

    /// Style with only a foreground colour.
    #[must_use]
    pub const fn fg(foreground: Rgb) -> Self {
        Self {
            foreground: Some(foreground),
            background: None,
            attributes: Attributes::empty(),
        }
    }

    /// Style with foreground, background, and attributes.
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

    /// Layers `over` on top of `self`: `over`'s foreground/background
    /// win when set, attributes are unioned. This is how a selected
    /// row keeps its base attributes/colours except where the
    /// selection style overrides them — one merge rule for document
    /// selection, sidebar, and palette instead of ad-hoc
    /// `REVERSED`-modifier toggling in the renderer.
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
    }
}
