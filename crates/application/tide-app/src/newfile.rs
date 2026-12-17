//! New-file / Save-As prompt (`Ctrl+N`, and `Ctrl+S` on an unnamed
//! buffer; plan §1.3): one modal, single-line path prompt,
//! mutually exclusive with the palette, outline and find bar.
//!
//! Interpretation of plan §1.3 as written (checked against the
//! plan text, which specifies a prompt — not a direct create, and
//! refusal — not `untitled-2.md` numbering):
//!
//! - `Ctrl+N` (both modes) opens the prompt prefilled with
//!   `<explorer-root>/untitled.md`; `Ctrl+S` on an unnamed buffer
//!   opens the same prompt. Enter creates the file (parent
//!   directories created), binds the buffer to it, keeps any
//!   scratch text, and saves immediately.
//! - An existing target is refused with a status and the prompt
//!   stays open (mirroring the palette staying open on a refused
//!   `open_file`); there is no silent overwrite and no numbering.
//! - A name with no extension gets `.md` appended; the bound file
//!   kind is then derived from the resulting extension.
//! - Esc cancels, leaving buffer and path untouched.
//!
//! Root fallback: with no explorer tree wired there is no
//! cross-crate explorer root reachable from `tide-app`, so the
//! prompt is prefilled relative to `"."` (the process working
//! directory at confirm time) and relative confirmations resolve
//! against that root.
//!
//! `Ctrl+N` guard (the B02 unsaved-changes rule, scoped): opening
//! the prompt for a *named, modified* buffer is refused up front
//! with the `open_file` status, because confirming would rebind
//! away from that file and strand its unsaved edits. An unnamed
//! (scratch) modified buffer is allowed — its text is carried into
//! the new file and saved immediately, so nothing is discarded.
//! Between opening and confirming the buffer cannot change (the
//! prompt is modal), so the guard is not re-checked on Enter.
//!
//! Rendering of the prompt in `view`/ratatui is a follow-up slice:
//! this module owns the state, key handling and confirm logic
//! only, so the prompt currently claims keys but draws nothing.

use std::path::PathBuf;

use tide_buffer_api::TextBuffer;
use tide_markdown_api::MarkdownParser;
use tide_terminal_api::{KeyCode, KeyEvent};
use tide_text::prev_grapheme_boundary;
use tide_types::ByteOffset;

use crate::App;
use crate::types::{Action, AppError, FileKind, NewFilePromptKind, NewFileState};

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Whether the new-file / Save-As prompt is currently open.
    #[must_use]
    pub fn is_newfile_open(&self) -> bool {
        self.newfile.is_some()
    }

    /// Directory new files are created in by default: the explorer
    /// tree root when one is wired, else `"."` (the process working
    /// directory at confirm time). See the module docs.
    fn newfile_root(&self) -> PathBuf {
        self.explorer
            .as_ref()
            .map_or_else(|| PathBuf::from("."), |tree| tree.root().to_path_buf())
    }

    /// Opens the new-file / Save-As prompt for `kind`, prefilled
    /// with `<root>/untitled.md` (plan §1.3). Like find, the prompt
    /// belongs to the document pane: opening it (from either pane
    /// focus — the `Ctrl+N` / unnamed-`Ctrl+S` interceptions in
    /// `handle_key` run before the explorer-focus dispatch) moves
    /// focus to the document, and Esc leaves it there. The other
    /// modal overlays are closed (mutual exclusivity).
    ///
    /// For [`NewFilePromptKind::New`] on a named, modified buffer
    /// this refuses up front (B02; see the module docs): status
    /// only, no prompt.
    pub(crate) fn open_newfile_prompt(&mut self, kind: NewFilePromptKind) -> Action {
        self.focus_document();
        self.palette = None;
        self.outline = None;
        self.find = None;
        let query = self
            .newfile_root()
            .join("untitled.md")
            .display()
            .to_string();
        self.newfile = Some(NewFileState { query, kind });
        Action::Redraw
    }

    /// Applies bracketed-paste text to the open prompt: CR/LF are
    /// stripped (the prompt is single-line) and the rest appended,
    /// exactly as if typed — the same pattern as the palette.
    pub(crate) fn paste_into_newfile(&mut self, text: &str) {
        if let Some(state) = &mut self.newfile {
            state
                .query
                .extend(text.chars().filter(|c| *c != '\n' && *c != '\r'));
        }
    }

    /// Resolves the prompt text to the target path: trimmed, made
    /// absolute against the new-file root when relative, and given
    /// a `.md` extension when it has none (plan §4 decision 5).
    /// An empty name or one with no final component (`"/"`, `".."`)
    /// is invalid. Existence is *not* checked here — the caller
    /// refuses existing targets before creating anything.
    fn resolve_newfile_target(&self, input: &str) -> Result<PathBuf, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err("Enter a file name".to_owned());
        }
        let mut target = PathBuf::from(trimmed);
        if target.file_name().is_none_or(|name| name.is_empty()) {
            return Err("Enter a file name".to_owned());
        }
        if target.extension().is_none() {
            target.set_extension("md");
        }
        if !target.is_absolute() {
            target = self.newfile_root().join(target);
        }
        Ok(target)
    }

    /// Enter in the prompt: create and bind the target file.
    ///
    /// Refusals (invalid name, existing target, uncreatable parent
    /// directory) set the status and keep the prompt open with the
    /// buffer/path untouched — the palette's refused-open pattern.
    /// On the success path the binding mirrors `App::new` for a
    /// bound file (`open_file` cannot be reused: it reads the
    /// target from disk, which does not exist yet): path, file
    /// kind from the extension, not read-only (a brand-new file,
    /// B09), `saved_disk_state = None`, `session.open`, and the
    /// explorer expands to the new path. History is deliberately
    /// *not* reset — the buffer contents do not change, only their
    /// binding, so undo keeps working across a Save As; the
    /// subsequent [`Self::save`] call marks the saved point.
    ///
    /// Because the target was just verified not to exist and
    /// `saved_disk_state` is `None`, `save`'s B13 external-change
    /// fingerprint check compares `None == None` and writes
    /// directly. If that write still fails (permissions, disk
    /// full), `save`'s status reports it, the prompt closes, and
    /// the path stays bound — the same state as `tide <newfile>` —
    /// so a later `Ctrl+S` retries against the bound path.
    fn confirm_newfile(&mut self) -> Result<Action, AppError> {
        let Some(state) = self.newfile.clone() else {
            return Ok(Action::None);
        };
        let target = match self.resolve_newfile_target(&state.query) {
            Ok(target) => target,
            Err(message) => {
                self.status = message;
                return Ok(Action::Redraw);
            }
        };
        if target.exists() {
            self.status = format!("File already exists: {}", target.display());
            return Ok(Action::Redraw);
        }
        if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty())
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            self.status = format!("Cannot create {}: {error}", parent.display());
            return Ok(Action::Redraw);
        }
        // A new file made while another file is open gets its own tab:
        // the open document is parked (edits and undo intact) and the
        // new file starts from an empty buffer. Save As on an unnamed
        // buffer rebinds the live buffer instead.
        if state.kind == NewFilePromptKind::New
            && (self.path.is_some() || self.virtual_title.is_some())
        {
            self.park_active_into_new_tab();
            self.replace_buffer_contents("")?;
            self.history = tide_history::History::new();
            self.edit_group = None;
            self.cursor = 0;
            self.selection_anchor = None;
            self.scroll_line = 0;
        } else {
            // Remember where the previously bound document was left
            // before switching away from it (as in `open_file`).
            self.capture_current_view_state();
        }
        self.session.open(target.clone());
        self.path = Some(target.clone());
        self.virtual_title = None;
        let byte_len = self.buffer.byte_len();
        let max_markdown_bytes = self.config.editor.max_markdown_bytes;
        self.over_markdown_limit =
            FileKind::exceeds_markdown_limit(Some(&target), byte_len, max_markdown_bytes);
        self.file_kind = FileKind::from_path_and_len(Some(&target), byte_len, max_markdown_bytes);
        // A brand-new file is editable even with a code extension
        // and carried-over scratch text (B09), mirroring typing
        // into `tide newfile.txt` and saving it.
        self.read_only = false;
        self.saved_disk_state = None;
        self.save_overwrite_armed = false;
        self.pending_quit = false;
        if let Some(tree) = &self.explorer {
            self.explorer_expansion.expand_to_path(tree, &target);
        }
        self.newfile = None;
        // Re-derive the layout under the new file kind, then write
        // through the existing atomic `save` (which also ends any
        // typing group and marks the saved point on success).
        self.refresh()?;
        self.save()?;
        self.capture_current_view_state();
        Ok(Action::Redraw)
    }

    /// Prompt-modal key handling (the prompt claims every key while
    /// open, like the find bar): printable characters append,
    /// Backspace removes the last grapheme, Enter confirms, Esc
    /// cancels leaving buffer and path unchanged. The editor mode
    /// is untouched — after a confirm or cancel, keys go back to
    /// whichever mode was active when the prompt opened. Every
    /// other key (including `Ctrl+N`/`Ctrl+S` themselves and
    /// Alt+Enter) is ignored.
    pub(crate) fn handle_newfile_key(&mut self, key: &KeyEvent) -> Result<Action, AppError> {
        let ctrl = key.modifiers.control();
        let alt = key.modifiers.alt();
        match key.code {
            KeyCode::Esc => {
                self.newfile = None;
                Ok(Action::Redraw)
            }
            KeyCode::Enter if !alt => self.confirm_newfile(),
            KeyCode::Backspace => {
                if let Some(state) = &mut self.newfile {
                    let query = state.query.clone();
                    let end = prev_grapheme_boundary(&query, ByteOffset(query.len())).get();
                    state.query.truncate(end);
                }
                Ok(Action::Redraw)
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                if let Some(state) = &mut self.newfile {
                    state.query.push(c);
                }
                Ok(Action::Redraw)
            }
            _ => Ok(Action::None),
        }
    }
}
