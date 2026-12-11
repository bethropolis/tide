//! Terminal lifecycle and input backed by `crossterm`.
//!
//! Converts crossterm events into Tide-owned [`tide_terminal_api`]
//! events; backend types never escape this crate except `Frame` in
//! [`CrosstermTerminal::draw`], which is the render-side half of this
//! adapter (the renderer itself is `tide-render-ratatui`).

mod map;

use std::io::{self, Stdout};

use crossterm::{
    ExecutableCommand, event, execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{Frame, Terminal as RatatuiTerminal, backend::CrosstermBackend};
use tide_terminal_api::{Terminal, TerminalCursorShape, TerminalError, TerminalEvent};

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
    /// Creates the terminal backend. Call [`Terminal::start`] before
    /// reading events or drawing.
    pub fn new() -> Result<Self, TerminalError> {
        let backend = CrosstermBackend::new(io::stdout());
        let terminal = RatatuiTerminal::new(backend).map_err(err)?;
        Ok(Self {
            terminal,
            started: false,
        })
    }

    /// Draws one frame through the backend. Requires `start`ed.
    pub fn draw(&mut self, render: impl FnOnce(&mut Frame)) -> Result<(), TerminalError> {
        if !self.started {
            return Err(TerminalError::NotStarted);
        }
        self.terminal.draw(render).map_err(err)?;
        Ok(())
    }

    fn require_started(&self) -> Result<(), TerminalError> {
        if self.started {
            Ok(())
        } else {
            Err(TerminalError::NotStarted)
        }
    }
}

/// Best-effort teardown in reverse start order. Returns the first
/// error encountered (later steps still run) and whether raw mode
/// was actually disabled — the load-bearing step: if it fails,
/// `started` stays true so `stop` can be retried.
fn restore(stdout: &mut Stdout) -> (Option<TerminalError>, bool) {
    let mut first: Option<TerminalError> = None;
    let mut step = |r: io::Result<()>| {
        if first.is_none()
            && let Err(e) = r
        {
            first = Some(err(e));
        }
    };
    step(
        stdout
            .execute(crossterm::event::DisableBracketedPaste)
            .map(|_| ()),
    );
    step(
        stdout
            .execute(crossterm::event::DisableMouseCapture)
            .map(|_| ()),
    );
    step(stdout.execute(LeaveAlternateScreen).map(|_| ()));
    step(stdout.execute(crossterm::cursor::Show).map(|_| ()));
    step(execute!(
        stdout,
        crossterm::cursor::SetCursorStyle::DefaultUserShape
    ));
    let raw_ok = match terminal::disable_raw_mode() {
        Ok(()) => true,
        Err(e) => {
            if first.is_none() {
                first = Some(err(e));
            }
            false
        }
    };
    (first, raw_ok)
}

impl Terminal for CrosstermTerminal {
    fn start(&mut self) -> Result<(), TerminalError> {
        if self.started {
            return Ok(());
        }
        terminal::enable_raw_mode().map_err(err)?;
        // From here, any failure must roll back what was enabled —
        // formerly a mid-sequence error returned with raw mode and
        // the alternate screen still on, `started == false`, and a
        // `stop()` that no-oped, stranding the user's terminal.
        let mut stdout = io::stdout();
        // Sequential (not an eagerly-built array): stop at the first
        // failure, then roll back.
        macro_rules! step {
            ($e:expr) => {
                if let Err(e) = $e {
                    let _ = restore(&mut stdout);
                    return Err(err(e));
                }
            };
        }
        step!(stdout.execute(EnterAlternateScreen));
        step!(stdout.execute(crossterm::event::EnableBracketedPaste));
        step!(stdout.execute(crossterm::event::EnableMouseCapture));
        step!(stdout.execute(crossterm::cursor::Hide));
        self.started = true;
        Ok(())
    }

    fn stop(&mut self) -> Result<(), TerminalError> {
        if !self.started {
            return Ok(());
        }
        let mut stdout = io::stdout();
        let (first_error, raw_ok) = restore(&mut stdout);
        // Only mark stopped when raw mode is really off; otherwise a
        // retry (or Drop's stop) can re-attempt the restore.
        self.started = !raw_ok;
        match first_error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn size(&self) -> Result<(u16, u16), TerminalError> {
        terminal::size().map_err(err)
    }

    fn set_cursor_shape(&mut self, shape: TerminalCursorShape) -> Result<(), TerminalError> {
        // Writes escape codes like `draw`: refuse before `start`
        // rather than scribbling on a cooked/restored screen.
        self.require_started()?;
        let mut stdout = io::stdout();
        match map::cursor_style_for(shape) {
            Some(style) => stdout.execute(style),
            None => stdout.execute(crossterm::cursor::Hide),
        }
        .map(|_| ())
        .map_err(err)
    }

    fn next_event(&mut self) -> Result<TerminalEvent, TerminalError> {
        self.require_started()?;
        loop {
            match map::map_event(event::read().map_err(err)?) {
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
        self.require_started()?;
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
            match map::map_event(event::read().map_err(err)?) {
                Some(event) => return Ok(Some(event)),
                None => continue,
            }
        }
    }
}

impl Drop for CrosstermTerminal {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
