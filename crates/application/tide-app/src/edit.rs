//! Editing operations: cursor movement, insert/delete, clipboard
//! copy/cut/paste, task toggling, link-destination copying, saving,
//! opening files, and external-change reloads.

use std::path::PathBuf;

use tide_buffer_api::{SourceRange, TextBuffer};
use tide_document::{Block, BlockKind, DetailsPart, InlineKind, TaskState};
use tide_history::History;
use tide_hit_test::{CellPosition, position_of_source_snapped, source_at};
use tide_markdown_api::MarkdownParser;
use tide_types::ByteOffset;

use crate::App;
use crate::types::{Action, AppError, EditorMode, FileKind};
use crate::view::snap_to_grapheme_boundary;

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Opens `path` in the buffer: replaces the whole contents via
    /// `buffer.replace` (not through history), clears history, and
    /// resets cursor/selection/path/saved revision, then refreshes.
    ///
    /// The file kind is re-derived from the new path: a code file
    /// becomes read-only and is forced to Normal mode, a Markdown file
    /// clears read-only and keeps the current mode. Because history is
    /// cleared here, undo/redo need no read-only guard.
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
        // Re-derive the file kind from the newly bound path: Markdown
        // clears read-only, code sets it. Code files never open in
        // Insert mode (there is nothing to insert into), so the mode
        // is forced back to Normal; Markdown keeps the current mode
        // policy (a bound file is Normal by default).
        self.file_kind = FileKind::from_path(self.path.as_deref());
        self.read_only = self.file_kind == FileKind::Code;
        if self.read_only {
            self.mode = EditorMode::Normal;
        }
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
        // A cut is an edit; keep the read-only status hint instead of
        // letting the "Cut N bytes" message overwrite it.
        if cut && self.refuse_read_only() {
            return Ok(Action::Redraw);
        }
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
        if self.refuse_read_only() {
            return Ok(Action::Redraw);
        }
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

    /// Toggles the collapsed state of the `<details>` element whose
    /// Summary (or, for a details with no summary, whose Open line)
    /// contains the cursor: the parse-local `details_id` is inserted
    /// into / removed from `collapsed_details`. Returns `true` when
    /// a toggle happened (the key is consumed), `false` otherwise —
    /// including an orphan summary with no id, which falls through
    /// to the next contextual action.
    ///
    /// Toggling is view state only: the buffer text is never edited,
    /// no history entry is created, and the mode is untouched. Like
    /// the task toggle, it re-lays out and keeps the cursor visible
    /// afterwards; the `bool` consumed contract cannot report a
    /// refresh failure, so a (practically unreachable, since the
    /// unchanged buffer just parsed) refresh error is dropped here
    /// and the next refresh surfaces any real problem.
    pub(crate) fn toggle_details_at_cursor(&mut self) -> bool {
        let Some(id) = self
            .command_block_at_cursor()
            .and_then(|block| match block.details_part {
                Some(DetailsPart::Summary | DetailsPart::Open) => block.details_id,
                _ => None,
            })
        else {
            return false;
        };
        let collapsed = if self.collapsed_details.contains(&id) {
            self.collapsed_details.remove(&id);
            false
        } else {
            self.collapsed_details.insert(id);
            true
        };
        let _ = self.refresh();
        self.ensure_cursor_visible();
        self.status = if collapsed {
            "Details collapsed".to_owned()
        } else {
            "Details expanded".to_owned()
        };
        true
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

    /// Destination of an activatable link span under the cursor: a
    /// `Link` (not `Image`) inline span in the cursor block whose
    /// source range contains the cursor and which carries a
    /// destination. The innermost such span wins, mirroring
    /// [`Self::link_destination_at_cursor`].
    pub(crate) fn activatable_link_destination_at_cursor(&self) -> Option<String> {
        let block = self.command_block_at_cursor()?;
        block
            .inlines
            .iter()
            .filter(|span| {
                span.kind == InlineKind::Link
                    && span.destination.is_some()
                    && span.source.contains(ByteOffset(self.cursor))
            })
            .min_by_key(|span| span.source.len())
            .and_then(|span| span.destination.clone())
    }

    /// Activates a link destination (Normal-mode Enter/Space on a
    /// link span; see the crate README). External (`http://` /
    /// `https://`) destinations go to the wired opener closure with
    /// the full destination string; local destinations resolve
    /// relative to the current file's parent directory and open via
    /// [`Self::open_file`], after which a `#fragment` jumps to the
    /// first heading whose slug matches. An empty path part
    /// (`#heading`, or a bare `#`) targets the current buffer and
    /// jumps in place without re-opening (preserving unsaved edits
    /// and history). Failures (unnamed buffer with a path part,
    /// missing/non-file target, no opener) set an error status and
    /// leave the buffer untouched.
    pub(crate) fn activate_link_destination(
        &mut self,
        destination: &str,
    ) -> Result<Action, AppError> {
        let lowered = destination.to_ascii_lowercase();
        if lowered.starts_with("http://") || lowered.starts_with("https://") {
            match self.link_opener.clone() {
                Some(opener) => {
                    opener(destination);
                    self.status = "opening link…".to_owned();
                }
                None => {
                    self.status = "No link opener configured for external link".to_owned();
                }
            }
            return Ok(Action::Redraw);
        }
        let (path_part, fragment) = match destination.find('#') {
            Some(index) => (&destination[..index], Some(&destination[index + 1..])),
            None => (destination, None),
        };
        if path_part.is_empty() {
            // Current-buffer anchor: jump in place.
            return self.follow_fragment_in_current_buffer(fragment);
        }
        let Some(current_path) = self.path.clone() else {
            self.status = "Cannot open link from an unnamed buffer".to_owned();
            return Ok(Action::Redraw);
        };
        let parent = current_path
            .parent()
            .map(|parent| parent.to_path_buf())
            .unwrap_or_default();
        // An absolute path part replaces the parent via `join`, as
        // desired; a relative one resolves against the parent.
        let resolved = parent.join(path_part);
        if !resolved.is_file() {
            self.status = format!("Link target not found: {}", resolved.display());
            return Ok(Action::Redraw);
        }
        if let Err(error) = self.open_file(resolved) {
            self.status = format!("Cannot open link target: {error}");
            return Ok(Action::Redraw);
        }
        self.follow_fragment_in_current_buffer(fragment)
    }

    /// Jumps the cursor to the first heading whose slug matches
    /// `fragment` (both slugified with [`slugify_heading`]), or sets
    /// a warning status when none does. An absent/empty fragment is
    /// a plain success (no jump). The buffer is never edited here.
    pub(crate) fn follow_fragment_in_current_buffer(
        &mut self,
        fragment: Option<&str>,
    ) -> Result<Action, AppError> {
        let Some(fragment) = fragment.filter(|fragment| !fragment.is_empty()) else {
            return Ok(Action::Redraw);
        };
        let target_slug = slugify_heading(fragment);
        let heading_start = self
            .document
            .blocks
            .iter()
            .find(|block| {
                matches!(block.kind, BlockKind::Heading { .. })
                    && slugify_heading(&block.text) == target_slug
            })
            .map(|block| block.source.start.get());
        match heading_start {
            Some(start) => {
                self.cursor = start;
                self.selection_anchor = None;
                self.refresh()?;
                self.ensure_cursor_visible();
                Ok(Action::Redraw)
            }
            None => {
                self.status = format!("Heading not found: #{fragment}");
                Ok(Action::Redraw)
            }
        }
    }

    /// Normal-mode `y`: copies the selection when there is one;
    /// with no selection, copies the exact source slice of the
    /// fenced/indented code block containing the cursor; otherwise
    /// a status hint and no-op. Copies go to the yank buffer (and
    /// the clipboard provider when attached), like `Ctrl+C`.
    pub(crate) fn yank_selection_or_code_block(&mut self) -> Result<Action, AppError> {
        if self.selection().is_some() {
            return self.copy_or_cut(false);
        }
        let code_range = self.command_block_at_cursor().and_then(|block| {
            matches!(block.kind, BlockKind::CodeBlock { .. }).then_some(block.source)
        });
        let Some(range) = code_range else {
            self.status = "Nothing selected".to_owned();
            return Ok(Action::Redraw);
        };
        let text = self.buffer.slice(range).unwrap_or_default();
        self.yank = text.clone();
        if let Some(clipboard) = self.clipboard.as_mut() {
            let _ = clipboard.set_text(&text);
        }
        self.status = format!("Copied {} bytes", text.len());
        Ok(Action::Redraw)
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

    /// Guards an editing or Insert-entry path against a read-only
    /// (code) file: sets the status hint and returns `true` when the
    /// caller must stop without touching the buffer or the mode.
    ///
    /// Undo/redo need no such guard: `open_file` clears history, so a
    /// read-only file has nothing to undo.
    pub(crate) fn refuse_read_only(&mut self) -> bool {
        if self.read_only {
            self.status = "Read-only: code file".to_owned();
            true
        } else {
            false
        }
    }

    /// Deletes the current selection as one undoable edit.
    pub(crate) fn delete_selection(&mut self, range: SourceRange) -> Result<(), AppError> {
        if self.refuse_read_only() {
            return Ok(());
        }
        self.history
            .delete(&mut self.buffer, range, ByteOffset(self.cursor))?;
        self.cursor = range.start.get();
        self.selection_anchor = None;
        self.refresh()
    }

    pub(crate) fn insert_text(&mut self, text: &str) -> Result<(), AppError> {
        if self.refuse_read_only() {
            return Ok(());
        }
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
        let Some(pos) = position_of_source_snapped(&self.model, self.cursor) else {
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

/// Heading slug for fragment matching: trim, lowercase, map each
/// whitespace character to `-`, keep alphanumeric (Unicode) chars,
/// `-` and `_`, and drop everything else. Consecutive hyphens are
/// not collapsed and hyphens produced from internal whitespace are
/// kept verbatim, so `"Section One"` and `"section-one"` agree, as
/// do a spaced fragment and the heading it names.
pub(crate) fn slugify_heading(text: &str) -> String {
    let lowered = text.trim().to_lowercase();
    let mut slug = String::with_capacity(lowered.len());
    for ch in lowered.chars() {
        if ch.is_whitespace() {
            slug.push('-');
        } else if ch.is_alphanumeric() || ch == '-' || ch == '_' {
            slug.push(ch);
        }
    }
    slug
}

/// Source byte bounds `(start, end)` of the line containing `cursor`
/// in `text`, where `end` excludes the line terminator (`\n` and a
/// preceding `\r`). `cursor` must be a char boundary (the app keeps
/// it snapped to a grapheme boundary). These are source byte offsets,
/// for the Normal-mode `a`/`I`/`A`/`o`/`O` commands.
pub(crate) fn source_line_bounds(text: &str, cursor: usize) -> (usize, usize) {
    let cursor = cursor.min(text.len());
    let start = text[..cursor].rfind('\n').map_or(0, |index| index + 1);
    let (end, terminated) = match text[cursor..].find('\n') {
        Some(relative) => (cursor + relative, true),
        None => (text.len(), false),
    };
    let end = if terminated && end > start && text.as_bytes()[end - 1] == b'\r' {
        end - 1
    } else {
        end
    };
    (start, end)
}
