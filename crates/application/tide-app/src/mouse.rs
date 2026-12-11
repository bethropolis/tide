//! Mouse handling: body click/drag selection, explorer-sidebar clicks,
//! palette-modal clicks, and wheel scrolling (document / sidebar /
//! palette depending on where the wheel is over).

use tide_buffer_api::TextBuffer;
use tide_hit_test::{CellPosition, source_at_clamped};
use tide_markdown_api::MarkdownParser;
use tide_terminal_api::{MouseButton, MouseEvent, MouseEventKind};

use crate::App;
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
    ///   release ends the drag, keeping the extended selection.
    /// - Clicks in the explorer sidebar (while shown) select the entry
    ///   drawn on that row (mapped through the same `visible_window`
    ///   slice the renderer drew, so windowed trees taller than the
    ///   terminal click the entry actually shown); clicking the
    ///   already-selected row again activates it, exactly like Enter
    ///   (toggles a directory, or opens a file leaving the sidebar
    ///   open). Clicks on the status row or on blank sidebar rows
    ///   below the last drawn entry are ignored (no entry is drawn
    ///   there, so they must not clamp-activate the last entry).
    /// - The wheel scrolls the document by 3 lines (cursor unmoved);
    ///   over the sidebar it moves the explorer selection, and while
    ///   the palette is open it moves the palette selection.
    /// - While the palette is open it is modal: a left click on a
    ///   palette item opens that file (like Enter on it); clicks
    ///   anywhere else and drags are ignored. Middle/right buttons,
    ///   hover moves, and clicks on the status row are ignored.
    pub(crate) fn handle_mouse(&mut self, mouse: &MouseEvent) -> Result<Action, AppError> {
        match mouse.kind {
            MouseEventKind::ScrollUp => Ok(self.handle_mouse_wheel(false, mouse)),
            MouseEventKind::ScrollDown => Ok(self.handle_mouse_wheel(true, mouse)),
            MouseEventKind::Down(MouseButton::Left) => self.handle_mouse_press(mouse),
            MouseEventKind::Drag(MouseButton::Left) => self.handle_mouse_drag(mouse),
            MouseEventKind::Up(MouseButton::Left) => {
                let was_dragging = self.mouse_dragging;
                self.mouse_dragging = false;
                if was_dragging && self.selection_anchor == Some(self.cursor) {
                    // Press and release without moving: a plain click,
                    // collapse the (empty) selection anchor away.
                    self.selection_anchor = None;
                }
                Ok(if was_dragging {
                    Action::Redraw
                } else {
                    Action::None
                })
            }
            _ => Ok(Action::None),
        }
    }

    pub(crate) fn handle_mouse_press(&mut self, mouse: &MouseEvent) -> Result<Action, AppError> {
        let column = usize::from(mouse.column);
        if self.palette.is_some() {
            // Modal palette: a click on a drawn item opens it; every
            // other click (box chrome, outside the box, empty list)
            // is ignored and leaves the palette open.
            return match self.palette_item_at(column, usize::from(mouse.row)) {
                Some(index) => self.open_palette_item(index),
                None => Ok(Action::None),
            };
        }
        let row = usize::from(mouse.row);
        let sidebar = self.sidebar_width();
        if column < sidebar {
            // Click on the status row (drawn full-width below the
            // body, including under the sidebar column): ignore, as
            // for body clicks below. Rows past the terminal height
            // cannot occur from a real terminal.
            if row >= self.body_rows() {
                return Ok(Action::None);
            }
            // Sidebar click: select the entry drawn on the clicked
            // row. The renderer windows the sidebar to keep the
            // selection visible (shared `visible_window` with offset
            // 0), so the screen row is not a raw entry index once the
            // tree is taller than the terminal: map it through that
            // same window, exactly as palette clicks do. A click on
            // the already-selected drawn row activates it, like Enter
            // (toggle a directory / open a file). Rows below the last
            // drawn entry (the window's `end`, which is the entry
            // count when the list fits the body) have no entry to
            // select: ignore them rather than clamping onto (and
            // potentially activating) the last entry.
            let len = self.visible_explorer_entries().len();
            let (start, end) = self.explorer_sidebar_window(len);
            let Some(index) = start.checked_add(row).filter(|index| *index < end) else {
                return Ok(Action::None);
            };
            let was_selected = index == self.explorer_selected.min(len - 1);
            // A sidebar click gives keyboard focus to the explorer.
            self.focus_explorer();
            self.explorer_selected = index;
            if was_selected {
                return self.activate_explorer_selected();
            }
            return Ok(Action::Redraw);
        }
        if row == self.body_rows() {
            // Click on the status row: ignore. Rows past it clamp to
            // the last body row (hit-testing clamps overshoot).
            return Ok(Action::None);
        }
        let row = row.min(self.body_rows().saturating_sub(1));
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
        self.mouse_dragging = true;
        self.after_cursor_move()
    }

    pub(crate) fn handle_mouse_drag(&mut self, mouse: &MouseEvent) -> Result<Action, AppError> {
        if !self.mouse_dragging || self.palette.is_some() {
            return Ok(Action::None);
        }
        // Dragging onto the status row clamps to the last body row;
        // dragging into the sidebar clamps to the first body column.
        let row = (usize::from(mouse.row)).min(self.body_rows().saturating_sub(1));
        let column = usize::from(mouse.column).saturating_sub(self.sidebar_width());
        let Some(byte) = self.source_byte_at_cell(column, row) else {
            return Ok(Action::None);
        };
        self.cursor = byte;
        self.after_cursor_move()
    }

    /// Wheel handling: the palette and sidebar capture the wheel over
    /// their own area; everywhere else the document scrolls by 3 lines
    /// per notch without moving the cursor.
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
        // The sidebar occupies only body rows; the wheel over the
        // status row scrolls the document like any other column.
        if self.show_explorer
            && usize::from(mouse.column) < self.sidebar_width()
            && usize::from(mouse.row) < self.body_rows()
        {
            // Wheel over the sidebar focuses it (selection move
            // below is the pre-existing behaviour; Phase 5 will
            // make the wheel scroll without moving the selection).
            self.focus_explorer();
            let len = self.visible_explorer_entries().len();
            if len > 0 {
                self.explorer_selected = if down {
                    self.explorer_selected.saturating_add(1).min(len - 1)
                } else {
                    self.explorer_selected.saturating_sub(1)
                };
            }
            return Action::Redraw;
        }
        let max_scroll = self.model.line_count().saturating_sub(self.body_rows());
        self.scroll_line = if down {
            (self.scroll_line + WHEEL_LINES).min(max_scroll)
        } else {
            self.scroll_line.saturating_sub(WHEEL_LINES)
        };
        Action::Redraw
    }

    /// Source byte at a body-relative cell, via hit-testing's clamped
    /// mapping (overshoot resolves to the nearest grapheme).
    pub(crate) fn source_byte_at_cell(&self, column: usize, row: usize) -> Option<usize> {
        source_at_clamped(
            &self.model,
            CellPosition {
                line: self.scroll_line + row,
                column,
            },
        )
    }
}
