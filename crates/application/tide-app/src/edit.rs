//! Editing operations: cursor movement, insert/delete, clipboard
//! copy/cut/paste, task toggling, link-destination copying, saving,
//! opening files, and external-change reloads.

use std::path::PathBuf;

use tide_buffer_api::{SourceRange, TextBuffer};
use tide_document::{Block, TaskState};
use tide_history::History;
use tide_hit_test::{CellPosition, position_of_source, source_at};
use tide_markdown_api::MarkdownParser;
use tide_types::ByteOffset;

use crate::App;
use crate::types::{Action, AppError};
use crate::view::snap_to_grapheme_boundary;

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Opens `path` in the buffer: replaces the whole contents via
    /// `buffer.replace` (not through history), clears history, and
    /// resets cursor/selection/path/saved revision, then refreshes.
    pub(crate) fn open_file(&mut self, path: PathBuf) -> Result<(), AppError> {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| AppError::Io(format!("{}: {e}", path.display())))?;
        // Remember where the previously active document was left
        // before switching away from it.
        self.capture_current_view_state();
        self.replace_buffer_contents(&text)?;
        self.history = History::new();
        self.cursor = 0;
        self.selection_anchor = None;
        self.scroll_line = 0;
        // Reveal the opened file in the explorer tree if it is in it.
        if let Some(tree) = &self.explorer {
            self.explorer_expansion.expand_to_path(tree, &path);
        }
        self.session.open(path.clone());
        self.path = Some(path);
        self.saved_revision = self.buffer.revision();
        self.refresh()?;
        // Re-opening a document this session has seen before restores
        // its stored view state (snapped/clamped in
        // `apply_document_view_state`); a first open keeps the fresh
        // cursor-at-0 position above. Either way the live state is the
        // session's record for the new document from here on.
        if let Some(state) = self
            .path
            .clone()
            .and_then(|path| self.session.view_state(&path).cloned())
        {
            self.apply_document_view_state(&state)?;
        }
        self.capture_current_view_state();
        Ok(())
    }

    /// Replaces the entire buffer contents directly (bypassing history;
    /// callers reset history themselves).
    pub(crate) fn replace_buffer_contents(&mut self, text: &str) -> Result<(), AppError> {
        let range = SourceRange {
            start: ByteOffset::ZERO,
            end: ByteOffset(self.buffer.byte_len()),
        };
        self.buffer.replace(range, text)?;
        Ok(())
    }

    /// Reloads the bound file after an external change.
    ///
    /// If the buffer is unmodified since the last save, the new on-disk
    /// contents replace the buffer (history cleared, cursor clamped,
    /// saved revision reset) and the status reports the reload. If the
    /// buffer has unsaved edits, only a warning status is set — the
    /// buffer is never clobbered.
    pub fn handle_external_change(&mut self) -> Result<(), AppError> {
        let Some(path) = self.path.clone() else {
            return Ok(());
        };
        if self.is_modified() {
            self.status = "File changed on disk (buffer modified - not reloaded)".to_owned();
            return Ok(());
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|e| AppError::Io(format!("{}: {e}", path.display())))?;
        if text == self.buffer.text() {
            // Nothing actually changed (e.g. the watcher fired for our
            // own save): keep history and status untouched.
            return Ok(());
        }
        self.replace_buffer_contents(&text)?;
        self.history = History::new();
        self.cursor = snap_to_grapheme_boundary(&text, self.cursor);
        self.selection_anchor = self
            .selection_anchor
            .filter(|anchor| *anchor <= text.len())
            .map(|anchor| snap_to_grapheme_boundary(&text, anchor));
        self.saved_revision = self.buffer.revision();
        self.refresh()?;
        self.ensure_cursor_visible();
        self.status = "Reloaded (changed on disk)".to_owned();
        Ok(())
    }

    pub(crate) fn after_cursor_move(&mut self) -> Result<Action, AppError> {
        // Layout depends on the cursor (contextual reveal), so refresh.
        self.refresh()?;
        self.ensure_cursor_visible();
        Ok(Action::Redraw)
    }

    /// Sets up the anchor for a cursor move: an extending move starts a
    /// selection at the cursor if none is active; a plain move collapses
    /// any selection (the caller then moves from the cursor).
    pub(crate) fn prepare_move(&mut self, extend: bool) {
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
    pub(crate) fn copy_or_cut(&mut self, cut: bool) -> Result<Action, AppError> {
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
    pub(crate) fn paste_source(&mut self) -> Option<String> {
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

    /// Block owning the cursor for cursor commands (toggle/copy-link).
    ///
    /// `Document::block_at_byte` is end-inclusive (cursor semantics), so
    /// at a block boundary the *previous* block wins — but a cursor at a
    /// block's first byte belongs to that block. Half-open
    /// `[start, end)` containment is therefore tried first; the
    /// inclusive lookup remains as the EOF fallback.
    pub(crate) fn command_block_at_cursor(&self) -> Option<&Block> {
        self.document
            .blocks
            .iter()
            .find(|block| {
                block.source.start.get() <= self.cursor && self.cursor < block.source.end.get()
            })
            .or_else(|| self.document.block_at_byte(ByteOffset(self.cursor)))
    }

    /// Toggles the GFM task marker of the block containing the cursor
    /// (`Ctrl+T`): `[ ]` <-> `[x]`.
    ///
    /// The block is found via the document (`block.task` set and the
    /// cursor inside `block.source`). The marker grapheme is grapheme
    /// 1 of the block text (`"[ ] "` / `"[x] "`; grapheme 0 is `[`), and
    /// its per-grapheme source range (wave-2 pulldown mapping) identifies
    /// the single source byte to flip — the space becomes `x`, an `x`
    /// (or `X`) becomes a space. The text prefix, the `task` state and
    /// the source byte must all agree, otherwise this is a no-op.
    ///
    /// The flip goes through `history.replace` (the same edit+history
    /// path as typing over a selection), so undo/redo and dirty
    /// tracking behave exactly like a typed edit. It is a one-byte
    /// replacement with a one-byte replacement, so the cursor (and any
    /// selection anchor) is preserved unchanged. Because the edit is
    /// made in the source, it works identically in rendered and
    /// revealed blocks.
    ///
    /// When the cursor is not in a task block this is a no-op that
    /// only sets the status line. Status mechanism: the existing
    /// `status: String` (shown verbatim as the status line). Transient
    /// messages written there — here, "No task at cursor", and after a
    /// successful flip "Task checked"/"Task unchecked" — last until
    /// the next `refresh` (edit, cursor move, reload, ...) replaces
    /// them with the default `path  Ln/Col` status. This matches the
    /// existing copy/save/reload messages.
    pub(crate) fn toggle_task_at_cursor(&mut self) -> Result<Action, AppError> {
        // Resolve everything needed from the (immutable) document and
        // buffer text before taking the mutable history borrow.
        let resolved = self.command_block_at_cursor().and_then(|block| {
            let task = block.task?;
            let marker = block.grapheme_sources.get(1).copied()?;
            let (prefix, replacement, valid_source): (&str, &str, &[&str]) = match task {
                TaskState::Checked => ("[x] ", " ", &["x", "X"]),
                TaskState::Unchecked => ("[ ] ", "x", &[" "]),
            };
            if !block.text.starts_with(prefix) {
                return None;
            }
            let source = self.buffer.text();
            let current = source.get(marker.to_std_range())?;
            if !valid_source.contains(&current) {
                return None;
            }
            Some((marker, replacement, task))
        });
        let Some((marker, replacement, task)) = resolved else {
            self.status = "No task at cursor".to_owned();
            return Ok(Action::Redraw);
        };
        self.history.replace(
            &mut self.buffer,
            marker,
            replacement,
            ByteOffset(self.cursor),
        )?;
        self.refresh()?;
        self.status = match task {
            TaskState::Checked => "Task unchecked".to_owned(),
            TaskState::Unchecked => "Task checked".to_owned(),
        };
        Ok(Action::Redraw)
    }

    /// Destination of the link/image span under the cursor, if any:
    /// the block at the cursor, then the innermost inline span
    /// containing the cursor byte with `destination.is_some()`.
    pub(crate) fn link_destination_at_cursor(&self) -> Option<String> {
        let block = self.command_block_at_cursor()?;
        block
            .inlines
            .iter()
            .filter(|span| {
                span.destination.is_some() && span.source.contains(ByteOffset(self.cursor))
            })
            .min_by_key(|span| span.source.len())
            .and_then(|span| span.destination.clone())
    }

    /// Copies the destination of the link/image span under the cursor
    /// (`Alt+Enter`) via the same path as copy/cut: the internal yank
    /// buffer always receives it, and the clipboard provider when
    /// attached (provider failures are ignored, yank is the fallback).
    /// The status line then shows the destination verbatim, or
    /// "No link at cursor" when there is no link/image span under the
    /// cursor. No external opener is involved.
    pub(crate) fn copy_link_destination(&mut self) -> Action {
        match self.link_destination_at_cursor() {
            Some(destination) => {
                self.yank = destination.clone();
                if let Some(clipboard) = self.clipboard.as_mut() {
                    let _ = clipboard.set_text(&destination);
                }
                self.status = destination;
            }
            None => {
                self.status = "No link at cursor".to_owned();
            }
        }
        Action::Redraw
    }

    /// Deletes the current selection as one undoable edit.
    pub(crate) fn delete_selection(&mut self, range: SourceRange) -> Result<(), AppError> {
        self.history
            .delete(&mut self.buffer, range, ByteOffset(self.cursor))?;
        self.cursor = range.start.get();
        self.selection_anchor = None;
        self.refresh()
    }

    pub(crate) fn insert_text(&mut self, text: &str) -> Result<(), AppError> {
        if text.is_empty() {
            return Ok(());
        }
        if let Some(range) = self.selection() {
            // Typing/pasting over a selection replaces it atomically.
            self.history
                .replace(&mut self.buffer, range, text, ByteOffset(self.cursor))?;
            self.cursor = range.start.get() + text.len();
            self.selection_anchor = None;
        } else {
            let at = self.cursor;
            self.history
                .insert(&mut self.buffer, ByteOffset(at), text, ByteOffset(at))?;
            self.cursor = at + text.len();
            self.selection_anchor = None;
        }
        self.refresh()?;
        Ok(())
    }

    pub(crate) fn move_visual(&mut self, delta_lines: isize) {
        let Some(pos) = position_of_source(&self.model, self.cursor) else {
            return;
        };
        // Skip lines with no source coverage (e.g. blank separator lines
        // between blocks): without this, Down/Up dead-ends on them.
        let last = self.model.line_count().saturating_sub(1) as isize;
        let mut target = pos.line as isize + delta_lines;
        while (0..=last).contains(&target) {
            if let Some(byte) = source_at(
                &self.model,
                CellPosition {
                    line: target as usize,
                    column: pos.column,
                },
            ) {
                self.cursor = byte;
                break;
            }
            target += delta_lines.signum();
        }
    }

    /// Writes the buffer to its bound path.
    pub(crate) fn save(&mut self) -> Result<(), AppError> {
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
