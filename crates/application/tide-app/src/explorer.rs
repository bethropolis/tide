//! Explorer sidebar: tree wiring, expand/collapse, keyboard and
//! (via `mouse` module dispatch) pointer navigation, and watcher-driven
//! tree/file-list refresh preserving the user's place.

use std::collections::HashSet;
use std::path::PathBuf;

use tide_buffer_api::TextBuffer;
use tide_explorer::{ExpansionState, ExplorerFlatEntry, ExplorerTree};
use tide_markdown_api::MarkdownParser;
use tide_terminal_api::{KeyCode, KeyEvent};

use crate::App;
use crate::types::{Action, AppError, PaneFocus};

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Attaches the file tree backing the explorer sidebar (builder
    /// style, like `with_clipboard`).
    #[must_use]
    pub fn with_explorer(mut self, explorer: ExplorerTree) -> Self {
        // Default expansion state is expand-all, preserving the
        // pre-collapse behaviour (every node visible) until the user
        // collapses a directory with Left/Enter in the sidebar.
        let mut expansion = ExpansionState::new();
        expansion.expand_all(&explorer);
        self.explorer_expansion = expansion;
        self.explorer = Some(explorer);
        self.explorer_selected = 0;
        self
    }

    /// Current explorer tree if wired (callers use `tree.root()` to
    /// rebuild in place).
    #[must_use]
    pub fn explorer_tree(&self) -> Option<&ExplorerTree> {
        self.explorer.as_ref()
    }

    /// Sets whether the explorer sidebar starts visible (builder
    /// style). The composition root opens it by default when a tree
    /// was built, so the editor launches with the sidebar showing;
    /// `Ctrl+E` toggles it from there.
    #[must_use]
    pub fn with_explorer_open(mut self, open: bool) -> Self {
        self.show_explorer = open;
        // Opening (or closing) via the builder leaves focus on the
        // document pane; explorer focus is taken later by Tab (in
        // Normal mode), a sidebar click, or a sidebar wheel.
        self.focus = PaneFocus::Document;
        self
    }

    /// Current explorer expand/collapse state.
    #[must_use]
    pub fn explorer_expansion(&self) -> &ExpansionState {
        &self.explorer_expansion
    }

    /// Explorer entries currently visible (children of collapsed
    /// directories omitted); empty when no tree is wired.
    pub(crate) fn visible_explorer_entries(&self) -> Vec<ExplorerFlatEntry> {
        match &self.explorer {
            Some(tree) => tree.flatten_visible(&self.explorer_expansion),
            None => Vec::new(),
        }
    }

    /// The `(start, end)` slice of the visible explorer entries the
    /// renderer actually draws. This is the exact call the Ratatui
    /// sidebar makes (`visible_window(len, selected, 0, body_height)`,
    /// with `body_rows()` as the app-side spelling of the body
    /// height), so mouse hit-testing maps a screen row through the
    /// same window the pixels came from — screen row 0 is entry
    /// `start`, not entry 0, once the selection has moved the window
    /// below the fold. Shared via `tide_render_model::visible_window`
    /// for the same reason the palette's box/window are shared.
    pub(crate) fn explorer_sidebar_window(&self, item_count: usize) -> (usize, usize) {
        tide_render_model::visible_window(item_count, self.explorer_selected, 0, self.body_rows())
    }

    /// Width in cells of the explorer sidebar column as drawn by the
    /// renderer; 0 when no sidebar is shown. Mouse columns left of
    /// this belong to the sidebar; body columns are offset by it.
    ///
    /// The formula itself lives in
    /// `tide_render_model::sidebar_width` (shared with the renderer so
    /// hit-testing and drawing cannot drift); this wrapper only
    /// supplies the app's visibility state. Note the shared formula
    /// returns 0 for a 1-cell terminal (body-only), where the former
    /// app-local copy returned 1.
    pub(crate) fn sidebar_width(&self) -> usize {
        let visible = self.show_explorer && !self.visible_explorer_entries().is_empty();
        tide_render_model::sidebar_width(usize::from(self.width), visible)
    }

    /// Attaches the file list offered by the fuzzy palette (builder
    /// style). Recomputes an open palette's matches.
    #[must_use]
    pub fn with_files(mut self, files: Vec<PathBuf>) -> Self {
        self.files = files;
        if self.palette.is_some() {
            self.recompute_palette(true);
        }
        self
    }

    /// Replaces the explorer tree and palette file list in place, for
    /// refreshing them from disk (e.g. after a filesystem-watcher
    /// burst) while the app keeps running.
    ///
    /// Unlike [`Self::with_explorer`] (the startup builder, which
    /// expand-alls and resets the selection to the first row), this
    /// preserves the user's explorer state as far as the new tree
    /// allows:
    ///
    /// - A directory that existed in the previous tree and was
    ///   collapsed stays collapsed; one that was expanded stays
    ///   expanded. Directories that did not exist before (newly
    ///   created on disk) start expanded, so new branches are visible.
    /// - The selected row is preserved by path when that path is
    ///   still visible in the new tree; otherwise the previous index
    ///   is clamped into the new visible range.
    /// - With no previous explorer, this behaves like `with_explorer`
    ///   (expand-all, selection reset).
    ///
    /// An open palette's matches are recomputed over the new file
    /// list, exactly as in [`Self::with_files`].
    pub fn refresh_explorer_and_files(&mut self, explorer: ExplorerTree, files: Vec<PathBuf>) {
        let previous_selected_path = self.selected_explorer_entry().map(|entry| entry.path);
        let previous_selected = self.explorer_selected;
        let previous_expanded: HashSet<PathBuf> = self
            .explorer_expansion
            .expanded_paths()
            .iter()
            .cloned()
            .collect();
        let previous_paths: HashSet<PathBuf> = self
            .explorer
            .as_ref()
            .map(|tree| tree.flatten().into_iter().map(|entry| entry.path).collect())
            .unwrap_or_default();
        let had_explorer = self.explorer.is_some();

        let mut expansion = ExpansionState::new();
        expansion.expand_all(&explorer);
        if had_explorer {
            // Re-collapse directories the user had collapsed before
            // the refresh (only those that existed previously; new
            // directories stay expanded).
            for path in &previous_paths {
                if !previous_expanded.contains(path) {
                    expansion.collapse(path);
                }
            }
        }
        self.explorer_expansion = expansion;
        self.explorer = Some(explorer);

        let visible = self.visible_explorer_entries();
        self.explorer_selected = match previous_selected_path
            .and_then(|path| visible.iter().position(|entry| entry.path == path))
        {
            Some(index) => index,
            None if visible.is_empty() => 0,
            None => previous_selected.min(visible.len() - 1),
        };
        self.files = files;
        if self.palette.is_some() {
            self.recompute_palette(true);
        }
    }

    /// The currently selected visible explorer entry, if any.
    pub(crate) fn selected_explorer_entry(&self) -> Option<ExplorerFlatEntry> {
        self.visible_explorer_entries()
            .into_iter()
            .nth(self.explorer_selected)
    }

    /// Keeps `explorer_selected` in range after expansion changes.
    pub(crate) fn clamp_explorer_selected(&mut self) {
        let len = self.visible_explorer_entries().len();
        if len == 0 {
            self.explorer_selected = 0;
        } else {
            self.explorer_selected = self.explorer_selected.min(len - 1);
        }
    }

    /// Activates the currently selected explorer entry (the shared
    /// Enter / second-click behaviour): toggles a directory in place,
    /// or opens a file (the sidebar stays open).
    pub(crate) fn activate_explorer_selected(&mut self) -> Result<Action, AppError> {
        match self.selected_explorer_entry() {
            Some(entry) if entry.is_dir => {
                self.explorer_expansion.toggle(entry.path);
                self.clamp_explorer_selected();
                Ok(Action::Redraw)
            }
            Some(entry) => {
                self.open_file(entry.path)?;
                Ok(Action::Redraw)
            }
            None => Ok(Action::Redraw),
        }
    }

    /// Moves the explorer selection one entry down (clamped), or
    /// leaves it when there are no entries.
    pub(crate) fn explorer_selection_down(&mut self) {
        let len = self.visible_explorer_entries().len();
        if len > 0 {
            self.explorer_selected = self.explorer_selected.saturating_add(1).min(len - 1);
        }
    }

    /// Collapses the selected entry when it is a directory; on a
    /// file (or with no selection) this is ignored — while the
    /// explorer pane is focused there is no fall-through to document
    /// cursor movement.
    pub(crate) fn explorer_collapse_selected(&mut self) {
        if let Some(entry) = self.selected_explorer_entry()
            && entry.is_dir
        {
            self.explorer_expansion.collapse(&entry.path);
            self.clamp_explorer_selected();
        }
    }

    /// Expands the selected entry when it is a directory; on a file
    /// (or with no selection) this is ignored, with no fall-through.
    pub(crate) fn explorer_expand_selected(&mut self) {
        if let Some(entry) = self.selected_explorer_entry()
            && entry.is_dir
        {
            self.explorer_expansion.expand(entry.path);
            self.clamp_explorer_selected();
        }
    }

    /// Explorer-focused key handling. Only reached when
    /// `focus == PaneFocus::Explorer` (the sidebar is shown and owns
    /// the keyboard); global Ctrl commands and `Ctrl+E`/`Ctrl+P`
    /// are intercepted in `handle_key` before this dispatch, and
    /// `Alt+Enter` (copy-link) is likewise handled there, but is
    /// also accepted here for direct callers. Keys:
    ///
    /// - `Up`/`k`, `Down`/`j`: move the selection by one entry.
    /// - `PageUp`/`PageDown`: move by one visible page
    ///   (`body_rows()` entries, clamped; a no-op on an empty tree).
    /// - `Left`/`h`: collapse the selected directory (ignored on a
    ///   file). `Right`/`l`: expand it (ignored on a file).
    /// - `Enter`/`Space`: activate (toggle a directory, or open a
    ///   file; the sidebar stays open and focus stays here).
    /// - `Esc`/`Tab`/`BackTab`: focus the document pane (the
    ///   sidebar stays open; `Ctrl+E` closes it).
    /// - Any other printable key: ignored with a status hint — it
    ///   never edits the buffer and never changes the mode.
    /// - Anything else: ignored.
    pub(crate) fn handle_explorer_key(&mut self, key: &KeyEvent) -> Result<Action, AppError> {
        let ctrl = key.modifiers.control();
        let alt = key.modifiers.alt();
        if alt && key.code == KeyCode::Enter {
            return Ok(self.copy_link_destination());
        }
        match key.code {
            KeyCode::Esc => {
                self.focus_document();
                Ok(Action::Redraw)
            }
            KeyCode::Tab | KeyCode::BackTab if !ctrl => {
                self.focus_document();
                Ok(Action::Redraw)
            }
            KeyCode::Enter if !ctrl && !alt => Ok(self.activate_explorer_selected()?),
            KeyCode::Char(' ') if !ctrl && !alt => Ok(self.activate_explorer_selected()?),
            KeyCode::Up => {
                self.explorer_selected = self.explorer_selected.saturating_sub(1);
                Ok(Action::Redraw)
            }
            KeyCode::Down => {
                self.explorer_selection_down();
                Ok(Action::Redraw)
            }
            KeyCode::PageUp => {
                let page = self.body_rows();
                self.explorer_selected = self.explorer_selected.saturating_sub(page);
                Ok(Action::Redraw)
            }
            KeyCode::PageDown => {
                let len = self.visible_explorer_entries().len();
                if len > 0 {
                    let page = self.body_rows();
                    self.explorer_selected = self
                        .explorer_selected
                        .min(len - 1)
                        .saturating_add(page)
                        .min(len - 1);
                }
                Ok(Action::Redraw)
            }
            KeyCode::Left => {
                self.explorer_collapse_selected();
                Ok(Action::Redraw)
            }
            KeyCode::Right => {
                self.explorer_expand_selected();
                Ok(Action::Redraw)
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                match c {
                    'k' | 'K' => {
                        self.explorer_selected = self.explorer_selected.saturating_sub(1);
                    }
                    'j' | 'J' => self.explorer_selection_down(),
                    'h' | 'H' => self.explorer_collapse_selected(),
                    'l' | 'L' => self.explorer_expand_selected(),
                    _ => {
                        self.status = "Explorer focused: printable keys ignored".to_owned();
                    }
                }
                Ok(Action::Redraw)
            }
            _ => Ok(Action::None),
        }
    }
}
