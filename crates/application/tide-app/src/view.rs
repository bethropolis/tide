//! View/render-model building: re-parse + re-layout (`refresh`),
//! cursor visibility (`scroll_off` margin), status line, the borrowed
//! [`AppView`] handed to the drawing adapter, and overlay construction
//! (explorer sidebar lines + palette data).

use tide_buffer_api::TextBuffer;
use tide_hit_test::position_of_source_snapped;
use tide_layout::LayoutOptions;
use tide_markdown_api::MarkdownParser;
use tide_render_model::{OverlayData, PaletteData, RenderModel, SidebarRow};
use tide_terminal_api::TerminalCursorShape;
use tide_text::{grapheme_at_byte, grapheme_to_byte};
use tide_types::ByteOffset;

use crate::App;
use crate::types::{AppError, EditorMode, PaneFocus};

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// The current render model and view state for the drawing adapter.
    ///
    /// The selection is not carried here: layout already split it into
    /// `"selection"`-styled spans of the model. The explorer sidebar
    /// and palette are materialised into `overlay`.
    #[must_use]
    pub fn view(&self) -> AppView<'_> {
        // The document cursor is hidden (both its position and its
        // shape) while the explorer pane or the modal palette owns
        // keyboard input.
        let document_cursor_hidden = self.palette.is_some() || self.focus == PaneFocus::Explorer;
        let cursor = if document_cursor_hidden {
            None
        } else {
            position_of_source_snapped(&self.model, self.cursor).map(|p| (p.line, p.column))
        };
        let cursor_shape = if document_cursor_hidden {
            None
        } else {
            Some(match self.mode {
                EditorMode::Normal => TerminalCursorShape::Block,
                EditorMode::Insert => TerminalCursorShape::Bar,
            })
        };
        AppView {
            model: &self.model,
            scroll_line: self.scroll_line,
            cursor,
            cursor_shape,
            status: &self.status,
            overlay: self.overlay_data(),
        }
    }

    /// Builds the overlay (sidebar + palette) from current state.
    pub(crate) fn overlay_data(&self) -> OverlayData {
        let (sidebar, sidebar_selected) = if self.show_explorer {
            match &self.explorer {
                Some(_tree) => {
                    let flat = self.visible_explorer_entries();
                    let file_icons = self.config.editor.file_icons;
                    let active_path = self.path().cloned();
                    let modified = self.is_modified();
                    let rows: Vec<SidebarRow> = flat
                        .iter()
                        .map(|entry| {
                            let indent = "  ".repeat(entry.depth.saturating_sub(1));
                            let text = if file_icons {
                                if entry.is_dir {
                                    let icon = tide_explorer::folder_icon(
                                        self.explorer_expansion.is_expanded(&entry.path),
                                    );
                                    format!("{indent}{icon} {}/", entry.name)
                                } else {
                                    let icon = tide_explorer::file_icon(&entry.path);
                                    format!("{indent}{icon} {}", entry.name)
                                }
                            } else if entry.is_dir {
                                format!("{indent}{}/", entry.name)
                            } else {
                                format!("{indent}{}", entry.name)
                            };
                            let is_active = active_path.as_deref() == Some(entry.path.as_path());
                            SidebarRow {
                                segments: vec![(text, "text".to_owned())],
                                is_dir: entry.is_dir,
                                is_active,
                                is_modified: is_active && modified,
                            }
                        })
                        .collect();
                    let selected = if rows.is_empty() {
                        0
                    } else {
                        self.explorer_selected.min(rows.len() - 1)
                    };
                    (rows, selected)
                }
                None => (Vec::new(), 0),
            }
        } else {
            (Vec::new(), 0)
        };
        let palette = self.palette.as_ref().map(|state| PaletteData {
            query: state.query.clone(),
            items: state
                .filtered
                .iter()
                .map(|path| {
                    if self.config.editor.file_icons {
                        format!("{} {}", tide_explorer::file_icon(path), path.display())
                    } else {
                        path.display().to_string()
                    }
                })
                .collect(),
            selected: state.selected,
            scroll_offset: state.scroll_offset,
        });
        OverlayData {
            sidebar,
            sidebar_selected,
            palette,
        }
    }

    pub(crate) fn body_rows(&self) -> usize {
        (self.height.saturating_sub(1).max(1)) as usize
    }

    /// Scrolls so the cursor is visible with a context margin.
    ///
    /// The effective margin is `config.editor.scroll_off`, clamped to at
    /// most half the body height (`(rows - 1) / 2`, so the top and bottom
    /// margins can never overlap): the cursor is kept at least that many
    /// lines away from the top and bottom edges of the window whenever
    /// the body height — and, near the start/end of the document, the
    /// document itself — allows it. `scroll_off == 0` reproduces the
    /// previous minimal behaviour exactly (cursor pinned to the edge it
    /// crossed). The result is finally clamped to the last full window
    /// (`line_count - rows`), preserving the `scroll_line <= max_scroll`
    /// invariant the wheel handler and session restore already maintain,
    /// so a margin near the end of the document never overscrolls into
    /// blank rows past the last line.
    pub(crate) fn ensure_cursor_visible(&mut self) {
        let Some(pos) = position_of_source_snapped(&self.model, self.cursor) else {
            return;
        };
        let rows = self.body_rows();
        let margin = self
            .config
            .editor
            .scroll_off
            .min(rows.saturating_sub(1) / 2);
        if pos.line < self.scroll_line.saturating_add(margin) {
            self.scroll_line = pos.line.saturating_sub(margin);
        } else if pos.line >= self.scroll_line.saturating_add(rows).saturating_sub(margin) {
            self.scroll_line = pos
                .line
                .saturating_add(margin)
                .saturating_add(1)
                .saturating_sub(rows);
        }
        let max_scroll = self.model.line_count().saturating_sub(rows);
        self.scroll_line = self.scroll_line.min(max_scroll);
    }

    /// Re-parses and re-lays out from the current buffer (revision-tagged).
    ///
    /// The app's selection reaches layout through
    /// `LayoutOptions.selection` (layout splits the spans), the
    /// configured tab width through `LayoutOptions.tab_width`, the
    /// collapsed `<details>` ids through
    /// `LayoutOptions.collapsed_details`, and the
    /// optional syntax highlighter through the layout cache
    /// (`LayoutCache::layout_cached`, keyed also on `syntax_epoch`).
    pub(crate) fn refresh(&mut self) -> Result<(), AppError> {
        let source = self.buffer.text();
        self.cursor = snap_to_grapheme_boundary(&source, self.cursor);
        self.selection_anchor = self
            .selection_anchor
            .filter(|anchor| *anchor <= source.len())
            .map(|anchor| snap_to_grapheme_boundary(&source, anchor));
        self.document = self.parser.parse_cached(&source, self.buffer.revision())?;
        let mut options = LayoutOptions::new(usize::from(self.width.max(1)));
        options.tab_width = self.config.editor.tab_width;
        // Hybrid reveal follows the mode: Insert reveals the active
        // block's source, Normal renders every block.
        options.reveal_active_block = self.mode == EditorMode::Insert;
        options.collapsed_details = self.collapsed_details.clone();
        options.selection = self.selection();
        self.model = self.layout_cache.layout_cached(
            &self.document,
            &source,
            Some(self.cursor),
            options,
            self.syntax.as_deref(),
            self.syntax_epoch,
        );
        self.status = self.default_status();
        Ok(())
    }

    pub(crate) fn default_status(&self) -> String {
        let (line, col) = self.cursor_line_col();
        let name = self
            .path
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "[No Name]".to_owned());
        let modified = if self.is_modified() { " [+]" } else { "" };
        format!("{name}{modified}  Ln {line}, Col {col}")
    }

    pub(crate) fn cursor_line_col(&self) -> (usize, usize) {
        let text = self.buffer.text();
        let upto = &text[..self.cursor.min(text.len())];
        let line = upto.matches('\n').count() + 1;
        let line_start = upto.rfind('\n').map_or(0, |i| i + 1);
        let col = tide_text::grapheme_count(&upto[line_start..]) + 1;
        (line, col)
    }
}

/// Clamps `offset` to `text.len()` and snaps it *down* to the nearest
/// grapheme boundary (the start of the grapheme containing it; an
/// offset at or past the end stays at `text.len()`). Used whenever a
/// cursor/anchor byte is carried across a text change — session
/// restore, `refresh`, external reload — since it may point into the
/// middle of a multi-scalar grapheme cluster. (This replaces the
/// former char-boundary-only snap, which could leave the cursor
/// inside a cluster.)
pub(crate) fn snap_to_grapheme_boundary(text: &str, offset: usize) -> usize {
    let offset = offset.min(text.len());
    if offset == text.len() || text.is_empty() {
        return offset;
    }
    grapheme_to_byte(text, grapheme_at_byte(text, ByteOffset(offset))).get()
}

/// Borrowed view state for the drawing adapter.
#[derive(Debug)]
pub struct AppView<'a> {
    /// Laid-out render model.
    pub model: &'a RenderModel,
    /// First visible model line.
    pub scroll_line: usize,
    /// Cursor as model `(line, column)`, if mapped. `None` when the
    /// document cursor is hidden: the explorer pane is focused or
    /// the palette is open.
    pub cursor: Option<(usize, usize)>,
    /// Requested terminal cursor shape for the document cursor:
    /// `Some(Block)` in Normal mode, `Some(Bar)` in Insert mode,
    /// `None` exactly when `cursor` is hidden as above.
    pub cursor_shape: Option<TerminalCursorShape>,
    /// Status-line text.
    pub status: &'a str,
    /// Explorer sidebar / fuzzy palette overlay state.
    pub overlay: OverlayData,
}
