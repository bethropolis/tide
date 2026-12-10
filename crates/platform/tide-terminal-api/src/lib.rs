//! Terminal input, capabilities, and lifecycle contract.
//!
//! Tide-owned event types: no crossterm (or other backend) types appear
//! in this API. Rendering is deliberately not part of this trait — the
//! selected backend adapter owns the concrete terminal/frame types.

mod events;

pub use events::{
    KeyCode, KeyEvent, KeyKind, Modifiers, MouseButton, MouseEvent, MouseEventKind, TerminalEvent,
};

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
    }
}
