//! Tide-owned terminal events: keys, mouse, resize, paste.
//! No crossterm (or other backend) types appear here.

/// Modifier keys held during a key/mouse event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers(u8);

impl Modifiers {
    /// Shift held.
    pub const SHIFT: Self = Self(0b0001);
    /// Alt/Option held.
    pub const ALT: Self = Self(0b0010);
    /// Control held.
    pub const CONTROL: Self = Self(0b0100);
    /// Super/Windows/Command held.
    pub const SUPER: Self = Self(0b1000);

    /// Creates modifiers from raw flag bits (backend adapters only).
    #[must_use]
    pub fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    /// Raw flag bits (formerly there was no way to read them back;
    /// unknown bits set via [`Modifiers::from_bits`] round-trip).
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Combines two modifier sets.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether Shift is held.
    #[must_use]
    pub fn shift(self) -> bool {
        self.0 & Self::SHIFT.0 != 0
    }

    /// Whether Alt is held.
    #[must_use]
    pub fn alt(self) -> bool {
        self.0 & Self::ALT.0 != 0
    }

    /// Whether Control is held.
    #[must_use]
    pub fn control(self) -> bool {
        self.0 & Self::CONTROL.0 != 0
    }

    /// Whether Super is held.
    #[must_use]
    pub fn super_key(self) -> bool {
        self.0 & Self::SUPER.0 != 0
    }

    /// Whether no modifiers are held.
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// Whether a key event is the initial press or terminal autorepeat.
///
/// Key *releases* are never delivered as [`KeyEvent`]s: backends
/// deliver only `Press`/`Repeat` (the crossterm adapter drops
/// releases at the boundary), so consumers cannot accidentally act
/// on a release. `Repeat` is exposed (previously conflated with
/// `Press`) so the app can choose to ignore autorepeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyKind {
    /// The key went down.
    Press,
    /// The key is held and the terminal repeats it.
    Repeat,
}

/// A key in a key event, backend-neutral.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyCode {
    /// A character key (already case-shifted by the terminal).
    Char(char),
    /// Enter/Return.
    Enter,
    /// Backspace (delete grapheme before the cursor).
    Backspace,
    /// Delete key (delete grapheme after the cursor).
    Delete,
    /// Insert key (formerly collapsed to `Unknown` by the crossterm
    /// adapter even though the terminal reported it distinctly).
    Insert,
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Home.
    Home,
    /// End.
    End,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// Tab.
    Tab,
    /// Shift+Tab.
    BackTab,
    /// Escape.
    Esc,
    /// Function key number (1-based).
    F(u8),
    /// Anything else (media keys, CapsLock, ...).
    Unknown,
}

/// A key press (or autorepeat; never a release — see [`KeyKind`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEvent {
    /// The key pressed.
    pub code: KeyCode,
    /// Modifiers held.
    pub modifiers: Modifiers,
    /// Press vs autorepeat.
    pub kind: KeyKind,
}

impl KeyEvent {
    /// An initial key press. Preferred over struct literals at
    /// construction sites (wave-2 migration for downstream).
    #[must_use]
    pub fn press(code: KeyCode, modifiers: Modifiers) -> Self {
        Self {
            code,
            modifiers,
            kind: KeyKind::Press,
        }
    }

    /// A held-key autorepeat event.
    #[must_use]
    pub fn repeat(code: KeyCode, modifiers: Modifiers) -> Self {
        Self {
            code,
            modifiers,
            kind: KeyKind::Repeat,
        }
    }
}

/// A mouse button, backend-neutral.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButton {
    /// Primary (left) button.
    Left,
    /// Middle button.
    Middle,
    /// Secondary (right) button.
    Right,
}

/// What happened with the mouse, backend-neutral.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseEventKind {
    /// A button was pressed.
    Down(MouseButton),
    /// A button was released.
    Up(MouseButton),
    /// A button is held while the pointer moves.
    Drag(MouseButton),
    /// The pointer moved with no button held.
    Move,
    /// The wheel scrolled up (towards earlier content).
    ScrollUp,
    /// The wheel scrolled down (towards later content).
    ScrollDown,
}

/// A mouse interaction at a terminal cell position. Coordinates are
/// zero-based terminal cells (column, row from the top-left), matching
/// the frame geometry the backend draws into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseEvent {
    /// What happened.
    pub kind: MouseEventKind,
    /// Terminal cell column.
    pub column: u16,
    /// Terminal cell row.
    pub row: u16,
    /// Modifiers held (e.g. Shift for shift-click selection extension).
    pub modifiers: Modifiers,
}

/// Backend-neutral terminal events.
///
/// Focus gained/lost and horizontal wheel ticks have no variant:
/// backends drop them (documented in the crossterm adapter).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    /// A key press or autorepeat (releases are dropped by backends).
    Key(KeyEvent),
    /// A mouse interaction.
    Mouse(MouseEvent),
    /// Terminal size changed, in cells.
    Resize {
        /// New width in terminal cells.
        width: u16,
        /// New height in terminal cells.
        height: u16,
    },
    /// Bracketed-paste payload.
    Paste(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_event_carries_kind_position_and_modifiers() {
        let event = TerminalEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 3,
            row: 2,
            modifiers: Modifiers::SHIFT,
        });
        let TerminalEvent::Mouse(mouse) = event else {
            panic!("expected mouse event");
        };
        assert_eq!(mouse.kind, MouseEventKind::Down(MouseButton::Left));
        assert_eq!((mouse.column, mouse.row), (3, 2));
        assert!(mouse.modifiers.shift());
        assert!(!mouse.modifiers.control());
    }

    #[test]
    fn modifiers_bits_union_and_predicates() {
        let none = Modifiers::default();
        assert!(none.is_empty());
        assert_eq!(Modifiers::from_bits(0), none);
        let shift_ctrl = Modifiers::SHIFT.union(Modifiers::CONTROL);
        assert!(shift_ctrl.shift() && shift_ctrl.control());
        assert!(!shift_ctrl.alt() && !shift_ctrl.super_key());
        assert_eq!(
            shift_ctrl.bits(),
            Modifiers::SHIFT.bits() | Modifiers::CONTROL.bits()
        );
        let all = shift_ctrl.union(Modifiers::ALT).union(Modifiers::SUPER);
        assert!(all.shift() && all.alt() && all.control() && all.super_key());
        // Unknown bits survive from_bits and round-trip via bits(),
        // but do not alias any named predicate.
        let unknown = Modifiers::from_bits(0xF0);
        assert_eq!(unknown.bits(), 0xF0);
        assert!(!unknown.is_empty());
        assert!(!unknown.shift() && !unknown.alt() && !unknown.control() && !unknown.super_key());
    }

    #[test]
    fn key_press_repeat_constructors_and_fields() {
        let press = KeyEvent::press(KeyCode::Char('A'), Modifiers::SHIFT);
        assert_eq!(press.kind, KeyKind::Press);
        assert_eq!(press.code, KeyCode::Char('A'));
        let repeat = KeyEvent::repeat(KeyCode::Char('A'), Modifiers::SHIFT);
        assert_eq!(repeat.kind, KeyKind::Repeat);
        assert_ne!(press, repeat, "press and repeat are distinguishable");
        assert_ne!(KeyCode::Insert, KeyCode::Unknown);
        assert_ne!(KeyCode::Unknown, KeyCode::Esc);
        assert_eq!(
            TerminalEvent::Resize {
                width: 0,
                height: 0
            },
            TerminalEvent::Resize {
                width: 0,
                height: 0
            }
        );
        assert_ne!(
            TerminalEvent::Paste("x".to_owned()),
            TerminalEvent::Paste("y".to_owned())
        );
    }
}
