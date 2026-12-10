//! Terminal input, capabilities, and lifecycle contract.
//!
//! Tide-owned event types: no crossterm (or other backend) types appear in
//! this API. Rendering is deliberately not part of this trait — the selected
//! backend adapter owns the concrete terminal/frame types.

/// Modifier keys held during a key event.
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
    /// Anything else.
    Unknown,
}

/// A key press with modifiers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEvent {
    /// The key pressed.
    pub code: KeyCode,
    /// Modifiers held.
    pub modifiers: Modifiers,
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    /// A key press.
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

/// Terminal backend errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TerminalError {
    /// Backend operation failed with a message.
    #[error("terminal operation failed: {0}")]
    Failed(String),
}

/// The Tide-owned terminal contract: lifecycle, size, and input only.
pub trait Terminal: Send {
    /// Enters raw mode / alternate screen (idempotent enough for startup).
    fn start(&mut self) -> Result<(), TerminalError>;

    /// Restores the terminal to its previous state.
    fn stop(&mut self) -> Result<(), TerminalError>;

    /// Current terminal size in cells `(width, height)`.
    fn size(&self) -> Result<(u16, u16), TerminalError>;

    /// Blocks until the next terminal event.
    fn next_event(&mut self) -> Result<TerminalEvent, TerminalError>;

    /// Waits up to `timeout` for the next terminal event.
    ///
    /// Returns `Ok(None)` when no event arrives within the timeout.
    /// The default implementation delegates to
    /// [`next_event`](Self::next_event), ignoring `timeout` (it blocks);
    /// backends that can poll should override it.
    fn next_event_timeout(
        &mut self,
        timeout: std::time::Duration,
    ) -> Result<Option<TerminalEvent>, TerminalError> {
        let _ = timeout;
        Ok(Some(self.next_event()?))
    }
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
    fn mouse_kinds_are_distinct_by_button_and_direction() {
        assert_ne!(
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left)
        );
        assert_ne!(MouseEventKind::ScrollUp, MouseEventKind::ScrollDown);
        assert_ne!(
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Down(MouseButton::Right)
        );
    }
}
