//! Explorer sidebar: tree wiring, expand/collapse, keyboard and
//! (via `mouse` module dispatch) pointer navigation, and watcher-driven
//! tree/file-list refresh preserving the user's place.

use std::path::{Path, PathBuf};

use tide_buffer_api::TextBuffer;
use tide_explorer::{
    DirListing, DirTruncation, ExpansionState, ExplorerEntryKind, ExplorerFlatEntry, ExplorerTree,
    NodeLoadState,
};
use tide_markdown_api::MarkdownParser;
use tide_terminal_api::{KeyCode, KeyEvent};

use crate::App;
use crate::types::{Action, AppError, DirListingRequest, PaneFocus};

/// What activating the selected explorer entry did, so the mouse
/// single-click path can decide pane focus: a file that actually
/// opened focuses the document, while a refused open (and a
/// directory toggle) leaves focus on the explorer. The keyboard
/// caller discards this and keeps explorer focus either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExplorerActivation {
    /// A file was opened (bound, buffer adopted).
    Opened,
    /// A file open was refused (dirty buffer / unreadable): nothing
    /// was adopted and the buffer is untouched.
    Refused,
    /// A directory was expanded/collapsed in place.
    Toggled,
    /// A synthetic `Loading`/`Error`/`Truncated` row was activated.
    Synthetic,
    /// No entry was selected (empty tree).
    NoEntry,
}

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Attaches the file tree backing the explorer sidebar (builder
    /// style, like `with_clipboard`).
    ///
    /// This is the startup builder, so it resets the explorer view
    /// state wholesale: expansion to fully collapsed (only the root's
    /// direct children visible), selection to the first row, scroll
    /// offset to 0, explicit (dragged) width back to the automatic
    /// width (`None`), hover cleared, and no divider drag in progress.
    /// In-place refreshes apply per-directory listings
    /// (`apply_dir_listing`), which preserve the user's place (and
    /// the dragged width).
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
        // A fresh tree invalidates any queued listings / reveal aimed
        // at the old one; the id counter stays monotonic so late
        // results for the old tree cannot collide with new ones.
        self.dir_listing_outbox.clear();
        self.dir_inflight.clear();
        self.pending_reveal = None;
        self.reflow_sidebar();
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
        self.reflow_sidebar();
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
    /// sidebar row 0 is the header, so entries occupy sidebar rows
    /// `1..sidebar_rows()` — capacity `sidebar_rows() - 1`, at least 1.
    /// The sidebar starts at `pane_top`, one row above the editor body
    /// when the tab bar is present, so it is one row taller than the body.
    pub(crate) fn explorer_rows_visible(&self) -> usize {
        self.sidebar_split_now().0.saturating_sub(1).max(1)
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
        // Match flatten_visible without allocating a tree on every layout.
        let visible = self.show_explorer
            && self.explorer.as_ref().is_some_and(|tree| {
                !tree.roots().is_empty()
                    || matches!(tree.root_truncation(), DirTruncation::Truncated { .. })
            });
        tide_render_model::sidebar_width_sized(
            usize::from(self.width),
            visible,
            self.explorer_width,
        )
    }

    /// Whether `column` can start a divider drag: the divider column
    /// itself, plus (when the sidebar has its 2-cell inset, so those
    /// cells are blank padding/scrollbar) the two columns left of it —
    /// a 1-cell target is too fiddly to grab.
    pub(crate) fn on_divider_grab_zone(&self, column: usize) -> bool {
        let sidebar = self.sidebar_width();
        if sidebar == 0 || column >= sidebar {
            return false;
        }
        let reach = if sidebar >= 12 && tide_render_model::pane_top(usize::from(self.height)) > 0 {
            2
        } else {
            0
        };
        column + 1 + reach >= sidebar
    }

    /// Keyboard resize (`Ctrl+Left`/`Ctrl+Right` with the sidebar
    /// focused): grows/shrinks the sidebar by `delta` cells, clamped by
    /// the shared sized-width rule.
    pub(crate) fn resize_sidebar_by(&mut self, delta: isize) {
        let current = self.sidebar_width();
        let target = current.saturating_add_signed(delta);
        self.explorer_width = Some(tide_render_model::sidebar_width_sized(
            usize::from(self.width),
            true,
            Some(target),
        ));
        self.reflow_sidebar();
    }

    pub(crate) fn document_width(&self) -> usize {
        usize::from(self.width)
            .saturating_sub(self.sidebar_width())
            .max(1)
    }

    /// Builders and directory listings can change whether a pane exists.
    pub(crate) fn reflow_sidebar(&mut self) {
        if self.model.width != self.document_width() {
            match self.refresh_force_sync() {
                Ok(()) => self.ensure_cursor_visible(),
                Err(err) => self.status = err.to_string(),
            }
        }
    }

    /// Attaches the file list offered by the fuzzy palette (builder
    /// style). Recomputes an open palette's matches. This is the
    /// legacy/test seeding API (doc §3.1): it resets the index
    /// lifecycle to generation 0 with no worker in flight; the CLI
    /// then begins generation 1 via `begin_files_reindex` after
    /// seeding the startup root files through here.
    #[must_use]
    pub fn with_files(mut self, files: Vec<PathBuf>) -> Self {
        self.files = files;
        self.palette_labels.clear();
        self.files_generation = 0;
        self.palette_indexing = false;
        self.files_truncated = false;
        if self.palette.is_some() {
            self.recompute_palette(true);
        }
        self
    }

    /// Inserts one created file into the palette index (sorted
    /// insert; a duplicate is a no-op) and recomputes an open
    /// palette preserving its selection. Watcher-driven (§4.2 of
    /// the lazy-explorer doc); the CLI stat-filters directories
    /// out before calling. Assumes `files` stays sorted ascending.
    pub fn index_file_created(&mut self, path: &Path) {
        if let Err(index) = self
            .files
            .binary_search_by(|entry| entry.as_path().cmp(path))
        {
            self.files.insert(index, path.to_path_buf());
            self.palette_labels.clear();
        }
        self.recompute_palette_preserving_selection();
    }

    /// Removes one deleted file from the palette index (a missing
    /// path is a no-op) and recomputes an open palette preserving
    /// its selection. Watcher-driven; see [`Self::index_file_created`].
    pub fn index_file_removed(&mut self, path: &Path) {
        if let Ok(index) = self
            .files
            .binary_search_by(|entry| entry.as_path().cmp(path))
        {
            self.files.remove(index);
            self.palette_labels.clear();
        }
        self.recompute_palette_preserving_selection();
    }

    /// Recomputes an open palette's matches without resetting the
    /// selection: the selected path (if any) is re-selected by
    /// path after the recompute, falling back to the clamped
    /// index when it vanished. Index-driven updates only — user
    /// typing keeps the reset behaviour of `recompute_palette(true)`.
    pub(crate) fn recompute_palette_preserving_selection(&mut self) {
        if self.palette.is_none() {
            return;
        }
        let selected_path = self
            .palette
            .as_ref()
            .and_then(|state| state.filtered.get(state.selected).cloned());
        self.recompute_palette(false);
        if let Some(path) = selected_path
            && let Some(state) = &mut self.palette
            && let Some(index) = state.filtered.iter().position(|entry| entry == &path)
        {
            state.selected = index;
        }
        self.ensure_palette_selection_visible();
    }

    // --- Lazy directory listing (outbox / simulated worker) ---
    //
    // The app owns request ids, node-state transitions (via
    // `ExplorerTree`) and the outbox; the CLI owns the worker thread
    // and pumps `drain_dir_listing_requests` / `apply_dir_listing`.
    // The app never spawns threads (doc §2.2).

    /// Next request id to mint, without consuming it.
    fn peek_dir_listing_id(&self) -> u64 {
        self.next_dir_listing_id
    }

    /// Consumes the peeked id, wrapping `u64::MAX` back to 1 (0 is
    /// never a valid id).
    fn advance_dir_listing_id(&mut self) {
        self.next_dir_listing_id = if self.next_dir_listing_id == u64::MAX {
            1
        } else {
            self.next_dir_listing_id.saturating_add(1)
        };
    }

    /// Requests a listing of `path`, queueing exactly one outbox entry.
    ///
    /// If `path` is already `Loading`, returns the in-flight id and
    /// queues nothing (expand-dedupe). Otherwise mints an id, calls
    /// `ExplorerTree::begin_loading`, and pushes a
    /// [`DirListingRequest`]. If the tree refuses (absent / not a
    /// directory), returns `None` and consumes no id visibly.
    pub(crate) fn request_listing(&mut self, path: &Path) -> Option<u64> {
        let tree = self.explorer.as_ref()?;
        if path == tree.root() {
            if let Some(id) = tree.root_loading_id() {
                return Some(id);
            }
        } else if let Some(NodeLoadState::Loading { request_id }) = tree.load_state(path) {
            return Some(*request_id);
        }
        let id = self.peek_dir_listing_id();
        let tree = self.explorer.as_mut()?;
        if !tree.begin_loading(path, id) {
            return None;
        }
        self.advance_dir_listing_id();
        self.dir_inflight.insert(id);
        self.dir_listing_outbox.push(DirListingRequest {
            request_id: id,
            path: path.to_path_buf(),
        });
        Some(id)
    }

    /// Requests a listing of `path` only when it is `Unloaded` or
    /// `Error` (i.e. not `Loaded` and not already `Loading`). The
    /// root is never ensured here: its startup listing is synchronous
    /// and an async root re-list is driven by `invalidate_dir`.
    pub(crate) fn ensure_dir_listing(&mut self, path: &Path) {
        let Some(tree) = &self.explorer else {
            return;
        };
        if path == tree.root() {
            return;
        }
        match tree.load_state(path) {
            Some(NodeLoadState::Unloaded) | Some(NodeLoadState::Error { .. }) => {
                let _ = self.request_listing(path);
            }
            _ => {}
        }
    }

    /// Whether no listing is awaited.
    #[must_use]
    pub fn dir_inflight_is_empty(&self) -> bool {
        self.dir_inflight.is_empty()
    }

    /// Forgets in-flight listings whose worker died, except the ids in
    /// `keep` (requests still queued for a respawned worker). Without
    /// this the CLI would poll fast forever for results that never come.
    pub fn abandon_dir_listings(&mut self, keep: &[u64]) {
        self.dir_inflight.retain(|id| keep.contains(id));
    }

    /// Drains queued listing requests for the owner (CLI) pump to
    /// forward to its worker. Empty when nothing is pending.
    pub fn drain_dir_listing_requests(&mut self) -> Vec<DirListingRequest> {
        std::mem::take(&mut self.dir_listing_outbox)
    }

    /// Applies one completed listing (worker → app), id-checked in
    /// the tree: a stale id (superseded, removed by a parent splice,
    /// never requested) returns `false` with no state change, no
    /// status and no selection churn. On acceptance the selection is
    /// restored by `(path, kind)`, hover is cleared, scroll is
    /// clamped (and the selection re-shown only per the Q6 rule:
    /// its index changed or it fell outside the drawn window), and
    /// a pending `open_file` reveal is re-driven.
    pub fn apply_dir_listing(
        &mut self,
        path: &Path,
        result: Result<DirListing, String>,
        request_id: u64,
    ) -> bool {
        self.dir_inflight.remove(&request_id);
        let previous_entry = self
            .selected_explorer_entry()
            .map(|entry| (entry.path, entry.kind));
        let previous_index = self.explorer_selected;
        let is_error = result.is_err();
        let accepted = match result {
            Ok(listing) => match &mut self.explorer {
                Some(tree) => tree.apply_listing(path, request_id, &listing),
                None => false,
            },
            Err(message) => match &mut self.explorer {
                Some(tree) => tree.fail_listing(path, request_id, message),
                None => false,
            },
        };
        if !accepted {
            return false;
        }
        // A failed ancestor (or the target itself) can never reveal:
        // clear the pending reveal before stepping (doc §2.4), so
        // `step_reveal` does not immediately retry the `Error` dir.
        if is_error
            && let Some(target) = self.pending_reveal.clone()
            && target.starts_with(path)
        {
            self.pending_reveal = None;
        }
        self.restore_explorer_selection(previous_entry, previous_index);
        self.explorer_hover = None;
        self.clamp_explorer_scroll();
        // Q6 default: only yank the window to the selection when its
        // index moved or it fell outside the drawn window — a listing
        // landing while the user wheel-scrolled must not fight them.
        let new_index = self.explorer_selected;
        let len = self.visible_explorer_entries().len();
        let start = self.effective_explorer_scroll(len);
        let end = (start + self.explorer_rows_visible()).min(len);
        if new_index != previous_index || (len > 0 && (new_index < start || new_index >= end)) {
            self.ensure_explorer_visible();
        }
        // The splice above may have stranded expanded descendants as
        // fresh `Unloaded` nodes (and stale-dropped any results
        // already queued for them): re-request them now so expanded
        // subtrees cascade back to `Loaded` instead of sitting on a
        // synthetic `Loading…` row forever (REVIEW #1).
        self.queue_stranded_expanded_listings();
        self.step_reveal();
        self.reflow_sidebar();
        true
    }

    /// Invalidates one directory (watcher mapping calls this in S3):
    /// a `Loaded`/`Error`/`Loading` directory (or the root) gets a
    /// fresh request id superseding any in-flight listing; an
    /// `Unloaded` directory is ignored — its first expand lists
    /// fresh state, so no request is queued for never-opened dirs.
    /// Returns whether a request was queued.
    pub fn invalidate_dir(&mut self, path: &Path) -> bool {
        let id = self.peek_dir_listing_id();
        let Some(tree) = self.explorer.as_mut() else {
            return false;
        };
        if !tree.invalidate(path, id) {
            return false;
        }
        self.advance_dir_listing_id();
        self.dir_inflight.insert(id);
        self.dir_listing_outbox.push(DirListingRequest {
            request_id: id,
            path: path.to_path_buf(),
        });
        true
    }

    /// Invalidates every listed-or-in-flight directory plus the root
    /// (rescan, doc §4.3). `Unloaded` directories are untouched.
    /// Returns how many directories were invalidated.
    pub fn invalidate_loaded_dirs(&mut self) -> usize {
        let Some(tree) = &self.explorer else {
            return 0;
        };
        let dirs = tree.loaded_dirs();
        let mut count = 0;
        for dir in dirs {
            if self.invalidate_dir(&dir) {
                count += 1;
            }
        }
        count
    }

    /// The single expansion funnel: every expand also ensures the
    /// directory's listing (`Unloaded`/`Error` → request; `Loaded`/
    /// `Loading` → instant/no-op). Collapse only collapses — a
    /// `Loading` dir keeps its request and the result caches under
    /// the collapsed dir (doc §2.3/§2.4).
    pub(crate) fn set_explorer_dir_expanded(&mut self, path: &Path, expanded: bool) {
        if expanded {
            self.explorer_expansion.expand(path.to_path_buf());
            self.ensure_dir_listing(path);
            // A loaded dir being expanded may sit above descendants
            // stranded by an earlier parent re-list splice (expanded
            // but `Unloaded`): re-request those too, not just `path`.
            self.queue_stranded_expanded_listings();
        } else {
            self.explorer_expansion.collapse(path);
        }
    }

    /// Re-requests listings for every expanded directory left
    /// `Unloaded` by a parent re-list splice (see
    /// [`ExplorerTree::expanded_unloaded_dirs`]). Called after every
    /// accepted listing so the cascade re-listing expanded subtrees
    /// terminates level by level instead of stranding `Loading…`
    /// rows forever; already-`Loading` dirs are deduplicated by
    /// `ensure_dir_listing`.
    pub(crate) fn queue_stranded_expanded_listings(&mut self) {
        let stranded = match &self.explorer {
            Some(tree) => tree.expanded_unloaded_dirs(&self.explorer_expansion),
            None => return,
        };
        for path in stranded {
            self.ensure_dir_listing(&path);
        }
    }

    /// Re-derives `explorer_selected` after the visible list changed:
    /// by `(path, kind)` identity if still visible (with `Error`
    /// rows matched by path only, ignoring the message), else the
    /// previous index clamped into range. Used by
    /// `apply_dir_listing`.
    pub(crate) fn restore_explorer_selection(
        &mut self,
        previous: Option<(PathBuf, ExplorerEntryKind)>,
        previous_index: usize,
    ) {
        let visible = self.visible_explorer_entries();
        self.explorer_selected = match previous.and_then(|(path, kind)| {
            visible
                .iter()
                .position(|entry| explorer_selection_matches(&path, &kind, entry))
        }) {
            Some(index) => index,
            None if visible.is_empty() => 0,
            None => previous_index.min(visible.len() - 1),
        };
    }

    /// Begins (or replaces) a resumable reveal of `path` in the
    /// explorer: ancestors below the loaded frontier are listed one
    /// landing at a time. No selection move (parity with the former
    /// `expand_to_path` reveal). Paths outside the tree root (or
    /// with no tree) start nothing.
    pub(crate) fn begin_reveal(&mut self, path: &Path) {
        match &self.explorer {
            Some(tree) if path.strip_prefix(tree.root()).is_ok() => {}
            _ => {
                self.pending_reveal = None;
                return;
            }
        }
        self.pending_reveal = Some(path.to_path_buf());
        self.step_reveal();
    }

    /// Advances the pending reveal by one frontier step (see
    /// `begin_reveal`): walks lexical ancestors shallow→deep,
    /// expanding each; stops (staying pending) at the first
    /// `Loading`/newly-requested ancestor, and clears when every
    /// ancestor is `Loaded` — whether or not the target node exists
    /// (truncated away / deleted), silently, as before.
    pub(crate) fn step_reveal(&mut self) {
        let Some(target) = self.pending_reveal.clone() else {
            return;
        };
        let Some(tree) = &self.explorer else {
            self.pending_reveal = None;
            return;
        };
        let root = tree.root().to_path_buf();
        let Ok(rel) = target.strip_prefix(&root) else {
            self.pending_reveal = None;
            return;
        };
        let mut ancestors: Vec<PathBuf> = Vec::new();
        let mut prefix = root.clone();
        let components: Vec<_> = rel.components().collect();
        for component in components.iter().take(components.len().saturating_sub(1)) {
            prefix.push(component.as_os_str());
            ancestors.push(prefix.clone());
        }
        for (index, ancestor) in ancestors.iter().enumerate() {
            let state = {
                let Some(tree) = &self.explorer else {
                    self.pending_reveal = None;
                    return;
                };
                match tree.find(ancestor) {
                    None => {
                        // Absent: only resumable while its parent's
                        // listing is still in flight. A `Loaded`
                        // parent that does not contain it (or the
                        // root, listed by construction) has answered
                        // permanently — clear instead of pending
                        // forever.
                        let parent_loading = if index == 0 {
                            tree.root_loading_id().is_some()
                        } else {
                            matches!(
                                tree.load_state(&ancestors[index - 1]),
                                Some(NodeLoadState::Loading { .. })
                            )
                        };
                        if parent_loading {
                            return;
                        }
                        self.pending_reveal = None;
                        return;
                    }
                    Some(node) if !node.is_dir => {
                        self.pending_reveal = None;
                        return;
                    }
                    Some(node) => node.load_state.clone(),
                }
            };
            match state {
                NodeLoadState::Loaded { .. } => {
                    self.explorer_expansion.expand(ancestor.clone());
                }
                NodeLoadState::Loading { .. } => {
                    self.explorer_expansion.expand(ancestor.clone());
                    return;
                }
                NodeLoadState::Unloaded | NodeLoadState::Error { .. } => {
                    self.set_explorer_dir_expanded(ancestor, true);
                    return;
                }
            }
        }
        self.pending_reveal = None;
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
    /// Enter / single-click behaviour): toggles a directory in place,
    /// or opens a file (the sidebar stays open). Returns the action
    /// plus what happened ([`ExplorerActivation`]): only a file that
    /// actually opened reports `Opened` — a refused open (dirty
    /// buffer / unreadable target, per `open_file`'s `bool`) reports
    /// `Refused` so the mouse caller can keep explorer focus.
    pub(crate) fn activate_explorer_selected(
        &mut self,
    ) -> Result<(Action, ExplorerActivation), AppError> {
        match self.selected_explorer_entry() {
            // Synthetic rows (doc §2.7): selectable in v1, but they
            // never toggle/open — `Loading` reports, `Error` retries
            // its parent directory, `Truncated` reports its count.
            Some(entry) if entry.kind != ExplorerEntryKind::Node => {
                match &entry.kind {
                    ExplorerEntryKind::Loading => {
                        self.status = "Loading…".to_owned();
                    }
                    ExplorerEntryKind::Error { .. } => {
                        let parent = entry.path.clone();
                        self.request_listing(&parent);
                        self.status = self.default_status();
                    }
                    ExplorerEntryKind::Truncated { omitted } => {
                        self.status = match omitted {
                            Some(n) => {
                                format!("{n} more entries in {} not shown", entry.path.display())
                            }
                            None => format!("More entries in {} not shown", entry.path.display()),
                        };
                    }
                    ExplorerEntryKind::Node => unreachable!("guarded by match arm"),
                }
                Ok((Action::Redraw, ExplorerActivation::Synthetic))
            }
            Some(entry) if entry.is_dir => {
                let expanded = !self.explorer_expansion.is_expanded(&entry.path);
                self.set_explorer_dir_expanded(&entry.path, expanded);
                self.clamp_explorer_selected();
                self.clamp_explorer_scroll();
                self.ensure_explorer_visible();
                Ok((Action::Redraw, ExplorerActivation::Toggled))
            }
            Some(entry) => {
                // A refused open (unsaved changes / unreadable file,
                // B01/B02) sets its own status and leaves the buffer
                // untouched; the sidebar stays open either way. The
                // `open_file` bool distinguishes the two so callers
                // (the mouse single-click path) can react.
                match self.open_file(entry.path) {
                    Ok(true) => Ok((Action::Redraw, ExplorerActivation::Opened)),
                    Ok(false) => Ok((Action::Redraw, ExplorerActivation::Refused)),
                    Err(AppError::Io(message)) => {
                        self.status = message;
                        Ok((Action::Redraw, ExplorerActivation::Refused))
                    }
                    Err(error) => Err(error),
                }
            }
            None => Ok((Action::Redraw, ExplorerActivation::NoEntry)),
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
            && entry.kind == ExplorerEntryKind::Node
            && entry.is_dir
        {
            self.set_explorer_dir_expanded(&entry.path, false);
            self.clamp_explorer_selected();
            self.clamp_explorer_scroll();
            self.ensure_explorer_visible();
        }
    }

    /// Expands the selected entry when it is a directory; on a file
    /// (or with no selection) this is ignored, with no fall-through.
    pub(crate) fn explorer_expand_selected(&mut self) {
        if let Some(entry) = self.selected_explorer_entry()
            && entry.kind == ExplorerEntryKind::Node
            && entry.is_dir
        {
            self.set_explorer_dir_expanded(&entry.path, true);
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
    /// - `Left`: collapse the selected directory (ignored on a
    ///   file). `Right`: expand it (ignored on a file).
    /// - `Enter`: activate (toggle a directory, or open a
    ///   file; the sidebar stays open and focus stays here).
    /// - `Esc`: focus the document pane (the sidebar stays open;
    ///   `Ctrl+E` closes it).
    /// - Any other printable key: ignored with a status hint — it
    ///   never edits the buffer and never changes the mode.
    /// - Anything else: ignored.
    pub(crate) fn handle_explorer_key(&mut self, key: &KeyEvent) -> Result<Action, AppError> {
        let ctrl = key.modifiers.control();
        let alt = key.modifiers.alt();
        if alt && key.code == KeyCode::Enter {
            return Ok(self.copy_link_destination());
        }
        // `<` / `>` resize the sidebar (Ctrl+Arrows are claimed by macOS
        // Mission Control in many setups, so they cannot be the only way).
        if !ctrl && !alt && matches!(key.code, KeyCode::Char('<' | '>')) {
            self.resize_sidebar_by(if key.code == KeyCode::Char('<') {
                -2
            } else {
                2
            });
            return Ok(Action::Redraw);
        }
        if self.vcs.view != crate::vcs::SidebarView::Files {
            return Ok(self.handle_vcs_key(key));
        }
        match key.code {
            KeyCode::Esc => {
                self.focus_document();
                Ok(Action::Redraw)
            }
            KeyCode::Enter if !ctrl && !alt => Ok(self.activate_explorer_selected()?.0),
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
            KeyCode::Char(_c) if !ctrl && !alt => {
                self.status = "Explorer focused: printable keys ignored".to_owned();
                Ok(Action::Redraw)
            }
            _ => Ok(Action::None),
        }
    }
}

/// Selection identity across a visible-list change: same path and
/// same kind, except `Error` rows match by path only (the message is
/// display text, not identity — `Loading`/`Truncated` match exactly).
fn explorer_selection_matches(
    path: &Path,
    kind: &ExplorerEntryKind,
    entry: &ExplorerFlatEntry,
) -> bool {
    entry.path == path
        && (matches!(
            (&entry.kind, kind),
            (
                ExplorerEntryKind::Error { .. },
                ExplorerEntryKind::Error { .. }
            )
        ) || &entry.kind == kind)
}
