//! Fuzzy file palette: query filtering (attached matcher or substring
//! fallback), selection paging/scrolling, modal keys, and click
//! hit-testing against the centred box drawn by the renderer.

use std::path::PathBuf;
use std::sync::Arc;

use tide_buffer_api::TextBuffer;
use tide_markdown_api::MarkdownParser;
use tide_render_model::{PaletteBox, palette_box, visible_window};
use tide_search_api::FuzzyMatcher;
use tide_terminal_api::{KeyCode, KeyEvent};
use tide_text::prev_grapheme_boundary;

use crate::App;
use crate::types::{Action, AppError, PaletteState};

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Attaches a fuzzy matcher for the palette (builder style). When
    /// absent, palette filtering falls back to substring matching.
    #[must_use]
    pub fn with_fuzzy_matcher(mut self, matcher: Arc<dyn FuzzyMatcher>) -> Self {
        self.matcher = Some(matcher);
        self
    }

    /// Applies bracketed-paste text to the open palette query: CR/LF
    /// are stripped (the query is single-line) and the rest is
    /// appended, then matches recomputed with the selection reset,
    /// exactly as if the text had been typed. No-op (apart from the
    /// recompute guard) when the palette is closed.
    pub(crate) fn paste_into_palette(&mut self, text: &str) {
        if let Some(state) = &mut self.palette {
            state
                .query
                .extend(text.chars().filter(|c| *c != '\n' && *c != '\r'));
        }
        self.recompute_palette(true);
    }

    /// Opens the fuzzy palette over `files` with an empty query (all
    /// files, unfiltered). Closes the outline and find overlays: the
    /// modal pickers are mutually exclusive.
    pub(crate) fn open_palette(&mut self) {
        self.outline = None;
        self.find = None;
        self.palette = Some(PaletteState {
            query: String::new(),
            filtered: self.files.clone(),
            selected: 0,
            scroll_offset: 0,
        });
        self.recompute_palette(true);
    }

    /// Recomputes the palette's matches from its query. With a matcher
    /// attached, matches map back through their index into `files`;
    /// without one, a case-insensitive substring filter is used (an
    /// empty query matches everything).
    pub(crate) fn recompute_palette(&mut self, reset_selection: bool) {
        let Some(query) = self.palette.as_ref().map(|state| state.query.clone()) else {
            return;
        };
        let labels: Vec<String> = self
            .files
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        let filtered: Vec<PathBuf> = match &self.matcher {
            Some(matcher) => {
                let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
                matcher
                    .search(&query, &refs)
                    .iter()
                    .filter_map(|matched| self.files.get(matched.index).cloned())
                    .collect()
            }
            None => {
                let needle = query.to_lowercase();
                self.files
                    .iter()
                    .zip(&labels)
                    .filter(|(_, label)| label.to_lowercase().contains(&needle))
                    .map(|(path, _)| path.clone())
                    .collect()
            }
        };
        if let Some(state) = &mut self.palette {
            state.filtered = filtered;
            if reset_selection || state.filtered.is_empty() {
                state.selected = 0;
                state.scroll_offset = 0;
            } else {
                state.selected = state.selected.min(state.filtered.len() - 1);
            }
        }
        self.ensure_palette_selection_visible();
    }

    /// Item rows the palette box can show at maximum height: the
    /// shared [`palette_box`] grown to fill the body (an unbounded
    /// item count saturates the height at the body), minus border
    /// and prompt rows when bordered. At least 1 so very short
    /// terminals still page by one.
    pub(crate) fn palette_visible_rows(&self) -> usize {
        palette_box(usize::from(self.width), self.body_rows(), usize::MAX)
            .capacity()
            .max(1)
    }

    /// Palette box for `item_count` candidates, via the shared
    /// `tide_render_model::palette_box` the renderer draws with, so
    /// hit-testing and pixels cannot drift.
    pub(crate) fn palette_box(&self, item_count: usize) -> PaletteBox {
        palette_box(usize::from(self.width), self.body_rows(), item_count)
    }

    /// Index into the palette's `filtered` list drawn at the terminal
    /// cell `(column, row)`, if any, using the shared [`PaletteBox`]:
    /// the column must be inside the box, and the row must be one of
    /// the drawn item rows (`first_item_row()` up to the bottom
    /// border, or the box bottom when borderless). The window is the
    /// same `visible_window` slice the renderer draws, at the box's
    /// `capacity()`.
    pub(crate) fn palette_item_at(&self, column: usize, row: usize) -> Option<usize> {
        let state = self.palette.as_ref()?;
        if state.filtered.is_empty() {
            return None;
        }
        let bx = self.palette_box(state.filtered.len());
        if !bx.contains_column(column) {
            return None;
        }
        let first = bx.first_item_row();
        // Exclusive last row: bottom border excluded when bordered,
        // box bottom (excluded) when borderless. For a borderless
        // 1-row box (prompt only) first == last, so nothing hits.
        let last = if bx.bordered() {
            bx.y + bx.height.saturating_sub(1)
        } else {
            bx.y + bx.height
        };
        if row < first || row >= last {
            return None;
        }
        let (start, end) = visible_window(
            state.filtered.len(),
            state.selected,
            state.scroll_offset,
            bx.capacity(),
        );
        let index = start + (row - first);
        (index < end).then_some(index)
    }

    /// Opens the palette item at `index` into `filtered` and closes
    /// the palette (the shared Enter / click behaviour). A missing
    /// item (empty list, stale index) is a no-op.
    pub(crate) fn open_palette_item(&mut self, index: usize) -> Result<Action, AppError> {
        let Some(path) = self
            .palette
            .as_ref()
            .and_then(|state| state.filtered.get(index).cloned())
        else {
            return Ok(Action::None);
        };
        self.palette = None;
        self.open_file(path)?;
        Ok(Action::Redraw)
    }

    /// Maintains `scroll_offset` so the selected palette item is
    /// always inside the visible window (and the offset never starts
    /// past the last full window).
    pub(crate) fn ensure_palette_selection_visible(&mut self) {
        let capacity = self.palette_visible_rows();
        let Some(state) = &mut self.palette else {
            return;
        };
        if state.filtered.is_empty() {
            state.selected = 0;
            state.scroll_offset = 0;
            return;
        }
        state.selected = state.selected.min(state.filtered.len() - 1);
        let last_start = state.filtered.len().saturating_sub(capacity);
        state.scroll_offset = state.scroll_offset.min(last_start);
        if state.selected < state.scroll_offset {
            state.scroll_offset = state.selected;
        } else if state.selected >= state.scroll_offset + capacity {
            state.scroll_offset = state.selected + 1 - capacity;
        }
    }

    /// Palette-modal key handling: typing edits the query (never the
    /// buffer), arrows move the selection by one item, PageUp/PageDown
    /// move it by one visible page, Enter opens, Esc closes.
    pub(crate) fn handle_palette_key(&mut self, key: &KeyEvent) -> Result<Action, AppError> {
        let ctrl = key.modifiers.control();
        let alt = key.modifiers.alt();
        match key.code {
            KeyCode::Esc => self.palette = None,
            KeyCode::Char(c) if ctrl && c.eq_ignore_ascii_case(&'p') => self.palette = None,
            // Alt+Enter (copy-link) is a normal-mode command: ignored
            // while the modal palette is open (Ctrl+T likewise has no
            // arm here and is ignored).
            KeyCode::Enter if !alt => {
                let selected = self.palette.as_ref().map_or(0, |state| state.selected);
                self.open_palette_item(selected)?;
            }
            KeyCode::Up => {
                if let Some(state) = &mut self.palette {
                    state.selected = state.selected.saturating_sub(1);
                }
                self.ensure_palette_selection_visible();
            }
            KeyCode::Down => {
                if let Some(state) = &mut self.palette
                    && !state.filtered.is_empty()
                {
                    state.selected = state
                        .selected
                        .min(state.filtered.len() - 1)
                        .saturating_add(1)
                        .min(state.filtered.len() - 1);
                }
                self.ensure_palette_selection_visible();
            }
            KeyCode::PageUp => {
                let page = self.palette_visible_rows();
                if let Some(state) = &mut self.palette {
                    state.selected = state.selected.saturating_sub(page);
                }
                self.ensure_palette_selection_visible();
            }
            KeyCode::PageDown => {
                let page = self.palette_visible_rows();
                if let Some(state) = &mut self.palette
                    && !state.filtered.is_empty()
                {
                    state.selected = state
                        .selected
                        .min(state.filtered.len() - 1)
                        .saturating_add(page)
                        .min(state.filtered.len() - 1);
                }
                self.ensure_palette_selection_visible();
            }
            KeyCode::Backspace => {
                if let Some(state) = &mut self.palette {
                    let query = state.query.clone();
                    let end =
                        prev_grapheme_boundary(&query, tide_types::ByteOffset(query.len())).get();
                    state.query.truncate(end);
                }
                self.recompute_palette(true);
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                if let Some(state) = &mut self.palette {
                    state.query.push(c);
                }
                self.recompute_palette(true);
            }
            _ => {}
        }
        Ok(Action::Redraw)
    }
}
