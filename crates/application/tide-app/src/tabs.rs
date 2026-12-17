//! Multi-file tabs.
//!
//! Exactly one document is *live* in the `App` fields (buffer, history,
//! cursor, …); every other open document is *parked* as a
//! [`TabSnapshot`] in `App::tabs`. Switching parks the live document
//! (text + undo history + view state) and installs the target snapshot
//! through the same buffer-replacement path `open_file` uses, so cursor
//! snapping, layout and the incremental-parse state stay consistent.
//! `tabs[active_tab]` is always `None` (the live document).
//!
//! The tab bar draws in the top gutter row of the editor pane, so it
//! needs a terminal of at least 20 rows (`pane_top`); shorter terminals
//! have no tab bar but the keys still work.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tide_buffer_api::TextBuffer;
use tide_history::History;
use tide_markdown_api::MarkdownParser;
use tide_render_model::{TabHit, TabItem};
use tide_session::DocumentViewState;
use tide_types::ByteOffset;

use crate::App;
use crate::edit::{disk_fingerprint_of, read_bound_file_text};
use crate::types::{Action, AppError, EditorMode, FileKind};

/// Longest tab label in cells before it is elided.
const MAX_LABEL_CELLS: usize = 24;

/// A parked (non-live) document.
pub(crate) struct TabSnapshot {
    pub(crate) path: Option<PathBuf>,
    /// Title of a virtual (diff) tab; `None` for file tabs.
    pub(crate) virtual_title: Option<String>,
    pub(crate) text: String,
    pub(crate) history: History,
    pub(crate) cursor: usize,
    pub(crate) selection_anchor: Option<usize>,
    pub(crate) scroll_line: usize,
    pub(crate) saved_disk_state: Option<(std::time::SystemTime, u64)>,
    pub(crate) line_ending: &'static str,
    pub(crate) file_kind: FileKind,
    pub(crate) read_only: bool,
    pub(crate) over_markdown_limit: bool,
    pub(crate) image_preview: bool,
    pub(crate) collapsed_details: HashSet<u64>,
    /// The parsed document of this tab, kept so switching back skips the
    /// parse (the parse cache cannot serve it: every buffer replacement
    /// bumps the revision it is keyed on). Only the most recently parked
    /// tab keeps one, and only up to `PARKED_DOCUMENT_MAX_SOURCE` bytes
    /// of source, so memory stays bounded to one extra parsed document.
    pub(crate) document: Option<tide_document::Document>,
}

/// Largest source whose parsed document is parked with its tab.
const PARKED_DOCUMENT_MAX_SOURCE: usize = 8 * 1024 * 1024;

impl TabSnapshot {
    fn modified(&self) -> bool {
        !self.history.is_at_saved_point()
    }
}

/// File-name label for a tab, elided to [`MAX_LABEL_CELLS`] cells.
fn tab_label(path: Option<&Path>) -> String {
    let name = path
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("[No Name]");
    elide_label(name)
}

/// `name` elided to [`MAX_LABEL_CELLS`] cells.
fn elide_label(name: &str) -> String {
    let mut out = String::new();
    let mut width = 0;
    let too_long = tide_text::display_width(name) > MAX_LABEL_CELLS;
    for ch in name.chars() {
        let w = tide_text::display_width(ch.encode_utf8(&mut [0; 4]));
        if too_long && width + w > MAX_LABEL_CELLS - 1 {
            out.push('…');
            return out;
        }
        out.push(ch);
        width += w;
    }
    out
}

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Number of open documents (tabs).
    #[must_use]
    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    /// Index of the live document's tab.
    #[must_use]
    pub fn active_tab_index(&self) -> usize {
        self.active_tab
    }

    /// Whether any open document has unsaved changes.
    #[must_use]
    pub fn any_tab_modified(&self) -> bool {
        self.is_modified() || self.tabs.iter().flatten().any(TabSnapshot::modified)
    }

    /// The live document is an untouched, unnamed, empty buffer.
    pub(crate) fn is_blank_document(&self) -> bool {
        self.path.is_none() && self.buffer.byte_len() == 0 && !self.is_modified()
    }

    /// Index of a *parked* tab bound to `path`.
    pub(crate) fn parked_tab_index_of(&self, path: &Path) -> Option<usize> {
        self.tabs.iter().position(|tab| {
            tab.as_ref()
                .is_some_and(|snap| snap.path.as_deref() == Some(path))
        })
    }

    /// Whether opening `path` needs a new tab (the live document is
    /// neither blank nor already `path`).
    pub(crate) fn needs_new_tab(&self, path: &Path) -> bool {
        !self.is_blank_document() && self.path.as_deref() != Some(path)
    }

    /// Moves the live document into a parked snapshot (leaving the
    /// buffer text in place until the caller overwrites it).
    fn take_snapshot(&mut self) -> TabSnapshot {
        // Close any open typing group so the parked history has no open
        // transaction (undo would refuse it otherwise).
        self.end_edit_group();
        // Park the parsed document only when it is the current parse of
        // exactly this text (see `refresh_inner`'s reuse rule).
        let parked = (self.document_source.is_some()
            && self.document.revision == self.buffer.revision()
            && self.buffer.byte_len() <= PARKED_DOCUMENT_MAX_SOURCE)
            .then(|| {
                std::mem::replace(
                    &mut self.document,
                    tide_document::Document::new(self.buffer.revision()),
                )
            });
        // One parked document at most: the newest replaces the rest.
        if parked.is_some() {
            for tab in self.tabs.iter_mut().flatten() {
                tab.document = None;
            }
        }
        TabSnapshot {
            path: self.path.clone(),
            virtual_title: self.virtual_title.clone(),
            text: self.buffer.text(),
            history: std::mem::replace(&mut self.history, History::new()),
            cursor: self.cursor,
            selection_anchor: self.selection_anchor,
            scroll_line: self.scroll_line,
            saved_disk_state: self.saved_disk_state,
            line_ending: self.line_ending,
            file_kind: self.file_kind,
            read_only: self.read_only,
            over_markdown_limit: self.over_markdown_limit,
            image_preview: self.image_preview,
            collapsed_details: std::mem::take(&mut self.collapsed_details),
            document: parked,
        }
    }

    /// Parks the live document and opens a fresh slot to its right; the
    /// caller then loads the new document into the live fields.
    pub(crate) fn park_active_into_new_tab(&mut self) {
        self.capture_current_view_state();
        let snapshot = self.take_snapshot();
        self.tabs[self.active_tab] = Some(snapshot);
        self.active_tab += 1;
        self.tabs.insert(self.active_tab, None);
    }

    /// Makes tab `index` the live document.
    pub(crate) fn activate_tab(&mut self, index: usize) -> Result<(), AppError> {
        if index == self.active_tab || index >= self.tabs.len() {
            return Ok(());
        }
        let Some(target) = self.tabs[index].take() else {
            return Ok(());
        };
        self.capture_current_view_state();
        let current = self.take_snapshot();
        self.tabs[self.active_tab] = Some(current);
        self.active_tab = index;
        self.install_snapshot(target)
    }

    /// Next / previous tab, wrapping.
    pub(crate) fn cycle_tab(&mut self, forward: bool) -> Result<Action, AppError> {
        let len = self.tabs.len();
        if len < 2 {
            return Ok(Action::None);
        }
        let next = if forward {
            (self.active_tab + 1) % len
        } else {
            (self.active_tab + len - 1) % len
        };
        self.activate_tab(next)?;
        Ok(Action::Redraw)
    }

    /// Removes the live tab (it has already been saved or discarded by
    /// the caller) and activates a neighbour. Returns `false` when it
    /// was the only tab (the caller then resets to a blank buffer).
    pub(crate) fn remove_active_tab(&mut self) -> Result<bool, AppError> {
        if self.tabs.len() < 2 {
            return Ok(false);
        }
        let removed = self.active_tab;
        self.tabs.remove(removed);
        let next = removed.min(self.tabs.len() - 1);
        self.active_tab = next;
        if let Some(snapshot) = self.tabs[next].take() {
            self.install_snapshot(snapshot)?;
        }
        Ok(true)
    }

    /// Replaces the live document with `snapshot`.
    fn install_snapshot(&mut self, mut snapshot: TabSnapshot) -> Result<(), AppError> {
        // A clean parked tab whose file changed on disk meanwhile picks
        // up the new contents (a dirty one keeps its edits; saving then
        // hits the usual external-change warning).
        if !snapshot.modified()
            && let Some(path) = snapshot.path.clone()
            && snapshot.saved_disk_state != disk_fingerprint_of(&path)
            && let Ok(text) = read_bound_file_text(&path)
        {
            snapshot.text = text;
            snapshot.saved_disk_state = disk_fingerprint_of(&path);
            snapshot.history = History::new();
            snapshot.document = None;
            self.status = format!("Reloaded {} (changed on disk)", path.display());
        }
        self.replace_buffer_contents(&snapshot.text)?;
        // Re-adopt the parked parse of this very text under the buffer's
        // new revision; `refresh_inner` verifies the source still matches.
        if let Some(mut document) = snapshot.document.take() {
            document.revision = self.buffer.revision();
            self.document = document;
            self.document_source = Some(Arc::from(snapshot.text.as_str()));
        }
        self.line_ending = snapshot.line_ending;
        self.history = snapshot.history;
        self.edit_group = None;
        self.pending_quit = false;
        self.save_overwrite_armed = false;
        self.find = None;
        self.outline = None;
        self.palette = None;
        self.newfile = None;
        self.path = snapshot.path;
        self.virtual_title = snapshot.virtual_title;
        self.file_kind = snapshot.file_kind;
        self.read_only = snapshot.read_only;
        self.over_markdown_limit = snapshot.over_markdown_limit;
        self.image_preview = snapshot.image_preview;
        self.saved_disk_state = snapshot.saved_disk_state;
        self.collapsed_details = snapshot.collapsed_details;
        self.mode = EditorMode::Normal;
        self.pending_reveal = None;
        self.badges.hint_pending = true;
        self.badges.seen_refresh = false;
        if let Some(path) = self.path.clone() {
            self.begin_reveal(&path);
        }
        let state = DocumentViewState {
            path: self.path.clone().unwrap_or_default(),
            cursor_byte: ByteOffset(snapshot.cursor),
            anchor_byte: snapshot.selection_anchor.map(ByteOffset),
            scroll_line: snapshot.scroll_line,
        };
        self.cursor = 0;
        self.selection_anchor = None;
        self.scroll_line = 0;
        self.refresh_force_sync()?;
        self.apply_document_view_state(&state)?;
        self.capture_current_view_state();
        Ok(())
    }

    /// Tab-bar items for the renderer and mouse hit-testing.
    ///
    /// An untouched, unnamed, empty buffer (the landing screen) is not a
    /// tab: the bar stays empty until a file is opened or created.
    pub(crate) fn tab_items(&self) -> Vec<TabItem> {
        if self.tabs.len() < 2 && self.is_blank_document() {
            return Vec::new();
        }
        self.tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let (path, title, dirty) = match tab {
                    Some(snapshot) => (
                        snapshot.path.as_deref(),
                        snapshot.virtual_title.as_deref(),
                        snapshot.modified(),
                    ),
                    None => (
                        self.path.as_deref(),
                        self.virtual_title.as_deref(),
                        self.is_modified(),
                    ),
                };
                let label = match title {
                    Some(title) => elide_label(title),
                    None => tab_label(path),
                };
                TabItem {
                    label_width: tide_text::display_width(&label),
                    label,
                    dirty,
                    active: index == self.active_tab,
                }
            })
            .collect()
    }

    /// A left click on the tab bar (`column` is relative to the bar's
    /// left edge). Activating switches documents; the marker closes —
    /// an inactive tab is activated first so the usual unsaved-changes
    /// rules for closing apply to it.
    pub(crate) fn handle_tab_click(&mut self, column: usize) -> Result<Action, AppError> {
        let width = usize::from(self.width).saturating_sub(self.sidebar_width());
        match tide_render_model::tab_hit(&self.tab_items(), width, column) {
            Some(TabHit::Activate(index)) => {
                self.activate_tab(index)?;
                Ok(Action::Redraw)
            }
            Some(TabHit::Close(index)) => {
                self.activate_tab(index)?;
                self.close_file()
            }
            None => Ok(Action::None),
        }
    }
}
