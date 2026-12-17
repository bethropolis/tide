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
        // Labels are cached per file-list state: every mutation of
        // `files` clears the cache, so a length match means current.
        if self.palette_labels.len() != self.files.len() {
            self.palette_labels = self
                .files
                .iter()
                .map(|path| path.display().to_string())
                .collect();
        }
        let labels = &self.palette_labels;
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
                    .zip(labels)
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

    /// Begins a generation-tagged background palette reindex
    /// (lazy-explorer doc §3.1): records `generation` as the
    /// accepted one, marks the index in flight, and clears any
    /// previous truncation verdict. With `clear` the file list is
    /// emptied (watcher-rescan restart); without it the current
    /// seed is kept (startup: the root-level files from
    /// `with_files` are a subset of the true index, and
    /// dedupe-on-append absorbs them when their batches land).
    /// A kept seed is normalized to the sorted-ascending invariant
    /// `apply_files_batch` binary-searches on, since the root
    /// listing's directories-first order need not be path order.
    /// An open palette recomputes preserving its selection.
    pub fn begin_files_reindex(&mut self, generation: u64, clear: bool) {
        self.files_generation = generation;
        self.palette_indexing = true;
        self.files_truncated = false;
        if clear {
            self.files.clear();
            self.palette_labels.clear();
        } else {
            self.files.sort();
            self.files.dedup();
            self.palette_labels.clear();
        }
        self.recompute_palette_preserving_selection();
    }

    /// Applies one worker batch of the palette index (doc §3.1).
    /// Returns `false` (dropped, no state change) iff `generation`
    /// is not the accepted one — a stale worker superseded by a
    /// rescan/root change. Otherwise each path is inserted sorted
    /// if absent (`binary_search`; duplicates against the seed,
    /// within the batch, or against a watcher patch applied
    /// mid-index are no-ops), `palette_indexing` is set
    /// defensively (a batch only arrives mid-index), and an open
    /// palette recomputes once preserving its selection.
    pub fn apply_files_batch(&mut self, generation: u64, batch: Vec<PathBuf>) -> bool {
        if generation != self.files_generation {
            return false;
        }
        // One sorted merge instead of a `Vec::insert` (memmove) per
        // path; duplicates against the index or within the batch drop.
        let mut fresh: Vec<PathBuf> = batch
            .into_iter()
            .filter(|path| {
                self.files
                    .binary_search_by(|entry| entry.as_path().cmp(path.as_path()))
                    .is_err()
            })
            .collect();
        fresh.sort();
        fresh.dedup();
        if !fresh.is_empty() {
            self.palette_labels.clear();
            let old = std::mem::take(&mut self.files);
            let mut merged = Vec::with_capacity(old.len() + fresh.len());
            let (mut a, mut b) = (old.into_iter().peekable(), fresh.into_iter().peekable());
            while let (Some(x), Some(y)) = (a.peek(), b.peek()) {
                if x <= y {
                    merged.push(a.next().expect("peeked"));
                } else {
                    merged.push(b.next().expect("peeked"));
                }
            }
            merged.extend(a);
            merged.extend(b);
            self.files = merged;
        }
        self.palette_indexing = true;
        self.recompute_palette_preserving_selection();
        true
    }

    /// Finishes the accepted palette reindex generation (doc
    /// §3.1): clears the indexing flag and records whether the
    /// walk hit its entry cap. A stale generation is dropped
    /// (`false`, no state change). An open palette recomputes
    /// preserving its selection. No status line is written (Q8
    /// default); the truncation verdict is exposed via
    /// [`Self::files_truncated`].
    pub fn finish_files_reindex(&mut self, generation: u64, truncated: bool) -> bool {
        if generation != self.files_generation {
            return false;
        }
        self.palette_indexing = false;
        self.files_truncated = truncated;
        self.recompute_palette_preserving_selection();
        true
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
    ///
    /// A refused open (unsaved changes, unreadable/non-UTF-8 file —
    /// B01/B02) leaves the palette *open* with `open_file`'s status
    /// set, so the user can pick another file or cancel with Esc
    /// instead of silently landing back in the document.
    pub(crate) fn open_palette_item(&mut self, index: usize) -> Result<Action, AppError> {
        let Some(path) = self
            .palette
            .as_ref()
            .and_then(|state| state.filtered.get(index).cloned())
        else {
            return Ok(Action::None);
        };
        match self.open_file(path) {
            Ok(true) => {
                self.palette = None;
                Ok(Action::Redraw)
            }
            Ok(false) => Ok(Action::Redraw),
            Err(AppError::Io(message)) => {
                self.status = message;
                Ok(Action::Redraw)
            }
            Err(error) => Err(error),
        }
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
