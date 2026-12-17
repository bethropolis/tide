//! Help overlay (`F1`; plan §1.4/§5): a static one-screen keymap,
//! modal like the outline picker and mutually exclusive with the
//! palette, outline, find bar and new-file prompt. `Esc` closes it.
//!
//! Binding decision: one binding per action (industry-standard
//! set) — `F1` is the help key, `n` in Normal mode is repeat-find
//! and is *never* advertised as a new-file key (new file is
//! `Ctrl+N`).
//!
//! Mutual exclusivity is enforced centrally in `input.rs` dispatch:
//! palette/outline/find/newfile claim keys before help, so e.g.
//! `F1` while find is open does nothing. While help is open it
//! claims keys after those four; the global chords `Ctrl+P`/`Ctrl+F`/
//! `Ctrl+N`/`Ctrl+O` close help and open the requested overlay from
//! `handle_help_key` (those openers live in modules this slice does
//! not edit, so the close happens here before delegating).
//!
//! Paging decision: the table is one screen on a normal terminal;
//! when rows exceed the box capacity the selection pages outline-style
//! (Up/Down by one, PageUp/PageDown by a page, Home/End to the
//! ends) and the renderer windows via `HelpData::visible_window` —
//! never truncated silently.

use tide_buffer_api::TextBuffer;
use tide_markdown_api::MarkdownParser;
use tide_render_model::help_box;
use tide_terminal_api::{KeyCode, KeyEvent};

use crate::App;
use crate::types::{Action, AppError, HelpState, NewFilePromptKind};

/// The static keymap table: `(key, action)` rows, shared in spirit
/// with the README keymap (which stays the authoritative prose).
pub(crate) const HELP_ROWS: &[(&str, &str)] = &[
    ("F1", "This help (Esc closes)"),
    ("Ctrl+S", "Save; on an unnamed buffer, Save As"),
    ("Ctrl+N", "New file"),
    ("Ctrl+W", "Close tab"),
    ("Alt+Left / Alt+Right", "Previous / next tab"),
    ("Ctrl+E", "Toggle explorer sidebar"),
    ("Ctrl+P", "Open file (fuzzy palette)"),
    ("Ctrl+O", "Document outline"),
    (
        "Ctrl+G",
        "Source control sidebar (Changes / History tabs, diffs)",
    ),
    ("Ctrl+B / Cmd+B", "Toggle sidebar (same as Ctrl+E)"),
    (
        "< / >",
        "Narrow / widen sidebar (also Ctrl+Left/Right, or drag the divider)",
    ),
    ("Ctrl+F", "Find"),
    ("n / N", "Repeat last find, next / previous (Normal)"),
    ("Ctrl+C", "Copy; quit if no selection (2× if unsaved)"),
    ("Ctrl+Q", "Quit (2× if unsaved)"),
    ("Ctrl+X / Ctrl+V", "Cut / paste"),
    ("Ctrl+Z / Ctrl+Shift+Z", "Undo / redo"),
    ("Ctrl+A", "Select all"),
    ("Ctrl+T", "Toggle task marker under cursor"),
    ("Alt+Enter", "Copy link destination under cursor"),
    ("Ctrl+Home / Ctrl+End", "Document start / end"),
    ("Arrows", "Move (Shift extends selection)"),
    ("Home / End, PgUp / PgDn", "Line start/end, page up/down"),
    ("i a I A o O", "Enter Insert (Normal)"),
    ("Enter", "Fold details / open link (Normal)"),
    ("p", "Image preview / source (Normal)"),
    ("s", "Autosave on close on/off (Normal)"),
    ("b", "Dynamic badges on/off (workspace)"),
    ("Esc", "Normal mode; deselect; close overlay/file"),
    ("Tab", "Focus explorer (Normal, if shown)"),
];

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Whether the help overlay is currently open.
    #[must_use]
    pub fn is_help_open(&self) -> bool {
        self.help.is_some()
    }

    /// Opens the help overlay, closing the palette, outline, find bar
    /// and new-file prompt (mutual exclusivity, mirroring
    /// `open_palette`/`open_find`).
    pub(crate) fn open_help(&mut self) -> Action {
        self.palette = None;
        self.outline = None;
        self.find = None;
        self.newfile = None;
        self.help = Some(HelpState::default());
        self.ensure_help_selection_visible();
        Action::Redraw
    }

    /// Row count of the static help table.
    pub(crate) fn help_row_count(&self) -> usize {
        HELP_ROWS.len()
    }

    /// Visible row capacity at maximum box height (outline rule:
    /// at least 1 so short terminals still page by one).
    pub(crate) fn help_visible_rows(&self) -> usize {
        let width_of = |pick: fn(&(&'static str, &'static str)) -> &'static str| {
            HELP_ROWS
                .iter()
                .map(|row| tide_text::display_width(pick(row)))
                .max()
                .unwrap_or(0)
        };
        help_box(
            usize::from(self.width),
            self.body_rows(),
            self.help_row_count(),
            width_of(|row| row.0) + 2 + width_of(|row| row.1),
        )
        .capacity()
        .max(1)
    }

    /// Maintains `scroll_offset` so the selected row is inside the
    /// visible window (same rule as the outline picker).
    pub(crate) fn ensure_help_selection_visible(&mut self) {
        let capacity = self.help_visible_rows();
        let Some(state) = &mut self.help else {
            return;
        };
        let len = HELP_ROWS.len();
        if len == 0 {
            state.selected = 0;
            state.scroll_offset = 0;
            return;
        }
        state.selected = state.selected.min(len - 1);
        let last_start = len.saturating_sub(capacity);
        state.scroll_offset = state.scroll_offset.min(last_start);
        if state.selected < state.scroll_offset {
            state.scroll_offset = state.selected;
        } else if state.selected >= state.scroll_offset + capacity {
            state.scroll_offset = state.selected + 1 - capacity;
        }
    }

    pub(crate) fn help_up(&mut self, count: usize) {
        if let Some(state) = &mut self.help {
            state.selected = state.selected.saturating_sub(count);
        }
        self.ensure_help_selection_visible();
    }

    pub(crate) fn help_down(&mut self, count: usize) {
        if let Some(state) = &mut self.help
            && !HELP_ROWS.is_empty()
        {
            let last = HELP_ROWS.len() - 1;
            state.selected = state.selected.saturating_add(count).min(last);
        }
        self.ensure_help_selection_visible();
    }

    /// Help-modal key handling: Esc closes; navigation
    /// pages the table; Ctrl+P / Ctrl+F / Ctrl+N / Ctrl+O close help
    /// and open that overlay (mutual exclusivity — see module docs).
    /// Everything else (clicks have no rows to activate) is ignored.
    pub(crate) fn handle_help_key(&mut self, key: &KeyEvent) -> Result<Action, AppError> {
        let ctrl = key.modifiers.control();
        let alt = key.modifiers.alt();
        let page = self.help_visible_rows();
        match key.code {
            KeyCode::Esc => self.help = None,
            KeyCode::Char(c) if ctrl && c.eq_ignore_ascii_case(&'p') => {
                self.help = None;
                self.open_palette();
            }
            KeyCode::Char(c) if ctrl && c.eq_ignore_ascii_case(&'f') => {
                self.help = None;
                self.focus_document();
                return self.open_find();
            }
            KeyCode::Char(c) if ctrl && c.eq_ignore_ascii_case(&'n') => {
                self.help = None;
                return Ok(self.open_newfile_prompt(NewFilePromptKind::New));
            }
            KeyCode::Char(c) if ctrl && c.eq_ignore_ascii_case(&'o') => {
                self.help = None;
                return Ok(self.open_outline());
            }
            // `b` toggles the per-workspace badges mode (plan §4);
            // it only acts while help is open (this handler owns the
            // key — with help closed, `b` is an ordinary key).
            KeyCode::Char('b') if !ctrl && !alt => self.toggle_badges_mode(),
            KeyCode::Up => self.help_up(1),
            KeyCode::Down => self.help_down(1),
            KeyCode::PageUp => self.help_up(page),
            KeyCode::PageDown => self.help_down(page),
            KeyCode::Home => {
                if let Some(state) = &mut self.help {
                    state.selected = 0;
                }
                self.ensure_help_selection_visible();
            }
            KeyCode::End => {
                if let Some(state) = &mut self.help {
                    state.selected = HELP_ROWS.len().saturating_sub(1);
                }
                self.ensure_help_selection_visible();
            }
            _ => {}
        }
        Ok(Action::Redraw)
    }
}
