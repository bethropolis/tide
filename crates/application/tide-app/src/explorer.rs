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
    ///
    /// This is the startup builder, so it resets the explorer view
    /// state wholesale: expansion to fully collapsed (only the root's
    /// direct children visible), selection to the first row, scroll
    /// offset to 0, explicit (dragged) width back to the automatic
    /// width (`None`), hover cleared, and no divider drag in progress.
    /// In-place refreshes go through `refresh_explorer_and_files`,
    /// which preserves the user's place (and the dragged width).
    #[must_use]
    pub fn with_explorer(mut self, explorer: ExplorerTree) -> Self {
        // Default expansion state is fully collapsed: only the startup
        // root's direct children are visible until the user expands a
        // directory with Right/Enter in the sidebar (or opens a file
        // inside it, which expands its ancestors).
        self.explorer_expansion = ExpansionState::new();
        self.explorer = Some(explorer);
        self.explorer_selected = 0;
        self.explorer_scroll = 0;
        self.explorer_width = None;
        self.explorer_hover = None;
        self.divider_dragging = false;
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

    /// Number of explorer entries that fit in the sidebar body:
    /// sidebar row 0 is the header, so entries occupy body rows
    /// `1..body_rows()` — capacity `body_rows() - 1`, at least 1.
    pub(crate) fn explorer_rows_visible(&self) -> usize {
        self.body_rows().saturating_sub(1).max(1)
    }

    /// Effective explorer scroll for a list of `len` entries: the
    /// stored `explorer_scroll` clamped so the window never starts
    /// past the last full page (`len - capacity`), or 0 for an empty
    /// list. Used identically by `overlay_data` (as
    /// `sidebar_scroll`) and by mouse hit-testing
    /// (`explorer_sidebar_window`), so the drawn window and the
    /// clicked window cannot drift.
    pub(crate) fn effective_explorer_scroll(&self, len: usize) -> usize {
        if len == 0 {
            0
        } else {
            self.explorer_scroll
                .min(len.saturating_sub(self.explorer_rows_visible()))
        }
    }

    /// Clamps the stored scroll offset to its effective value
    /// (see `effective_explorer_scroll`). Called on resize and after
    /// collapse/expand/refresh, where the entry count or page size
    /// may have shrunk under the stored offset.
    pub(crate) fn clamp_explorer_scroll(&mut self) {
        let len = self.visible_explorer_entries().len();
        self.explorer_scroll = self.effective_explorer_scroll(len);
    }

    /// Adjusts the scroll offset so the selected entry is inside
    /// the drawn window, via the shared `visible_window` rule
    /// (which also clamps the offset to the last full page). Called
    /// after every keyboard selection move, after collapse/expand
    /// activation, and after a refresh restores the selection.
    pub(crate) fn ensure_explorer_visible(&mut self) {
        let len = self.visible_explorer_entries().len();
        let effective = self.effective_explorer_scroll(len);
        let (start, _) = tide_render_model::visible_window(
            len,
            self.explorer_selected,
            effective,
            self.explorer_rows_visible(),
        );
        self.explorer_scroll = start;
    }

    /// The `(start, end)` slice of the visible explorer entries the
    /// renderer actually draws: the effective scroll offset times a
    /// page of `explorer_rows_visible()` entries. Sidebar row 0 is
    /// the header, so entry `start + row - 1` is drawn on body row
    /// `row` (`1..body_rows()`); mouse hit-testing maps a screen row
    /// through exactly this window.
    pub(crate) fn explorer_sidebar_window(&self, item_count: usize) -> (usize, usize) {
        if item_count == 0 {
            return (0, 0);
        }
        let start = self.effective_explorer_scroll(item_count);
        let end = (start + self.explorer_rows_visible()).min(item_count);
        (start, end)
    }

    /// Width in cells of the explorer sidebar column as drawn by the
    /// renderer; 0 when no sidebar is shown. Mouse columns left of
    /// this belong to the sidebar; body columns are offset by it.
    /// The last sidebar column (`sidebar_width() - 1`) is the
    /// divider.
    ///
    /// The formula itself lives in
    /// `tide_render_model::sidebar_width_sized` (shared with the
    /// renderer so hit-testing and drawing cannot drift), fed with
    /// the explicit dragged width (`explorer_width`, `None` for the
    /// automatic width); this wrapper only supplies the app's
    /// visibility state. Note the shared formula returns 0 for a
    /// 1-cell terminal (body-only), where the former app-local copy
    /// returned 1.
    pub(crate) fn sidebar_width(&self) -> usize {
        let visible = self.show_explorer && !self.visible_explorer_entries().is_empty();
        tide_render_model::sidebar_width_sized(
            usize::from(self.width),
            visible,
            self.explorer_width,
        )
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
    /// resets the view state), this preserves the user's explorer
    /// state as far as the new tree allows:
    ///
    /// - Expansion starts empty (the same collapsed default as
    ///   startup) and only directories that were expanded before the
    ///   refresh *and* still exist in the new tree are re-expanded.
    ///   Newly created directories stay collapsed, so a watcher burst
    ///   never opens branches the user has not opened.
    /// - The selected row is preserved by path when that path is
    ///   still visible in the new tree; otherwise the previous index
    ///   is clamped into the new visible range.
    /// - With no previous explorer, everything starts collapsed and
    ///   the selection resets to the first row.
    ///
    /// An open palette's matches are recomputed over the new file
    /// list, exactly as in [`Self::with_files`].
    pub fn refresh_explorer_and_files(&mut self, explorer: ExplorerTree, files: Vec<PathBuf>) {
        let previous_selected_path = self.selected_explorer_entry().map(|entry| entry.path);
        let previous_selected = self.explorer_selected;
        let previous_expanded: HashSet<PathBuf> = self
            .explorer_expansion
            .expanded_paths()
            .into_iter()
            .collect();
        let had_explorer = self.explorer.is_some();
        let new_paths: HashSet<PathBuf> = explorer
            .flatten()
            .into_iter()
            .map(|entry| entry.path)
            .collect();

        let mut expansion = ExpansionState::new();
        if had_explorer {
            // Re-expand only paths the user had expanded that still
            // exist in the new tree; everything else stays collapsed.
            for path in &previous_expanded {
                if new_paths.contains(path) {
                    expansion.expand(path.clone());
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
        // The restored selection may sit outside the scrolled
        // window (or the list may have shrunk under the stored
        // offset): clamp the offset, then bring the selection back
        // into view. Hover is dropped — its index may now name a
        // different entry. The explicit dragged width is preserved.
        self.explorer_hover = None;
        self.clamp_explorer_scroll();
        self.ensure_explorer_visible();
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
                self.clamp_explorer_scroll();
                self.ensure_explorer_visible();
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
            self.clamp_explorer_scroll();
            self.ensure_explorer_visible();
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
            self.clamp_explorer_scroll();
            self.ensure_explorer_visible();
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
    /// - `Home`/`End`: jump to the first/last visible entry (clamped;
    ///   the scroll offset follows to keep it visible).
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
                self.ensure_explorer_visible();
                Ok(Action::Redraw)
            }
            KeyCode::Down => {
                self.explorer_selection_down();
                self.ensure_explorer_visible();
                Ok(Action::Redraw)
            }
            KeyCode::PageUp => {
                let page = self.body_rows();
                self.explorer_selected = self.explorer_selected.saturating_sub(page);
                self.ensure_explorer_visible();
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
                self.ensure_explorer_visible();
                Ok(Action::Redraw)
            }
            KeyCode::Home => {
                self.explorer_selected = 0;
                self.ensure_explorer_visible();
                Ok(Action::Redraw)
            }
            KeyCode::End => {
                let len = self.visible_explorer_entries().len();
                self.explorer_selected = len.saturating_sub(1);
                self.ensure_explorer_visible();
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
                        self.ensure_explorer_visible();
                    }
                    'j' | 'J' => {
                        self.explorer_selection_down();
                        self.ensure_explorer_visible();
                    }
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
