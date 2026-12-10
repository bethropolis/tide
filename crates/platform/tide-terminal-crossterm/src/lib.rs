//! Terminal lifecycle and input backed by `crossterm`.
//!
//! Converts crossterm events into Tide-owned
//! [`tide_terminal_api`] events; backend types never escape this crate.

use std::io::{self, Stdout};

use crossterm::{
    ExecutableCommand,
    event::{
        self, Event as CrosstermEvent, KeyCode as CrosstermKeyCode, KeyEventKind, KeyModifiers,
        MouseButton as CrosstermMouseButton, MouseEventKind as CrosstermMouseKind,
    },
    execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{Frame, Terminal as RatatuiTerminal, backend::CrosstermBackend};
use tide_terminal_api::{
    KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind, Terminal, TerminalError,
    TerminalEvent,
};

fn err<E: std::fmt::Display>(e: E) -> TerminalError {
    TerminalError::Failed(e.to_string())
}

/// A crossterm-backed terminal (raw mode + alternate screen + bracketed
/// paste + mouse capture; hidden cursor).
pub struct CrosstermTerminal {
    terminal: RatatuiTerminal<CrosstermBackend<Stdout>>,
    started: bool,
}

impl CrosstermTerminal {
    /// Creates the terminal backend. Call [`Terminal::start`] before use.
    pub fn new() -> Result<Self, TerminalError> {
        let backend = CrosstermBackend::new(io::stdout());
        let terminal = RatatuiTerminal::new(backend).map_err(err)?;
        Ok(Self {
            terminal,
            started: false,
        })
    }

    /// Draws one frame through the backend.
    pub fn draw(&mut self, render: impl FnOnce(&mut Frame)) -> Result<(), TerminalError> {
        self.terminal.draw(render).map_err(err)?;
        Ok(())
    }

    /// Access to the underlying Ratatui terminal (adapter-internal use).
    pub fn raw(&mut self) -> &mut RatatuiTerminal<CrosstermBackend<Stdout>> {
        &mut self.terminal
    }
}

impl Terminal for CrosstermTerminal {
    fn start(&mut self) -> Result<(), TerminalError> {
        if self.started {
            return Ok(());
        }
        terminal::enable_raw_mode().map_err(err)?;
        let mut stdout = io::stdout();
        stdout.execute(EnterAlternateScreen).map_err(err)?;
        stdout
            .execute(crossterm::event::EnableBracketedPaste)
            .map_err(err)?;
        stdout
            .execute(crossterm::event::EnableMouseCapture)
            .map_err(err)?;
        stdout.execute(crossterm::cursor::Hide).map_err(err)?;
        self.started = true;
        Ok(())
    }

    fn stop(&mut self) -> Result<(), TerminalError> {
        if !self.started {
            return Ok(());
        }
        let mut stdout = io::stdout();
        let _ = stdout.execute(crossterm::event::DisableBracketedPaste);
        let _ = stdout.execute(crossterm::event::DisableMouseCapture);
        let _ = stdout.execute(LeaveAlternateScreen);
        let _ = stdout.execute(crossterm::cursor::Show);
        let _ = execute!(stdout, crossterm::cursor::SetCursorStyle::DefaultUserShape);
        terminal::disable_raw_mode().map_err(err)?;
        self.started = false;
        Ok(())
    }

    fn size(&self) -> Result<(u16, u16), TerminalError> {
        terminal::size().map_err(err)
    }

    fn next_event(&mut self) -> Result<TerminalEvent, TerminalError> {
        loop {
            match map_event(event::read().map_err(err)?) {
                Some(event) => return Ok(event),
                // Key releases and focus events are ignored.
                None => continue,
            }
        }
    }

    fn next_event_timeout(
        &mut self,
        timeout: std::time::Duration,
    ) -> Result<Option<TerminalEvent>, TerminalError> {
        let start = std::time::Instant::now();
        loop {
            let Some(remaining) = timeout.checked_sub(start.elapsed()) else {
                return Ok(None);
            };
            if remaining.is_zero() {
                return Ok(None);
            }
            if !event::poll(remaining).map_err(err)? {
                return Ok(None);
            }
            match map_event(event::read().map_err(err)?) {
                Some(event) => return Ok(Some(event)),
                None => continue,
            }
        }
    }
}

/// Converts a crossterm event into a Tide event, returning `None` for
/// events the editor ignores (key releases, focus events, horizontal
/// wheel scrolling, and mouse buttons with no Tide equivalent).
fn map_event(event: CrosstermEvent) -> Option<TerminalEvent> {
    match event {
        CrosstermEvent::Key(key) => {
            if key.kind == KeyEventKind::Release {
                return None;
            }
            Some(TerminalEvent::Key(KeyEvent {
                code: map_key_code(key.code),
                modifiers: map_modifiers(key.modifiers),
            }))
        }
        CrosstermEvent::Mouse(mouse) => map_mouse(mouse).map(TerminalEvent::Mouse),
        CrosstermEvent::Resize(width, height) => Some(TerminalEvent::Resize { width, height }),
        CrosstermEvent::Paste(text) => Some(TerminalEvent::Paste(text)),
        _ => None,
    }
}

/// Converts a crossterm mouse event into a Tide-owned mouse event.
/// Horizontal wheel ticks and non-left/middle/right buttons have no
/// Tide equivalent and are dropped (`None`).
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

impl Drop for CrosstermTerminal {
    fn drop(&mut self) {
        let _ = self.stop();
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

fn map_key_code(code: CrosstermKeyCode) -> KeyCode {
    match code {
        CrosstermKeyCode::Char(c) => KeyCode::Char(c),
        CrosstermKeyCode::Enter => KeyCode::Enter,
        CrosstermKeyCode::Backspace => KeyCode::Backspace,
        CrosstermKeyCode::Delete => KeyCode::Delete,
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
    }

    #[test]
    fn horizontal_wheel_ticks_are_ignored() {
        let event = CrosstermEvent::Mouse(CrosstermMouseEvent {
            kind: CrosstermMouseKind::ScrollLeft,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(map_event(event), None);
    }
}
