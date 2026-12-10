//! Fuzzy file palette: query filtering (attached matcher or substring
//! fallback), selection paging/scrolling, modal keys, and click
//! hit-testing against the centred box drawn by the renderer.

use std::path::PathBuf;
use std::sync::Arc;

use tide_buffer_api::TextBuffer;
use tide_markdown_api::MarkdownParser;
use tide_render_model::visible_window;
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
    /// files, unfiltered).
    pub(crate) fn open_palette(&mut self) {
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

    /// Item rows the palette box can show: the renderer's box fills
    /// the body height for long lists, minus borders (2) and the
    /// prompt line (1). At least 1 so very short terminals still work.
    pub(crate) fn palette_visible_rows(&self) -> usize {
        self.body_rows().saturating_sub(3).max(1)
    }

    /// Palette box geometry as `(x, y, width, height)` in terminal
    /// cells, mirroring the centred box drawn by the Ratatui renderer
    /// (`draw_palette` in `tide-render-ratatui`, over the full frame):
    /// ~60% of the width, height grown from ~40% of the body to fit
    /// prompt + items + borders, capped at the body height. Keep the
    /// two in sync; the click tests pin this geometry for a 40x10
    /// terminal against the same numbers the renderer produces.
    pub(crate) fn palette_box_geometry(&self, item_count: usize) -> (usize, usize, usize, usize) {
        let body = self.body_rows();
        let width = (usize::from(self.width) * 60 / 100)
            .max(1)
            .min(usize::from(self.width).max(1));
        let height = ((body * 40) / 100)
            .max(item_count + 3)
            .max(1)
            .min(body.max(1));
        let x = usize::from(self.width).saturating_sub(width) / 2;
        let y = body.saturating_sub(height) / 2;
        (x, y, width, height)
    }

    /// Index into the palette's `filtered` list drawn at the terminal
    /// cell `(column, row)`, if any. Rows are counted from the box
    /// top: border (0), prompt (1), then the visible item window
    /// (the same `visible_window` slice the renderer draws).
    pub(crate) fn palette_item_at(&self, column: usize, row: usize) -> Option<usize> {
        let state = self.palette.as_ref()?;
        if state.filtered.is_empty() {
            return None;
        }
        let (x, y, width, height) = self.palette_box_geometry(state.filtered.len());
        if !(x..x + width).contains(&column) {
            return None;
        }
        // Only rows strictly inside the box, above the bottom border.
        if row < y + 2 || row >= y + height.saturating_sub(1) {
            return None;
        }
        let capacity = height.saturating_sub(3);
        let (start, end) = visible_window(
            state.filtered.len(),
            state.selected,
            state.scroll_offset,
            capacity,
        );
        let index = start + (row - (y + 2));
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
                    let end = prev_grapheme_boundary(&query, query.len());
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
