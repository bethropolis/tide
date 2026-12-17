//! Editing operations: cursor movement, insert/delete, clipboard
//! copy/cut/paste, task toggling, link-destination copying, saving,
//! opening files, and external-change reloads.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use tide_buffer_api::{SourceRange, TextBuffer};
use tide_document::{Block, BlockKind, DetailsPart, InlineKind, TaskState};
use tide_history::History;
use tide_hit_test::{CellPosition, position_of_source_snapped, source_at};
use tide_markdown_api::MarkdownParser;
use tide_types::ByteOffset;

use crate::App;
use crate::app::EditGroupKind;
use crate::types::{Action, AppError, EditorMode, FileKind, NewFilePromptKind};
use crate::view::snap_to_grapheme_boundary;

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Opens `path` in the buffer: replaces the whole contents via
    /// `buffer.replace` (not through history), clears history, and
    /// resets cursor/selection/path/saved revision, then refreshes.
    ///
    /// The file kind is re-derived from the new path: a code file
    /// becomes read-only, a Markdown file clears read-only, and a
    /// successfully opened file always lands in Normal mode (2026-12-13
    /// ruling A — rich view on open, regardless of the previous
    /// buffer's mode; only the `EditorMode` is forced, an opened
    /// image's Preview flag is untouched). A Markdown file
    /// larger than `editor.max_markdown_bytes` opens as plain
    /// read-only source instead (status hint via `default_status`).
    /// Because history is cleared here, undo/redo need no read-only
    /// guard.
    ///
    /// Recoverable failures are *not* errors (B01/B02): when the
    /// current buffer has unsaved changes, or the file cannot be
    /// read (missing, a directory, non-UTF-8, permission denied),
    /// this sets an explanatory status, leaves buffer/path/mode/
    /// history completely untouched, and returns `Ok(false)`. It
    /// returns `Ok(true)` only when the file was actually opened;
    /// `Err` is reserved for invariant breaks in the buffer/parse
    /// machinery after the read succeeded. On a successful open any
    /// find/outline/palette/new-file overlay state from the old
    /// document is cleared (B06) so no stale matches or heading
    /// ranges survive into the new buffer.
    pub(crate) fn open_file(&mut self, path: PathBuf) -> Result<bool, AppError> {
        // Already open in another tab: just switch to it.
        if let Some(index) = self.parked_tab_index_of(&path) {
            self.activate_tab(index)?;
            return Ok(true);
        }
        // A different file opens in a new tab (the live document is
        // parked, edits and undo history intact); only reloading the
        // live file itself still needs it to be clean.
        let new_tab = self.needs_new_tab(&path);
        if !new_tab && self.is_modified() {
            self.status = "Unsaved changes — save first (Ctrl+S)".to_owned();
            return Ok(false);
        }
        // Image kinds never go through `read_to_string` wholesale:
        // rasters are binary (empty buffer, Preview renders them),
        // `.svgz` is gzip (decompressed text for Source view, see
        // `read_bound_file_text`), `.svg` is XML text as today.
        let text = match read_bound_file_text(&path) {
            Ok(text) => text,
            Err(error) => {
                self.status = format!("Cannot open {}: {error}", path.display());
                return Ok(false);
            }
        };
        // Remember where the previously active document was left
        // before switching away from it.
        if new_tab {
            self.park_active_into_new_tab();
        } else {
            self.capture_current_view_state();
        }
        self.replace_buffer_contents(&text)?;
        self.collapsed_details.clear();
        self.pending_reveal = None;
        self.history = History::new();
        self.edit_group = None;
        self.pending_quit = false;
        self.save_overwrite_armed = false;
        self.find = None;
        self.outline = None;
        self.palette = None;
        self.newfile = None;
        self.cursor = 0;
        self.selection_anchor = None;
        self.scroll_line = 0;
        // Reveal the opened file in the explorer tree if it is in it:
        // a resumable chain (§2.4) — `Loaded` ancestors expand at
        // once as before, `Unloaded`/`Error` ancestors are listed
        // one landing at a time, selection unmoved.
        self.begin_reveal(&path);
        self.session.open(path.clone());
        self.path = Some(path);
        self.virtual_title = None;
        // Re-derive the file kind from the newly bound path: Markdown
        // clears read-only, code sets it. A Markdown file over
        // `editor.max_markdown_bytes` downgrades to plain Code (and
        // is therefore read-only, being non-empty); the status hint
        // rides along in `default_status` after the refresh below.
        // A successfully opened file always lands in Normal mode
        // (ruling A): code files have nothing to insert into, and a
        // Markdown file opened from an Insert-mode unnamed buffer
        // would otherwise render its cursor block raw on open.
        // Refused opens return above and change nothing, mode
        // included. Only `EditorMode` is forced here — an opened
        // image's `image_preview` flag (set just above) is untouched.
        let max_markdown_bytes = self.config.editor.max_markdown_bytes;
        self.over_markdown_limit =
            FileKind::exceeds_markdown_limit(self.path.as_deref(), text.len(), max_markdown_bytes);
        self.file_kind =
            FileKind::from_path_and_len(self.path.as_deref(), text.len(), max_markdown_bytes);
        self.read_only = self.file_kind.is_read_only(text.len());
        // An opened image defaults to Preview (session-volatile).
        self.image_preview = self.file_kind == FileKind::Image;
        self.mode = EditorMode::Normal;
        // Badges (Phase B): a fresh document open re-arms the
        // once-per-open status hint and the first-refresh enqueue
        // skip (see `queue_visible_badges` in `badges`).
        self.badges.hint_pending = true;
        self.badges.seen_refresh = false;
        self.saved_disk_state = self.path.as_deref().and_then(disk_fingerprint_of);
        // Force-sync (off-thread doc §3.2): a new document's first
        // frame is never stale — session view-state restore below
        // reads/clamps the model.
        self.refresh_force_sync()?;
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
        Ok(true)
    }

    /// Closes the current document back to the empty, unnamed buffer
    /// (the landing screen), keeping the explorer and session wiring.
    ///
    /// Unsaved changes follow `autosave_on_close` (`s` in
    /// Normal mode):
    /// - on (default): a bound file is saved first. If the save is
    ///   refused or fails (external-change arm, I/O error) the
    ///   document stays open with `save`'s status. An unnamed buffer
    ///   has nowhere to save to, so the Save-As prompt opens instead
    ///   and the buffer stays open until the user names it.
    /// - off: the close is refused with a status.
    ///
    /// A clean document closes directly. The bound path is removed
    /// from the session, overlays are cleared and the buffer is
    /// replaced with history reset, so nothing of the old document
    /// survives.
    pub(crate) fn close_file(&mut self) -> Result<Action, AppError> {
        if self.is_blank_document() && self.tabs.len() < 2 {
            // Already an empty scratch buffer: nothing to close.
            return Ok(Action::None);
        }
        if self.is_modified() {
            if !self.autosave_on_close {
                self.status = "Unsaved changes — save first (Ctrl+S)".to_owned();
                return Ok(Action::Redraw);
            }
            if self.path.is_none() {
                // Nowhere to auto-save: let the user name it (the
                // prompt's confirm binds and saves; the buffer stays
                // open, so a second Esc closes it).
                return Ok(self.open_newfile_prompt(NewFilePromptKind::SaveAs));
            }
            self.save()?;
            if self.is_modified() {
                // `save` refused (external-change arm, image kind)
                // or failed (I/O): its status explains, the
                // document stays open.
                return Ok(Action::Redraw);
            }
        }
        if let Some(path) = self.path.clone() {
            self.session.close(&path);
        }
        // With other tabs open, closing removes this one and activates a
        // neighbour; the last tab falls through to the blank buffer.
        if self.remove_active_tab()? {
            return Ok(Action::Redraw);
        }
        self.replace_buffer_contents("")?;
        self.history = History::new();
        self.edit_group = None;
        self.pending_quit = false;
        self.save_overwrite_armed = false;
        self.path = None;
        self.virtual_title = None;
        self.file_kind = FileKind::Markdown;
        self.read_only = false;
        self.image_preview = false;
        self.over_markdown_limit = false;
        self.saved_disk_state = None;
        self.mode = EditorMode::Normal;
        self.cursor = 0;
        self.selection_anchor = None;
        self.scroll_line = 0;
        self.collapsed_details.clear();
        self.pending_reveal = None;
        self.find = None;
        self.outline = None;
        self.palette = None;
        self.newfile = None;
        self.badges.hint_pending = true;
        self.badges.seen_refresh = false;
        self.refresh_force_sync()?;
        self.ensure_cursor_visible();
        Ok(Action::Redraw)
    }

    /// Replaces the entire buffer contents directly (bypassing history;
    /// callers reset history themselves).
    ///
    /// Also clears `pending_edit`: the stashed hull describes edits
    /// to the *old* contents, and a wholesale replacement (open /
    /// external reload, both of which route through here) is a
    /// whole-buffer change by definition — `None` is the signal the
    /// future slice-4 consumer falls back on. The fresh `History`
    /// the callers install alongside keeps its accumulator empty,
    /// so the `refresh` that follows folds nothing back in.
    ///
    /// B16: this is also the one recompute point for the cached
    /// dominant line ending (`line_ending`) after construction —
    /// open/reload adoption only; in-session edits never recompute
    /// it, so a dominance flip takes effect on reopen.
    pub(crate) fn replace_buffer_contents(&mut self, text: &str) -> Result<(), AppError> {
        let range = SourceRange {
            start: ByteOffset::ZERO,
            end: ByteOffset(self.buffer.byte_len()),
        };
        self.buffer.replace(range, text)?;
        self.pending_edit = None;
        self.line_ending = dominant_line_ending(text);
        Ok(())
    }

    /// Reloads the bound file after an external change.
    ///
    /// If the buffer is unmodified since the last save, the new on-disk
    /// contents replace the buffer (history cleared, cursor clamped,
    /// saved revision reset) and the status reports the reload. If the
    /// buffer has unsaved edits, only a warning status is set — the
    /// buffer is never clobbered.
    ///
    /// Recoverable failures are *not* errors (B03): a bound file that
    /// was deleted/renamed or became unreadable sets an explanatory
    /// status ("File removed on disk …") and keeps the buffer, so the
    /// editor loop never exits over a reload. And when the on-disk
    /// fingerprint still equals the one captured at load/last save,
    /// the disk has not actually changed since we last saw it — the
    /// event is our own save's watcher echo (possibly racing typing
    /// after the save, B19) and is ignored outright, warning included.
    pub fn handle_external_change(&mut self) -> Result<(), AppError> {
        let Some(path) = self.path.clone() else {
            return Ok(());
        };
        if let (Some(saved), Some(current)) = (self.saved_disk_state, disk_fingerprint_of(&path))
            && saved == current
        {
            // Disk is exactly as we last loaded/saved it: own-save
            // echo or a spurious event, never a real external change.
            return Ok(());
        }
        if self.is_modified() {
            self.status = "File changed on disk (buffer modified - not reloaded)".to_owned();
            return Ok(());
        }
        // Same bound-file reading as `open_file` (image-aware): a
        // changed raster compares empty == empty below and simply
        // adopts the new fingerprint; a changed `.svgz` compares
        // decompressed text.
        let text = match read_bound_file_text(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.status = "File removed on disk (buffer kept)".to_owned();
                return Ok(());
            }
            Err(error) => {
                self.status = format!("Cannot reload {}: {error}", path.display());
                return Ok(());
            }
        };
        if text == self.buffer.text() {
            // Nothing actually changed (e.g. the watcher fired for our
            // own save, or the file was touched): keep history and
            // status untouched, but adopt the new fingerprint so the
            // touch is not re-examined next time.
            self.saved_disk_state = disk_fingerprint_of(&path);
            return Ok(());
        }
        self.replace_buffer_contents(&text)?;
        self.history = History::new();
        self.edit_group = None;
        // Overlay state (find matches, outline heading ranges) refers
        // to the old text; drop it rather than let it go stale (B06).
        self.find = None;
        self.outline = None;
        self.cursor = snap_to_grapheme_boundary(&text, self.cursor);
        self.selection_anchor = self
            .selection_anchor
            .filter(|anchor| *anchor <= text.len())
            .map(|anchor| snap_to_grapheme_boundary(&text, anchor));
        // The reloaded contents are a fresh load: re-derive the file
        // kind (an external rewrite can cross the Markdown limit in
        // either direction) and read-only under the new text.
        let max_markdown_bytes = self.config.editor.max_markdown_bytes;
        self.over_markdown_limit =
            FileKind::exceeds_markdown_limit(self.path.as_deref(), text.len(), max_markdown_bytes);
        self.file_kind =
            FileKind::from_path_and_len(self.path.as_deref(), text.len(), max_markdown_bytes);
        self.read_only = self.file_kind.is_read_only(text.len());
        if self.read_only {
            self.mode = EditorMode::Normal;
        }
        self.saved_disk_state = disk_fingerprint_of(&path);
        // Force-sync (off-thread doc §3.2): a reloaded document is
        // current immediately, never a stale frame.
        self.refresh_force_sync()?;
        self.ensure_cursor_visible();
        self.status = if self.over_markdown_limit {
            format!(
                "Reloaded (changed on disk) — plain: Markdown exceeds {}-byte limit",
                max_markdown_bytes
            )
        } else {
            "Reloaded (changed on disk)".to_owned()
        };
        Ok(())
    }

    pub(crate) fn after_cursor_move(&mut self) -> Result<Action, AppError> {
        // Model-reader force-sync (off-thread doc §3.2): this is the
        // funnel every far-cursor jump that must resolve in a
        // current model ends in (`accept_find`, `repeat_find`, the
        // outline jump), and `ensure_cursor_visible` below reads the
        // model — so a render still in flight syncs here first
        // instead of scrolling against the stale frame. With no
        // render in flight this is a no-op and the refresh below is
        // the ordinary cursor-only (revision-unchanged) sync.
        self.require_current_model()?;
        // Layout depends on the cursor (contextual reveal), so refresh.
        // Windowed mode: a cursor move is cursor-priority — the hull
        // cap must not drop the cursor unit (§2.4 step 5).
        self.cursor_priority = true;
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

    /// Copies the current selection to the yank buffer (always) and the
    /// clipboard provider (when attached). Returns the copied text and
    /// whether an attached provider *errored* (`true` only when a
    /// provider was present and `set_text` failed); `None` when there is
    /// no (non-empty) selection. A provider failure never loses the
    /// copy: the internal yank above is the fallback. Provider *absence*
    /// is not an error — `false` is returned, matching the historical
    /// `copy_or_cut` behaviour of silently copying to yank only.
    pub(crate) fn copy_selection_to_clipboard(&mut self) -> Option<(String, bool)> {
        self.selection()?;
        let text = self.selected_text();
        self.yank = text.clone();
        let provider_errored = match self.clipboard.as_mut() {
            Some(clipboard) => clipboard.set_text(&text).is_err(),
            None => false,
        };
        Some((text, provider_errored))
    }

    /// Auto-copy on mouse-selection finish ("highlight = copy", plan §2
    /// option A): when `editor.copy_on_select` is enabled, copies the
    /// current selection via [`Self::copy_selection_to_clipboard`] and
    /// reports the *grapheme* count (`Copied N chars`, or
    /// `Copied N chars (internal only)` when an attached clipboard
    /// provider errored — the yank still holds the text). A missing
    /// provider is not an error here (see the helper), so the plain
    /// `Copied N chars` status is shown then. No-op when the config
    /// disables it or there is no selection. Keyboard selections never
    /// reach this helper — only a mouse release does — so they keep
    /// requiring an explicit `Ctrl+C`. Copying is always allowed,
    /// including from a read-only file (like `Ctrl+C`), so no
    /// read-only guard applies.
    pub(crate) fn auto_copy_selection(&mut self) {
        if !self.config.editor.copy_on_select {
            return;
        }
        if let Some((text, provider_errored)) = self.copy_selection_to_clipboard() {
            let graphemes = tide_text::grapheme_count(&text);
            self.status = if provider_errored {
                format!("Copied {graphemes} chars (internal only)")
            } else {
                format!("Copied {graphemes} chars")
            };
        }
    }

    /// Copies the selection to the yank buffer (and the clipboard provider
    /// when attached); for a cut, also deletes it as one undoable edit.
    /// With no selection this only annotates the status line. The status
    /// text is byte-based (`Copied N bytes` / `Cut N bytes`), unchanged
    /// from before auto-copy existed; only the mouse-release path
    /// reports graphemes.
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
        let Some((text, _provider_errored)) = self.copy_selection_to_clipboard() else {
            // selection() above was Some, so the helper cannot be None.
            self.status = "Nothing selected".to_owned();
            return Ok(Action::Redraw);
        };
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
        // The marker byte is resolved from the parsed document, so
        // a stale (in-flight) document must sync first or the flip
        // could land on the wrong byte (§3.2 model-reader rule).
        self.require_current_model()?;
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
        self.end_edit_group();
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
        // Resolved from the parsed document: sync a stale model
        // first (§3.2 model-reader rule; the error is dropped like
        // this function's refresh error below).
        let _ = self.require_current_model();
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
                Some(opener) => match opener(destination) {
                    Ok(()) => {
                        self.status = "opening link…".to_owned();
                    }
                    Err(error) => {
                        self.status = format!("Cannot open link: {error}");
                    }
                },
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
        // B18: drop any `?query` and percent-decode the path part
        // before hitting the filesystem (`my%20note.md`, `a.md?x=1`).
        let path_part = path_part.split('?').next().unwrap_or(path_part);
        let decoded_path = percent_decode(path_part);
        let path_part = decoded_path.as_str();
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
        // `open_file` reports recoverable refusals (unsaved changes,
        // unreadable/non-UTF-8 target) itself via the status line
        // and `Ok(false)`; only a genuine invariant break is `Err`.
        match self.open_file(resolved) {
            Ok(true) => self.follow_fragment_in_current_buffer(fragment),
            Ok(false) => Ok(Action::Redraw),
            Err(error) => {
                self.status = format!("Cannot open link target: {error}");
                Ok(Action::Redraw)
            }
        }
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
        // Heading starts come from the parsed document: sync a
        // stale model first (§3.2 model-reader rule).
        self.require_current_model()?;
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
    /// file (a non-empty code file, or an over-limit Markdown file
    /// opened plain): sets the status hint and returns `true` when
    /// the caller must stop without touching the buffer or the mode.
    ///
    /// Undo/redo need no such guard: `open_file` clears history, so a
    /// read-only file has nothing to undo.
    pub(crate) fn refuse_read_only(&mut self) -> bool {
        if self.read_only || self.file_kind == FileKind::Image {
            self.status = if self.file_kind == FileKind::Image {
                "Read-only: image file".to_owned()
            } else if self.over_markdown_limit {
                format!(
                    "Read-only: Markdown exceeds {}-byte limit (plain mode)",
                    self.config.editor.max_markdown_bytes
                )
            } else {
                "Read-only: code file".to_owned()
            };
            true
        } else {
            false
        }
    }

    /// Commits any open typing-coalescing group (B15) as one undo
    /// step. Safe to call when no group is open. Must run before
    /// undo/redo (history rejects those while a transaction is
    /// open), before recording an ungrouped edit (which would
    /// otherwise be absorbed into the group), and before marking
    /// the save point.
    pub(crate) fn end_edit_group(&mut self) {
        if self.edit_group.take().is_some() {
            self.history.end_transaction();
        }
    }

    /// Ensures a coalescing group of `kind` is the open transaction
    /// (B15), starting a new one unless the current group is already
    /// of this kind and the cursor sits exactly where the last
    /// grouped edit left it (`edit_group_end`) — i.e. the user is
    /// still typing contiguously. Any cursor move, mode switch or
    /// kind switch therefore starts a fresh undo step even if the
    /// caller forgot to end the previous group explicitly.
    pub(crate) fn ensure_edit_group(&mut self, kind: EditGroupKind) {
        if self.edit_group == Some(kind) && self.cursor == self.edit_group_end {
            return;
        }
        self.end_edit_group();
        if self.history.begin_transaction() {
            self.edit_group = Some(kind);
        }
    }

    /// Deletes the current selection as one undoable edit.
    pub(crate) fn delete_selection(&mut self, range: SourceRange) -> Result<(), AppError> {
        if self.refuse_read_only() {
            return Ok(());
        }
        self.end_edit_group();
        self.history
            .delete(&mut self.buffer, range, ByteOffset(self.cursor))?;
        self.cursor = range.start.get();
        self.selection_anchor = None;
        self.cursor_priority = true;
        self.refresh()
    }

    pub(crate) fn insert_text(&mut self, text: &str) -> Result<(), AppError> {
        if self.refuse_read_only() {
            return Ok(());
        }
        if text.is_empty() {
            return Ok(());
        }
        // B16: terminals may deliver bracketed/clipboard paste with
        // CRLF, lone LF or lone CR; normalise pasted newlines to the
        // buffer's dominant line ending (`line_ending`, cached at
        // open/reload). LF-dominant: CRLF and lone CR both become
        // LF (the pre-existing behaviour). CRLF-dominant: every
        // newline form becomes CRLF (collapse to LF first, then
        // expand) — idempotent on `"\r\n"`, so the typed-Enter path
        // passing the cached ending explicitly round-trips
        // unchanged, exactly as `"\n"` does under LF.
        let normalized;
        let text = if self.line_ending == "\r\n" {
            if text.contains('\r') || text.contains('\n') {
                normalized = text
                    .replace("\r\n", "\n")
                    .replace('\r', "\n")
                    .replace('\n', "\r\n");
                &normalized
            } else {
                text
            }
        } else if text.contains('\r') {
            normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            &normalized
        } else {
            text
        };
        // B15 coalescing: a single non-whitespace character typed at
        // the cursor (no selection being replaced) joins the open
        // typing group; everything else — paste, Enter/Tab/space,
        // replacement of a selection — is its own undo step and
        // commits any open group first. A CRLF Enter (B16) breaks
        // the run exactly like LF: `"\r\n"` is two chars here (and a
        // lone `'\r'` is whitespace), so it is never groupable.
        let groupable = self.selection().is_none()
            && text.chars().count() == 1
            && text.chars().next().is_some_and(|c| !c.is_whitespace());
        if groupable {
            self.ensure_edit_group(EditGroupKind::Insert);
        } else {
            self.end_edit_group();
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
        self.edit_group_end = self.cursor;
        // An edit is cursor-priority while windowed (§2.4): the
        // cursor unit is mandated even over the hull cap, and the
        // refresh scrolls it into view.
        self.cursor_priority = true;
        self.refresh()?;
        Ok(())
    }

    pub(crate) fn move_visual(&mut self, delta_lines: isize) {
        if delta_lines == 0 {
            return;
        }
        // Model-reader force-sync (off-thread doc §3.2): the steps
        // below resolve cells against `self.model`, so a render in
        // flight syncs first (the first Down after an edit pays one
        // sync refresh; the error is dropped like `materialize_unit`'s
        // refresh errors, since this signature returns no `Result`).
        let _ = self.require_current_model();
        if self.height_index.is_some() {
            self.move_visual_windowed(delta_lines);
            return;
        }
        let Some(pos) = position_of_source_snapped(&self.model, self.cursor) else {
            return;
        };
        // Skip lines with no source coverage (e.g. blank separator lines
        // between blocks): without this, Down/Up dead-ends on them.
        let last = self.virtual_line_count().saturating_sub(1) as isize;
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

    /// Windowed `move_visual` (slice 3, §3.3): identical stepping
    /// semantics (goal column preserved, sourceless lines skipped),
    /// but a target line whose unit is outside the materialized
    /// slice first materializes that unit (pending mandate +
    /// refresh) instead of missing on the slice. The cursor's own
    /// unit is materialized up front so the starting position is
    /// exact even after a far wheel scroll. The guard bounds the
    /// walk by the virtual line count; every iteration either lands
    /// the cursor, advances one line, or materializes one unit.
    fn move_visual_windowed(&mut self, delta_lines: isize) {
        self.ensure_cursor_materialized();
        let Some(mut pos) = position_of_source_snapped(&self.model, self.cursor) else {
            return;
        };
        let sign = delta_lines.signum();
        let mut total = self.virtual_line_count();
        let mut target = pos.line as isize + delta_lines;
        let mut guard = total.saturating_add(2);
        while target >= 0 && (target as usize) < total {
            if guard == 0 {
                return;
            }
            guard -= 1;
            let line = target as usize;
            let unmaterialized = self
                .height_index
                .as_ref()
                .and_then(|index| index.unit_at_line(line))
                .is_some_and(|unit| !self.materialized_units.contains(&unit));
            if unmaterialized {
                self.materialize_unit_at_line(line);
                // The refresh may refine inexact unit heights above
                // the target, shifting absolute line numbers. Re-anchor
                // on the cursor's fresh position instead of trusting
                // the pre-refresh `line` ("absolute line unchanged"
                // only holds when no estimate above changed).
                let Some(fresh) = position_of_source_snapped(&self.model, self.cursor) else {
                    return;
                };
                pos = fresh;
                total = self.virtual_line_count();
                target = pos.line as isize + delta_lines;
                continue;
            }
            if let Some(byte) = source_at(
                &self.model,
                CellPosition {
                    line,
                    column: pos.column,
                },
            ) {
                self.cursor = byte;
                return;
            }
            target += sign;
        }
    }

    /// Moves by `delta_lines` visual lines (page/half-page, slice
    /// 3): below the windowed threshold this is exactly the former
    /// loop of single `move_visual` steps. While windowed, the
    /// destination line's unit is materialized *first* (the hull
    /// then spans cursor..destination contiguously, since a page is
    /// at most `body_rows` lines), and only then are the steps
    /// taken on the fresh slice — reproducing the loop's exact
    /// semantics (each step skips sourceless lines, so the landing
    /// line is the `|delta|`-th *sourced* line away, not the line
    /// `|delta|` rows down) without ever stepping on a stale model.
    pub(crate) fn move_visual_lines(&mut self, delta_lines: isize) {
        if delta_lines == 0 {
            return;
        }
        // Same §3.2 model-reader force-sync as `move_visual`: page
        // moves read the position/total from `self.model` before
        // stepping, so they must not resolve against a stale frame.
        let _ = self.require_current_model();
        if self.height_index.is_none() {
            let sign = delta_lines.signum();
            for _ in 0..delta_lines.unsigned_abs() {
                self.move_visual(sign);
            }
            return;
        }
        self.ensure_cursor_materialized();
        let Some(pos) = position_of_source_snapped(&self.model, self.cursor) else {
            return;
        };
        let total = self.virtual_line_count();
        if total == 0 {
            return;
        }
        let goal = (pos.line as isize + delta_lines).clamp(0, total.saturating_sub(1) as isize);
        self.materialize_unit_at_line(goal as usize);
        let sign = delta_lines.signum();
        for _ in 0..delta_lines.unsigned_abs() {
            self.move_visual(sign);
        }
    }

    /// Writes the buffer to its bound path, atomically (B04):
    /// temp sibling + fsync + rename (see `atomic_write_document`),
    /// so a crash or disk-full mid-save cannot truncate the user's
    /// document. A failed write is a status line, not an error
    /// (B01), and leaves the file marked modified.
    ///
    /// B13: if the file on disk changed since it was loaded/last
    /// saved (fingerprint mismatch, including deletion), the first
    /// Ctrl+S only warns — "…Ctrl+S again to overwrite" — and a
    /// second consecutive Ctrl+S performs the overwrite.
    pub(crate) fn save(&mut self) -> Result<(), AppError> {
        let Some(path) = self.path.clone() else {
            self.status = "No file name — cannot save".to_owned();
            return Ok(());
        };
        // Image files are never saved through the buffer: a raster's
        // buffer is empty by design (saving would truncate the image
        // to zero bytes) and an `.svgz` buffer holds decompressed
        // XML (saving would rewrite the gzip file as plain text).
        if self.file_kind == FileKind::Image {
            self.status = "Read-only: image file".to_owned();
            return Ok(());
        }
        // Commit any typing group first so the save point (below)
        // names the group containing what is about to be written.
        self.end_edit_group();
        if disk_fingerprint_of(&path) != self.saved_disk_state && !self.save_overwrite_armed {
            self.save_overwrite_armed = true;
            self.status =
                "File changed on disk since it was opened — Ctrl+S again to overwrite".to_owned();
            return Ok(());
        }
        match atomic_write_document(&path, &self.buffer.text()) {
            Ok(()) => {
                self.save_overwrite_armed = false;
                self.saved_disk_state = disk_fingerprint_of(&path);
                self.history.mark_saved();
                self.status = self.default_status();
            }
            Err(error) => {
                self.status = format!("Cannot save {}: {error}", path.display());
            }
        }
        Ok(())
    }
}

/// `(mtime, len)` fingerprint of `path`, or `None` when it does not
/// exist / metadata is unavailable (see `saved_disk_state`).
pub(crate) fn disk_fingerprint_of(path: &Path) -> Option<(SystemTime, u64)> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// Maximum decompressed size accepted when an `.svgz` file is opened
/// for its Source view (32 MiB, mirroring `tide-image`'s
/// `MAX_SVG_DECOMPRESSED_BYTES` so a file the preview rasterizer
/// would accept is also readable as text here, and a zip bomb that
/// inflates past it is refused before the buffer grows unbounded).
const MAX_SVGZ_TEXT_BYTES: usize = 32 * 1024 * 1024;

/// Reads the text a bound file contributes to the buffer, by kind
/// (docs/plans/svg-support.md §2.6):
///
/// - raster images (`png`/`jpg`/`jpeg`/`gif`/`webp`/`bmp`): the
///   empty string — the bytes are binary and the Preview renders
///   the file itself; only existence/kind is verified (a missing or
///   non-file path is still an error, as for any open);
/// - `.svgz`: gunzipped XML text (capped, CRC-checked — see
///   [`gunzip_svgz_text`]), so Source view shows the decompressed
///   document;
/// - `.svg` and every non-image kind: `read_to_string`, as before
///   (a non-UTF-8 file is an open error).
///
/// Failures are `io::Error`s (decompression failures are
/// `InvalidData` carrying the reason) so callers keep their
/// existing `NotFound`-aware status handling. This lives in the
/// app layer rather than calling a `tide-image` helper because the
/// layering rules forbid the app depending on the image *provider*
/// crate: the inflate below is the small, capped core the source
/// view needs, while actual rasterization stays behind the
/// injected `ImageLoader` (bootstrap/`tide-image`).
pub(crate) fn read_bound_file_text(path: &Path) -> std::io::Result<String> {
    if FileKind::from_path(Some(path)) == FileKind::Image {
        let extension = path
            .extension()
            .map(|ext| ext.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        match extension.as_str() {
            "svg" => std::fs::read_to_string(path),
            "svgz" => {
                let bytes = std::fs::read(path)?;
                gunzip_svgz_text(&bytes)
                    .map_err(|reason| std::io::Error::new(std::io::ErrorKind::InvalidData, reason))
            }
            _ => {
                // Raster kind: never read the binary payload.
                let metadata = std::fs::metadata(path)?;
                if !metadata.is_file() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        format!("{} is not a file", path.display()),
                    ));
                }
                Ok(String::new())
            }
        }
    } else {
        std::fs::read_to_string(path)
    }
}

/// Gunzips an `.svgz` payload to its XML text: parses the gzip
/// header (extra field / name / comment / header-CRC skipped),
/// inflates the DEFLATE body under [`MAX_SVGZ_TEXT_BYTES`], and
/// verifies the trailer CRC32 and ISIZE before UTF-8 decoding.
/// Every failure is a human-readable reason string, never a panic.
fn gunzip_svgz_text(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() < 18 || bytes[0] != 0x1f || bytes[1] != 0x8b || bytes[2] != 8 {
        return Err("not a gzip file".to_owned());
    }
    let flags = bytes[3];
    if flags & 0xe0 != 0 {
        return Err("unsupported gzip flags".to_owned());
    }
    let mut pos = 10usize;
    if flags & 0x04 != 0 {
        // FEXTRA: 2-byte little-endian length, then that many bytes.
        let xlen = bytes
            .get(pos..pos + 2)
            .map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])))
            .ok_or("truncated gzip header")?;
        pos += 2 + xlen;
    }
    if flags & 0x08 != 0 {
        // FNAME: zero-terminated.
        pos = skip_zero_terminated(bytes, pos)?;
    }
    if flags & 0x10 != 0 {
        // FCOMMENT: zero-terminated.
        pos = skip_zero_terminated(bytes, pos)?;
    }
    if flags & 0x02 != 0 {
        // FHCRC: 2 bytes (value not verified; the trailer CRC below
        // is the integrity check that matters).
        pos += 2;
    }
    let body = bytes.get(pos..).ok_or("truncated gzip header")?;
    let out = inflate_capped(body, MAX_SVGZ_TEXT_BYTES)?;
    let trailer = &bytes[bytes.len() - 8..];
    let expected_crc = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
    if crc32_ieee(&out) != expected_crc {
        return Err("gzip CRC mismatch".to_owned());
    }
    let isize = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
    // ISIZE is the uncompressed size modulo 2^32.
    if usize::try_from(isize).unwrap_or(usize::MAX) != out.len() % 4_294_967_296 {
        return Err("gzip size mismatch".to_owned());
    }
    String::from_utf8(out).map_err(|_| "decompressed SVG is not valid UTF-8".to_owned())
}

fn skip_zero_terminated(bytes: &[u8], mut pos: usize) -> Result<usize, String> {
    while bytes.get(pos).is_some_and(|&b| b != 0) {
        pos += 1;
    }
    if bytes.get(pos).is_none() {
        return Err("truncated gzip header".to_owned());
    }
    Ok(pos + 1)
}

/// CRC32 (IEEE 802.3, reflected) — the gzip trailer checksum.
fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// LSB-first bit reader over a DEFLATE stream (RFC 1951 §3.1.1:
/// bits are packed starting with the least-significant bit).
struct BitReader<'a> {
    data: &'a [u8],
    byte: usize,
    bit: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte: 0,
            bit: 0,
        }
    }

    fn read_bit(&mut self) -> Result<u32, String> {
        let byte = self.data.get(self.byte).ok_or("truncated deflate stream")?;
        let value = (u32::from(*byte) >> self.bit) & 1;
        self.bit += 1;
        if self.bit == 8 {
            self.bit = 0;
            self.byte += 1;
        }
        Ok(value)
    }

    fn read_bits(&mut self, count: u32) -> Result<u32, String> {
        let mut value = 0u32;
        for i in 0..count {
            value |= self.read_bit()? << i;
        }
        Ok(value)
    }

    fn align_to_byte(&mut self) {
        if self.bit != 0 {
            self.bit = 0;
            self.byte += 1;
        }
    }
}

/// One canonical Huffman code (RFC 1951 §3.2.2), decoded with the
/// classic `puff`-style first-code/count walk.
struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        for &len in lengths {
            if len > 15 {
                return Err("deflate code length exceeds 15".to_owned());
            }
            counts[usize::from(len)] += 1;
        }
        counts[0] = 0;
        // Reject over-subscribed codes; incomplete codes are let
        // through (a table with a single code is valid DEFLATE, and
        // an unusable incomplete table simply errors at decode).
        let mut left: i32 = 1;
        for &count in counts.iter().skip(1) {
            left <<= 1;
            left -= i32::from(count);
            if left < 0 {
                return Err("over-subscribed deflate code".to_owned());
            }
        }
        let mut offsets = [0u16; 17];
        for len in 1..16 {
            offsets[len + 1] = offsets[len] + counts[len];
        }
        let mut symbols = vec![0u16; lengths.len()];
        for (symbol, &len) in lengths.iter().enumerate() {
            if len != 0 {
                let slot = &mut offsets[usize::from(len)];
                symbols[usize::from(*slot)] =
                    u16::try_from(symbol).map_err(|_| "deflate symbol overflow".to_owned())?;
                *slot += 1;
            }
        }
        symbols.truncate(counts[1..].iter().map(|&c| usize::from(c)).sum::<usize>());
        Ok(Self { counts, symbols })
    }

    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16, String> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: usize = 0;
        for len in 1..16 {
            code |= reader.read_bit()? as i32;
            let count = i32::from(self.counts[len]);
            if code - first < count {
                return self
                    .symbols
                    .get(index + usize::try_from(code - first).unwrap_or_default())
                    .copied()
                    .ok_or_else(|| "invalid deflate code".to_owned());
            }
            index += usize::try_from(count).unwrap_or_default();
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("invalid deflate code".to_owned())
    }
}

const LENGTH_BASE: [u32; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DISTANCE_BASE: [u32; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DISTANCE_EXTRA: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

/// Inflates one raw DEFLATE stream (RFC 1951: stored, fixed-Huffman
/// and dynamic-Huffman blocks) under a hard output cap — reaching
/// the cap is an error, so a zip bomb cannot grow the buffer past
/// it. Returns as soon as the final block ends; any trailing bits
/// (padding to the gzip trailer) are ignored by the caller check.
fn inflate_capped(data: &[u8], cap: usize) -> Result<Vec<u8>, String> {
    fn push_capped(out: &mut Vec<u8>, byte: u8, cap: usize) -> Result<(), String> {
        if out.len() >= cap {
            return Err("decompressed SVG exceeds size limit".to_owned());
        }
        out.push(byte);
        Ok(())
    }
    fn decode_block(
        reader: &mut BitReader<'_>,
        out: &mut Vec<u8>,
        cap: usize,
        literals: &Huffman,
        distances: &Huffman,
    ) -> Result<(), String> {
        loop {
            match literals.decode(reader)? {
                symbol @ 0..=255 => push_capped(out, symbol as u8, cap)?,
                256 => return Ok(()),
                symbol => {
                    let index = usize::from(symbol)
                        .checked_sub(257)
                        .filter(|&i| i < LENGTH_BASE.len())
                        .ok_or("invalid length symbol")?;
                    let length = LENGTH_BASE[index] as usize
                        + reader.read_bits(LENGTH_EXTRA[index])? as usize;
                    let dist_symbol = distances.decode(reader)?;
                    let dist_index = usize::from(dist_symbol);
                    if dist_index >= DISTANCE_BASE.len() {
                        return Err("invalid distance symbol".to_owned());
                    }
                    let distance = DISTANCE_BASE[dist_index] as usize
                        + reader.read_bits(DISTANCE_EXTRA[dist_index])? as usize;
                    if distance == 0 || distance > out.len() {
                        return Err("invalid deflate distance".to_owned());
                    }
                    for _ in 0..length {
                        let byte = out[out.len() - distance];
                        push_capped(out, byte, cap)?;
                    }
                }
            }
        }
    }
    let mut reader = BitReader::new(data);
    let mut out: Vec<u8> = Vec::new();
    loop {
        let is_final = reader.read_bits(1)? == 1;
        match reader.read_bits(2)? {
            0 => {
                // Stored block: align, then LEN/NLEN + raw bytes.
                reader.align_to_byte();
                let header = reader
                    .data
                    .get(reader.byte..reader.byte + 4)
                    .ok_or("truncated stored block")?;
                let len = usize::from(u16::from_le_bytes([header[0], header[1]]));
                let nlen = u16::from_le_bytes([header[2], header[3]]);
                if u16::try_from(len)
                    .map(|l| l ^ 0xffff != nlen)
                    .unwrap_or(true)
                {
                    return Err("stored block length mismatch".to_owned());
                }
                let payload = reader
                    .data
                    .get(reader.byte + 4..reader.byte + 4 + len)
                    .ok_or("truncated stored block")?;
                if out.len() + payload.len() > cap {
                    return Err("decompressed SVG exceeds size limit".to_owned());
                }
                out.extend_from_slice(payload);
                reader.byte += 4 + len;
            }
            1 => {
                // Fixed Huffman tables (RFC 1951 §3.2.6).
                let mut literal_lengths = vec![0u8; 288];
                for (i, len) in literal_lengths.iter_mut().enumerate() {
                    *len = match i {
                        0..=143 => 8,
                        144..=255 => 9,
                        256..=279 => 7,
                        _ => 8,
                    };
                }
                let distance_lengths = vec![5u8; 32];
                let literals = Huffman::new(&literal_lengths)?;
                let distances = Huffman::new(&distance_lengths)?;
                decode_block(&mut reader, &mut out, cap, &literals, &distances)?;
            }
            2 => {
                // Dynamic Huffman tables (RFC 1951 §3.2.7).
                let literal_count = reader.read_bits(5)? as usize + 257;
                let distance_count = reader.read_bits(5)? as usize + 1;
                let code_length_count = reader.read_bits(4)? as usize + 4;
                const ORDER: [usize; 19] = [
                    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
                ];
                let mut code_lengths = vec![0u8; 19];
                for &slot in ORDER.iter().take(code_length_count) {
                    code_lengths[slot] = reader.read_bits(3)? as u8;
                }
                let code_huffman = Huffman::new(&code_lengths)?;
                let total = literal_count + distance_count;
                let mut lengths = vec![0u8; total];
                let mut i = 0usize;
                while i < total {
                    match code_huffman.decode(&mut reader)? {
                        symbol @ 0..=15 => {
                            lengths[i] = symbol as u8;
                            i += 1;
                        }
                        16 => {
                            if i == 0 {
                                return Err("deflate repeat with no previous length".to_owned());
                            }
                            let previous = lengths[i - 1];
                            let repeat = 3 + reader.read_bits(2)? as usize;
                            if i + repeat > total {
                                return Err("deflate length repeat overflow".to_owned());
                            }
                            lengths[i..i + repeat].fill(previous);
                            i += repeat;
                        }
                        17 => {
                            let repeat = 3 + reader.read_bits(3)? as usize;
                            if i + repeat > total {
                                return Err("deflate length repeat overflow".to_owned());
                            }
                            i += repeat;
                        }
                        18 => {
                            let repeat = 11 + reader.read_bits(7)? as usize;
                            if i + repeat > total {
                                return Err("deflate length repeat overflow".to_owned());
                            }
                            i += repeat;
                        }
                        _ => return Err("invalid deflate code-length symbol".to_owned()),
                    }
                }
                let literals = Huffman::new(&lengths[..literal_count])?;
                let distances = Huffman::new(&lengths[literal_count..])?;
                decode_block(&mut reader, &mut out, cap, &literals, &distances)?;
            }
            _ => return Err("invalid deflate block type".to_owned()),
        }
        if is_final {
            return Ok(out);
        }
    }
}

/// Process-local counter making atomic-save temp names unique even
/// for saves landing on the same nanosecond.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes `contents` to a temporary sibling of `path` (same
/// directory, so the rename stays on one filesystem), fsyncs it,
/// copies the existing target's Unix permissions onto it, renames
/// it over `path`, and best-effort fsyncs the parent directory.
/// A symlink at `path` is resolved first so the rename lands on
/// the link target, not in place of the link. Unlike the session
/// store's `atomic_write`, a missing parent directory is an error
/// (saving a document must not silently invent directories); the
/// caller turns any failure into a status line. On failure the
/// temp file is removed best-effort and the original is untouched.
fn atomic_write_document(path: &Path, contents: &str) -> std::io::Result<()> {
    let target = resolve_document_symlink(path);
    let parent = target.parent().filter(|p| !p.as_os_str().is_empty());
    let file_name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "document".to_owned());
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_name = format!(".{file_name}.tmp-{}-{nanos}-{counter}", std::process::id());
    let temp_path = match parent {
        Some(parent) => parent.join(&temp_name),
        None => PathBuf::from(&temp_name),
    };
    let result = (|| -> std::io::Result<()> {
        {
            let mut temp = std::fs::File::create(&temp_path)?;
            temp.write_all(contents.as_bytes())?;
            temp.sync_all()?;
        }
        copy_document_permissions(&target, &temp_path)?;
        std::fs::rename(&temp_path, &target)?;
        // Best-effort directory fsync so the rename itself is
        // durable; the file contents are already synced above.
        #[cfg(unix)]
        if let Some(parent) = parent
            && let Ok(dir) = std::fs::File::open(parent)
        {
            let _ = dir.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

/// Follows the symlink chain at `path` hop by hop, bounding the hops
/// so a loop terminates (returning the last hop) instead of spinning.
fn resolve_document_symlink(path: &Path) -> PathBuf {
    let mut target = path.to_path_buf();
    for _ in 0..40 {
        let Ok(metadata) = std::fs::symlink_metadata(&target) else {
            break;
        };
        if !metadata.file_type().is_symlink() {
            break;
        }
        let Ok(link) = std::fs::read_link(&target) else {
            break;
        };
        target = if link.is_absolute() {
            link
        } else {
            match target.parent().filter(|p| !p.as_os_str().is_empty()) {
                Some(parent) => parent.join(link),
                None => link,
            }
        };
    }
    target
}

/// Copies `target`'s Unix permission bits onto the temp file so the
/// rename does not change the replaced file's mode. A missing
/// target (first save) keeps the default mode.
#[cfg(unix)]
fn copy_document_permissions(target: &Path, temp_path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let Ok(metadata) = std::fs::metadata(target) else {
        return Ok(());
    };
    let mode = metadata.permissions().mode() & 0o7777;
    std::fs::set_permissions(temp_path, std::fs::Permissions::from_mode(mode))
}

/// Permission preservation is Unix-only here; other platforms keep
/// the temp file's default permissions.
#[cfg(not(unix))]
fn copy_document_permissions(_target: &Path, _temp_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// The dominant line ending of `text` (B16): `"\r\n"` when CRLF
/// sequences strictly outnumber lone LFs, else `"\n"` (ties, lone
/// CRs and the empty text all resolve to `"\n"`). Exact counting
/// over bytes: a `\r` not followed by `\n` is not a line ending
/// for this purpose and is skipped.
pub(crate) fn dominant_line_ending(text: &str) -> &'static str {
    let bytes = text.as_bytes();
    let (mut crlf, mut lone_lf) = (0usize, 0usize);
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\r' if bytes.get(index + 1) == Some(&b'\n') => {
                crlf += 1;
                index += 2;
            }
            b'\n' => {
                lone_lf += 1;
                index += 1;
            }
            _ => index += 1,
        }
    }
    if crlf > lone_lf { "\r\n" } else { "\n" }
}

/// Percent-decodes `%XX` escapes (B18) as UTF-8 lossily; malformed
/// escapes pass through verbatim and `+` is *not* special (this is a
/// path, not a query string).
pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let decoded = (bytes[index] == b'%')
            .then(|| {
                let hex = std::str::from_utf8(bytes.get(index + 1..index + 3)?).ok()?;
                u8::from_str_radix(hex, 16).ok()
            })
            .flatten();
        match decoded {
            Some(byte) => {
                out.push(byte);
                index += 3;
            }
            None => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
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
