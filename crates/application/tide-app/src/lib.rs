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
#[derive(Debug, Clone, PartialEq, Eq)]
enum EditorAction {
    InsertText(String),
    Backspace,
    Delete,
    MoveLeft,
    MoveRight,
    MoveUp,
    MoveDown,
    MoveHome,
    MoveEnd,
    PageUp,
    PageDown,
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
    match key.code {
        KeyCode::Char('s') if ctrl => EditorAction::Save,
        KeyCode::Char('q') if ctrl => EditorAction::Quit,
        KeyCode::Char('z') if ctrl => EditorAction::Undo,
        KeyCode::Char('y') if ctrl => EditorAction::Redo,
        KeyCode::Char(c) if !ctrl && !alt => EditorAction::InsertText(c.to_string()),
        KeyCode::Tab if !ctrl => EditorAction::InsertText("\t".to_owned()),
        KeyCode::Enter => EditorAction::InsertText("\n".to_owned()),
        KeyCode::Backspace => EditorAction::Backspace,
        KeyCode::Delete => EditorAction::Delete,
        KeyCode::Left => EditorAction::MoveLeft,
        KeyCode::Right => EditorAction::MoveRight,
        KeyCode::Up => EditorAction::MoveUp,
        KeyCode::Down => EditorAction::MoveDown,
        KeyCode::Home => EditorAction::MoveHome,
        KeyCode::End => EditorAction::MoveEnd,
        KeyCode::PageUp => EditorAction::PageUp,
        KeyCode::PageDown => EditorAction::PageDown,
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
                    self.refresh()?;
                }
                Ok(Action::Redraw)
            }
            EditorAction::Redo => {
                if let Some(cursor) = self.history.redo(&mut self.buffer)? {
                    self.cursor = cursor.min(self.buffer.byte_len());
                    self.refresh()?;
                }
                Ok(Action::Redraw)
            }
            EditorAction::InsertText(text) => {
                self.insert_text(&text)?;
                Ok(Action::Redraw)
            }
            EditorAction::Backspace => {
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
                Ok(Action::Redraw)
            }
            EditorAction::Delete => {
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
                Ok(Action::Redraw)
            }
            EditorAction::MoveLeft => {
                self.cursor = prev_grapheme_boundary(&self.buffer.text(), self.cursor);
                self.after_cursor_move()
            }
            EditorAction::MoveRight => {
                self.cursor = next_grapheme_boundary(&self.buffer.text(), self.cursor);
                self.after_cursor_move()
            }
            EditorAction::MoveUp => {
                self.move_visual(-1);
                self.after_cursor_move()
            }
            EditorAction::MoveDown => {
                self.move_visual(1);
                self.after_cursor_move()
            }
            EditorAction::MoveHome => {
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
            EditorAction::MoveEnd => {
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
            EditorAction::PageUp => {
                let page = self.body_rows() as isize;
                for _ in 0..page {
                    self.move_visual(-1);
                }
                self.after_cursor_move()
            }
            EditorAction::PageDown => {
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

    fn insert_text(&mut self, text: &str) -> Result<(), AppError> {
        if text.is_empty() {
            return Ok(());
        }
        let at = self.cursor;
        self.history.insert(&mut self.buffer, at, text, at)?;
        self.cursor = at + text.len();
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
