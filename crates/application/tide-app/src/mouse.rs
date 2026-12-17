//! Mouse handling: body click/drag selection, explorer-sidebar clicks,
//! palette-modal clicks, and wheel scrolling (document / sidebar /
//! palette depending on where the wheel is over).

use tide_buffer_api::TextBuffer;
use tide_explorer::ExplorerEntryKind;
use tide_hit_test::{CellPosition, source_at_clamped};
use tide_markdown_api::MarkdownParser;
use tide_terminal_api::{MouseButton, MouseEvent, MouseEventKind};

use crate::App;
use crate::explorer::ExplorerActivation;
use crate::types::{Action, AppError};

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Mouse handling. Semantics:
    ///
    /// - Left press over the body places the cursor via
    ///   `source_at_clamped` over the current render model (the same
    ///   source-offset cursor used by the keyboard, so collapsed /
    ///   revealed hybrid layout round-trips unchanged) and starts a
    ///   potential drag: the selection anchor is the press point, so a
    ///   drag extends the selection while a plain click just collapses
    ///   any previous selection. Shift+press keeps an existing anchor
    ///   (extending the selection to the click point) instead.
    /// - Left drag while pressed moves the cursor (anchor fixed);
    ///   release ends the drag, keeping the extended selection. A
    ///   divider drag instead resizes the sidebar (see
    ///   `handle_mouse_press`). When `editor.copy_on_select` is enabled
    ///   (the default), that release auto-copies the finished
    ///   selection ("highlight = copy") via `auto_copy_selection`: a
    ///   body drag or a Shift+click release (`mouse_dragging` from a
    ///   document press) with a non-empty selection copies; a plain
    ///   click collapses the empty anchor and copies nothing.
    /// - Sidebar geometry: row 0 is the header, entries are drawn on
    ///   body rows `1..body_rows()`, and the last sidebar column is
    ///   the divider. Pressing the divider starts a divider drag
    ///   (without taking explorer keyboard focus); pressing the
    ///   header focuses the explorer without changing the selection;
    ///   pressing an entry row selects the entry drawn there (mapped
    ///   through the effective-scroll window the renderer drew, so
    ///   windowed trees taller than the terminal click the entry
    ///   actually shown) and activates it on that single click, like
    ///   Enter: a directory toggles in place (explorer keeps focus),
    ///   a file that actually opens focuses the document (and lands
    ///   in Normal mode, per `open_file`), a refused open keeps
    ///   explorer focus, and clicking the already-open bound file
    ///   only focuses the document — no re-open/reload, so a second
    ///   click is harmless. Clicks on the status
    ///   row or on blank sidebar rows below the last drawn entry are
    ///   ignored (no entry is drawn there, so they must not
    ///   clamp-activate the last entry).
    /// - The wheel scrolls the document by 3 lines (cursor unmoved);
    ///   over the sidebar it scrolls the explorer's independent
    ///   offset by 3 entries (selection unchanged, sidebar focused),
    ///   and while the palette is open it moves the palette selection.
    /// - Pointer moves (no button held) only track sidebar hover:
    ///   they never change focus, selection or the document cursor,
    ///   and a move that does not change the hovered entry is a no-op.
    /// - While the palette or the outline is open it is modal: a
    ///   left click on a drawn item activates it (opens that file /
    ///   jumps to that heading, like Enter); clicks, drags and moves
    ///   anywhere else are ignored. Middle/right buttons and clicks
    ///   on the status row are ignored. The find bar is modal too
    ///   (B06): presses, drags, moves and wheel events are ignored
    ///   while it is open (it has no clickable items). The new-file /
    ///   Save-As prompt is modal the same way: all mouse press, drag,
    ///   move and wheel events are ignored while it is open (there is
    ///   no click-to-close or click-to-confirm). The help overlay is
    ///   modal as well: presses/drags/moves are ignored (its rows
    ///   activate nothing), while the wheel pages its selection one
    ///   row per notch, like the outline.
    pub(crate) fn handle_mouse(&mut self, mouse: &MouseEvent) -> Result<Action, AppError> {
        match mouse.kind {
            MouseEventKind::ScrollUp => Ok(self.handle_mouse_wheel(false, mouse)),
            MouseEventKind::ScrollDown => Ok(self.handle_mouse_wheel(true, mouse)),
            MouseEventKind::Down(MouseButton::Left) => self.handle_mouse_press(mouse),
            MouseEventKind::Drag(MouseButton::Left) => self.handle_mouse_drag(mouse),
            MouseEventKind::Move => self.handle_mouse_move(mouse),
            MouseEventKind::Up(MouseButton::Left) => {
                let was_dragging = self.mouse_dragging;
                let was_divider_dragging = self.divider_dragging;
                self.mouse_dragging = false;
                self.divider_dragging = false;
                if was_dragging && self.selection_anchor == Some(self.cursor) {
                    // Press and release without moving: a plain click,
                    // collapse the (empty) selection anchor away.
                    self.selection_anchor = None;
                }
                // Copy-on-select (plan §2A): only a release that ends a
                // *document* drag — `mouse_dragging` is set exclusively
                // by a document press in `handle_mouse_press`, so
                // divider drags (`divider_dragging`, never
                // `mouse_dragging`), explorer-sidebar clicks, and
                // palette/outline/find modal clicks (all of which
                // return before it is set) can never reach here — with
                // a non-empty selection finishes a selection and copies
                // it. A plain click collapsed the anchor above, so
                // `selection()` is `None` and nothing is copied (the
                // previous yank is untouched); a Shift+click release
                // keeps `anchor != cursor`, so it copies too. The
                // modal check is belt-and-braces against a stale
                // `mouse_dragging` surviving an overlay opened
                // mid-gesture. `auto_copy_selection` itself honours
                // `editor.copy_on_select` and is a no-op without a
                // selection; keyboard selections never come through
                // here, so they never auto-copy.
                if was_dragging
                    && !was_divider_dragging
                    && self.palette.is_none()
                    && self.outline.is_none()
                    && self.find.is_none()
                    && self.newfile.is_none()
                    && self.help.is_none()
                    && self.selection().is_some()
                {
                    self.auto_copy_selection();
                }
                Ok(if was_dragging || was_divider_dragging {
                    Action::Redraw
                } else {
                    Action::None
                })
            }
            _ => Ok(Action::None),
        }
    }

    /// Whether `mouse` is over the sidebar's pinned button strip.
    fn mouse_on_strip(&self, mouse: &MouseEvent) -> bool {
        let rows = usize::from(self.height);
        let Some(row) = usize::from(mouse.row).checked_sub(tide_render_model::body_top(rows))
        else {
            return false;
        };
        let row = row + tide_render_model::pane_top(rows);
        let (main_rows, strip_rows) = self.sidebar_split_now();
        strip_rows > 0
            && usize::from(mouse.column) + 1 < self.sidebar_width()
            && row >= main_rows
            && row < tide_render_model::sidebar_rows(rows)
    }

    pub(crate) fn handle_mouse_press(&mut self, mouse: &MouseEvent) -> Result<Action, AppError> {
        let column = usize::from(mouse.column);
        // The sidebar's bottom button strip stays live under a modal:
        // clicking a button (Help while searching, say) closes the modal
        // first, then acts as usual.
        if (self.palette.is_some()
            || self.outline.is_some()
            || self.find.is_some()
            || self.help.is_some())
            && self.mouse_on_strip(mouse)
        {
            self.palette = None;
            self.outline = None;
            self.find = None;
            self.help = None;
        }
        if self.palette.is_some() {
            // Modal palette: a click on a drawn item opens it; every
            // other click (box chrome, outside the box, empty list)
            // is ignored and leaves the palette open.
            return match self.palette_item_at(column, usize::from(mouse.row)) {
                Some(index) => self.open_palette_item(index),
                None => Ok(Action::None),
            };
        }
        if self.outline.is_some() {
            // Modal outline: a click on a drawn heading selects and
            // jumps to it; every other click is ignored and leaves the
            // outline open.
            return match self.outline_item_at(column, usize::from(mouse.row)) {
                Some(index) => {
                    if let Some(state) = &mut self.outline {
                        state.selected = index;
                    }
                    self.jump_to_outline_selection()
                }
                None => Ok(Action::None),
            };
        }
        if self.find.is_some() || self.newfile.is_some() || self.help.is_some() {
            // B06: the find bar is modal for the mouse too — clicks
            // must not move the cursor, start a selection, or open
            // an explorer file behind it (which left `find.matches`
            // and the saved cursor pointing into the old buffer).
            // The new-file prompt and the help overlay are modal
            // the same way: a click behind them must not move the
            // cursor (help rows activate nothing; there is no
            // click-to-close).
            return Ok(Action::None);
        }
        let Some(row) = usize::from(mouse.row)
            .checked_sub(tide_render_model::body_top(usize::from(self.height)))
        else {
            // The gutter row above the panes is the tab bar (editor
            // columns only); elsewhere it is blank padding.
            if mouse.row == 0 && column >= self.sidebar_width() {
                return self.handle_tab_click(column - self.sidebar_width());
            }
            // The sidebar starts at `pane_top`, one row above the body:
            // its header row sits in this gutter band.
            let pane_top = tide_render_model::pane_top(usize::from(self.height));
            if pane_top > 0 && self.on_divider_grab_zone(column) {
                self.divider_dragging = true;
                return Ok(Action::Redraw);
            }
            if pane_top > 0
                && usize::from(mouse.row) == pane_top
                && column < self.sidebar_width().saturating_sub(1)
            {
                self.focus_explorer();
                if self.vcs.view != crate::vcs::SidebarView::Files {
                    return Ok(self.vcs_click(0, column).unwrap_or(Action::Redraw));
                }
                return Ok(Action::Redraw);
            }
            return Ok(Action::None);
        };
        let sidebar = self.sidebar_width();
        // 1) Divider: the last sidebar column starts a width drag.
        // Dragging the divider deliberately does NOT take keyboard
        // focus for the explorer — resizing is a pointer gesture,
        // not a pane switch — so focus/selection/cursor are untouched.
        // The grab zone spans every sidebar row (incl. the pinned bar)
        // and, on spacious layouts, the padding cells beside the line.
        if sidebar > 0 && self.on_divider_grab_zone(column) && row < self.body_rows() + 1 {
            self.divider_dragging = true;
            return Ok(Action::Redraw);
        }
        if column < sidebar {
            // Sidebar rows are measured from `pane_top`, one row above
            // the editor body (row 0 = tree header).
            let row = row + tide_render_model::pane_top(usize::from(self.height));
            // Click on the status row (drawn full-width below the
            // body, including under the sidebar column): ignore, as
            // for body clicks below. Rows past the terminal height
            // cannot occur from a real terminal.
            if row >= tide_render_model::sidebar_rows(usize::from(self.height)) {
                return Ok(Action::None);
            }
            // The Source Control view owns every sidebar row (tab bar,
            // list, button strip).
            if self.vcs.view != crate::vcs::SidebarView::Files {
                return Ok(self.vcs_click(row, column).unwrap_or(Action::Redraw));
            }
            // The pinned button strip at the bottom of the file tree.
            let (main_rows, strip_rows) = self.sidebar_split_now();
            if strip_rows > 0 && row >= main_rows {
                return Ok(self.strip_click(column));
            }
            // 2) Header row (row 0 draws the tree-root label):
            // focus the explorer, change nothing else.
            if row == 0 {
                self.focus_explorer();
                return Ok(Action::Redraw);
            }
            // 3) Sidebar entry click: select the entry drawn on the
            // clicked row and activate it on this single click. Row 0
            // is the header, so entry rows are 1-based offsets into
            // the effective-scroll window the renderer drew
            // (`explorer_sidebar_window`): the screen row is not a
            // raw entry index once the tree is taller than the
            // terminal or the wheel has scrolled it. Activation is
            // like Enter (toggle a directory / open a file); Rows
            // below the last drawn entry (the window's `end`) have no
            // entry to select: ignore them rather than clamping onto
            // (and potentially activating) the last entry.
            let len = self.visible_explorer_entries().len();
            let (start, end) = self.explorer_sidebar_window(len);
            let Some(index) = start.checked_add(row - 1).filter(|index| *index < end) else {
                return Ok(Action::None);
            };
            // Synthetic rows (doc §2.7): focus the explorer but do
            // NOT move the selection — keyboard keeps ownership of
            // selection identity, and activation is bypassed for rows
            // that can never become mouse-selected. An `Error` row
            // retries its parent directory's listing;
            // `Loading`/`Truncated` rows only redraw.
            if let Some(entry) = self.visible_explorer_entries().get(index)
                && entry.kind != ExplorerEntryKind::Node
            {
                self.focus_explorer();
                if matches!(entry.kind, ExplorerEntryKind::Error { .. }) {
                    let parent = entry.path.clone();
                    self.request_listing(&parent);
                }
                return Ok(Action::Redraw);
            }
            // A sidebar click gives keyboard focus to the explorer;
            // a file that actually opens then hands focus to the
            // document (below), while a directory toggle and a
            // refused open leave it here.
            self.focus_explorer();
            self.explorer_selected = index;
            // Clicking the already-open bound file only focuses the
            // document: no re-open/reload (a dirty bound buffer keeps
            // its edits; the `open_file` dirty guard never sees it).
            // This is also what makes a second click on a just-opened
            // row a harmless focus/no-op.
            let clicked = self.visible_explorer_entries().get(index).cloned();
            if let Some(entry) = &clicked
                && !entry.is_dir
                && self.path.as_deref() == Some(entry.path.as_path())
            {
                self.focus_document();
                return Ok(Action::Redraw);
            }
            let (action, outcome) = self.activate_explorer_selected()?;
            if outcome == ExplorerActivation::Opened {
                // `open_file` already forced Normal mode on the
                // successful open (ruling A); focus follows it.
                self.focus_document();
            }
            return Ok(action);
        }
        if row >= self.body_rows() && mouse.row < self.height {
            // Click on the footer or its padding: ignore.
            return Ok(Action::None);
        }
        let row = row.min(self.body_rows().saturating_sub(1));
        // Model-reader force-sync (off-thread doc §3.2): hit-testing
        // below resolves the cell against `self.model`, so a render
        // in flight syncs first — a stale model would place the
        // cursor (and any drag selection) on the wrong byte.
        self.require_current_model()?;
        let Some(byte) = self.source_byte_at_cell(column - sidebar, row) else {
            return Ok(Action::None);
        };
        // A document click gives keyboard focus to the document.
        self.focus_document();
        if mouse.modifiers.shift() {
            // Shift+click extends from the existing anchor (starting
            // one at the cursor if there is none).
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
        } else {
            self.selection_anchor = Some(byte);
        }
        self.cursor = byte;
        self.end_edit_group();
        self.mouse_dragging = true;
        self.after_cursor_move()
    }

    pub(crate) fn handle_mouse_drag(&mut self, mouse: &MouseEvent) -> Result<Action, AppError> {
        if self.palette.is_some()
            || self.outline.is_some()
            || self.find.is_some()
            || self.newfile.is_some()
            || self.help.is_some()
        {
            return Ok(Action::None);
        }
        if self.divider_dragging {
            // Divider drag: the sidebar now spans columns
            // `0..=column`, i.e. width `column + 1`, clamped by the
            // shared sized-width rule (min width .. terminal/2).
            // Focus/selection/cursor are untouched.
            let column = usize::from(mouse.column);
            self.explorer_width = Some(tide_render_model::sidebar_width_sized(
                usize::from(self.width),
                true,
                Some(column + 1),
            ));
            self.reflow_sidebar();
            return Ok(Action::Redraw);
        }
        if !self.mouse_dragging {
            return Ok(Action::None);
        }
        // Model-reader force-sync (off-thread doc §3.2): only the
        // first motion event after an edit pays it (the model is
        // current for the rest of the drag, revision unchanged).
        self.require_current_model()?;
        // Dragging onto the status row clamps to the last body row;
        // dragging into the sidebar clamps to the first body column.
        let row = usize::from(mouse.row)
            .saturating_sub(tide_render_model::body_top(usize::from(self.height)))
            .min(self.body_rows().saturating_sub(1));
        let column = usize::from(mouse.column).saturating_sub(self.sidebar_width());
        let Some(byte) = self.source_byte_at_cell(column, row) else {
            return Ok(Action::None);
        };
        self.cursor = byte;
        self.after_cursor_move()
    }

    /// Wheel handling: the palette and sidebar capture the wheel over
    /// their own area; everywhere else the document scrolls by 3 lines
    /// per notch without moving the cursor. Over the sidebar the
    /// wheel moves the explorer's independent scroll offset by 3
    /// entries (selection unchanged) and focuses the explorer pane.
    pub(crate) fn handle_mouse_wheel(&mut self, down: bool, mouse: &MouseEvent) -> Action {
        const WHEEL_LINES: usize = 3;
        if self.palette.is_some() {
            if let Some(state) = &mut self.palette
                && !state.filtered.is_empty()
            {
                state.selected = if down {
                    (state.selected + 1).min(state.filtered.len() - 1)
                } else {
                    state.selected.saturating_sub(1)
                };
            }
            self.ensure_palette_selection_visible();
            return Action::Redraw;
        }
        if self.outline.is_some() {
            if let Some(state) = &mut self.outline
                && !state.items.is_empty()
            {
                state.selected = if down {
                    (state.selected + 1).min(state.items.len() - 1)
                } else {
                    state.selected.saturating_sub(1)
                };
            }
            self.ensure_outline_selection_visible();
            return Action::Redraw;
        }
        if self.help.is_some() {
            // Modal help: the wheel pages the help rows one per
            // notch (outline-wheel rule) instead of scrolling the
            // document behind the overlay.
            if down {
                self.help_down(1);
            } else {
                self.help_up(1);
            }
            return Action::Redraw;
        }
        if self.find.is_some() || self.newfile.is_some() {
            // B06: modal like press/drag — the wheel does not scroll
            // the document or the sidebar behind the find bar (or
            // behind the new-file prompt, which is modal the same way).
            return Action::None;
        }
        // The sidebar occupies only body rows; the wheel over the
        // status row scrolls the document like any other column.
        if self.show_explorer
            && usize::from(mouse.column) < self.sidebar_width()
            && usize::from(mouse.row)
                < tide_render_model::body_top(usize::from(self.height)) + self.body_rows()
        {
            // Wheel over the sidebar focuses it and scrolls the
            // entry window by 3 entries, clamped to the last full
            // page; the selection is deliberately left unchanged
            // (it may scroll out of view — the next keyboard move
            // brings it back via `ensure_explorer_visible`).
            self.focus_explorer();
            if self.vcs.view != crate::vcs::SidebarView::Files {
                self.vcs_wheel(down, WHEEL_LINES);
                return Action::Redraw;
            }
            let len = self.visible_explorer_entries().len();
            if len > 0 {
                let max_scroll = len.saturating_sub(self.explorer_rows_visible());
                let effective = self.effective_explorer_scroll(len);
                self.explorer_scroll = if down {
                    (effective + WHEEL_LINES).min(max_scroll)
                } else {
                    effective.saturating_sub(WHEEL_LINES)
                };
            }
            return Action::Redraw;
        }
        let max_scroll = self.max_scroll();
        let previous_scroll = self.scroll_line;
        self.scroll_line = if down {
            (self.scroll_line + WHEEL_LINES).min(max_scroll)
        } else {
            self.scroll_line.saturating_sub(WHEEL_LINES)
        };
        // Windowed mode (§2.4): the drawn slice must follow the new
        // scroll position — refreshing here rebuilds the hull around
        // the visible window (visible-window priority: the cursor
        // may legitimately stay unmaterialized while wheel-scrolled
        // away, and `view` hides it then). A recoverable I/O failure
        // becomes a status line, never a propagated `Err` (the
        // `handle_event` convention); invariant failures are left
        // for the next refresh-bearing event to surface.
        if self.height_index.is_some()
            && self.scroll_line != previous_scroll
            && let Err(AppError::Io(message)) = self.refresh()
        {
            self.status = message;
        }
        Action::Redraw
    }

    /// Hover tracking for pointer moves with no button held. The
    /// hovered entry is the one drawn under the pointer (sidebar
    /// area, entry rows `1..body_rows()`, mapped through the same
    /// effective-scroll window as clicks); the header row, the
    /// document, the status row and blank rows below the last drawn
    /// entry hover nothing. A change redraws; an unchanged hover is
    /// a no-op, so a flood of move events costs one comparison each.
    /// Moves never affect focus, selection or the document cursor,
    /// and are ignored entirely while a modal overlay (palette,
    /// outline, find bar, new-file prompt or help) is open.
    /// The pointer shape to show: resize arrows over (or while dragging)
    /// the sidebar divider.
    #[must_use]
    pub fn pointer_shape(&self) -> tide_terminal_api::PointerShape {
        if self.divider_dragging || (self.divider_hover && self.sidebar_width() > 0) {
            tide_terminal_api::PointerShape::ResizeHorizontal
        } else {
            tide_terminal_api::PointerShape::Default
        }
    }

    pub(crate) fn handle_mouse_move(&mut self, mouse: &MouseEvent) -> Result<Action, AppError> {
        if self.palette.is_some()
            || self.outline.is_some()
            || self.find.is_some()
            || self.newfile.is_some()
            || self.help.is_some()
        {
            // Under a modal the pointer is not over the divider.
            self.divider_hover = false;
            return Ok(Action::None);
        }
        // Some terminals report a held-button drag as plain motion:
        // while a divider drag is in progress, motion resizes too.
        if self.divider_dragging {
            return self.handle_mouse_drag(mouse);
        }
        let column = usize::from(mouse.column);
        let rows = usize::from(self.height);
        // The resize pointer shows exactly where a press would grab.
        self.divider_hover = tide_render_model::pane_top(rows) > 0
            && usize::from(mouse.row) < tide_render_model::sidebar_rows(rows) + 1
            && self.on_divider_grab_zone(column);
        let row = usize::from(mouse.row).saturating_sub(tide_render_model::pane_top(rows));
        let sidebar = self.sidebar_width();
        let hovered = if sidebar == 0
            || self.vcs.view != crate::vcs::SidebarView::Files
            || column >= sidebar
            || usize::from(mouse.row) < tide_render_model::pane_top(rows)
            || row == 0
            || row >= tide_render_model::sidebar_rows(rows)
        {
            None
        } else {
            let len = self.visible_explorer_entries().len();
            let (start, end) = self.explorer_sidebar_window(len);
            start.checked_add(row - 1).filter(|index| *index < end)
        };
        if hovered == self.explorer_hover {
            Ok(Action::None)
        } else {
            self.explorer_hover = hovered;
            Ok(Action::Redraw)
        }
    }

    /// Source byte at a body-relative cell, via hit-testing's clamped
    /// mapping (overshoot resolves to the nearest grapheme).
    ///
    /// A cell inside the leading sourceless content padding resolves to
    /// the line's first source instead: the clamped mapping would
    /// otherwise return the end of the line for a click in the left
    /// margin.
    pub(crate) fn source_byte_at_cell(&self, column: usize, row: usize) -> Option<usize> {
        let position = CellPosition {
            line: self.scroll_line + row,
            column,
        };
        if let Some((first_column, byte)) = self.first_source_on_line(position.line)
            && column < first_column
        {
            return Some(byte);
        }
        source_at_clamped(&self.model, position)
    }
}
