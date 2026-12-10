//! Application state, event handling, and coordination of user-facing
//! workflows.
//!
//! Input interpretation (which key does what) lives here as a pure mapping
//! from [`tide_terminal_api`] events to editor actions, deliberately
//! separate from buffer logic so configurable or modal keybindings can be
//! introduced later without restructuring. This first version uses a
//! conventional, non-modal model: typing inserts, arrows move, Ctrl+S
//! saves, Ctrl+Q quits.

use std::path::PathBuf;

use tide_buffer_api::{BufferError, SourceRange, TextBuffer};
use tide_clipboard_api::Clipboard;
use tide_document::Document;
use tide_history::History;
use tide_hit_test::{CellPosition, position_of_source, source_at};
use tide_layout::{LayoutOptions, layout};
use tide_markdown_api::{MarkdownParser, ParseError};
use tide_render_model::RenderModel;
use tide_terminal_api::{KeyCode, KeyEvent, TerminalEvent};
use tide_text::{next_grapheme_boundary, prev_grapheme_boundary};
use tide_types::Revision;

/// Errors surfaced by the application layer.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// Buffer operation failed.
    #[error("buffer error: {0}")]
    Buffer(#[from] BufferError),
    /// Markdown parsing failed.
    #[error("parse error: {0}")]
    Parse(#[from] ParseError),
    /// File I/O failed.
    #[error("i/o error: {0}")]
    Io(String),
}

/// What the terminal loop should do after handling an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Nothing changed visibly.
    None,
    /// Redraw.
    Redraw,
    /// Quit the application.
    Quit,
}

/// Editor actions derived from terminal events (input interpretation layer).
///
/// Movement variants carry whether Shift was held (`extend`): `true`
/// extends the selection from its anchor, `false` moves the cursor and
/// collapses any selection.
#[derive(Debug, Clone, PartialEq, Eq)]
enum EditorAction {
    InsertText(String),
    Backspace,
    Delete,
    MoveLeft(bool),
    MoveRight(bool),
    MoveUp(bool),
    MoveDown(bool),
    MoveHome(bool),
    MoveEnd(bool),
    PageUp(bool),
    PageDown(bool),
    SelectAll,
    Copy,
    Cut,
    PasteFromClipboard,
    Save,
    Undo,
    Redo,
    Quit,
    None,
}

/// Maps a key event to an editor action. Pure and easily extended with
/// user-configurable or modal bindings later.
fn action_for(key: &KeyEvent) -> EditorAction {
    let ctrl = key.modifiers.control();
    let alt = key.modifiers.alt();
    let extend = key.modifiers.shift();
    match key.code {
        KeyCode::Char('s') if ctrl => EditorAction::Save,
        KeyCode::Char('q') if ctrl => EditorAction::Quit,
        KeyCode::Char('z') if ctrl => EditorAction::Undo,
        KeyCode::Char('Z') if ctrl => EditorAction::Redo,
        KeyCode::Char('y') if ctrl => EditorAction::Redo,
        KeyCode::Char('a') if ctrl => EditorAction::SelectAll,
        KeyCode::Char('c') if ctrl => EditorAction::Copy,
        KeyCode::Char('x') if ctrl => EditorAction::Cut,
        KeyCode::Char('v') if ctrl => EditorAction::PasteFromClipboard,
        KeyCode::Char(c) if !ctrl && !alt => EditorAction::InsertText(c.to_string()),
        KeyCode::Tab if !ctrl => EditorAction::InsertText("\t".to_owned()),
        KeyCode::Enter => EditorAction::InsertText("\n".to_owned()),
        KeyCode::Backspace => EditorAction::Backspace,
        KeyCode::Delete => EditorAction::Delete,
        KeyCode::Left => EditorAction::MoveLeft(extend),
        KeyCode::Right => EditorAction::MoveRight(extend),
        KeyCode::Up => EditorAction::MoveUp(extend),
        KeyCode::Down => EditorAction::MoveDown(extend),
        KeyCode::Home => EditorAction::MoveHome(extend),
        KeyCode::End => EditorAction::MoveEnd(extend),
        KeyCode::PageUp => EditorAction::PageUp(extend),
        KeyCode::PageDown => EditorAction::PageDown(extend),
        KeyCode::Esc => EditorAction::Quit,
        _ => EditorAction::None,
    }
}

/// The Tide application: owns the buffer, derived document/layout, cursor,
/// and terminal size, and coordinates edits.
pub struct App<B: TextBuffer, P: MarkdownParser> {
    buffer: B,
    parser: P,
    history: History,
    path: Option<PathBuf>,
    cursor: usize,
    /// Byte offset where the current selection started, if any. The
    /// selection is the range between this anchor and `cursor`.
    selection_anchor: Option<usize>,
    /// Optional system-clipboard provider (wired by the composition root);
    /// `None` means copy/cut/paste use only the internal yank buffer.
    clipboard: Option<Box<dyn Clipboard>>,
    /// Last copied/cut text, kept even if the clipboard provider is
    /// unavailable or fails, so Ctrl+V always has a fallback.
    yank: String,
    width: u16,
    height: u16,
    document: Document,
    model: RenderModel,
    scroll_line: usize,
    saved_revision: Revision,
    status: String,
}

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Creates an app over `buffer`, parsing it immediately.
    pub fn new(
        buffer: B,
        parser: P,
        path: Option<PathBuf>,
        width: u16,
        height: u16,
    ) -> Result<Self, AppError> {
        let saved_revision = buffer.revision();
        let initial_revision = buffer.revision();
        let mut app = Self {
            buffer,
            parser,
            history: History::new(),
            path,
            cursor: 0,
            selection_anchor: None,
            clipboard: None,
            yank: String::new(),
            width: width.max(1),
            height: height.max(1),
            document: Document::new(initial_revision),
            model: RenderModel::new(initial_revision, usize::from(width.max(1))),
            scroll_line: 0,
            saved_revision,
            status: String::new(),
        };
        app.refresh()?;
        app.status = app.default_status();
        Ok(app)
    }

    /// Current buffer contents.
    #[must_use]
    pub fn buffer_text(&self) -> String {
        self.buffer.text()
    }

    /// Cursor position as a source byte offset.
    #[must_use]
    pub fn cursor_byte(&self) -> usize {
        self.cursor
    }

    /// Current selection as a half-open source byte range, if the cursor
    /// has been moved away from its anchor (Shift+arrows, Ctrl+A, ...).
    ///
    /// An anchor that coincides with the cursor is an empty selection and
    /// reports `None`.
    #[must_use]
    pub fn selection(&self) -> Option<SourceRange> {
        let anchor = self.selection_anchor?;
        let (start, end) = (anchor.min(self.cursor), anchor.max(self.cursor));
        let end = end.min(self.buffer.byte_len());
        let start = start.min(end);
        (start < end).then_some(SourceRange { start, end })
    }

    /// Text covered by the current selection, or empty if there is none.
    #[must_use]
    pub fn selected_text(&self) -> String {
        match self.selection() {
            Some(range) => self.buffer.slice(range).unwrap_or_default(),
            None => String::new(),
        }
    }

    /// Attaches a clipboard provider (builder style). Copy/cut mirror the
    /// selection to it; paste prefers its current contents and falls back
    /// to the internal yank buffer when it is missing, empty, or errors.
    #[must_use]
    pub fn with_clipboard<C: Clipboard + 'static>(mut self, clipboard: C) -> Self {
        self.clipboard = Some(Box::new(clipboard));
        self
    }

    /// Text most recently copied or cut in this session (internal yank
    /// buffer), whether or not a clipboard provider received it.
    #[must_use]
    pub fn yanked_text(&self) -> &str {
        &self.yank
    }

    /// Whether the buffer has unsaved changes.
    #[must_use]
    pub fn is_modified(&self) -> bool {
        self.buffer.revision() != self.saved_revision
    }

    /// The path this buffer is bound to, if any.
    #[must_use]
    pub fn path(&self) -> Option<&PathBuf> {
        self.path.as_ref()
    }

    /// Current status-line text.
    #[must_use]
    pub fn status(&self) -> &str {
        &self.status
    }

    /// The current render model and view state for the drawing adapter.
    #[must_use]
    pub fn view(&self) -> AppView<'_> {
        AppView {
            model: &self.model,
            scroll_line: self.scroll_line,
            cursor: position_of_source(&self.model, self.cursor).map(|p| (p.line, p.column)),
            selection: self.selection(),
            status: &self.status,
        }
    }

    /// Handles one terminal event.
    pub fn handle_event(&mut self, event: TerminalEvent) -> Result<Action, AppError> {
        match event {
            TerminalEvent::Resize { width, height } => {
                self.width = width.max(1);
                self.height = height.max(1);
                self.refresh()?;
                Ok(Action::Redraw)
            }
            TerminalEvent::Paste(text) => {
                self.insert_text(&text)?;
                Ok(Action::Redraw)
            }
            TerminalEvent::Key(key) => self.handle_key(&key),
        }
    }

    fn handle_key(&mut self, key: &KeyEvent) -> Result<Action, AppError> {
        match action_for(key) {
            EditorAction::Quit => Ok(Action::Quit),
            EditorAction::None => Ok(Action::None),
            EditorAction::Save => {
                self.save()?;
                Ok(Action::Redraw)
            }
            EditorAction::Undo => {
                if let Some(cursor) = self.history.undo(&mut self.buffer)? {
                    self.cursor = cursor.min(self.buffer.byte_len());
                    self.selection_anchor = None;
                    self.refresh()?;
                }
                Ok(Action::Redraw)
            }
            EditorAction::Redo => {
                if let Some(cursor) = self.history.redo(&mut self.buffer)? {
                    self.cursor = cursor.min(self.buffer.byte_len());
                    self.selection_anchor = None;
                    self.refresh()?;
                }
                Ok(Action::Redraw)
            }
            EditorAction::SelectAll => {
                self.selection_anchor = Some(0);
                self.cursor = self.buffer.byte_len();
                self.after_cursor_move()
            }
            EditorAction::Copy => self.copy_or_cut(false),
            EditorAction::Cut => self.copy_or_cut(true),
            EditorAction::PasteFromClipboard => match self.paste_source() {
                Some(text) => {
                    self.insert_text(&text)?;
                    Ok(Action::Redraw)
                }
                None => Ok(Action::None),
            },
            EditorAction::InsertText(text) => {
                self.insert_text(&text)?;
                Ok(Action::Redraw)
            }
            EditorAction::Backspace => {
                if let Some(range) = self.selection() {
                    self.delete_selection(range)?;
                } else {
                    let start = prev_grapheme_boundary(&self.buffer.text(), self.cursor);
                    if start < self.cursor {
                        self.history.delete(
                            &mut self.buffer,
                            SourceRange {
                                start,
                                end: self.cursor,
                            },
                            self.cursor,
                        )?;
                        self.cursor = start;
                        self.refresh()?;
                    }
                }
                Ok(Action::Redraw)
            }
            EditorAction::Delete => {
                if let Some(range) = self.selection() {
                    self.delete_selection(range)?;
                } else {
                    let end = next_grapheme_boundary(&self.buffer.text(), self.cursor);
                    if end > self.cursor {
                        self.history.delete(
                            &mut self.buffer,
                            SourceRange {
                                start: self.cursor,
                                end,
                            },
                            self.cursor,
                        )?;
                        self.refresh()?;
                    }
                }
                Ok(Action::Redraw)
            }
            EditorAction::MoveLeft(extend) => {
                if !extend && let Some(range) = self.selection() {
                    // Plain Left collapses to the selection start.
                    self.cursor = range.start;
                    self.selection_anchor = None;
                } else {
                    self.prepare_move(extend);
                    self.cursor = prev_grapheme_boundary(&self.buffer.text(), self.cursor);
                }
                self.after_cursor_move()
            }
            EditorAction::MoveRight(extend) => {
                if !extend && let Some(range) = self.selection() {
                    // Plain Right collapses to the selection end.
                    self.cursor = range.end;
                    self.selection_anchor = None;
                } else {
                    self.prepare_move(extend);
                    self.cursor = next_grapheme_boundary(&self.buffer.text(), self.cursor);
                }
                self.after_cursor_move()
            }
            EditorAction::MoveUp(extend) => {
                self.prepare_move(extend);
                self.move_visual(-1);
                self.after_cursor_move()
            }
            EditorAction::MoveDown(extend) => {
                self.prepare_move(extend);
                self.move_visual(1);
                self.after_cursor_move()
            }
            EditorAction::MoveHome(extend) => {
                self.prepare_move(extend);
                if let Some(pos) = position_of_source(&self.model, self.cursor)
                    && let Some(byte) = source_at(
                        &self.model,
                        CellPosition {
                            line: pos.line,
                            column: 0,
                        },
                    )
                {
                    self.cursor = byte;
                }
                self.after_cursor_move()
            }
            EditorAction::MoveEnd(extend) => {
                self.prepare_move(extend);
                let end = self.buffer.byte_len();
                if let Some(pos) = position_of_source(&self.model, self.cursor) {
                    let col = self.model.width;
                    self.cursor = source_at(
                        &self.model,
                        CellPosition {
                            line: pos.line,
                            column: col,
                        },
                    )
                    .unwrap_or(end);
                }
                self.after_cursor_move()
            }
            EditorAction::PageUp(extend) => {
                self.prepare_move(extend);
                let page = self.body_rows() as isize;
                for _ in 0..page {
                    self.move_visual(-1);
                }
                self.after_cursor_move()
            }
            EditorAction::PageDown(extend) => {
                self.prepare_move(extend);
                let page = self.body_rows() as isize;
                for _ in 0..page {
                    self.move_visual(1);
                }
                self.after_cursor_move()
            }
        }
    }

    fn body_rows(&self) -> usize {
        (self.height.saturating_sub(1).max(1)) as usize
    }

    fn after_cursor_move(&mut self) -> Result<Action, AppError> {
        // Layout depends on the cursor (contextual reveal), so refresh.
        self.refresh()?;
        self.ensure_cursor_visible();
        Ok(Action::Redraw)
    }

    /// Sets up the anchor for a cursor move: an extending move starts a
    /// selection at the cursor if none is active; a plain move collapses
    /// any selection (the caller then moves from the cursor).
    fn prepare_move(&mut self, extend: bool) {
        if extend {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
        } else {
            self.selection_anchor = None;
        }
    }

    /// Copies the selection to the yank buffer (and the clipboard provider
    /// when attached); for a cut, also deletes it as one undoable edit.
    /// With no selection this only annotates the status line.
    fn copy_or_cut(&mut self, cut: bool) -> Result<Action, AppError> {
        let Some(range) = self.selection() else {
            self.status = "Nothing selected".to_owned();
            return Ok(Action::Redraw);
        };
        let text = self.selected_text();
        self.yank = text.clone();
        if let Some(clipboard) = self.clipboard.as_mut() {
            // Internal yank above is the fallback if the provider fails.
            let _ = clipboard.set_text(&text);
        }
        if cut {
            self.delete_selection(range)?;
            self.status = format!("Cut {} bytes", text.len());
        } else {
            self.status = format!("Copied {} bytes", text.len());
        }
        Ok(Action::Redraw)
    }

    /// Text to paste for Ctrl+V: provider contents when available and
    /// non-empty, otherwise the internal yank buffer.
    fn paste_source(&mut self) -> Option<String> {
        if let Some(clipboard) = self.clipboard.as_mut()
            && let Ok(text) = clipboard.get_text()
            && !text.is_empty()
        {
            return Some(text);
        }
        if self.yank.is_empty() {
            None
        } else {
            Some(self.yank.clone())
        }
    }

    /// Deletes the current selection as one undoable edit.
    fn delete_selection(&mut self, range: SourceRange) -> Result<(), AppError> {
        self.history.delete(&mut self.buffer, range, self.cursor)?;
        self.cursor = range.start;
        self.selection_anchor = None;
        self.refresh()
    }

    fn insert_text(&mut self, text: &str) -> Result<(), AppError> {
        if text.is_empty() {
            return Ok(());
        }
        if let Some(range) = self.selection() {
            // Typing/pasting over a selection replaces it atomically.
            self.history
                .replace(&mut self.buffer, range, text, self.cursor)?;
            self.cursor = range.start + text.len();
            self.selection_anchor = None;
        } else {
            let at = self.cursor;
            self.history.insert(&mut self.buffer, at, text, at)?;
            self.cursor = at + text.len();
            self.selection_anchor = None;
        }
        self.refresh()?;
        Ok(())
    }

    fn move_visual(&mut self, delta_lines: isize) {
        let Some(pos) = position_of_source(&self.model, self.cursor) else {
            return;
        };
        let target_line = (pos.line as isize + delta_lines)
            .clamp(0, self.model.line_count().saturating_sub(1) as isize)
            as usize;
        if let Some(byte) = source_at(
            &self.model,
            CellPosition {
                line: target_line,
                column: pos.column,
            },
        ) {
            self.cursor = byte;
        }
    }

    fn ensure_cursor_visible(&mut self) {
        let Some(pos) = position_of_source(&self.model, self.cursor) else {
            return;
        };
        let rows = self.body_rows();
        if pos.line < self.scroll_line {
            self.scroll_line = pos.line;
        } else if pos.line >= self.scroll_line + rows {
            self.scroll_line = pos.line + 1 - rows;
        }
    }

    /// Re-parses and re-lays out from the current buffer (revision-tagged).
    fn refresh(&mut self) -> Result<(), AppError> {
        let source = self.buffer.text();
        self.cursor = self.cursor.min(source.len());
        self.selection_anchor = self
            .selection_anchor
            .filter(|anchor| *anchor <= source.len());
        self.document = self.parser.parse(&source, self.buffer.revision())?;
        self.model = layout(
            &self.document,
            &source,
            Some(self.cursor),
            LayoutOptions::new(usize::from(self.width.max(1))),
        );
        self.status = self.default_status();
        Ok(())
    }

    fn default_status(&self) -> String {
        let (line, col) = self.cursor_line_col();
        let name = self
            .path
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "[No Name]".to_owned());
        let modified = if self.is_modified() { " [+]" } else { "" };
        format!("{name}{modified}  Ln {line}, Col {col}")
    }

    fn cursor_line_col(&self) -> (usize, usize) {
        let text = self.buffer.text();
        let upto = &text[..self.cursor.min(text.len())];
        let line = upto.matches('\n').count() + 1;
        let line_start = upto.rfind('\n').map_or(0, |i| i + 1);
        let col = tide_text::grapheme_count(&upto[line_start..]) + 1;
        (line, col)
    }

    /// Writes the buffer to its bound path.
    fn save(&mut self) -> Result<(), AppError> {
        let Some(path) = self.path.clone() else {
            self.status = "No file name — cannot save".to_owned();
            return Ok(());
        };
        std::fs::write(&path, self.buffer.text())
            .map_err(|e| AppError::Io(format!("{}: {e}", path.display())))?;
        self.saved_revision = self.buffer.revision();
        self.status = self.default_status();
        Ok(())
    }
}

/// Borrowed view state for the drawing adapter.
#[derive(Debug)]
pub struct AppView<'a> {
    /// Laid-out render model.
    pub model: &'a RenderModel,
    /// First visible model line.
    pub scroll_line: usize,
    /// Cursor as model `(line, column)`, if mapped.
    pub cursor: Option<(usize, usize)>,
    /// Selected source byte range, if any (for highlight rendering).
    pub selection: Option<SourceRange>,
    /// Status-line text.
    pub status: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;
    use tide_buffer_crop::CropBuffer;
    use tide_markdown_pulldown::PulldownParser;
    use tide_terminal_api::{KeyCode as KC, KeyEvent as KE};

    fn make_app(source: &str) -> App<CropBuffer, PulldownParser> {
        App::new(
            CropBuffer::from_text(source),
            PulldownParser::new(),
            None,
            40,
            10,
        )
        .expect("app")
    }

    fn key(code: KC) -> TerminalEvent {
        TerminalEvent::Key(KE {
            code,
            modifiers: tide_terminal_api::Modifiers::from_bits(0),
        })
    }

    fn ctrl_key(c: char) -> TerminalEvent {
        TerminalEvent::Key(KE {
            code: KC::Char(c),
            modifiers: tide_terminal_api::Modifiers::from_bits(0)
                .union(tide_terminal_api::Modifiers::CONTROL),
        })
    }

    fn shift_key(code: KC) -> TerminalEvent {
        TerminalEvent::Key(KE {
            code,
            modifiers: tide_terminal_api::Modifiers::from_bits(0)
                .union(tide_terminal_api::Modifiers::SHIFT),
        })
    }

    #[test]
    fn typing_inserts_and_backspace_deletes_grapheme() {
        let mut app = make_app("héllo");
        // cursor at 0; move right twice (h, é), insert X between é and l.
        app.handle_event(key(KC::Right)).expect("right");
        app.handle_event(key(KC::Right)).expect("right");
        app.handle_event(key(KC::Char('X'))).expect("type");
        assert_eq!(app.buffer_text(), "héXllo");
        app.handle_event(key(KC::Backspace)).expect("backspace");
        assert_eq!(app.buffer_text(), "héllo");
        assert_eq!(app.cursor_byte(), "hé".len());
    }

    #[test]
    fn undo_redo_via_keys() {
        let mut app = make_app("ab");
        app.handle_event(ctrl_key('z')).expect("undo noop");
        app.handle_event(key(KC::End)).expect("end");
        app.handle_event(key(KC::Char('c'))).expect("type");
        assert_eq!(app.buffer_text(), "abc");
        app.handle_event(ctrl_key('z')).expect("undo");
        assert_eq!(app.buffer_text(), "ab");
        app.handle_event(ctrl_key('y')).expect("redo");
        assert_eq!(app.buffer_text(), "abc");
    }

    #[test]
    fn ctrl_q_quits_and_ctrl_s_saves() {
        let dir = std::env::temp_dir().join(format!("tide-app-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("note.md");
        let mut app = App::new(
            CropBuffer::from_text("# Hi\n"),
            PulldownParser::new(),
            Some(path.clone()),
            40,
            10,
        )
        .expect("app");
        app.handle_event(key(KC::End)).expect("end");
        app.handle_event(key(KC::Right)).expect("past newline");
        app.handle_event(key(KC::Char('!'))).expect("type");
        assert!(app.is_modified());
        app.handle_event(ctrl_key('s')).expect("save");
        assert!(!app.is_modified());
        assert_eq!(std::fs::read_to_string(&path).expect("saved"), "# Hi\n!");
        assert_eq!(app.handle_event(ctrl_key('q')).expect("quit"), Action::Quit);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shift_arrows_extend_and_shrink_selection() {
        let mut app = make_app("héllo");
        assert_eq!(app.selection(), None);
        // Extend over "h" then "é" (one grapheme, two bytes).
        app.handle_event(shift_key(KC::Right)).expect("extend");
        assert_eq!(app.selected_text(), "h");
        app.handle_event(shift_key(KC::Right)).expect("extend");
        assert_eq!(
            app.selection(),
            Some(SourceRange {
                start: 0,
                end: "hé".len()
            })
        );
        assert_eq!(app.selected_text(), "hé");
        // Shrinking back onto the anchor empties the selection.
        app.handle_event(shift_key(KC::Left)).expect("shrink");
        app.handle_event(shift_key(KC::Left)).expect("shrink");
        assert_eq!(app.selection(), None);
        assert_eq!(app.cursor_byte(), 0);
    }

    #[test]
    fn typing_replaces_selection_and_undoes_atomically() {
        let mut app = make_app("hello");
        app.handle_event(key(KC::Right)).expect("right");
        app.handle_event(shift_key(KC::Right)).expect("extend");
        app.handle_event(shift_key(KC::Right)).expect("extend");
        assert_eq!(app.selected_text(), "el");
        app.handle_event(key(KC::Char('X'))).expect("type over");
        assert_eq!(app.buffer_text(), "hXlo");
        assert_eq!(app.selection(), None);
        assert_eq!(app.cursor_byte(), "hX".len());
        app.handle_event(ctrl_key('z')).expect("undo");
        assert_eq!(app.buffer_text(), "hello");
        app.handle_event(ctrl_key('y')).expect("redo");
        assert_eq!(app.buffer_text(), "hXlo");
    }

    #[test]
    fn backspace_and_delete_remove_selection() {
        let mut app = make_app("abcdef");
        app.handle_event(ctrl_key('a')).expect("select all");
        assert_eq!(app.selected_text(), "abcdef");
        app.handle_event(key(KC::Backspace)).expect("backspace");
        assert_eq!(app.buffer_text(), "");
        assert_eq!(app.selection(), None);

        let mut app = make_app("abcdef");
        app.handle_event(key(KC::Right)).expect("right");
        app.handle_event(shift_key(KC::Right)).expect("extend");
        app.handle_event(key(KC::Delete)).expect("delete");
        assert_eq!(app.buffer_text(), "acdef");
        assert_eq!(app.cursor_byte(), 1);
    }

    #[test]
    fn plain_left_right_collapse_selection_to_edge() {
        let mut app = make_app("hello");
        app.handle_event(key(KC::Right)).expect("right");
        app.handle_event(shift_key(KC::Right)).expect("extend");
        app.handle_event(shift_key(KC::Right)).expect("extend");
        // Selection is "el" (bytes 1..3); Left collapses, does not delete.
        app.handle_event(key(KC::Left)).expect("left");
        assert_eq!(app.buffer_text(), "hello");
        assert_eq!(app.selection(), None);
        assert_eq!(app.cursor_byte(), 1);
        // Re-select, then Right collapses to the end.
        app.handle_event(shift_key(KC::Right)).expect("extend");
        app.handle_event(shift_key(KC::Right)).expect("extend");
        app.handle_event(key(KC::Right)).expect("right");
        assert_eq!(app.cursor_byte(), 3);
        assert_eq!(app.selection(), None);
    }

    #[test]
    fn shift_end_and_ctrl_a_extend_selection() {
        let mut app = make_app("ab\ncdef");
        app.handle_event(shift_key(KC::End)).expect("shift+end");
        assert_eq!(app.selected_text(), "ab");
        app.handle_event(ctrl_key('a')).expect("select all");
        assert_eq!(app.selected_text(), "ab\ncdef");
        assert_eq!(app.view().selection, app.selection());
        app.handle_event(key(KC::Char('x'))).expect("replace all");
        assert_eq!(app.buffer_text(), "x");
    }

    #[test]
    fn paste_replaces_selection() {
        let mut app = make_app("hello");
        app.handle_event(ctrl_key('a')).expect("select all");
        app.handle_event(TerminalEvent::Paste("bye".to_owned()))
            .expect("paste");
        assert_eq!(app.buffer_text(), "bye");
        assert_eq!(app.selection(), None);
    }

    /// Clipboard double backed by shared state, plus a failing variant.
    #[derive(Clone)]
    struct SharedClipboard(std::sync::Arc<std::sync::Mutex<String>>);

    impl tide_clipboard_api::Clipboard for SharedClipboard {
        fn get_text(&mut self) -> Result<String, tide_clipboard_api::ClipboardError> {
            let text = self.0.lock().expect("lock").clone();
            if text.is_empty() {
                Err(tide_clipboard_api::ClipboardError::ContentNotAvailable)
            } else {
                Ok(text)
            }
        }

        fn set_text(&mut self, text: &str) -> Result<(), tide_clipboard_api::ClipboardError> {
            *self.0.lock().expect("lock") = text.to_owned();
            Ok(())
        }
    }

    struct FailingClipboard;

    impl tide_clipboard_api::Clipboard for FailingClipboard {
        fn get_text(&mut self) -> Result<String, tide_clipboard_api::ClipboardError> {
            Err(tide_clipboard_api::ClipboardError::Unavailable(
                "no display".to_owned(),
            ))
        }

        fn set_text(&mut self, _text: &str) -> Result<(), tide_clipboard_api::ClipboardError> {
            Err(tide_clipboard_api::ClipboardError::Unavailable(
                "no display".to_owned(),
            ))
        }
    }

    /// Selects the first `n` graphemes (Shift+Right from the start).
    fn select_range(app: &mut App<CropBuffer, PulldownParser>, n: usize) {
        for _ in 0..n {
            app.handle_event(shift_key(KC::Right)).expect("extend");
        }
    }

    #[test]
    fn copy_is_non_destructive_and_ctrl_v_pastes_yank() {
        let mut app = make_app("hello");
        select_range(&mut app, 2); // no provider: yank buffer only
        app.handle_event(ctrl_key('c')).expect("copy");
        assert_eq!(app.buffer_text(), "hello");
        assert!(!app.is_modified(), "copy must not mark the buffer edited");
        assert_eq!(app.yanked_text(), "he");
        assert_eq!(app.selected_text(), "he", "copy keeps the selection");
        app.handle_event(key(KC::End)).expect("end");
        app.handle_event(ctrl_key('v')).expect("paste");
        assert_eq!(app.buffer_text(), "hellohe");
    }

    #[test]
    fn cut_deletes_selection_undoably_and_paste_reinserts() {
        let mut app = make_app("hello");
        select_range(&mut app, 2);
        app.handle_event(ctrl_key('x')).expect("cut");
        assert_eq!(app.buffer_text(), "llo");
        assert_eq!(app.yanked_text(), "he");
        assert_eq!(app.selection(), None);
        app.handle_event(ctrl_key('z')).expect("undo cut");
        assert_eq!(app.buffer_text(), "hello");
        app.handle_event(ctrl_key('v')).expect("paste cut text");
        assert_eq!(app.buffer_text(), "hehello");
    }

    #[test]
    fn copy_writes_provider_and_paste_prefers_provider_text() {
        let shared = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let mut app = make_app("hello").with_clipboard(SharedClipboard(shared.clone()));
        select_range(&mut app, 2);
        app.handle_event(ctrl_key('c')).expect("copy");
        assert_eq!(*shared.lock().expect("lock"), "he");
        // Simulate another app copying "OUT" meanwhile: Ctrl+V pastes it,
        // replacing the still-active selection atomically.
        *shared.lock().expect("lock") = "OUT".to_owned();
        app.handle_event(ctrl_key('v')).expect("paste");
        assert_eq!(app.buffer_text(), "OUTllo");
        assert_eq!(app.yanked_text(), "he", "yank is not clobbered by paste");
        app.handle_event(ctrl_key('z')).expect("undo paste");
        assert_eq!(app.buffer_text(), "hello");
    }

    #[test]
    fn failing_provider_falls_back_to_yank() {
        let mut app = make_app("ab").with_clipboard(FailingClipboard);
        app.handle_event(ctrl_key('a')).expect("select all");
        app.handle_event(ctrl_key('c')).expect("copy");
        assert_eq!(app.yanked_text(), "ab");
        app.handle_event(key(KC::End)).expect("end");
        app.handle_event(ctrl_key('v')).expect("paste via yank");
        assert_eq!(app.buffer_text(), "abab");
    }

    #[test]
    fn copy_cut_and_paste_without_selection_or_text_are_noops() {
        let mut app = make_app("x");
        app.handle_event(ctrl_key('c')).expect("copy noop");
        assert!(
            app.status().contains("Nothing selected"),
            "{}",
            app.status()
        );
        app.handle_event(ctrl_key('x')).expect("cut noop");
        assert_eq!(app.buffer_text(), "x");
        assert!(!app.is_modified());
        app.handle_event(ctrl_key('v')).expect("paste noop");
        assert_eq!(app.buffer_text(), "x");
        assert!(!app.is_modified());
    }

    #[test]
    fn save_without_path_is_graceful() {
        let mut app = make_app("x");
        app.handle_event(ctrl_key('s')).expect("save noop");
        assert!(
            app.status().contains("cannot save"),
            "status: {}",
            app.status()
        );
    }
}
