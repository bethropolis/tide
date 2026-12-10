//! Input interpretation: the pure key-to-[`EditorAction`] mapping and
//! top-level event dispatch (resize / paste / key / mouse), including
//! modal dispatch to the palette and explorer before normal editing.

use tide_buffer_api::{SourceRange, TextBuffer};
use tide_hit_test::{CellPosition, position_of_source, source_at};
use tide_markdown_api::MarkdownParser;
use tide_terminal_api::{KeyCode, KeyEvent, TerminalEvent};
use tide_text::{next_grapheme_boundary, prev_grapheme_boundary};
use tide_types::ByteOffset;

use crate::App;
use crate::types::{Action, AppError};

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
    ToggleTask,
    CopyLinkDestination,
    Quit,
    None,
}

/// Maps a key event to an editor action. Pure; modal dispatch (palette,
/// explorer) happens in the event handlers before this mapping is used.
///
/// Keybindings of note (normal mode; the modal palette does not
/// honour these, while the explorer sidebar lets them fall through
/// to normal editing like other non-navigation keys):
///
/// - `Ctrl+T` toggles the GFM task marker (`[ ]` <-> `[x]`) of the
///   block containing the cursor (`ToggleTask`).
/// - `Alt+Enter` copies the destination of the link/image span under
///   the cursor (`CopyLinkDestination`). Alt+Enter is chosen over
///   Ctrl+Enter because Tide does not enable the Kitty keyboard
///   enhancement protocol: on classic terminals Ctrl+Enter sends the
///   same CR byte as plain Enter and is indistinguishable from it,
///   whereas Alt+Enter arrives as a distinct ESC-prefixed event that
///   the crossterm adapter maps to `KeyCode::Enter` with the ALT
///   modifier set.
///
/// `Ctrl+S`/`Ctrl+Q`/`Ctrl+Z`/`Ctrl+Y` etc. are unchanged.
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
        KeyCode::Char('t' | 'T') if ctrl => EditorAction::ToggleTask,
        KeyCode::Char(c) if !ctrl && !alt => EditorAction::InsertText(c.to_string()),
        KeyCode::Tab if !ctrl => EditorAction::InsertText("\t".to_owned()),
        KeyCode::Enter if alt => EditorAction::CopyLinkDestination,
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

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Handles one terminal event.
    pub fn handle_event(&mut self, event: TerminalEvent) -> Result<Action, AppError> {
        match event {
            TerminalEvent::Resize { width, height } => {
                self.width = width.max(1);
                self.height = height.max(1);
                self.refresh()?;
                // A new height changes how many palette items fit.
                self.ensure_palette_selection_visible();
                Ok(Action::Redraw)
            }
            TerminalEvent::Paste(text) => {
                // The palette is modal for keys; bracketed paste must
                // not bypass it into the buffer. While it is open,
                // paste extends the query instead (CR/LF stripped:
                // the query is single-line).
                if self.palette.is_some() {
                    self.paste_into_palette(&text);
                    Ok(Action::Redraw)
                } else {
                    self.insert_text(&text)?;
                    Ok(Action::Redraw)
                }
            }
            TerminalEvent::Key(key) => self.handle_key(&key),
            TerminalEvent::Mouse(mouse) => self.handle_mouse(&mouse),
        }
    }

    pub(crate) fn handle_key(&mut self, key: &KeyEvent) -> Result<Action, AppError> {
        // KeyKind decision (wave 2): `Repeat` (terminal autorepeat) is
        // handled exactly like `Press`, preserving the pre-wave-1
        // behaviour where the backend conflated the two — holding a
        // key down keeps typing/moving. Releases never reach this
        // layer (the crossterm backend drops them; `KeyKind` has no
        // release variant), so there is nothing to filter out here.
        // Modal dispatch below sees repeats the same way, so palette
        // and explorer autorepeat behaves like repeated presses too.
        //
        // Modal overlays get first claim on keys: the palette captures
        // typing/arrows entirely; the explorer captures its navigation
        // keys (other keys fall through to normal editing).
        if self.palette.is_some() {
            return self.handle_palette_key(key);
        }
        let ctrl = key.modifiers.control();
        if let KeyCode::Char(c) = key.code {
            if ctrl && c.eq_ignore_ascii_case(&'e') {
                self.show_explorer = !self.show_explorer;
                if self.show_explorer {
                    // Reopening keeps the user's place (clamped to
                    // the visible range) instead of jumping to row 0.
                    self.clamp_explorer_selected();
                }
                return Ok(Action::Redraw);
            }
            if ctrl && c.eq_ignore_ascii_case(&'p') {
                self.open_palette();
                return Ok(Action::Redraw);
            }
        }
        if self.show_explorer
            && let Some(action) = self.handle_explorer_key(key)?
        {
            return Ok(action);
        }
        match action_for(key) {
            EditorAction::Quit => Ok(Action::Quit),
            EditorAction::None => Ok(Action::None),
            EditorAction::Save => {
                self.save()?;
                Ok(Action::Redraw)
            }
            EditorAction::Undo => {
                if let Some(cursor) = self.history.undo(&mut self.buffer)? {
                    self.cursor = cursor.get().min(self.buffer.byte_len());
                    self.selection_anchor = None;
                    self.refresh()?;
                }
                Ok(Action::Redraw)
            }
            EditorAction::Redo => {
                if let Some(cursor) = self.history.redo(&mut self.buffer)? {
                    self.cursor = cursor.get().min(self.buffer.byte_len());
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
            EditorAction::ToggleTask => self.toggle_task_at_cursor(),
            EditorAction::CopyLinkDestination => Ok(self.copy_link_destination()),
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
                    let start =
                        prev_grapheme_boundary(&self.buffer.text(), ByteOffset(self.cursor)).get();
                    if start < self.cursor {
                        self.history.delete(
                            &mut self.buffer,
                            SourceRange {
                                start: ByteOffset(start),
                                end: ByteOffset(self.cursor),
                            },
                            ByteOffset(self.cursor),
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
                    let end =
                        next_grapheme_boundary(&self.buffer.text(), ByteOffset(self.cursor)).get();
                    if end > self.cursor {
                        self.history.delete(
                            &mut self.buffer,
                            SourceRange {
                                start: ByteOffset(self.cursor),
                                end: ByteOffset(end),
                            },
                            ByteOffset(self.cursor),
                        )?;
                        self.refresh()?;
                    }
                }
                Ok(Action::Redraw)
            }
            EditorAction::MoveLeft(extend) => {
                if !extend && let Some(range) = self.selection() {
                    // Plain Left collapses to the selection start.
                    self.cursor = range.start.get();
                    self.selection_anchor = None;
                } else {
                    self.prepare_move(extend);
                    self.cursor =
                        prev_grapheme_boundary(&self.buffer.text(), ByteOffset(self.cursor)).get();
                }
                self.after_cursor_move()
            }
            EditorAction::MoveRight(extend) => {
                if !extend && let Some(range) = self.selection() {
                    // Plain Right collapses to the selection end.
                    self.cursor = range.end.get();
                    self.selection_anchor = None;
                } else {
                    self.prepare_move(extend);
                    self.cursor =
                        next_grapheme_boundary(&self.buffer.text(), ByteOffset(self.cursor)).get();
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
}
