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
    ///   release ends the drag, keeping the extended selection. A
    ///   divider drag instead resizes the sidebar (see
    ///   `handle_mouse_press`).
    /// - Sidebar geometry: row 0 is the header, entries are drawn on
    ///   body rows `1..body_rows()`, and the last sidebar column is
    ///   the divider. Pressing the divider starts a divider drag
    ///   (without taking explorer keyboard focus); pressing the
    ///   header focuses the explorer without changing the selection;
    ///   pressing an entry row selects the entry drawn there (mapped
    ///   through the effective-scroll window the renderer drew, so
    ///   windowed trees taller than the terminal click the entry
    ///   actually shown); clicking the already-selected row again
    ///   activates it, exactly like Enter (toggles a directory, or
    ///   opens a file leaving the sidebar open). Clicks on the status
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
    ///   on the status row are ignored.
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
                Ok(if was_dragging || was_divider_dragging {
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
        let row = usize::from(mouse.row);
        let sidebar = self.sidebar_width();
        // 1) Divider: the last sidebar column starts a width drag.
        // Dragging the divider deliberately does NOT take keyboard
        // focus for the explorer — resizing is a pointer gesture,
        // not a pane switch — so focus/selection/cursor are untouched.
        if sidebar > 0 && column == sidebar - 1 && row < self.body_rows() {
            self.divider_dragging = true;
            return Ok(Action::Redraw);
        }
        if column < sidebar {
            // Click on the status row (drawn full-width below the
            // body, including under the sidebar column): ignore, as
            // for body clicks below. Rows past the terminal height
            // cannot occur from a real terminal.
            if row >= self.body_rows() {
                return Ok(Action::None);
            }
            // 2) Header row (row 0 draws the tree-root label):
            // focus the explorer, change nothing else.
            if row == 0 {
                self.focus_explorer();
                return Ok(Action::Redraw);
            }
            // 3) Sidebar entry click: select the entry drawn on the
            // clicked row. Row 0 is the header, so entry rows are
            // 1-based offsets into the effective-scroll window the
            // renderer drew (`explorer_sidebar_window`): the screen
            // row is not a raw entry index once the tree is taller
            // than the terminal or the wheel has scrolled it. A click
            // on the already-selected drawn row activates it, like
            // Enter (toggle a directory / open a file). Rows below
            // the last drawn entry (the window's `end`) have no entry
            // to select: ignore them rather than clamping onto (and
            // potentially activating) the last entry.
            let len = self.visible_explorer_entries().len();
            let (start, end) = self.explorer_sidebar_window(len);
            let Some(index) = start.checked_add(row - 1).filter(|index| *index < end) else {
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
        if self.palette.is_some() || self.outline.is_some() {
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
            return Ok(Action::Redraw);
        }
        if !self.mouse_dragging {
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
        // The sidebar occupies only body rows; the wheel over the
        // status row scrolls the document like any other column.
        if self.show_explorer
            && usize::from(mouse.column) < self.sidebar_width()
            && usize::from(mouse.row) < self.body_rows()
        {
            // Wheel over the sidebar focuses it and scrolls the
            // entry window by 3 entries, clamped to the last full
            // page; the selection is deliberately left unchanged
            // (it may scroll out of view — the next keyboard move
            // brings it back via `ensure_explorer_visible`).
            self.focus_explorer();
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
        let max_scroll = self.model.line_count().saturating_sub(self.body_rows());
        self.scroll_line = if down {
            (self.scroll_line + WHEEL_LINES).min(max_scroll)
        } else {
            self.scroll_line.saturating_sub(WHEEL_LINES)
        };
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
    /// and are ignored entirely while a modal overlay (palette or
    /// outline) is open.
    pub(crate) fn handle_mouse_move(&mut self, mouse: &MouseEvent) -> Result<Action, AppError> {
        if self.palette.is_some() || self.outline.is_some() {
            return Ok(Action::None);
        }
        let column = usize::from(mouse.column);
        let row = usize::from(mouse.row);
        let sidebar = self.sidebar_width();
        let hovered = if sidebar == 0 || column >= sidebar || row == 0 || row >= self.body_rows() {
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
