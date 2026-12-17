//! Terminal lifecycle and input backed by `crossterm`.
//!
//! Converts crossterm events into Tide-owned [`tide_terminal_api`]
//! events; backend types never escape this crate except `Frame` in
//! [`CrosstermTerminal::draw`], which is the render-side half of this
//! adapter (the renderer itself is `tide-render-ratatui`).
//!
//! Capabilities reported by this adapter are deliberately
//! conservative (see [`detect_capabilities`]): only environment hints
//! and facts about what this adapter itself emits are claimed.
//! Native graphics use the Kitty protocol on supported terminals.

mod graphics;
mod map;

pub use graphics::Graphic;

use std::io::{self, Stdout, Write};

use crossterm::{
    ExecutableCommand, event, execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{Frame, Terminal as RatatuiTerminal, backend::CrosstermBackend};
use tide_terminal_api::{
    Support, Terminal, TerminalCapabilities, TerminalCursorShape, TerminalError, TerminalEvent,
};

fn err<E: std::fmt::Display>(e: E) -> TerminalError {
    TerminalError::Failed(e.to_string())
}

/// A crossterm-backed terminal (raw mode + alternate screen + bracketed
/// paste + mouse capture; hidden cursor).
pub struct CrosstermTerminal {
    terminal: RatatuiTerminal<CrosstermBackend<Stdout>>,
    started: bool,
    capabilities: TerminalCapabilities,
    graphics: graphics::Graphics,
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
            capabilities: detect_capabilities_from_env(),
            graphics: graphics::Graphics::default(),
        })
    }

    /// Replaces the capabilities reported by [`Terminal::capabilities`].
    ///
    /// The composition root calls this once with the detected
    /// capabilities after config overrides have been applied
    /// ([`apply_overrides`]); detection alone
    /// ([`detect_capabilities_from_env`]) is already in place from
    /// [`CrosstermTerminal::new`], so calling this is only needed to
    /// layer overrides on top.
    pub fn set_capabilities(&mut self, capabilities: TerminalCapabilities) {
        self.capabilities = capabilities;
    }

    /// Draws one frame through the backend. Requires `start`ed.
    pub fn draw(&mut self, render: impl FnOnce(&mut Frame)) -> Result<(), TerminalError> {
        if !self.started {
            return Err(TerminalError::NotStarted);
        }
        self.terminal.draw(render).map_err(err)?;
        Ok(())
    }

    /// Updates native image placements after drawing a frame.
    pub fn present_images(&mut self, images: &[Graphic<'_>]) -> Result<(), TerminalError> {
        self.require_started()?;
        if self.capabilities.kitty_graphics == Support::Yes {
            self.graphics
                .present(&mut io::stdout(), images)
                .map_err(err)?;
        }
        Ok(())
    }

    /// Presents OSC 8 hyperlinks for already-drawn `runs`: for each
    /// run, moves the cursor to `(x, y)` and writes the link escape
    /// (see [`osc8_escape`]) to stdout, then flushes once.
    ///
    /// Requires `start`ed ([`TerminalError::NotStarted`] otherwise).
    /// A no-op returning `Ok(())` unless the current capabilities
    /// report [`Support::Yes`] for `osc8_hyperlinks` (see
    /// [`osc8_active`]); [`Support::Unknown`] is not support.
    ///
    /// Call immediately after [`draw`](Self::draw). The writes
    /// bypass the ratatui diff buffer: the cursor is moved and the
    /// run text is rewritten unstyled, so until a later frame
    /// repaints those cells the terminal shows the text without the
    /// frame's per-cell styling, and ratatui's diff (which compares
    /// buffers, not the physical screen) may not repaint identical
    /// cells on the next frame. That interaction is a known
    /// limitation of this v1 presenter, not hidden behaviour.
    pub fn present_links(&mut self, runs: &[Osc8Link]) -> Result<(), TerminalError> {
        self.require_started()?;
        if !osc8_active(self.capabilities) {
            return Ok(());
        }
        let mut stdout = io::stdout();
        for run in runs {
            let _ = stdout
                .execute(crossterm::cursor::MoveTo(run.x, run.y))
                .map_err(err)?;
            write!(stdout, "{}", osc8_escape(&run.destination, &run.text)).map_err(err)?;
        }
        stdout.flush().map_err(err)?;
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

/// Best-effort terminal restoration for panic paths: runs the same
/// teardown sequence as `stop` (leave alternate screen, show the
/// cursor, disable mouse/paste capture, disable raw mode) without
/// needing a `CrosstermTerminal` instance — a panic hook cannot
/// reach the owned terminal. Errors are ignored (the process is
/// already failing); calling it when the terminal was never started
/// is harmless (the escapes are no-ops on a cooked terminal).
/// Idempotent in effect: `CrosstermTerminal::stop`/Drop after this
/// simply re-run the same teardown.
pub fn emergency_restore() {
    let mut stdout = io::stdout();
    let _ = restore(&mut stdout);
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
    // Best effort, like the push in `start`: also hand the pointer back.
    {
        use std::io::Write;
        let _ = write!(stdout, "\x1b]22;default\x1b\\");
    }
    let _ = stdout.execute(crossterm::event::PopKeyboardEnhancementFlags);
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
        // Ask kitty-protocol terminals (kitty, Ghostty, WezTerm, recent
        // iTerm2, …) to disambiguate modified keys so chords such as
        // Cmd+B reach us. Terminals without the protocol ignore the
        // sequence; legacy Windows consoles refuse it — neither matters.
        let _ = stdout.execute(crossterm::event::PushKeyboardEnhancementFlags(
            crossterm::event::KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES,
        ));
        self.started = true;
        Ok(())
    }

    fn stop(&mut self) -> Result<(), TerminalError> {
        if !self.started {
            return Ok(());
        }
        let mut stdout = io::stdout();
        let graphics_error = self.graphics.clear(&mut stdout).err().map(err);
        let (first_error, raw_ok) = restore(&mut stdout);
        // Only mark stopped when raw mode is really off; otherwise a
        // retry (or Drop's stop) can re-attempt the restore.
        self.started = !raw_ok;
        match graphics_error.or(first_error) {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn size(&self) -> Result<(u16, u16), TerminalError> {
        terminal::size().map_err(err)
    }

    fn capabilities(&self) -> TerminalCapabilities {
        self.capabilities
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

    fn set_pointer_shape(
        &mut self,
        shape: tide_terminal_api::PointerShape,
    ) -> Result<(), TerminalError> {
        use std::io::Write;
        self.require_started()?;
        // OSC 22 (kitty, foot, WezTerm, Ghostty, …): CSS cursor names.
        // Terminals without it ignore the sequence.
        let name = match shape {
            tide_terminal_api::PointerShape::Default => "default",
            tide_terminal_api::PointerShape::ResizeHorizontal => "ew-resize",
        };
        let mut stdout = io::stdout();
        write!(stdout, "\x1b]22;{name}\x1b\\").map_err(err)?;
        stdout.flush().map_err(err)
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
        poll_event(
            timeout,
            |wait| event::poll(wait).map_err(err),
            || Ok(map::map_event(event::read().map_err(err)?)),
        )
    }
}

/// The body of `next_event_timeout` over injected `poll`/`read` closures
/// (testable without a tty).
///
/// Always polls at least once, even with a zero timeout: the CLI drains
/// queued events with `Duration::ZERO`, and skipping the poll made that
/// drain a no-op (one event per frame). Events `read` maps to `None`
/// (key releases, focus) are skipped without extending the deadline.
fn poll_event(
    timeout: std::time::Duration,
    mut poll: impl FnMut(std::time::Duration) -> Result<bool, TerminalError>,
    mut read: impl FnMut() -> Result<Option<TerminalEvent>, TerminalError>,
) -> Result<Option<TerminalEvent>, TerminalError> {
    let start = std::time::Instant::now();
    loop {
        let remaining = timeout.saturating_sub(start.elapsed());
        if !poll(remaining)? {
            return Ok(None);
        }
        if let Some(event) = read()? {
            return Ok(Some(event));
        }
    }
}

impl Drop for CrosstermTerminal {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// Conservative capability detection from environment hints.
///
/// Pure and testable: `env` looks a variable up by name (returning
/// `None` when unset). Policy per field:
///
/// - `true_color`: [`Support::Yes`] iff `COLORTERM` is exactly
///   `"truecolor"` or `"24bit"`; anything else (unset, empty, other
///   values) is [`Support::Unknown`] — never claimed absent, and a
///   terminal's brand name never substitutes for the hint.
/// - `mouse_sgr`: [`Support::Yes`] — a fact about what this adapter
///   emits: `start` enables crossterm mouse capture (SGR-encoded
///   reporting). This says nothing about whether a given terminal
///   honours it.
/// - `bracketed_paste`: [`Support::Yes`] — likewise factual:
///   `start` enables bracketed paste.
/// - `focus_events`: [`Support::No`] — this adapter never enables
///   focus reporting (and drops focus events if they ever arrive).
/// - `kitty_graphics`: Yes for direct Kitty, Rex and Warp sessions. Config
///   can override detection for other hosts.
/// - Everything else — `styled_underlines`, `synchronized_output`,
///   `kitty_keyboard`, `cursor_style`, `osc8_hyperlinks`,
///   `osc52_clipboard`, `sixel`, and
///   `unicode_width_profile` — stays [`Support::Unknown`]: v1 runs
///   no protocol probe. In particular the Kitty keyboard probe is
///   **not** called (an interactive query risks hanging or
///   desynchronising input on terminals that never answer), even
///   though `set_cursor_shape` does emit DECSCUSR — harmless when
///   ignored, so `cursor_style` is honestly left `Unknown` rather
///   than claimed. Unknown means "fall back safely", never support.
#[must_use]
pub fn detect_capabilities(env: &dyn Fn(&str) -> Option<String>) -> TerminalCapabilities {
    let true_color = match env("COLORTERM").as_deref() {
        Some("truecolor") | Some("24bit") => Support::Yes,
        _ => Support::Unknown,
    };
    let term = env("TERM");
    let direct = env("TMUX").is_none()
        && env("STY").is_none()
        && !term
            .as_deref()
            .is_some_and(|name| name.starts_with("screen") || name.starts_with("tmux"));
    let kitty_graphics = if direct
        && (matches!(term.as_deref(), Some("xterm-kitty" | "xterm-rex"))
            || matches!(env("TERM_PROGRAM").as_deref(), Some("rex" | "WarpTerminal")))
    {
        Support::Yes
    } else {
        Support::Unknown
    };
    TerminalCapabilities {
        true_color,
        styled_underlines: Support::Unknown,
        synchronized_output: Support::Unknown,
        kitty_keyboard: Support::Unknown,
        cursor_style: Support::Unknown,
        osc8_hyperlinks: Support::Unknown,
        osc52_clipboard: Support::Unknown,
        kitty_graphics,
        sixel: Support::Unknown,
        mouse_sgr: Support::Yes,
        focus_events: Support::No,
        bracketed_paste: Support::Yes,
        unicode_width_profile: tide_terminal_api::UnicodeWidthProfile::Unknown,
    }
}

/// [`detect_capabilities`] against the process environment.
#[must_use]
pub fn detect_capabilities_from_env() -> TerminalCapabilities {
    detect_capabilities(&|key| std::env::var(key).ok())
}

/// Applies optional config overrides to `caps`, one field each:
/// `Some(true)` → [`Support::Yes`], `Some(false)` →
/// [`Support::No`], `None` → the detected value is unchanged.
///
/// Only the four overridable fields are touched
/// (`kitty_graphics`, `sixel`, `osc8_hyperlinks`, `kitty_keyboard`);
/// every other field passes through verbatim.
#[must_use]
pub fn apply_overrides(
    mut caps: TerminalCapabilities,
    kitty_graphics: Option<bool>,
    sixel: Option<bool>,
    osc8: Option<bool>,
    kitty_keyboard: Option<bool>,
) -> TerminalCapabilities {
    fn apply(current: Support, over: Option<bool>) -> Support {
        match over {
            Some(true) => Support::Yes,
            Some(false) => Support::No,
            None => current,
        }
    }
    caps.kitty_graphics = apply(caps.kitty_graphics, kitty_graphics);
    caps.sixel = apply(caps.sixel, sixel);
    caps.osc8_hyperlinks = apply(caps.osc8_hyperlinks, osc8);
    caps.kitty_keyboard = apply(caps.kitty_keyboard, kitty_keyboard);
    caps
}

/// One hyperlink to present at terminal cell `(x, y)` (0-based,
/// the same coordinates the renderer drew the text at).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Osc8Link {
    /// Terminal cell column of the first linked character.
    pub x: u16,
    /// Terminal cell row of the linked text.
    pub y: u16,
    /// Visible link text.
    pub text: String,
    /// Link destination (URI).
    pub destination: String,
}

/// Whether OSC 8 presentation is active for `caps`: only on an
/// explicit [`Support::Yes`]. Pure so the gating is testable
/// without a tty.
#[must_use]
pub fn osc8_active(caps: TerminalCapabilities) -> bool {
    caps.osc8_hyperlinks == Support::Yes
}

/// Strips ESC and every C0/C1 control character (and DEL) from `s`.
///
/// Document content must never be able to terminate an OSC sequence
/// early (BEL, ST) or inject a new escape out of an OSC 8
/// destination/text, so both parts are sanitised before use.
fn strip_controls(s: &str) -> String {
    s.chars()
        .filter(|c| {
            let v = *c as u32;
            v >= 0x20 && !(0x7f..=0x9f).contains(&v)
        })
        .collect()
}

/// The exact OSC 8 hyperlink escape for `destination`/`text`:
/// `ESC ] 8 ;; {destination} ESC \ {text} ESC ] 8 ;; ESC \`,
/// with both parts sanitised by [`strip_controls`] first (ESC, BEL,
/// newline, and all other C0/C1 controls are removed, never
/// escaped through).
#[must_use]
pub fn osc8_escape(destination: &str, text: &str) -> String {
    format!(
        "\x1b]8;;{}\x1b\\{}\x1b]8;;\x1b\\",
        strip_controls(destination),
        strip_controls(text)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn zero_timeout_still_polls_and_returns_a_queued_event() {
        let queued = std::cell::RefCell::new(vec![TerminalEvent::Resize {
            width: 3,
            height: 4,
        }]);
        let mut polls = 0;
        let got = poll_event(
            Duration::ZERO,
            |wait| {
                polls += 1;
                assert_eq!(wait, Duration::ZERO);
                Ok(!queued.borrow().is_empty())
            },
            || Ok(queued.borrow_mut().pop()),
        )
        .expect("ok");
        assert!(got.is_some(), "a queued event must be returned");
        assert_eq!(polls, 1);
    }

    #[test]
    fn ignored_events_are_skipped_and_an_empty_queue_ends_the_wait() {
        let mut remaining = 3;
        let got = poll_event(
            Duration::ZERO,
            |_| {
                let more = remaining > 0;
                remaining -= 1;
                Ok(more)
            },
            || Ok(None),
        )
        .expect("ok");
        assert!(got.is_none());
        assert_eq!(
            remaining, -1,
            "every ignored event was consumed, then one empty poll"
        );
    }

    fn env_with(colorterm: Option<&str>) -> impl Fn(&str) -> Option<String> {
        let value = colorterm.map(str::to_owned);
        move |key| {
            if key == "COLORTERM" {
                value.clone()
            } else {
                None
            }
        }
    }

    #[test]
    fn detects_rex_graphics_without_passing_through_tmux() {
        let rex = |key: &str| (key == "TERM_PROGRAM").then(|| "rex".to_owned());
        assert_eq!(detect_capabilities(&rex).kitty_graphics, Support::Yes);
        let tmux = |key: &str| match key {
            "TMUX" => Some("session".to_owned()),
            _ => rex(key),
        };
        assert_eq!(detect_capabilities(&tmux).kitty_graphics, Support::Unknown);
    }

    #[test]
    fn detect_truecolor_hints() {
        for value in ["truecolor", "24bit"] {
            let caps = detect_capabilities(&env_with(Some(value)));
            assert_eq!(caps.true_color, Support::Yes, "{value:?}");
        }
        for value in [None, Some(""), Some("yes"), Some("256"), Some("TRUECOLOR")] {
            let caps = detect_capabilities(&env_with(value));
            assert_eq!(
                caps.true_color,
                Support::Unknown,
                "{value:?} must not claim true colour"
            );
        }
    }

    #[test]
    fn detect_emitted_modes_and_unknown_rest() {
        for caps in [
            detect_capabilities(&env_with(Some("truecolor"))),
            detect_capabilities(&env_with(None)),
        ] {
            // Factual about what start() emits / never enables.
            assert_eq!(caps.mouse_sgr, Support::Yes);
            assert_eq!(caps.bracketed_paste, Support::Yes);
            assert_eq!(caps.focus_events, Support::No);
            // No probe in v1: everything else stays Unknown.
            assert_eq!(caps.styled_underlines, Support::Unknown);
            assert_eq!(caps.synchronized_output, Support::Unknown);
            assert_eq!(caps.kitty_keyboard, Support::Unknown);
            assert_eq!(caps.cursor_style, Support::Unknown);
            assert_eq!(caps.osc8_hyperlinks, Support::Unknown);
            assert_eq!(caps.osc52_clipboard, Support::Unknown);
            assert_eq!(caps.kitty_graphics, Support::Unknown);
            assert_eq!(caps.sixel, Support::Unknown);
            assert_eq!(
                caps.unicode_width_profile,
                tide_terminal_api::UnicodeWidthProfile::Unknown
            );
        }
    }

    #[test]
    fn overrides_each_field_true_false_none() {
        let base = TerminalCapabilities::default();
        for (over, want) in [
            (Some(true), Support::Yes),
            (Some(false), Support::No),
            (None, Support::Unknown),
        ] {
            let caps = apply_overrides(base, over, None, None, None);
            assert_eq!(caps.kitty_graphics, want, "kitty_graphics {over:?}");
            let caps = apply_overrides(base, None, over, None, None);
            assert_eq!(caps.sixel, want, "sixel {over:?}");
            let caps = apply_overrides(base, None, None, over, None);
            assert_eq!(caps.osc8_hyperlinks, want, "osc8 {over:?}");
            let caps = apply_overrides(base, None, None, None, over);
            assert_eq!(caps.kitty_keyboard, want, "kitty_keyboard {over:?}");
        }
        // None leaves a detected Yes untouched; unrelated fields pass
        // through verbatim.
        let detected = detect_capabilities(&env_with(Some("truecolor")));
        let caps = apply_overrides(detected, None, Some(false), None, None);
        assert_eq!(caps.true_color, Support::Yes);
        assert_eq!(caps.mouse_sgr, Support::Yes);
        assert_eq!(caps.sixel, Support::No);
        assert_eq!(caps.kitty_graphics, Support::Unknown);
        assert_eq!(caps.osc8_hyperlinks, Support::Unknown);
        assert_eq!(caps.kitty_keyboard, Support::Unknown);
        assert_eq!(caps.focus_events, Support::No);
    }

    #[test]
    fn osc8_escape_exact_bytes() {
        assert_eq!(
            osc8_escape("https://example.com/a?b=c", "Example"),
            "\x1b]8;;https://example.com/a?b=c\x1b\\Example\x1b]8;;\x1b\\"
        );
        assert_eq!(osc8_escape("", ""), "\x1b]8;;\x1b\\\x1b]8;;\x1b\\");
    }

    #[test]
    fn osc8_escape_strips_esc_bel_newline_and_c1() {
        // ESC, BEL, newline, tab, DEL and a C1 control (NEL, U+0085)
        // in either part are removed outright: the document cannot
        // terminate the OSC early or inject its own escape.
        let out = osc8_escape(
            "https://x.test/\x1b]8;;evil\x07\n\t\u{7f}\u{85}end",
            "a\x1bb\x07c\nd\u{85}e",
        );
        assert_eq!(
            out,
            "\x1b]8;;https://x.test/]8;;evilend\x1b\\abcde\x1b]8;;\x1b\\"
        );
        // Exactly the four delimiter ESCs remain.
        assert_eq!(out.matches('\x1b').count(), 4);
        assert!(!out.contains('\x07') && !out.contains('\n'));
        assert!(!out.contains('\u{85}'));
    }

    #[test]
    fn osc8_active_only_on_yes() {
        // present_links itself needs a started tty (it writes to
        // stdout after start), so its gating is tested here through
        // the pure helper it delegates to.
        let mut caps = TerminalCapabilities::default();
        assert!(!osc8_active(caps), "Unknown is not support");
        caps.osc8_hyperlinks = Support::No;
        assert!(!osc8_active(caps));
        caps.osc8_hyperlinks = Support::Yes;
        assert!(osc8_active(caps));
        // Detection alone never enables it; only an override does.
        let detected = detect_capabilities(&env_with(Some("truecolor")));
        assert!(!osc8_active(detected));
        assert!(osc8_active(apply_overrides(
            detected,
            None,
            None,
            Some(true),
            None
        )));
    }
}
