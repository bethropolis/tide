//! Terminal input, capabilities, and lifecycle contract.
//!
//! Tide-owned event types: no crossterm (or other backend) types appear
//! in this API. Rendering is deliberately not part of this trait — the
//! selected backend adapter owns the concrete terminal/frame types.

mod events;

pub use events::{
    KeyCode, KeyEvent, KeyKind, Modifiers, MouseButton, MouseEvent, MouseEventKind, TerminalEvent,
};

/// Whether a terminal capability is supported.
///
/// Adapters fill these in from conservative detection (environment
/// hints and facts about what the adapter itself emits) plus config
/// overrides; anything not positively determined stays
/// [`Support::Unknown`]. [`Support::Unknown`] always means "fall back
/// to the safe behaviour", never support.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Support {
    /// The capability is present.
    Yes,
    /// The capability is absent.
    No,
    /// Support has not been determined yet.
    #[default]
    Unknown,
}

/// Which grapheme-width semantics the terminal uses.
///
/// Reserved for the grapheme-width acceptance battery (Phase 6):
/// [`UnicodeWidthProfile::Unknown`] means no profile has been
/// selected/detected yet, and consumers keep the safe default
/// measurement until one is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UnicodeWidthProfile {
    /// No width profile selected or detected yet.
    #[default]
    Unknown,
    /// Standard width semantics (to be pinned by the Phase 6 battery).
    Standard,
}

/// Backend-neutral record of what the terminal can do.
///
/// Pure data with no provider types. Detection is adapter-owned
/// (see [`Terminal::capabilities`]); the [`Default`] impl is all
/// [`Support::Unknown`] / [`UnicodeWidthProfile::Unknown`], which
/// consumers must treat as "fall back to the safe behaviour", never
/// as support. Adapters may only report [`Support::Yes`] for what
/// they have positively determined (an environment hint they trust,
/// a mode they themselves enable, a protocol answer, or a config
/// override).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TerminalCapabilities {
    /// 24-bit colour (`COLORTERM=truecolor` / direct colour escapes).
    pub true_color: Support,
    /// Styled (coloured / shaped) underlines.
    pub styled_underlines: Support,
    /// Synchronized output (DEC mode 2026 framing).
    pub synchronized_output: Support,
    /// Kitty keyboard protocol (progressive key enhancement).
    pub kitty_keyboard: Support,
    /// Programmable cursor styles (DECSCUSR).
    pub cursor_style: Support,
    /// OSC 8 hyperlinks.
    pub osc8_hyperlinks: Support,
    /// OSC 52 clipboard access.
    pub osc52_clipboard: Support,
    /// Kitty graphics protocol.
    pub kitty_graphics: Support,
    /// Sixel graphics.
    pub sixel: Support,
    /// SGR-encoded mouse reporting.
    pub mouse_sgr: Support,
    /// Terminal focus gained/lost events.
    pub focus_events: Support,
    /// Bracketed paste.
    pub bracketed_paste: Support,
    /// Grapheme-width profile in effect (reserved; see
    /// [`UnicodeWidthProfile`]).
    pub unicode_width_profile: UnicodeWidthProfile,
}

/// The mouse-pointer shape to request, backend-neutral (OSC 22 on
/// terminals that support it; ignored elsewhere).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PointerShape {
    /// The terminal's normal pointer.
    #[default]
    Default,
    /// Horizontal resize arrows (over a draggable divider).
    ResizeHorizontal,
}

/// The shape the terminal cursor should take, backend-neutral.
///
/// Requested via [`Terminal::set_cursor_shape`]; backends degrade to
/// the terminal-default cursor when `cursor_style` support is absent
/// (gate on [`TerminalCapabilities::cursor_style`] from
/// [`Terminal::capabilities`]; [`Support::Unknown`] is not support).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TerminalCursorShape {
    /// Solid block.
    #[default]
    Block,
    /// Vertical bar.
    Bar,
    /// Underline.
    Underline,
    /// No cursor drawn.
    Hidden,
}

/// Terminal backend errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TerminalError {
    /// Backend operation failed with a message.
    #[error("terminal operation failed: {0}")]
    Failed(String),
    /// The operation requires a started terminal (between
    /// [`Terminal::start`] and [`Terminal::stop`]). Reading events or
    /// drawing before `start` would otherwise silently consume cooked
    /// input / write escape codes to a restored screen.
    #[error("terminal not started")]
    NotStarted,
}

/// The Tide-owned terminal contract: lifecycle, size, and input only.
pub trait Terminal: Send {
    /// Enters raw mode / alternate screen. Idempotent: starting an
    /// already-started terminal is a no-op. On failure the backend
    /// must leave the terminal as it found it (rollback), so a failed
    /// start followed by `stop`/`Drop` is safe.
    fn start(&mut self) -> Result<(), TerminalError>;

    /// Restores the terminal to its previous state. Idempotent.
    fn stop(&mut self) -> Result<(), TerminalError>;

    /// Current terminal size in cells `(width, height)`. May be
    /// queried before `start`.
    fn size(&self) -> Result<(u16, u16), TerminalError>;

    /// This terminal's capabilities, as positively determined by
    /// this backend (detection plus any config overrides applied by
    /// the composition root).
    ///
    /// The default implementation returns
    /// [`TerminalCapabilities::default()`] — every field
    /// [`Support::Unknown`] — so existing backends/fakes keep
    /// compiling unchanged. [`Support::Unknown`] means "fall back to
    /// the safe behaviour", never support: consumers must only use
    /// a feature when its field is [`Support::Yes`]. Backends
    /// override this to report what they detected (conservatively)
    /// or what they themselves emit.
    fn capabilities(&self) -> TerminalCapabilities {
        TerminalCapabilities::default()
    }

    /// Requests a cursor shape.
    ///
    /// The default implementation is a no-op returning `Ok(())`, so
    /// existing backends/fakes keep compiling unchanged; backends
    /// with programmable cursors override it (capability gating via
    /// [`TerminalCapabilities::cursor_style`]: shapes degrade to the
    /// default cursor when unsupported, i.e. whenever the field is
    /// not [`Support::Yes`]). `Hidden`
    /// asks the backend not to draw a cursor. Like drawing, this
    /// writes to the terminal, so backends may require `start`ed
    /// and return [`TerminalError::NotStarted`] otherwise.
    fn set_cursor_shape(&mut self, _shape: TerminalCursorShape) -> Result<(), TerminalError> {
        Ok(())
    }

    /// Requests a mouse-pointer shape (default: no-op). Terminals that
    /// do not implement the pointer-shape escape ignore it.
    fn set_pointer_shape(&mut self, _shape: PointerShape) -> Result<(), TerminalError> {
        Ok(())
    }

    /// Blocks until the next terminal event. Requires `start`ed.
    fn next_event(&mut self) -> Result<TerminalEvent, TerminalError>;

    /// Waits up to `timeout` for the next terminal event.
    ///
    /// Returns `Ok(None)` when no event arrives within the timeout.
    /// **No default implementation**: the former default delegated to
    /// the blocking [`next_event`](Self::next_event) while ignoring
    /// `timeout`, so a backend that forgot to override it hung the
    /// caller's poll loop (the CLI polls with 200 ms so watcher
    /// events drain). Every backend must state its own timeout
    /// behaviour.
    fn next_event_timeout(
        &mut self,
        timeout: std::time::Duration,
    ) -> Result<Option<TerminalEvent>, TerminalError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn error_taxonomy_distinguishes_not_started() {
        assert_eq!(TerminalError::NotStarted, TerminalError::NotStarted);
        assert_ne!(
            TerminalError::NotStarted,
            TerminalError::Failed("terminal not started".to_owned())
        );
        assert_eq!(
            TerminalError::NotStarted.to_string(),
            "terminal not started"
        );
    }

    #[test]
    fn capabilities_default_to_unknown() {
        let caps = TerminalCapabilities::default();
        assert_eq!(caps.true_color, Support::Unknown);
        assert_eq!(caps.styled_underlines, Support::Unknown);
        assert_eq!(caps.synchronized_output, Support::Unknown);
        assert_eq!(caps.kitty_keyboard, Support::Unknown);
        assert_eq!(caps.cursor_style, Support::Unknown);
        assert_eq!(caps.osc8_hyperlinks, Support::Unknown);
        assert_eq!(caps.osc52_clipboard, Support::Unknown);
        assert_eq!(caps.kitty_graphics, Support::Unknown);
        assert_eq!(caps.sixel, Support::Unknown);
        assert_eq!(caps.mouse_sgr, Support::Unknown);
        assert_eq!(caps.focus_events, Support::Unknown);
        assert_eq!(caps.bracketed_paste, Support::Unknown);
        assert_eq!(caps.unicode_width_profile, UnicodeWidthProfile::Unknown);
        assert_eq!(Support::default(), Support::Unknown);
        assert_eq!(UnicodeWidthProfile::default(), UnicodeWidthProfile::Unknown);
        // Copy + explicit values round-trip.
        let known = TerminalCapabilities {
            true_color: Support::Yes,
            unicode_width_profile: UnicodeWidthProfile::Standard,
            ..caps
        };
        assert_eq!(known.true_color, Support::Yes);
        assert_eq!(
            caps.true_color,
            Support::Unknown,
            "original unchanged (Copy)"
        );
    }

    #[test]
    fn cursor_shape_defaults_to_block() {
        assert_eq!(TerminalCursorShape::default(), TerminalCursorShape::Block);
        assert_ne!(TerminalCursorShape::Bar, TerminalCursorShape::Underline);
        assert_ne!(TerminalCursorShape::Hidden, TerminalCursorShape::Block);
    }

    #[test]
    fn stub_terminal_must_implement_timeout_explicitly() {
        // Compile-level contract: a Terminal impl provides its own
        // timeout; there is no default to fall back on.
        struct Stub {
            started: bool,
        }
        impl Terminal for Stub {
            fn start(&mut self) -> Result<(), TerminalError> {
                self.started = true;
                Ok(())
            }
            fn stop(&mut self) -> Result<(), TerminalError> {
                self.started = false;
                Ok(())
            }
            fn size(&self) -> Result<(u16, u16), TerminalError> {
                Ok((80, 24))
            }
            fn next_event(&mut self) -> Result<TerminalEvent, TerminalError> {
                if !self.started {
                    return Err(TerminalError::NotStarted);
                }
                Ok(TerminalEvent::Key(KeyEvent::press(
                    KeyCode::Enter,
                    Modifiers::default(),
                )))
            }
            fn next_event_timeout(
                &mut self,
                _timeout: Duration,
            ) -> Result<Option<TerminalEvent>, TerminalError> {
                let _ = self.next_event()?;
                Ok(None)
            }
        }
        let mut stub = Stub { started: false };
        assert_eq!(stub.next_event(), Err(TerminalError::NotStarted));
        stub.start().expect("start");
        assert!(stub.next_event().is_ok());
        assert_eq!(stub.next_event_timeout(Duration::ZERO), Ok(None));
        // set_cursor_shape has a default no-op: impls that do not
        // override it keep compiling and succeed.
        assert_eq!(stub.set_cursor_shape(TerminalCursorShape::Bar), Ok(()));
        assert_eq!(stub.set_cursor_shape(TerminalCursorShape::Hidden), Ok(()));
        // capabilities() has a default: impls that do not override it
        // report the all-Unknown default (safe fallback, never Yes).
        assert_eq!(stub.capabilities(), TerminalCapabilities::default());
        assert_eq!(stub.capabilities().osc8_hyperlinks, Support::Unknown);
        assert_eq!(stub.capabilities().true_color, Support::Unknown);
    }

    #[test]
    fn capabilities_override_is_returned_verbatim() {
        struct Rich;
        impl Terminal for Rich {
            fn start(&mut self) -> Result<(), TerminalError> {
                Ok(())
            }
            fn stop(&mut self) -> Result<(), TerminalError> {
                Ok(())
            }
            fn size(&self) -> Result<(u16, u16), TerminalError> {
                Ok((80, 24))
            }
            fn capabilities(&self) -> TerminalCapabilities {
                TerminalCapabilities {
                    true_color: Support::Yes,
                    osc8_hyperlinks: Support::No,
                    focus_events: Support::No,
                    ..TerminalCapabilities::default()
                }
            }
            fn next_event(&mut self) -> Result<TerminalEvent, TerminalError> {
                Err(TerminalError::NotStarted)
            }
            fn next_event_timeout(
                &mut self,
                _timeout: Duration,
            ) -> Result<Option<TerminalEvent>, TerminalError> {
                Ok(None)
            }
        }
        let caps = Rich.capabilities();
        assert_eq!(caps.true_color, Support::Yes);
        assert_eq!(caps.osc8_hyperlinks, Support::No);
        assert_eq!(caps.focus_events, Support::No);
        // Untouched fields stay Unknown (safe fallback).
        assert_eq!(caps.kitty_graphics, Support::Unknown);
    }
}
