//! Document outline picker (Ctrl+O): heading collection from the
//! parsed document, selection paging/scrolling, modal keys, and click
//! hit-testing against the centred box drawn by the renderer.

use tide_buffer_api::TextBuffer;
use tide_document::BlockKind;
use tide_markdown_api::MarkdownParser;
use tide_render_model::{OutlineItem, PaletteBox, palette_box, visible_window};
use tide_terminal_api::{KeyCode, KeyEvent};

use crate::App;
use crate::types::{Action, AppError, FileKind, OutlineState};

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Opens the outline picker over the document headings, closing the
    /// palette/find overlays it would overlap. Entries are collected in
    /// document order with their heading level (clamped to 1–6), their
    /// plain rendered label, and their source range; empty labels are
    /// skipped. The selection starts at the nearest heading at or after
    /// the cursor (else the first entry). With no headings the outline
    /// stays closed and the status line says so.
    pub(crate) fn open_outline(&mut self) -> Action {
        // B08: code files have no Markdown headings (their document
        // is empty — see `refresh`); say so instead of the generic
        // "No headings" (and never list `#` comment lines).
        if self.file_kind == FileKind::Code {
            self.status = "Outline not available for code files".to_owned();
            return Action::Redraw;
        }
        let mut items = Vec::new();
        let mut sources = Vec::new();
        for block in &self.document.blocks {
            let BlockKind::Heading { level } = block.kind else {
                continue;
            };
            let label = block.text.trim();
            if label.is_empty() {
                continue;
            }
            items.push(OutlineItem {
                label: label.to_owned(),
                level: level.clamp(1, 6),
            });
            sources.push(block.source);
        }
        if items.is_empty() {
            self.status = "No headings in document".to_owned();
            return Action::Redraw;
        }
        let selected = sources
            .iter()
            .position(|source| source.start.get() >= self.cursor)
            .unwrap_or(0);
        self.palette = None;
        self.find = None;
        self.outline = Some(OutlineState {
            items,
            sources,
            selected,
            scroll_offset: 0,
        });
        self.ensure_outline_selection_visible();
        Action::Redraw
    }

    /// Ctrl+O: opens the outline picker when closed, closes it when open.
    pub(crate) fn toggle_outline(&mut self) -> Action {
        if self.outline.is_some() {
            self.outline = None;
            Action::Redraw
        } else {
            self.open_outline()
        }
    }

    /// Item rows the outline box can show at maximum height, mirroring
    /// [`App::palette_visible_rows`] (at least 1 so short terminals
    /// still page by one).
    pub(crate) fn outline_visible_rows(&self) -> usize {
        palette_box(usize::from(self.width), self.body_rows(), usize::MAX)
            .capacity()
            .max(1)
    }

    /// Outline box for `item_count` headings, via the shared
    /// `tide_render_model::palette_box` the renderer draws with.
    pub(crate) fn outline_box(&self, item_count: usize) -> PaletteBox {
        palette_box(usize::from(self.width), self.body_rows(), item_count)
    }

    /// Index into the outline's `items` drawn at the terminal cell
    /// `(column, row)`, if any. Same geometry rule as
    /// [`App::palette_item_at`]: the box's title row is not an item, so
    /// the first item sits at [`PaletteBox::first_item_row`] (border +
    /// title when bordered), and the row maps into the same
    /// `visible_window` slice the renderer draws.
    pub(crate) fn outline_item_at(&self, column: usize, row: usize) -> Option<usize> {
        let state = self.outline.as_ref()?;
        if state.items.is_empty() {
            return None;
        }
        let bx = self.outline_box(state.items.len());
        if !bx.contains_column(column) {
            return None;
        }
        let first = bx.first_item_row();
        // Exclusive last row: bottom border excluded when bordered,
        // box bottom (excluded) when borderless.
        let last = if bx.bordered() {
            bx.y + bx.height.saturating_sub(1)
        } else {
            bx.y + bx.height
        };
        if row < first || row >= last {
            return None;
        }
        let (start, end) = visible_window(
            state.items.len(),
            state.selected,
            state.scroll_offset,
            bx.capacity(),
        );
        let index = start + (row - first);
        (index < end).then_some(index)
    }

    /// Maintains `scroll_offset` so the selected heading is always
    /// inside the visible window (same rule as
    /// [`App::ensure_palette_selection_visible`]).
    pub(crate) fn ensure_outline_selection_visible(&mut self) {
        let capacity = self.outline_visible_rows();
        let Some(state) = &mut self.outline else {
            return;
        };
        if state.items.is_empty() {
            state.selected = 0;
            state.scroll_offset = 0;
            return;
        }
        state.selected = state.selected.min(state.items.len() - 1);
        let last_start = state.items.len().saturating_sub(capacity);
        state.scroll_offset = state.scroll_offset.min(last_start);
        if state.selected < state.scroll_offset {
            state.scroll_offset = state.selected;
        } else if state.selected >= state.scroll_offset + capacity {
            state.scroll_offset = state.selected + 1 - capacity;
        }
    }

    /// Moves the outline selection up by `count` entries (clamped) and
    /// keeps it inside the drawn window.
    fn outline_up(&mut self, count: usize) {
        if let Some(state) = &mut self.outline {
            state.selected = state.selected.saturating_sub(count);
        }
        self.ensure_outline_selection_visible();
    }

    /// Moves the outline selection down by `count` entries (clamped to
    /// the last entry) and keeps it inside the drawn window.
    fn outline_down(&mut self, count: usize) {
        if let Some(state) = &mut self.outline
            && !state.items.is_empty()
        {
            let last = state.items.len() - 1;
            state.selected = state.selected.saturating_add(count).min(last);
        }
        self.ensure_outline_selection_visible();
    }

    /// Jumps to the selected heading: closes the outline, moves the
    /// cursor to the heading's source start (collapsing any selection),
    /// and re-lays out/scolls like any other cursor move. A stale
    /// selection (no matching source) just closes the outline.
    pub(crate) fn jump_to_outline_selection(&mut self) -> Result<Action, AppError> {
        let start = self.outline.as_ref().and_then(|state| {
            let index = state.selected.min(state.sources.len().saturating_sub(1));
            state.sources.get(index).map(|source| source.start.get())
        });
        let Some(start) = start else {
            self.outline = None;
            return Ok(Action::Redraw);
        };
        self.outline = None;
        self.prepare_move(false);
        self.cursor = start.min(self.buffer.byte_len());
        self.after_cursor_move()
    }

    /// Outline-modal key handling: `Up`/`k` and `Down`/`j` move the
    /// selection by one entry, PageUp/PageDown by one visible page,
    /// Enter/Space jumps to the heading source, Esc (or Ctrl+O again)
    /// closes. Backspace and other printable keys are ignored: the
    /// picker has no query.
    pub(crate) fn handle_outline_key(&mut self, key: &KeyEvent) -> Result<Action, AppError> {
        let ctrl = key.modifiers.control();
        let alt = key.modifiers.alt();
        let page = self.outline_visible_rows();
        match key.code {
            KeyCode::Esc => self.outline = None,
            KeyCode::Char(c) if ctrl && c.eq_ignore_ascii_case(&'o') => self.outline = None,
            KeyCode::Enter if !alt => return self.jump_to_outline_selection(),
            KeyCode::Char(' ') if !ctrl && !alt => return self.jump_to_outline_selection(),
            KeyCode::Up => self.outline_up(1),
            KeyCode::Char('k') if !ctrl && !alt => self.outline_up(1),
            KeyCode::Down => self.outline_down(1),
            KeyCode::Char('j') if !ctrl && !alt => self.outline_down(1),
            KeyCode::PageUp => self.outline_up(page),
            KeyCode::PageDown => self.outline_down(page),
            _ => {}
        }
        Ok(Action::Redraw)
    }
}
