//! Inline find bar (`/` in Normal mode, Ctrl+F anywhere in the
//! document): live query matching over the buffer source, match
//! cycling with wrap-around, accept/cancel, and the Normal-mode
//! `n`/`N` repeat commands.
//!
//! The search is non-destructive while the bar is open: the buffer
//! cursor and selection anchor are saved on open and only restored
//! (Escape) or moved (Enter) when the bar closes.

use tide_buffer_api::{SourceRange, TextBuffer};
use tide_markdown_api::MarkdownParser;
use tide_terminal_api::{KeyCode, KeyEvent};
use tide_text::prev_grapheme_boundary;
use tide_types::ByteOffset;

use crate::App;
use crate::types::{Action, AppError, FindState};

/// All non-overlapping matches of `query` in `text`, left to right.
///
/// Matching is ASCII-case-insensitive: both sides are mapped with
/// `str::to_ascii_lowercase`, which only folds `A`–`Z` and preserves
/// byte length, so match offsets are valid source offsets into the
/// original text. Non-ASCII bytes are compared exactly (a query with
/// `é` only matches `é`, never `É`). An empty query matches nothing.
#[must_use]
pub(crate) fn find_matches(text: &str, query: &str) -> Vec<SourceRange> {
    if query.is_empty() {
        return Vec::new();
    }
    let haystack = text.to_ascii_lowercase();
    let needle = query.to_ascii_lowercase();
    let mut matches = Vec::new();
    let mut from = 0;
    while let Some(index) = haystack[from..].find(&needle) {
        let start = from + index;
        let end = start + needle.len();
        matches.push(SourceRange {
            start: ByteOffset(start),
            end: ByteOffset(end),
        });
        from = end;
    }
    matches
}

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Whether the find bar is currently open.
    #[must_use]
    pub fn is_find_open(&self) -> bool {
        self.find.is_some()
    }

    /// Opens the find bar with an empty query, closing the palette and
    /// outline overlays it is mutually exclusive with. The current
    /// cursor and selection anchor are saved so Escape can restore
    /// them; the empty query has no matches and no current match.
    pub(crate) fn open_find(&mut self) -> Result<Action, AppError> {
        self.palette = None;
        self.outline = None;
        self.find = Some(FindState {
            query: String::new(),
            matches: Vec::new(),
            current: None,
            saved_cursor: self.cursor,
            saved_anchor: self.selection_anchor,
        });
        self.recompute_find(true);
        self.refresh()?;
        Ok(Action::Redraw)
    }

    /// Recomputes `find.matches` from the buffer text and the current
    /// query. With `reset_current`, the current match jumps to the
    /// nearest match at or after the saved cursor (wrapping to the
    /// first); otherwise the current index is only clamped into the
    /// new match list. An empty query always clears both.
    pub(crate) fn recompute_find(&mut self, reset_current: bool) {
        let Some(state) = &self.find else {
            return;
        };
        let query = state.query.clone();
        let saved_cursor = state.saved_cursor;
        let matches = find_matches(&self.buffer.text(), &query);
        let state = self.find.as_mut().expect("checked above");
        state.matches = matches;
        if state.query.is_empty() || state.matches.is_empty() {
            state.current = None;
            return;
        }
        if reset_current {
            state.current = Some(
                state
                    .matches
                    .iter()
                    .position(|range| range.start.get() >= saved_cursor)
                    .unwrap_or(0),
            );
        } else {
            state.current = Some(
                state
                    .current
                    .unwrap_or(0)
                    .min(state.matches.len().saturating_sub(1)),
            );
        }
    }

    /// Moves the current match to the next match, wrapping to the
    /// first. No-op with no matches.
    fn find_next(&mut self) {
        if let Some(state) = &mut self.find
            && !state.matches.is_empty()
        {
            state.current = Some(match state.current {
                Some(index) => (index + 1) % state.matches.len(),
                None => 0,
            });
        }
    }

    /// Moves the current match to the previous match, wrapping to the
    /// last. No-op with no matches.
    fn find_prev(&mut self) {
        if let Some(state) = &mut self.find
            && !state.matches.is_empty()
        {
            let last = state.matches.len() - 1;
            state.current = Some(match state.current {
                Some(0) | None => last,
                Some(index) => index - 1,
            });
        }
    }

    /// Esc / Ctrl+F: restores the cursor and selection anchor saved on
    /// open, closes the bar, and re-lays out without the search
    /// highlighting.
    fn cancel_find(&mut self) -> Result<Action, AppError> {
        let Some(state) = self.find.take() else {
            return Ok(Action::None);
        };
        self.cursor = state.saved_cursor;
        self.selection_anchor = state.saved_anchor;
        self.refresh()?;
        self.ensure_cursor_visible();
        Ok(Action::Redraw)
    }

    /// Enter: closes the bar and, when a current match exists, moves
    /// the cursor to its start (collapsing the selection). A
    /// non-empty query is remembered for `n`/`N`.
    fn accept_find(&mut self) -> Result<Action, AppError> {
        let Some(state) = self.find.take() else {
            return Ok(Action::None);
        };
        if !state.query.is_empty() {
            self.last_find_query = Some(state.query.clone());
        }
        if let Some(range) = state
            .current
            .and_then(|index| state.matches.get(index))
            .copied()
        {
            self.prepare_move(false);
            self.cursor = range.start.get();
            return self.after_cursor_move();
        }
        self.refresh()?;
        Ok(Action::Redraw)
    }

    /// Applies bracketed-paste text to the open find query: CR/LF are
    /// stripped (the query is single-line) and the rest is appended,
    /// then matches are recomputed and the layout refreshed.
    pub(crate) fn paste_into_find(&mut self, text: &str) -> Result<(), AppError> {
        if let Some(state) = &mut self.find {
            state
                .query
                .extend(text.chars().filter(|c| *c != '\n' && *c != '\r'));
        }
        self.recompute_find(true);
        self.refresh()
    }

    /// Find-modal key handling (the bar is modal like the palette and
    /// outline): printable characters extend the query, Backspace
    /// removes its last grapheme, Down/Ctrl+N and Up/Ctrl+P cycle
    /// matches with wrap-around, Enter accepts, Esc/Ctrl+F cancels.
    /// The cursor never moves while the bar is open.
    pub(crate) fn handle_find_key(&mut self, key: &KeyEvent) -> Result<Action, AppError> {
        let ctrl = key.modifiers.control();
        let alt = key.modifiers.alt();
        match key.code {
            KeyCode::Esc => return self.cancel_find(),
            KeyCode::Char('f' | 'F') if ctrl => return self.cancel_find(),
            KeyCode::Enter if !alt => return self.accept_find(),
            KeyCode::Down => self.find_next(),
            KeyCode::Char('n' | 'N') if ctrl => self.find_next(),
            KeyCode::Up => self.find_prev(),
            KeyCode::Char('p' | 'P') if ctrl => self.find_prev(),
            KeyCode::Backspace => {
                if let Some(state) = &mut self.find {
                    let end =
                        prev_grapheme_boundary(&state.query, ByteOffset(state.query.len())).get();
                    state.query.truncate(end);
                }
                self.recompute_find(true);
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                if let Some(state) = &mut self.find {
                    state.query.push(c);
                }
                self.recompute_find(true);
            }
            _ => return Ok(Action::None),
        }
        self.refresh()?;
        Ok(Action::Redraw)
    }

    /// Normal-mode `n` (`forward`) / `N`: repeats the last accepted
    /// find query by moving to the next match after the cursor
    /// (wrapping to the first) or the previous match before it
    /// (wrapping to the last). Never opens the bar.
    pub(crate) fn repeat_find(&mut self, forward: bool) -> Result<Action, AppError> {
        let query = self
            .last_find_query
            .clone()
            .filter(|query| !query.is_empty());
        let Some(query) = query else {
            self.status = "No previous search".to_owned();
            return Ok(Action::Redraw);
        };
        let matches = find_matches(&self.buffer.text(), &query);
        let target = if forward {
            matches
                .iter()
                .find(|range| range.start.get() > self.cursor)
                .or_else(|| matches.first())
        } else {
            matches
                .iter()
                .rev()
                .find(|range| range.start.get() < self.cursor)
                .or_else(|| matches.last())
        };
        let Some(range) = target.copied() else {
            self.status = "No previous search".to_owned();
            return Ok(Action::Redraw);
        };
        self.prepare_move(false);
        self.cursor = range.start.get();
        self.after_cursor_move()
    }
}
