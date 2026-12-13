//! Input interpretation: the pure key-to-[`EditorAction`] mapping and
//! top-level event dispatch (resize / paste / key / mouse).
//!
//! Dispatch order in `handle_key`:
//!
//! 1. The modal palette, outline, find bar, new-file prompt or
//!    help overlay (when open) claims every key; they are mutually
//!    exclusive overlays (help last of the five).
//! 2. `Ctrl+E` (explorer toggle), `Ctrl+P` (palette), `Ctrl+O`
//!    (outline), `Ctrl+F` (find), `Ctrl+G`/`F1` (help), `Ctrl+N`
//!    (new file), `Ctrl+R` (edit-mode toggle — ruling B: also with
//!    explorer focus) and `Ctrl+S`
//!    on an unnamed buffer (Save As) are intercepted, in both
//!    modes and either pane focus. The new-file prompt belongs to
//!    the document pane, so opening it moves focus there (like
//!    `Ctrl+F`); under a modal overlay `Ctrl+N`/`Ctrl+S` never
//!    reach this step — the overlay claims them first (inside
//!    find, `Ctrl+N` keeps its next-match meaning).
//! 3. When the explorer pane is focused, global Ctrl commands and
//!    `Alt+Enter` still run, then the explorer handler owns the key
//!    (no fall-through document editing).
//! 4. Otherwise the document pane handler runs for the current
//!    [`EditorMode`]: Insert mode is the pre-modal behaviour (plus
//!    `Esc` → Normal and `Ctrl+Home`/`Ctrl+End`), Normal mode is
//!    navigation/commands only (printable keys never insert).
//!
//! `Esc` never quits in any mode or pane; `Ctrl+Q` is the only quit
//! key from the document.

use tide_buffer_api::{SourceRange, TextBuffer};
use tide_hit_test::{CellPosition, position_of_source_snapped, source_at};
use tide_markdown_api::MarkdownParser;
use tide_terminal_api::{KeyCode, KeyEvent, TerminalEvent};
use tide_text::next_grapheme_boundary;
use tide_types::ByteOffset;

use crate::App;
use crate::app::EditGroupKind;
use crate::edit::source_line_bounds;
use crate::types::{Action, AppError, EditorMode, FileKind, NewFilePromptKind, PaneFocus};

/// Editor actions derived from terminal events (input interpretation layer).
///
/// Movement variants carry whether Shift was held (`extend`): `true`
/// extends the selection from its anchor, `false` moves the cursor and
/// collapses any selection.
#[derive(Debug, Clone, PartialEq, Eq)]
enum EditorAction {
    InsertText(String),
    /// Typed Enter (Insert mode): inserts the buffer's cached
    /// dominant line ending (B16) rather than a bare `"\n"`. Kept
    /// distinct from `InsertText` so the ending is resolved at
    /// execution time, where the cache lives.
    InsertLineEnding,
    Backspace,
    Delete,
    MoveLeft(bool),
    MoveRight(bool),
    MoveUp(bool),
    MoveDown(bool),
    MoveHome(bool),
    MoveEnd(bool),
    MoveDocumentStart(bool),
    MoveDocumentEnd(bool),
    HalfPageUp(bool),
    HalfPageDown(bool),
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

/// Maps a key event to an editor action for Insert-mode document
/// editing. Pure; modal/pane/mode dispatch happens in the event
/// handlers before this mapping is used for document keys.
///
/// Keybindings of note:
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
/// - `Ctrl+Home`/`Ctrl+End` jump to the document start/end (both
///   modes; plain Home/End stay visual-line).
/// - `Esc` maps to `None` here: the Insert-mode handler intercepts
///   it to switch to Normal mode. It never quits.
///
/// `Ctrl+S`/`Ctrl+Q`/`Ctrl+Z`/`Ctrl+Y` etc. are unchanged.
fn action_for(key: &KeyEvent) -> EditorAction {
    let ctrl = key.modifiers.control();
    let alt = key.modifiers.alt();
    let extend = key.modifiers.shift();
    match key.code {
        KeyCode::Char('s' | 'S') if ctrl => EditorAction::Save,
        KeyCode::Char('q' | 'Q') if ctrl => EditorAction::Quit,
        KeyCode::Char('z') if ctrl && !extend => EditorAction::Undo,
        // Terminals report Ctrl+Shift+Z as Char('Z') (the Shift flag
        // may or may not also be set); a shift-flagged lowercase 'z'
        // is the synthetic spelling of the same chord.
        KeyCode::Char('Z') if ctrl => EditorAction::Redo,
        KeyCode::Char('z') if ctrl && extend => EditorAction::Redo,
        KeyCode::Char('y' | 'Y') if ctrl => EditorAction::Redo,
        KeyCode::Char('a' | 'A') if ctrl => EditorAction::SelectAll,
        KeyCode::Char('c' | 'C') if ctrl => EditorAction::Copy,
        KeyCode::Char('x' | 'X') if ctrl => EditorAction::Cut,
        KeyCode::Char('v' | 'V') if ctrl => EditorAction::PasteFromClipboard,
        KeyCode::Char('t' | 'T') if ctrl => EditorAction::ToggleTask,
        KeyCode::Home if ctrl => EditorAction::MoveDocumentStart(extend),
        KeyCode::End if ctrl => EditorAction::MoveDocumentEnd(extend),
        KeyCode::Char(c) if !ctrl && !alt => EditorAction::InsertText(c.to_string()),
        KeyCode::Tab if !ctrl => EditorAction::InsertText("\t".to_owned()),
        KeyCode::BackTab if !ctrl => EditorAction::InsertText("\t".to_owned()),
        KeyCode::Enter if alt => EditorAction::CopyLinkDestination,
        KeyCode::Enter => EditorAction::InsertLineEnding,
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
        // Handled by the mode dispatch (Insert Esc -> Normal).
        KeyCode::Esc => EditorAction::None,
        _ => EditorAction::None,
    }
}

/// The global Ctrl commands that run in both editor modes (and,
/// via the explorer-focus dispatch, with either pane focused):
/// quit, save, task toggle, clipboard copy/cut/paste, undo/redo and
/// select-all. `Ctrl+E`/`Ctrl+P` are intercepted earlier in
/// `handle_key`; `Ctrl+D`/`Ctrl+U` and `Ctrl+Home`/`Ctrl+End` are
/// Normal-mode document commands handled there, not here.
fn global_ctrl_action(key: &KeyEvent) -> Option<EditorAction> {
    if !key.modifiers.control() {
        return None;
    }
    let extend = key.modifiers.shift();
    match key.code {
        KeyCode::Char('q' | 'Q') => Some(EditorAction::Quit),
        KeyCode::Char('s' | 'S') => Some(EditorAction::Save),
        KeyCode::Char('t' | 'T') => Some(EditorAction::ToggleTask),
        KeyCode::Char('c' | 'C') => Some(EditorAction::Copy),
        KeyCode::Char('x' | 'X') => Some(EditorAction::Cut),
        KeyCode::Char('v' | 'V') => Some(EditorAction::PasteFromClipboard),
        KeyCode::Char('a' | 'A') => Some(EditorAction::SelectAll),
        KeyCode::Char('z') if !extend => Some(EditorAction::Undo),
        KeyCode::Char('Z') => Some(EditorAction::Redo),
        KeyCode::Char('z') => Some(EditorAction::Redo),
        KeyCode::Char('y' | 'Y') => Some(EditorAction::Redo),
        _ => None,
    }
}

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Handles one terminal event.
    ///
    /// Two-step confirmations (dirty quit B12, external-change save
    /// B13) arm on their first key and fire on the second
    /// *consecutive* one: any other event disarms both. And a
    /// recoverable I/O error escaping a handler is converted to a
    /// status line + redraw here (B01) — `Err` is reserved for
    /// invariant breaks (buffer/history/parse), the only failures
    /// the terminal loop still treats as fatal.
    pub fn handle_event(&mut self, event: TerminalEvent) -> Result<Action, AppError> {
        match &event {
            TerminalEvent::Key(key) => {
                let ctrl_char = |want: char| {
                    key.modifiers.control()
                        && matches!(key.code, KeyCode::Char(c) if c.eq_ignore_ascii_case(&want))
                };
                if !ctrl_char('q') {
                    self.pending_quit = false;
                }
                if !ctrl_char('s') {
                    self.save_overwrite_armed = false;
                }
            }
            _ => {
                self.pending_quit = false;
                self.save_overwrite_armed = false;
            }
        }
        let result = match event {
            TerminalEvent::Resize { width, height } => {
                self.width = width.max(1);
                self.height = height.max(1);
                // Force-sync (off-thread doc §3.2 table): the width
                // just changed, so the new frame lays out now, never
                // stale; a render in flight from the old width is
                // superseded by the sync adoption (and would drop on
                // the width check besides).
                self.refresh_force_sync()?;
                // A new height changes how many palette/outline items fit.
                self.ensure_palette_selection_visible();
                self.ensure_outline_selection_visible();
                self.ensure_help_selection_visible();
                // ...and how many explorer entries fit: clamp the
                // independent sidebar scroll offset to the new page.
                self.clamp_explorer_scroll();
                // B05: growing the window must clamp scroll_line to
                // the last full window (no blank rows past the end),
                // and shrinking must pull the cursor back into view.
                self.ensure_cursor_visible();
                Ok(Action::Redraw)
            }
            TerminalEvent::Paste(text) => {
                // The palette is modal for keys; bracketed paste must
                // not bypass it into the buffer. While it is open,
                // paste extends the query instead (CR/LF stripped:
                // the query is single-line). While the explorer pane
                // is focused, paste is ignored like printable keys.
                // Otherwise paste inserts in either editor mode
                // (like the global Ctrl+V command).
                if self.palette.is_some() {
                    self.paste_into_palette(&text);
                    Ok(Action::Redraw)
                } else if self.newfile.is_some() {
                    // Same single-line treatment as the palette:
                    // paste extends the prompt text, never the buffer.
                    self.paste_into_newfile(&text);
                    Ok(Action::Redraw)
                } else if self.find.is_some() {
                    self.paste_into_find(&text)?;
                    Ok(Action::Redraw)
                } else if self.outline.is_some() || self.help.is_some() {
                    // The outline picker / help overlay have no query:
                    // paste is ignored rather than leaking into the
                    // buffer behind them.
                    Ok(Action::None)
                } else if self.focus == PaneFocus::Explorer {
                    self.status = "Explorer focused: paste ignored".to_owned();
                    Ok(Action::Redraw)
                } else {
                    self.insert_text(&text)?;
                    Ok(Action::Redraw)
                }
            }
            TerminalEvent::Key(key) => self.handle_key(&key),
            TerminalEvent::Mouse(mouse) => self.handle_mouse(&mouse),
        };
        match result {
            Err(AppError::Io(message)) => {
                self.status = message;
                Ok(Action::Redraw)
            }
            other => other,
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
        // The palette and outline are modal and get first claim on
        // keys (only one can be open). Then Ctrl+E/Ctrl+P/Ctrl+O are
        // intercepted in both modes and either pane focus. Then an
        // explorer-focused pane runs global Ctrl commands and its own
        // navigation (no document fall-through). Finally the document
        // pane dispatches on the editor mode.
        if self.palette.is_some() {
            return self.handle_palette_key(key);
        }
        if self.outline.is_some() {
            return self.handle_outline_key(key);
        }
        if self.find.is_some() {
            return self.handle_find_key(key);
        }
        if self.newfile.is_some() {
            return self.handle_newfile_key(key);
        }
        if self.help.is_some() {
            // After palette/outline/find/newfile (they win — e.g.
            // Ctrl+G inside find does nothing), before the global
            // interceptions below: help's own handler closes help
            // and delegates Ctrl+P/Ctrl+F/Ctrl+N/Ctrl+O.
            return self.handle_help_key(key);
        }
        let ctrl = key.modifiers.control();
        if let KeyCode::Char(c) = key.code {
            if ctrl && c.eq_ignore_ascii_case(&'e') {
                self.show_explorer = !self.show_explorer;
                // Toggling the sidebar always ends on document
                // focus: opening keeps/becomes Document focus, and
                // closing while explorer-focused returns focus to
                // the document.
                self.focus_document();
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
            if ctrl && c.eq_ignore_ascii_case(&'o') {
                return Ok(self.toggle_outline());
            }
            if ctrl && c.eq_ignore_ascii_case(&'f') {
                // Find always belongs to the document pane.
                self.focus_document();
                return self.open_find();
            }
            if ctrl && c.eq_ignore_ascii_case(&'n') {
                // New file (both modes, either pane; the prompt
                // itself moves focus to the document). Unreached
                // while a modal overlay is open — see step 1 above.
                return Ok(self.open_newfile_prompt(NewFilePromptKind::New));
            }
            if ctrl && c.eq_ignore_ascii_case(&'g') {
                // Help (plan §5: Ctrl+G primary, F1 alias below,
                // `?` in Normal). Global like Ctrl+F: both modes
                // and either pane focus. Unreached while another
                // modal overlay is open (step 1 above wins).
                return Ok(self.toggle_help());
            }
            if ctrl && c.eq_ignore_ascii_case(&'r') {
                // Edit-mode toggle (plan §1 step 3): Normal -> Insert
                // via `enter_insert_mode_at` (read-only refusal fires
                // there unchanged), Insert -> Normal via the exact
                // Esc path (`exit_insert_mode`). Intercepted here —
                // after the modal claims above, before the
                // explorer-focus dispatch — so it runs in both modes
                // and either pane focus (ruling B) but is ignored
                // while a modal overlay is open, and never reaches
                // `action_for` as text.
                return self.toggle_editor_mode();
            }
            if ctrl && c.eq_ignore_ascii_case(&'s') && self.path.is_none() {
                // Save As: Ctrl+S on an unnamed buffer names it
                // instead of the old dead-end status. A named
                // buffer's Ctrl+S falls through to the usual save
                // action below (including under explorer focus).
                return Ok(self.open_newfile_prompt(NewFilePromptKind::SaveAs));
            }
        }
        if key.code == KeyCode::F(1) {
            // F1 alias for help (both modes, either pane; see Ctrl+G).
            return Ok(self.toggle_help());
        }
        // Invariant guard: focus cannot rest on a hidden sidebar.
        if self.focus == PaneFocus::Explorer && !self.show_explorer {
            self.focus_document();
        }
        if self.focus == PaneFocus::Explorer {
            if key.modifiers.alt() && key.code == KeyCode::Enter {
                return Ok(self.copy_link_destination());
            }
            if let Some(action) = global_ctrl_action(key) {
                return self.execute_document_action(action);
            }
            return self.handle_explorer_key(key);
        }
        match self.mode {
            EditorMode::Insert => self.handle_insert_key(key),
            EditorMode::Normal => self.handle_normal_key(key),
        }
    }

    /// Insert-mode document keys: the pre-modal behaviour (typing
    /// inserts, Enter/Tab insert, arrows move, Backspace/Delete
    /// edit), except `Esc` switches to Normal mode (keeping cursor
    /// and selection) and `Ctrl+Home`/`Ctrl+End` jump to the
    /// document start/end (via `action_for`).
    fn handle_insert_key(&mut self, key: &KeyEvent) -> Result<Action, AppError> {
        if key.code == KeyCode::Esc {
            return self.exit_insert_mode();
        }
        self.execute_document_action(action_for(key))
    }

    /// Leaves Insert mode for Normal, keeping cursor and selection
    /// (the Esc-arm path in `handle_insert_key`; `Ctrl+R` in Insert
    /// shares it exactly for behaviour parity).
    fn exit_insert_mode(&mut self) -> Result<Action, AppError> {
        self.mode = EditorMode::Normal;
        self.end_edit_group();
        self.refresh()?;
        self.ensure_cursor_visible();
        Ok(Action::Redraw)
    }

    /// `Ctrl+R` edit-mode toggle: Normal enters Insert at the cursor
    /// (via `enter_insert_mode_at`, so a read-only file refuses with
    /// its status hint and stays Normal); Insert exits to Normal via
    /// the Esc path (`exit_insert_mode`).
    fn toggle_editor_mode(&mut self) -> Result<Action, AppError> {
        match self.mode {
            EditorMode::Normal => self.enter_insert_mode_at(self.cursor),
            EditorMode::Insert => self.exit_insert_mode(),
        }
    }

    /// Normal-mode document keys. Global Ctrl commands run first;
    /// then `Ctrl+D`/`Ctrl+U` (half page) and `Ctrl+Home`/`Ctrl+End`
    /// (document start/end); `Esc` clears the selection; `Tab`/
    /// `BackTab` switch focus to the explorer when it is shown;
    /// Enter/Space are contextual (task toggle, details fold, link
    /// activation, else enter Insert); arrows/Home/End/Page keys move (Shift
    /// extends); `hjkl` move like the arrows (Shift extends);
    /// `g` jumps to the document start (single key), `G` to the
    /// end; `i`/`a`/`I`/`A`/`o`/`O` enter Insert at the computed
    /// position; `u` undoes; `y` yanks (selection, else the code
    /// block under the cursor); `/` opens find; `n`/`N` repeat the
    /// last find query; `p` toggles an opened image file between
    /// Preview and Source (no-op otherwise). Every other printable key is ignored —
    /// Normal mode never inserts — as are Backspace/Delete.
    fn handle_normal_key(&mut self, key: &KeyEvent) -> Result<Action, AppError> {
        let ctrl = key.modifiers.control();
        let alt = key.modifiers.alt();
        let extend = key.modifiers.shift();
        if ctrl {
            let action = match key.code {
                KeyCode::Char('d' | 'D') => Some(EditorAction::HalfPageDown(extend)),
                KeyCode::Char('u' | 'U') => Some(EditorAction::HalfPageUp(extend)),
                KeyCode::Home => Some(EditorAction::MoveDocumentStart(extend)),
                KeyCode::End => Some(EditorAction::MoveDocumentEnd(extend)),
                _ => None,
            };
            if let Some(action) = action {
                return self.execute_document_action(action);
            }
            if let Some(action) = global_ctrl_action(key) {
                return self.execute_document_action(action);
            }
            // Other Ctrl+character chords are ignored. Ctrl+arrows
            // and Ctrl+PageUp/PageDown fall through to the movement
            // keys below (modifier-blind movement, as before).
            if matches!(key.code, KeyCode::Char(_)) {
                return Ok(Action::None);
            }
        }
        if alt {
            if key.code == KeyCode::Enter {
                return Ok(self.copy_link_destination());
            }
            return Ok(Action::None);
        }
        if key.code == KeyCode::Esc {
            // Clear the selection (focus is already the document).
            self.selection_anchor = None;
            return self.after_cursor_move();
        }
        if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
            if self.show_explorer {
                self.focus_explorer();
                return Ok(Action::Redraw);
            }
            self.status = "Explorer is closed".to_owned();
            return Ok(Action::Redraw);
        }
        if key.code == KeyCode::Enter || matches!(key.code, KeyCode::Char(' ')) {
            return self.handle_normal_enter_or_space();
        }
        let action = match key.code {
            KeyCode::Left => Some(EditorAction::MoveLeft(extend)),
            KeyCode::Right => Some(EditorAction::MoveRight(extend)),
            KeyCode::Up => Some(EditorAction::MoveUp(extend)),
            KeyCode::Down => Some(EditorAction::MoveDown(extend)),
            KeyCode::Home => Some(EditorAction::MoveHome(extend)),
            KeyCode::End => Some(EditorAction::MoveEnd(extend)),
            KeyCode::PageUp => Some(EditorAction::PageUp(extend)),
            KeyCode::PageDown => Some(EditorAction::PageDown(extend)),
            _ => None,
        };
        if let Some(action) = action {
            return self.execute_document_action(action);
        }
        if let KeyCode::Char(c) = key.code {
            return self.handle_normal_char(c, extend);
        }
        Ok(Action::None)
    }

    /// Contextual Enter/Space in Normal mode, in order: toggle the
    /// task under the cursor, fold/unfold the `<details>` whose
    /// summary (or Open line) is under the cursor, activate the
    /// link under the cursor, else enter Insert mode at the cursor
    /// (inserting nothing).
    fn handle_normal_enter_or_space(&mut self) -> Result<Action, AppError> {
        if self
            .command_block_at_cursor()
            .is_some_and(|block| block.task.is_some())
        {
            return self.toggle_task_at_cursor();
        }
        if self.toggle_details_at_cursor() {
            return Ok(Action::Redraw);
        }
        if let Some(destination) = self.activatable_link_destination_at_cursor() {
            return self.activate_link_destination(&destination);
        }
        // Read-only code files have no Insert mode: refuse the
        // fallback without changing the mode.
        if self.refuse_read_only() {
            return Ok(Action::Redraw);
        }
        self.mode = EditorMode::Insert;
        self.refresh()?;
        self.ensure_cursor_visible();
        Ok(Action::Redraw)
    }

    /// Normal-mode character commands (see `handle_normal_key`).
    /// `h`/`j`/`k`/`l` follow the arrows; uppercase spellings and a
    /// Shift flag on the lowercase key both extend the selection.
    /// Any other printable character is ignored (no edit).
    fn handle_normal_char(&mut self, c: char, extend: bool) -> Result<Action, AppError> {
        match c {
            'h' | 'H' => self.execute_document_action(EditorAction::MoveLeft(extend || c == 'H')),
            'l' | 'L' => self.execute_document_action(EditorAction::MoveRight(extend || c == 'L')),
            'j' | 'J' => self.execute_document_action(EditorAction::MoveDown(extend || c == 'J')),
            'k' | 'K' => self.execute_document_action(EditorAction::MoveUp(extend || c == 'K')),
            // Single-key document start (no `gg` chord).
            'g' => {
                self.prepare_move(false);
                self.cursor = 0;
                self.after_cursor_move()
            }
            'G' => {
                self.prepare_move(false);
                self.cursor = self.buffer.byte_len();
                self.after_cursor_move()
            }
            'i' => self.enter_insert_mode_at(self.cursor),
            'a' => {
                let text = self.buffer.text();
                let (_, line_end) = source_line_bounds(&text, self.cursor);
                let next = next_grapheme_boundary(&text, ByteOffset(self.cursor))
                    .get()
                    .min(line_end);
                self.enter_insert_mode_at(next)
            }
            'I' => {
                let text = self.buffer.text();
                let (line_start, _) = source_line_bounds(&text, self.cursor);
                self.enter_insert_mode_at(line_start)
            }
            'A' => {
                let text = self.buffer.text();
                let (_, line_end) = source_line_bounds(&text, self.cursor);
                self.enter_insert_mode_at(line_end)
            }
            'o' => self.open_line_below(),
            'O' => self.open_line_above(),
            'u' => self.execute_document_action(EditorAction::Undo),
            'y' => self.yank_selection_or_code_block(),
            '/' => self.open_find(),
            // `?` opens help in Normal only (Insert types it via
            // `action_for`); `n` below stays repeat-find (§5).
            '?' => Ok(self.open_help()),
            'n' => self.repeat_find(true),
            'N' => self.repeat_find(false),
            // `p` toggles an opened image file between its rendered
            // Preview and its plain source view (SVG text; a raster's
            // empty buffer). Image-only: a no-op everywhere else
            // (preserving the previously unbound key's `None`).
            // Both views stay read-only, so this can never enable
            // editing — Insert entry is refused for images anyway.
            'p' if self.file_kind == FileKind::Image => {
                self.image_preview = !self.image_preview;
                if self.image_preview {
                    self.cursor = 0;
                    self.selection_anchor = None;
                }
                self.refresh()?;
                self.ensure_cursor_visible();
                Ok(Action::Redraw)
            }
            _ => Ok(Action::None),
        }
    }

    /// Enters Insert mode at `byte`, collapsing any selection, and
    /// re-lays out (the reveal state flips with the mode).
    fn enter_insert_mode_at(&mut self, byte: usize) -> Result<Action, AppError> {
        if self.refuse_read_only() {
            return Ok(Action::Redraw);
        }
        self.cursor = byte.min(self.buffer.byte_len());
        self.selection_anchor = None;
        self.mode = EditorMode::Insert;
        self.refresh()?;
        self.ensure_cursor_visible();
        Ok(Action::Redraw)
    }

    /// Normal-mode `o`: inserts the dominant line ending (B16) at
    /// the current line's end and enters Insert with the cursor
    /// after it, on the new line.
    fn open_line_below(&mut self) -> Result<Action, AppError> {
        if self.refuse_read_only() {
            return Ok(Action::Redraw);
        }
        let text = self.buffer.text();
        let (_, line_end) = source_line_bounds(&text, self.cursor);
        self.cursor = line_end;
        self.selection_anchor = None;
        self.mode = EditorMode::Insert;
        let line_ending = self.line_ending;
        self.insert_text(line_ending)?;
        self.ensure_cursor_visible();
        Ok(Action::Redraw)
    }

    /// Normal-mode `O`: inserts the dominant line ending (B16) at
    /// the current line's start and enters Insert with the cursor
    /// on the new blank line above (i.e. back at the line start,
    /// before the inserted newline).
    fn open_line_above(&mut self) -> Result<Action, AppError> {
        if self.refuse_read_only() {
            return Ok(Action::Redraw);
        }
        let text = self.buffer.text();
        let (line_start, _) = source_line_bounds(&text, self.cursor);
        self.cursor = line_start;
        self.selection_anchor = None;
        self.mode = EditorMode::Insert;
        let line_ending = self.line_ending;
        self.insert_text(line_ending)?;
        self.cursor = line_start;
        self.refresh()?;
        self.ensure_cursor_visible();
        Ok(Action::Redraw)
    }

    /// Executes one document-pane editor action. Shared by the
    /// Insert-mode mapping and the Normal-mode/global commands.
    fn execute_document_action(&mut self, action: EditorAction) -> Result<Action, AppError> {
        // B15: any action that is not itself a groupable edit (or
        // the undo/redo/save paths, which commit the group in their
        // own arm below) ends the open typing group — cursor moves,
        // selection changes and commands each start a fresh undo
        // step for whatever is typed next. InsertText/Backspace/
        // Delete manage the group inside `insert_text`/their arms.
        match &action {
            EditorAction::InsertText(_)
            | EditorAction::InsertLineEnding
            | EditorAction::Backspace
            | EditorAction::Delete
            | EditorAction::Undo
            | EditorAction::Redo
            | EditorAction::Save
            | EditorAction::Quit
            | EditorAction::None => {}
            _ => self.end_edit_group(),
        }
        match action {
            // B12: quitting with unsaved changes asks first; a
            // second consecutive Ctrl+Q (any other event disarms —
            // see `handle_event`) quits without saving.
            EditorAction::Quit => {
                if self.is_modified() && !self.pending_quit {
                    self.pending_quit = true;
                    self.status =
                        "Unsaved changes — Ctrl+Q again to quit without saving".to_owned();
                    Ok(Action::Redraw)
                } else {
                    Ok(Action::Quit)
                }
            }
            EditorAction::None => Ok(Action::None),
            EditorAction::Save => {
                self.save()?;
                Ok(Action::Redraw)
            }
            EditorAction::Undo => {
                self.end_edit_group();
                if let Some(cursor) = self.history.undo(&mut self.buffer)? {
                    self.cursor = cursor.get().min(self.buffer.byte_len());
                    self.selection_anchor = None;
                    self.cursor_priority = true;
                    self.refresh()?;
                }
                Ok(Action::Redraw)
            }
            EditorAction::Redo => {
                self.end_edit_group();
                if let Some(cursor) = self.history.redo(&mut self.buffer)? {
                    self.cursor = cursor.get().min(self.buffer.byte_len());
                    self.selection_anchor = None;
                    self.cursor_priority = true;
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
            EditorAction::InsertLineEnding => {
                // B16: typed Enter inserts the cached dominant
                // ending; `insert_text`'s paste normalisation is
                // idempotent on it in both modes.
                let line_ending = self.line_ending;
                self.insert_text(line_ending)?;
                Ok(Action::Redraw)
            }
            EditorAction::Backspace => {
                // Backspace with no selection edits through history
                // directly, so the read-only guard lives here as well
                // as in `delete_selection`.
                if self.refuse_read_only() {
                    return Ok(Action::Redraw);
                }
                if let Some(range) = self.selection() {
                    self.delete_selection(range)?;
                } else {
                    // `grapheme_before` returns `None` exactly
                    // where the former snapshot helper returned
                    // its `0` sentinel; `unwrap_or(0)` preserves
                    // that, so the guard below is unchanged.
                    let start = self
                        .buffer
                        .grapheme_before(ByteOffset(self.cursor))
                        .map(|b| b.get())
                        .unwrap_or(0);
                    if start < self.cursor {
                        self.ensure_edit_group(EditGroupKind::Backspace);
                        self.history.delete(
                            &mut self.buffer,
                            SourceRange {
                                start: ByteOffset(start),
                                end: ByteOffset(self.cursor),
                            },
                            ByteOffset(self.cursor),
                        )?;
                        self.cursor = start;
                        self.edit_group_end = start;
                        self.cursor_priority = true;
                        self.refresh()?;
                    }
                }
                Ok(Action::Redraw)
            }
            EditorAction::Delete => {
                if self.refuse_read_only() {
                    return Ok(Action::Redraw);
                }
                if let Some(range) = self.selection() {
                    self.delete_selection(range)?;
                } else {
                    let end = self
                        .buffer
                        .grapheme_after(ByteOffset(self.cursor))
                        .map(|b| b.get())
                        .unwrap_or_else(|| self.buffer.byte_len());
                    if end > self.cursor {
                        self.ensure_edit_group(EditGroupKind::DeleteForward);
                        self.history.delete(
                            &mut self.buffer,
                            SourceRange {
                                start: ByteOffset(self.cursor),
                                end: ByteOffset(end),
                            },
                            ByteOffset(self.cursor),
                        )?;
                        self.edit_group_end = self.cursor;
                        self.cursor_priority = true;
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
                    self.cursor = self
                        .buffer
                        .grapheme_before(ByteOffset(self.cursor))
                        .map(|b| b.get())
                        .unwrap_or(0);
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
                    self.cursor = self
                        .buffer
                        .grapheme_after(ByteOffset(self.cursor))
                        .map(|b| b.get())
                        .unwrap_or_else(|| self.buffer.byte_len());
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
                // Model-reader force-sync (off-thread doc §3.2): the
                // position/line-start below read `self.model`.
                self.require_current_model()?;
                // Windowed: the cursor's own line must be sliced in
                // before its position is read (§3.3; no-op full).
                self.ensure_cursor_materialized();
                if let Some(pos) = position_of_source_snapped(&self.model, self.cursor)
                    // Column 0 may be sourceless content padding, so
                    // aim at the first source-backed cell (the same
                    // line-start result as before padding existed).
                    && let Some((_, byte)) = self.first_source_on_line(pos.line)
                {
                    self.cursor = byte;
                }
                self.after_cursor_move()
            }
            EditorAction::MoveEnd(extend) => {
                self.prepare_move(extend);
                // Model-reader force-sync (off-thread doc §3.2):
                // `source_at` below resolves against `self.model`.
                self.require_current_model()?;
                self.ensure_cursor_materialized();
                let end = self.buffer.byte_len();
                if let Some(pos) = position_of_source_snapped(&self.model, self.cursor) {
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
            EditorAction::MoveDocumentStart(extend) => {
                self.prepare_move(extend);
                self.cursor = 0;
                self.after_cursor_move()
            }
            EditorAction::MoveDocumentEnd(extend) => {
                self.prepare_move(extend);
                self.cursor = self.buffer.byte_len();
                self.after_cursor_move()
            }
            EditorAction::HalfPageUp(extend) => {
                self.prepare_move(extend);
                let steps = (self.body_rows() / 2).max(1) as isize;
                self.move_visual_lines(-steps);
                self.after_cursor_move()
            }
            EditorAction::HalfPageDown(extend) => {
                self.prepare_move(extend);
                let steps = (self.body_rows() / 2).max(1) as isize;
                self.move_visual_lines(steps);
                self.after_cursor_move()
            }
            EditorAction::PageUp(extend) => {
                self.prepare_move(extend);
                let page = self.body_rows() as isize;
                self.move_visual_lines(-page);
                self.after_cursor_move()
            }
            EditorAction::PageDown(extend) => {
                self.prepare_move(extend);
                let page = self.body_rows() as isize;
                self.move_visual_lines(page);
                self.after_cursor_move()
            }
        }
    }
}
