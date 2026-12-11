//! Crossterm → Tide event mapping. Key releases, focus events,
//! horizontal wheel ticks, and mouse buttons with no Tide equivalent
//! are dropped (`None`); everything else is preserved verbatim
//! (including degenerate resize sizes and empty paste payloads).

use crossterm::cursor::SetCursorStyle;
use crossterm::event::{
    Event as CrosstermEvent, KeyCode as CrosstermKeyCode, KeyEventKind, KeyModifiers,
    MouseButton as CrosstermMouseButton, MouseEventKind as CrosstermMouseKind,
};
use tide_terminal_api::{
    KeyCode, KeyEvent, KeyKind, Modifiers, MouseButton, MouseEvent, MouseEventKind,
    TerminalCursorShape, TerminalEvent,
};

/// Crossterm 0.29 names this type `SetCursorStyle` (there is no
/// `CursorStyle` type); the alias keeps the mapping vocabulary
/// (`cursor_style_for`) aligned with the Tide-side shape names.
type CursorStyle = SetCursorStyle;

pub(crate) fn map_event(event: CrosstermEvent) -> Option<TerminalEvent> {
    match event {
        CrosstermEvent::Key(key) => {
            let kind = match key.kind {
                KeyEventKind::Press => KeyKind::Press,
                KeyEventKind::Repeat => KeyKind::Repeat,
                // Releases are dropped at the boundary (see KeyKind
                // docs in tide-terminal-api): consumers only ever see
                // Press/Repeat and cannot insert text on key-up.
                KeyEventKind::Release => return None,
            };
            Some(TerminalEvent::Key(KeyEvent {
                code: map_key_code(key.code),
                modifiers: map_modifiers(key.modifiers),
                kind,
            }))
        }
        CrosstermEvent::Mouse(mouse) => map_mouse(mouse).map(TerminalEvent::Mouse),
        CrosstermEvent::Resize(width, height) => Some(TerminalEvent::Resize { width, height }),
        CrosstermEvent::Paste(text) => Some(TerminalEvent::Paste(text)),
        _ => None,
    }
}

fn map_mouse(mouse: crossterm::event::MouseEvent) -> Option<MouseEvent> {
    let kind = match mouse.kind {
        CrosstermMouseKind::Down(button) => MouseEventKind::Down(map_mouse_button(button)?),
        CrosstermMouseKind::Up(button) => MouseEventKind::Up(map_mouse_button(button)?),
        CrosstermMouseKind::Drag(button) => MouseEventKind::Drag(map_mouse_button(button)?),
        CrosstermMouseKind::Moved => MouseEventKind::Move,
        CrosstermMouseKind::ScrollUp => MouseEventKind::ScrollUp,
        CrosstermMouseKind::ScrollDown => MouseEventKind::ScrollDown,
        _ => return None,
    };
    Some(MouseEvent {
        kind,
        column: mouse.column,
        row: mouse.row,
        modifiers: map_modifiers(mouse.modifiers),
    })
}

fn map_mouse_button(button: CrosstermMouseButton) -> Option<MouseButton> {
    match button {
        CrosstermMouseButton::Left => Some(MouseButton::Left),
        CrosstermMouseButton::Middle => Some(MouseButton::Middle),
        CrosstermMouseButton::Right => Some(MouseButton::Right),
    }
}

fn map_modifiers(m: KeyModifiers) -> Modifiers {
    let mut out = Modifiers::from_bits(0);
    if m.contains(KeyModifiers::SHIFT) {
        out = out.union(Modifiers::SHIFT);
    }
    if m.contains(KeyModifiers::ALT) {
        out = out.union(Modifiers::ALT);
    }
    if m.contains(KeyModifiers::CONTROL) {
        out = out.union(Modifiers::CONTROL);
    }
    if m.contains(KeyModifiers::SUPER) {
        out = out.union(Modifiers::SUPER);
    }
    out
}

/// Maps a Tide cursor shape to the matching steady crossterm style.
///
/// `None` means [`TerminalCursorShape::Hidden`]: visibility is a
/// separate command (`Hide`), not a style, so the caller executes
/// `Hide` for that shape. Note crossterm spells the underline
/// variant `SteadyUnderScore`.
pub(crate) fn cursor_style_for(shape: TerminalCursorShape) -> Option<CursorStyle> {
    match shape {
        TerminalCursorShape::Block => Some(CursorStyle::SteadyBlock),
        TerminalCursorShape::Bar => Some(CursorStyle::SteadyBar),
        TerminalCursorShape::Underline => Some(CursorStyle::SteadyUnderScore),
        TerminalCursorShape::Hidden => None,
    }
}

fn map_key_code(code: CrosstermKeyCode) -> KeyCode {
    match code {
        CrosstermKeyCode::Char(c) => KeyCode::Char(c),
        CrosstermKeyCode::Enter => KeyCode::Enter,
        CrosstermKeyCode::Backspace => KeyCode::Backspace,
        CrosstermKeyCode::Delete => KeyCode::Delete,
        CrosstermKeyCode::Insert => KeyCode::Insert,
        CrosstermKeyCode::Left => KeyCode::Left,
        CrosstermKeyCode::Right => KeyCode::Right,
        CrosstermKeyCode::Up => KeyCode::Up,
        CrosstermKeyCode::Down => KeyCode::Down,
        CrosstermKeyCode::Home => KeyCode::Home,
        CrosstermKeyCode::End => KeyCode::End,
        CrosstermKeyCode::PageUp => KeyCode::PageUp,
        CrosstermKeyCode::PageDown => KeyCode::PageDown,
        CrosstermKeyCode::Tab => KeyCode::Tab,
        CrosstermKeyCode::BackTab => KeyCode::BackTab,
        CrosstermKeyCode::Esc => KeyCode::Esc,
        CrosstermKeyCode::F(n) => KeyCode::F(n),
        _ => KeyCode::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{MouseButton as ButtonCode, MouseEvent as CrosstermMouseEvent};

    fn mouse(kind: CrosstermMouseKind) -> TerminalEvent {
        map_event(CrosstermEvent::Mouse(CrosstermMouseEvent {
            kind,
            column: 4,
            row: 2,
            modifiers: KeyModifiers::SHIFT,
        }))
        .expect("mouse maps")
    }

    #[test]
    fn mouse_down_up_drag_and_wheel_map_to_tide_events() {
        assert_eq!(
            mouse(CrosstermMouseKind::Down(ButtonCode::Left)),
            TerminalEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 4,
                row: 2,
                modifiers: Modifiers::SHIFT,
            })
        );
        assert_eq!(
            mouse(CrosstermMouseKind::Up(ButtonCode::Right)),
            TerminalEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Right),
                column: 4,
                row: 2,
                modifiers: Modifiers::SHIFT,
            })
        );
        assert_eq!(
            mouse(CrosstermMouseKind::Drag(ButtonCode::Middle)),
            TerminalEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Middle),
                column: 4,
                row: 2,
                modifiers: Modifiers::SHIFT,
            })
        );
        assert_eq!(
            mouse(CrosstermMouseKind::Moved),
            TerminalEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Move,
                column: 4,
                row: 2,
                modifiers: Modifiers::SHIFT,
            })
        );
        assert_eq!(
            mouse(CrosstermMouseKind::ScrollUp),
            TerminalEvent::Mouse(MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: 4,
                row: 2,
                modifiers: Modifiers::SHIFT,
            })
        );
        assert_eq!(
            mouse(CrosstermMouseKind::ScrollDown),
            TerminalEvent::Mouse(MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: 4,
                row: 2,
                modifiers: Modifiers::SHIFT,
            })
        );
        assert_eq!(
            map_event(CrosstermEvent::Mouse(CrosstermMouseEvent {
                kind: CrosstermMouseKind::ScrollLeft,
                column: 0,
                row: 0,
                modifiers: KeyModifiers::NONE,
            })),
            None
        );
    }

    #[test]
    fn resize_and_paste_are_preserved_verbatim() {
        assert_eq!(
            map_event(CrosstermEvent::Resize(120, 40)),
            Some(TerminalEvent::Resize {
                width: 120,
                height: 40
            })
        );
        assert_eq!(
            map_event(CrosstermEvent::Resize(0, 0)),
            Some(TerminalEvent::Resize {
                width: 0,
                height: 0
            })
        );
        assert_eq!(
            map_event(CrosstermEvent::Paste("multi\nline\ttext".to_owned())),
            Some(TerminalEvent::Paste("multi\nline\ttext".to_owned()))
        );
        assert_eq!(
            map_event(CrosstermEvent::Paste(String::new())),
            Some(TerminalEvent::Paste(String::new()))
        );
    }

    fn key_event(
        code: CrosstermKeyCode,
        modifiers: KeyModifiers,
        kind: KeyEventKind,
    ) -> Option<TerminalEvent> {
        let mut key = crossterm::event::KeyEvent::new(code, modifiers);
        key.kind = kind;
        map_event(CrosstermEvent::Key(key))
    }

    #[test]
    fn press_and_repeat_map_with_kind_release_is_dropped() {
        let mods = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
        assert_eq!(
            key_event(CrosstermKeyCode::Char('a'), mods, KeyEventKind::Press),
            Some(TerminalEvent::Key(KeyEvent {
                code: KeyCode::Char('a'),
                modifiers: Modifiers::CONTROL.union(Modifiers::SHIFT),
                kind: KeyKind::Press,
            }))
        );
        assert_eq!(
            key_event(CrosstermKeyCode::Char('a'), mods, KeyEventKind::Repeat),
            Some(TerminalEvent::Key(KeyEvent {
                code: KeyCode::Char('a'),
                modifiers: Modifiers::CONTROL.union(Modifiers::SHIFT),
                kind: KeyKind::Repeat,
            })),
            "repeat is now distinguishable from press"
        );
        assert_eq!(
            key_event(
                CrosstermKeyCode::Char('a'),
                KeyModifiers::CONTROL,
                KeyEventKind::Release
            ),
            None
        );
        assert_eq!(
            key_event(
                CrosstermKeyCode::Enter,
                KeyModifiers::NONE,
                KeyEventKind::Release
            ),
            None
        );
    }

    #[test]
    fn insert_and_unknown_key_codes() {
        assert_eq!(map_key_code(CrosstermKeyCode::Insert), KeyCode::Insert);
        assert_eq!(map_key_code(CrosstermKeyCode::F(12)), KeyCode::F(12));
        assert_eq!(map_key_code(CrosstermKeyCode::Null), KeyCode::Unknown);
        assert_eq!(map_key_code(CrosstermKeyCode::CapsLock), KeyCode::Unknown);
    }

    #[test]
    fn focus_events_and_scroll_right_are_ignored() {
        assert_eq!(map_event(CrosstermEvent::FocusGained), None);
        assert_eq!(map_event(CrosstermEvent::FocusLost), None);
        let right = CrosstermEvent::Mouse(CrosstermMouseEvent {
            kind: CrosstermMouseKind::ScrollRight,
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(map_event(right), None);
    }

    #[test]
    fn cursor_shapes_map_to_steady_styles_hidden_is_none() {
        assert_eq!(
            cursor_style_for(TerminalCursorShape::Block),
            Some(CursorStyle::SteadyBlock)
        );
        assert_eq!(
            cursor_style_for(TerminalCursorShape::Bar),
            Some(CursorStyle::SteadyBar)
        );
        assert_eq!(
            cursor_style_for(TerminalCursorShape::Underline),
            Some(CursorStyle::SteadyUnderScore)
        );
        // Hidden is visibility (`Hide`), not a style: the caller
        // executes `Hide` when this returns `None`.
        assert_eq!(cursor_style_for(TerminalCursorShape::Hidden), None);
    }

    #[test]
    fn modifiers_map_all_named_bits() {
        assert!(map_modifiers(KeyModifiers::NONE).is_empty());
        let all = map_modifiers(
            KeyModifiers::SHIFT | KeyModifiers::ALT | KeyModifiers::CONTROL | KeyModifiers::SUPER,
        );
        assert!(all.shift() && all.alt() && all.control() && all.super_key());
        assert_eq!(map_modifiers(KeyModifiers::ALT), Modifiers::ALT);
        assert!(map_modifiers(KeyModifiers::SHIFT).shift());
        assert!(!map_modifiers(KeyModifiers::SHIFT).control());
    }
}
