//! View/render-model building: re-parse + re-layout (`refresh`),
//! cursor visibility (`scroll_off` margin), status line, the borrowed
//! [`AppView`] handed to the drawing adapter, and overlay construction
//! (explorer sidebar lines + palette data).

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tide_buffer_api::TextBuffer;
use tide_document::Document;
use tide_explorer::ExplorerEntryKind;
use tide_history::AppliedEdit;
use tide_hit_test::{CellPosition, position_of_source_snapped};
use tide_layout::{ColorScheme, HeightIndex, LayoutImageMode, LayoutOptions, layout_window};
use tide_markdown_api::{EditSpan, MarkdownParser, WindowedParseRequest, expand_dirty_window};
use tide_render_model::{
    EmptyStateData, EmptyStateVariant, FindBarData, HelpData, NewFilePromptData, OutlineData,
    OverlayData, PaletteData, RenderModel, SidebarRow,
};
use tide_syntax_api::SyntaxHighlighter;
use tide_terminal_api::TerminalCursorShape;
use tide_text::snap_down_to_grapheme_boundary;
use tide_types::{ByteOffset, Revision, SourceRange};

use crate::App;
use crate::types::{
    AppError, EditorMode, FileKind, NewFilePromptKind, PaneFocus, PendingRender, RenderRequest,
    RenderResult,
};

/// Largest source (bytes) that is syntax-highlighted synchronously.
/// Larger files render as plain text (no highlight spans).
pub(crate) const SYNTAX_MAX_BYTES: usize = 512 * 1024;

/// Minimum source size (bytes) at which a `refresh` may offload
/// parse/layout to the render worker (off-thread doc §1.2/§3.2).
///
/// 4 MiB (raised from 512 KiB, plan `perf-and-bugs-2` D1). Measured sync
/// vs worker key-to-screen: 21 vs 137 ms at 0.6 MB, 33 vs 226 ms at 1 MB,
/// 91 vs 640 ms at 2.5 MB, and peak RSS 92 vs 343 MiB (0.6 MB) — the
/// worker round trip costs more than it saves until documents are far
/// larger, and it triples memory. Smaller documents stay synchronous.
pub(crate) const OFF_THREAD_MIN_SOURCE_BYTES: usize = 4 * 1024 * 1024;

/// How long a submitted render may stay in flight before `refresh`
/// force-syncs instead of submitting again (off-thread doc §3.6:
/// worker wedged/dead/too far behind). Also the bound that keeps
/// pump-less embedders from staying stale forever: the first
/// eligible edit submits, and a later `refresh` entered with the
/// pending render older than this takes the synchronous path.
const RENDER_LAG_BUDGET: std::time::Duration = std::time::Duration::from_millis(150);

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Colour scheme handed to layout for `<picture>` source
    /// selection (Phase A2): the scheme cached on the app when its
    /// config was applied (`App::new` seeds it from the default
    /// config, `with_config` re-derives it from `config.theme` —
    /// see `color_scheme_for_theme_name` in `app`).
    pub(crate) fn color_scheme_for_layout(&self) -> ColorScheme {
        self.color_scheme
    }

    /// Snapped cursor position in the current model: the indexed
    /// lookup when `refresh` built an index for this model, the
    /// linear lookup otherwise (before the first successful
    /// layout). The indexed variant is documented in
    /// `tide-hit-test` to return exactly the linear result for the
    /// model it was built from, so the choice never moves the
    /// cursor.
    fn snapped_cursor_position(&self) -> Option<CellPosition> {
        if let Some(index) = &self.source_index {
            index.position_of_source_snapped_indexed(&self.model, self.cursor)
        } else {
            position_of_source_snapped(&self.model, self.cursor)
        }
    }

    /// The current render model and view state for the drawing adapter.
    ///
    /// The selection is not carried here: layout already split it into
    /// `"selection"`-styled spans of the model. The explorer sidebar
    /// and palette are materialised into `overlay`.
    #[must_use]
    pub fn view(&self) -> AppView<'_> {
        // The document cursor is hidden (both its position and its
        // shape) while the explorer pane or a modal overlay (palette,
        // outline, find, new-file prompt) owns keyboard input.
        let document_cursor_hidden = self.palette.is_some()
            || self.outline.is_some()
            || self.find.is_some()
            || self.newfile.is_some()
            || self.help.is_some()
            || self.focus == PaneFocus::Explorer;
        // Windowed mode (§3.2): when the cursor unit was not
        // materialized (the user wheel-scrolled far away and the
        // hull cap prioritized the visible window), the snapped
        // lookup on the slice would resolve to the next
        // materialized grapheme — a wrong place to draw the caret.
        // Hide it instead, exactly as an off-screen cursor draws
        // nothing on the full path.
        let cursor = if document_cursor_hidden || !self.cursor_unit_materialized() {
            None
        } else {
            self.snapped_cursor_position().map(|p| (p.line, p.column))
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
        let mut sidebar_window = (0usize, 0usize);
        let (sidebar, sidebar_selected) = if self.show_explorer {
            match &self.explorer {
                Some(_tree) => {
                    let flat = self.visible_explorer_entries();
                    let file_icons = self.config.editor.file_icons;
                    let active_path = self.path().cloned();
                    let modified = self.is_modified();
                    let sidebar_total_width = self.sidebar_width();
                    // Only the rows the sidebar can show are built.
                    let total = flat.len();
                    let first = self.effective_explorer_scroll(total);
                    let last = first
                        .saturating_add(self.explorer_rows_visible())
                        .min(total);
                    sidebar_window = (first, total);
                    let rows: Vec<SidebarRow> = flat[first..last]
                        .iter()
                        .map(|entry| {
                            // Synthetic rows (Loading/Error/Truncated):
                            // guide indent + text only, never active /
                            // modified, never an icon or chevron.
                            if entry.kind != ExplorerEntryKind::Node {
                                let indent = "  ".repeat(entry.depth.saturating_sub(1));
                                let mut segments: Vec<(String, String)> = Vec::new();
                                if !indent.is_empty() {
                                    segments.push((indent.clone(), "explorer_guide".to_owned()));
                                }
                                let (text, style) = match &entry.kind {
                                    ExplorerEntryKind::Loading => {
                                        ("…".to_owned(), "explorer_guide")
                                    }
                                    ExplorerEntryKind::Error { message } => {
                                        let available = sidebar_total_width
                                            .saturating_sub(tide_text::display_width(&indent));
                                        (
                                            truncate_to_display_width(
                                                &format!("⚠ {message}"),
                                                available,
                                            ),
                                            "text",
                                        )
                                    }
                                    ExplorerEntryKind::Truncated { omitted } => (
                                        match omitted {
                                            Some(n) => format!("… {n} more"),
                                            None => "… more entries not shown".to_owned(),
                                        },
                                        "explorer_guide",
                                    ),
                                    ExplorerEntryKind::Node => {
                                        unreachable!("guarded by kind check")
                                    }
                                };
                                segments.push((text, style.to_owned()));
                                return SidebarRow {
                                    segments,
                                    is_dir: false,
                                    is_active: false,
                                    is_modified: false,
                                    ..SidebarRow::default()
                                };
                            }
                            let is_active = active_path.as_deref() == Some(entry.path.as_path());
                            let is_modified = is_active && modified;
                            // Rich rows: guide/chevron/icon/name
                            // segments styled with the explorer theme
                            // tokens (`tide_theme::style_name`; plain
                            // literals here, as for "text" above, so
                            // tide-app needs no theme dependency).
                            // Directories start with a chevron where
                            // files start with a 2-cell guide spacer,
                            // so file and directory names align at
                            // every depth whether icons are on or off.
                            let mut segments: Vec<(String, String)> = Vec::new();
                            let indent = "  ".repeat(entry.depth.saturating_sub(1));
                            if !indent.is_empty() {
                                segments.push((indent, "explorer_guide".to_owned()));
                            }
                            if entry.is_dir {
                                let expanded = self.explorer_expansion.is_expanded(&entry.path);
                                let chevron = if expanded { "▾ " } else { "▸ " };
                                segments.push((chevron.to_owned(), "explorer_guide".to_owned()));
                                if file_icons {
                                    let icon = tide_explorer::folder_icon(expanded);
                                    segments.push((format!("{icon} "), "explorer_dir".to_owned()));
                                }
                                segments
                                    .push((format!("{}/", entry.name), "explorer_dir".to_owned()));
                            } else {
                                segments.push(("  ".to_owned(), "explorer_guide".to_owned()));
                                if file_icons {
                                    let icon = tide_explorer::file_icon(&entry.path);
                                    segments.push((
                                        format!("{icon} "),
                                        icon_style_for(&entry.path).to_owned(),
                                    ));
                                }
                                let name_style = if is_active {
                                    "explorer_active_file"
                                } else {
                                    "text"
                                };
                                segments.push((entry.name.clone(), name_style.to_owned()));
                            }
                            if is_modified {
                                segments.push((" ●".to_owned(), "explorer_modified".to_owned()));
                            }
                            SidebarRow {
                                segments,
                                is_dir: entry.is_dir,
                                is_active,
                                is_modified,
                                ..SidebarRow::default()
                            }
                        })
                        .collect();
                    let selected = if total == 0 {
                        0
                    } else {
                        self.explorer_selected.min(total - 1)
                    };
                    (rows, selected)
                }
                None => (Vec::new(), 0),
            }
        } else {
            (Vec::new(), 0)
        };
        // Only the rows the box can show are formatted (a 50k-file
        // palette used to format every path on every frame).
        let palette = self.palette.as_ref().map(|state| {
            let total = state.filtered.len();
            let capacity = self.palette_box(total).capacity();
            let (start, end) = tide_render_model::visible_window(
                total,
                state.selected,
                state.scroll_offset,
                capacity,
            );
            PaletteData {
                query: state.query.clone(),
                items: state.filtered[start..end]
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
                indexing: self.palette_indexing,
                indexed_files: self.files.len(),
                window_start: start,
                total,
            }
        });
        // Header label: the tree root's final component, falling
        // back to the full root path for roots with no file name
        // (e.g. `/`). Empty when no tree is wired. The renderer
        // only draws it (on sidebar row 0) when the sidebar shows.
        let sidebar_header = match &self.explorer {
            Some(tree) => match tree.root().file_name() {
                Some(name) => name.to_string_lossy().into_owned(),
                None => tree.root().display().to_string(),
            },
            None => String::new(),
        };
        let mut sidebar_scroll = self.effective_explorer_scroll(sidebar_window.1);
        let sidebar_visible = !sidebar.is_empty();
        let mut sidebar = sidebar;
        let mut sidebar_selected = sidebar_selected;
        let mut sidebar_header = sidebar_header;
        if !sidebar.is_empty()
            && let Some(vcs) = self.vcs_sidebar()
        {
            sidebar = vcs.rows;
            sidebar_selected = vcs.selected;
            sidebar_window = (vcs.window_start, vcs.total);
            // The header row is the Changes / History tab bar.
            sidebar_header = String::new();
            sidebar_scroll = vcs.scroll;
        }
        let outline = self.outline.as_ref().map(|state| OutlineData {
            items: state.items.clone(),
            selected: state.selected,
            scroll_offset: state.scroll_offset,
        });
        let find = self.find.as_ref().map(|state| FindBarData {
            query: state.query.clone(),
            match_count: state.matches.len(),
            current: state.current,
        });
        // The label is derived from the prompt kind here (the view
        // side, per the §1.3 split): `Ctrl+N` asks for a new file,
        // `Ctrl+S` on an unnamed buffer asks where to save it.
        let newfile = self.newfile.as_ref().map(|state| {
            let label = match state.kind {
                NewFilePromptKind::New => "New file:",
                NewFilePromptKind::SaveAs => "Save as:",
            };
            NewFilePromptData {
                label: label.to_owned(),
                query: state.query.clone(),
            }
        });
        let help = self.help.as_ref().map(|state| HelpData {
            rows: crate::help::HELP_ROWS
                .iter()
                .map(|(key, action)| (key.to_string(), action.to_string()))
                .collect(),
            selected: state.selected,
            scroll_offset: state.scroll_offset,
        });
        let empty_state = self.empty_state_data();
        OverlayData {
            sidebar,
            sidebar_selected,
            sidebar_window_start: sidebar_window.0,
            sidebar_total: sidebar_window.1,
            palette,
            sidebar_scroll,
            explicit_sidebar_width: self.explorer_width,
            sidebar_focused: self.focus == PaneFocus::Explorer,
            sidebar_hovered: self.explorer_hover,
            sidebar_header,
            outline,
            find,
            newfile,
            empty_state,
            help,
            tabs: self.tab_items(),
            divider_hover: self.divider_hover || self.divider_dragging,
            sidebar_tabs: if sidebar_visible {
                self.sidebar_tab_cells()
            } else {
                Vec::new()
            },
            sidebar_strip: if sidebar_visible {
                self.sidebar_strip_cells()
            } else {
                Vec::new()
            },
            sidebar_avatars: if sidebar_visible {
                self.vcs_avatars()
            } else {
                Vec::new()
            },
        }
    }

    /// Builds the empty-state landing block (plan §1.1/§1.2/§5) when
    /// the buffer is empty **and unnamed**, unmodified, and no modal
    /// overlay (palette/outline/find/newfile/help) is open. Typing
    /// hides it (bytes > 0); a named empty file never shows it (the
    /// user is editing that file); type-then-delete back to empty
    /// stays hidden because the buffer is then modified relative to
    /// the history save point (undo exactly to the save point would
    /// show it again — the §5 revision flag is not tracked here).
    ///
    /// Variant: a wired tree with any root entries is
    /// [`EmptyStateVariant::HasFiles`]; no entries at all — or no
    /// tree wired — is [`EmptyStateVariant::EmptyFolder`] with the
    /// root label falling back to `"."` (the process working
    /// directory; bootstrap owns any richer cwd source). Hint lists
    /// follow §5 exactly per mode: Insert advertises `Type` +
    /// Insert-safe chords; Normal advertises `i` and `F1`.
    /// `n` is never a "new file" hint (it is repeat-find in Normal).
    fn empty_state_data(&self) -> Option<EmptyStateData> {
        if self.path.is_some()
            || self.buffer.byte_len() > 0
            || self.is_modified()
            || self.palette.is_some()
            || self.outline.is_some()
            || self.find.is_some()
            || self.newfile.is_some()
            || self.help.is_some()
        {
            return None;
        }
        let (variant, root_label) = match &self.explorer {
            Some(tree) if !tree.roots().is_empty() => (
                EmptyStateVariant::HasFiles,
                tree.root().display().to_string(),
            ),
            Some(tree) => (
                EmptyStateVariant::EmptyFolder,
                tree.root().display().to_string(),
            ),
            None => (EmptyStateVariant::EmptyFolder, ".".to_owned()),
        };
        let normal = self.mode == EditorMode::Normal;
        let write_hint: (&str, &str) = if normal {
            ("i", "Start writing")
        } else {
            ("Type", "Start writing")
        };
        let help_key: &str = "F1";
        let mut hints: Vec<(String, String)> = Vec::new();
        if variant == EmptyStateVariant::HasFiles {
            hints.push(("Ctrl+P".to_owned(), "Open file".to_owned()));
            hints.push(("Ctrl+E".to_owned(), "Toggle explorer".to_owned()));
        }
        if !self.needs_edit_path() {
            hints.push((write_hint.0.to_owned(), write_hint.1.to_owned()));
        }
        hints.push(("Ctrl+N".to_owned(), "New file".to_owned()));
        hints.push((help_key.to_owned(), "Help".to_owned()));
        hints.push(("Ctrl+C".to_owned(), "Quit".to_owned()));
        let footer = if variant == EmptyStateVariant::EmptyFolder {
            format!("{root_label} — empty folder")
        } else {
            root_label.clone()
        };
        let one_line = if self.needs_edit_path() {
            "Tide — Ctrl+N new file · F1 help · Ctrl+C quit".to_owned()
        } else if normal {
            "Tide — i to write · Ctrl+N new · F1 help · Ctrl+C quit".to_owned()
        } else {
            "Tide — type to write · Ctrl+N new · F1 help · Ctrl+C quit".to_owned()
        };
        Some(EmptyStateData {
            variant,
            root_label,
            title: "Tide".to_owned(),
            tagline: "Markdown-first terminal workspace".to_owned(),
            footer,
            hints,
            icons: self.config.editor.file_icons,
            one_line,
        })
    }

    pub(crate) fn body_rows(&self) -> usize {
        tide_render_model::body_rows(usize::from(self.height)).max(1)
    }

    fn set_document_padding(&self, options: &mut LayoutOptions) {
        if !options.plain_text && options.width > 96 {
            // Wide panes: a small, capped margin rather than a narrow
            // centred column.
            let margin = ((options.width - 92) / 2).clamp(2, 8);
            options.left_padding = margin;
            options.right_padding = margin;
            return;
        }
        let extra = tide_render_model::pane_top(usize::from(self.height))
            * usize::from(self.document_width() >= 40);
        options.left_padding = usize::from(!options.plain_text) + extra;
        // Leave a cell between the text and scrollbar in the spacious layout.
        options.right_padding = 1 + extra;
    }

    pub(crate) fn plain_syntax_hint_for_highlight(&self) -> Option<String> {
        self.plain_syntax_hint()
    }

    fn plain_syntax_hint(&self) -> Option<String> {
        if self.virtual_title.is_some() {
            return Some("diff".to_owned());
        }
        let path = self.path.as_deref()?;
        let name = path.file_name()?.to_str()?;
        let suffix = path.extension().and_then(|ext| ext.to_str());
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "cargo.lock" | "poetry.lock" | "uv.lock" | "pipfile" => Some("toml".to_owned()),
            "dockerfile" | "containerfile" => Some("dockerfile".to_owned()),
            name if name.starts_with("dockerfile.") || name.ends_with(".dockerfile") => {
                Some("dockerfile".to_owned())
            }
            name if name.starts_with(".env.") => Some("env".to_owned()),
            _ => Some(suffix.map_or(lower, str::to_ascii_lowercase)),
        }
    }

    /// First source-backed cell on model `line`: the column where its
    /// first sourced grapheme starts, with that grapheme's source byte.
    /// Leading sourceless spans (the Markdown content padding) are
    /// skipped; `None` when the line has no source mapping at all.
    /// Hit-testing helpers use this so a click or Home in the left
    /// padding resolves to the line start rather than the clamped end.
    pub(crate) fn first_source_on_line(&self, line: usize) -> Option<(usize, usize)> {
        // `line` is absolute; on a windowed slice translate through
        // the model's offset (slice 2).
        let node = self
            .model
            .lines
            .get(line.checked_sub(self.model.line_offset)?)?;
        let mut column = 0usize;
        for span in &node.spans {
            if let Some(source) = span.grapheme_sources.first() {
                return Some((column, source.start.get()));
            }
            // A fully sourceless span (the content padding) still
            // occupies cells; account for them before the next span.
            column += tide_text::display_width(&span.text);
        }
        None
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
        // Recursion bound (§2.4 step 5: "never loop more than
        // twice"): a priority refresh ends by calling this again,
        // and that nested call may itself need a second pass. The
        // passes converge by construction (the second hull is built
        // around the adjusted scroll), but cap the nesting anyway
        // so no unforeseen state can overflow the stack — past the
        // bound, keep the current scroll instead of refreshing again.
        thread_local! {
            static ENSURE_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }
        struct EnsureDepthGuard(usize);
        impl Drop for EnsureDepthGuard {
            fn drop(&mut self) {
                ENSURE_DEPTH.with(|depth| depth.set(self.0 - 1));
            }
        }
        let depth = ENSURE_DEPTH.with(|d| {
            let next = d.get() + 1;
            d.set(next);
            next
        });
        let _guard = EnsureDepthGuard(depth);
        if depth > 8 {
            return;
        }
        // Two bounded rounds (§2.4 step 5): windowed mode may first
        // have to materialize the cursor unit the hull cap dropped,
        // and adjusting `scroll_line` to the cursor can push the
        // visible window past the hull edge the refresh was built
        // around — the second round re-materializes around the
        // *new* scroll position (which contains the cursor by
        // construction, so it fits the cap). Below the threshold
        // this is exactly the former single adjustment.
        for _round in 0..2 {
            // Windowed mode (slice 2): a cursor whose unit the hull
            // cap dropped (visible-window priority on a far jump —
            // `G`, find accept, undo) cannot be positioned from the
            // slice. Materialize it (one forced refresh), then
            // scroll normally.
            if self.height_index.is_some() {
                self.ensure_cursor_materialized();
            }
            let Some(pos) = self.snapped_cursor_position() else {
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
            let max_scroll = self.max_scroll();
            self.scroll_line = self.scroll_line.min(max_scroll);
            if self.height_index.is_none() || self.visible_window_materialized() {
                break;
            }
            // Second pass: rebuild the hull around the adjusted
            // scroll (cursor-priority, so the cursor stays mandated
            // alongside the new visible window).
            self.cursor_priority = true;
            let _ = self.refresh();
        }
        // Invariant (§3, slice 2): after cursor moves/edits/resizes
        // the cursor unit is materialized, so the position above was
        // exact. A wheel-scroll away from the cursor does not call
        // this, and legitimately leaves the unit unmaterialized.
        debug_assert!(
            self.height_index.is_none() || self.cursor_unit_materialized(),
            "cursor unit must be materialized after ensure_cursor_visible"
        );
    }

    /// Whether every visible line `[scroll, scroll + rows)` (clamped
    /// to the virtual total) lies inside the materialized slice.
    fn visible_window_materialized(&self) -> bool {
        let rows = self.body_rows();
        let end = (self.scroll_line + rows).min(self.virtual_line_count());
        let slice_end = self.model.line_offset + self.model.lines.len();
        self.scroll_line >= self.model.line_offset && end <= slice_end
    }

    /// Total visual line count of the document: the height index's
    /// (possibly estimated) total while windowed, else the model's
    /// virtual count (which equals its slice length on the full
    /// path). The single helper every clamp site uses (§3.1) so
    /// scroll bounds cannot drift between consumers.
    pub(crate) fn virtual_line_count(&self) -> usize {
        match &self.height_index {
            Some(index) => index.total_lines(),
            None => self.model.virtual_line_count(),
        }
    }

    /// Largest valid `scroll_line`: the document may scroll up to
    /// `pane_top * 2` blank rows past its last line (taller terminals
    /// only), so the final line does not sit flush against the footer.
    /// The single helper every scroll clamp uses, like
    /// `virtual_line_count`.
    pub(crate) fn max_scroll(&self) -> usize {
        self.max_scroll_for(self.virtual_line_count())
    }

    /// `max_scroll` for a document of `total` virtual lines. Windowed
    /// refreshes hold the height index apart from `self` while they
    /// clamp, so they pass the candidate's total instead of calling
    /// `max_scroll` (which would read a stale or absent index).
    pub(crate) fn max_scroll_for(&self, total: usize) -> usize {
        let pad = 2 * tide_render_model::pane_top(usize::from(self.height));
        (total + pad).saturating_sub(self.body_rows())
    }

    /// Whether the cursor's unit is inside the materialized slice.
    /// Always true on the full path (no index).
    pub(crate) fn cursor_unit_materialized(&self) -> bool {
        let Some(index) = &self.height_index else {
            return true;
        };
        cursor_unit_for(index, &self.document, self.cursor)
            .is_some_and(|unit| self.materialized_units.contains(&unit))
    }

    /// Unit the cursor byte belongs to, for the cursor mandate.
    fn cursor_unit(&self, index: &HeightIndex, document: &Document) -> Option<usize> {
        cursor_unit_for(index, document, self.cursor)
    }

    /// Materializes `unit` (one forced windowed refresh) when it is
    /// not already in the slice. No-op on the full path. Refresh
    /// errors are dropped here (the caller's own refresh surfaces
    /// real failures, as in `toggle_details_at_cursor`).
    pub(crate) fn materialize_unit(&mut self, unit: usize) {
        if self.height_index.is_none() || self.materialized_units.contains(&unit) {
            return;
        }
        self.pending_mandate = Some(unit);
        let _ = self.refresh();
    }

    /// Materializes the unit containing the cursor byte when the
    /// hull cap dropped it. No-op on the full path.
    pub(crate) fn ensure_cursor_materialized(&mut self) {
        let Some(index) = &self.height_index else {
            return;
        };
        let Some(unit) = self.cursor_unit(index, &self.document) else {
            return;
        };
        self.materialize_unit(unit);
    }

    /// Materializes the unit containing absolute visual `line` when
    /// windowed and not already sliced in. No-op on the full path.
    pub(crate) fn materialize_unit_at_line(&mut self, line: usize) {
        let Some(unit) = self
            .height_index
            .as_ref()
            .and_then(|index| index.unit_at_line(line))
        else {
            return;
        };
        self.materialize_unit(unit);
    }

    /// Re-parses and re-lays out from the current buffer (revision-tagged).
    ///
    /// The app's selection reaches layout through
    /// `LayoutOptions.selection` (layout splits the spans), the
    /// configured tab width through `LayoutOptions.tab_width`, the
    /// collapsed `<details>` ids through
    /// `LayoutOptions.collapsed_details`, the configured
    /// `editor.image_mode` through `LayoutOptions.image_mode`
    /// (surrounding whitespace and ASCII case ignored, matching the
    /// config conventions: `"card"`/`"halfblock"`, anything else
    /// `Auto`), decoded block-image pixels through
    /// `LayoutOptions.images` (resolved against the freshly parsed
    /// document when a loader is wired and the mode is not `Card`),
    /// and the optional syntax highlighter through the layout cache
    /// (`LayoutCache::layout_cached`, keyed also on `syntax_epoch`).
    ///
    /// Source snapshot: the buffer text is cached in an
    /// `Arc<str>` keyed by buffer revision, so a refresh after a
    /// mere cursor move reuses the snapshot instead of cloning the
    /// whole buffer. Validity rests on the `TextBuffer` contract
    /// (`tide-buffer-api`): "increments on every successful edit",
    /// over a `Revision` of which `tide-types` says "Every
    /// successful edit produces a new revision" and which
    /// saturates rather than wrapping, so for the one buffer this
    /// app owns, an unchanged revision means no successful edit
    /// intervened and the text is unchanged. The trait does not
    /// spell that last step out, so the cache additionally
    /// requires `cached_source.len() == buffer.byte_len()` — a
    /// same-revision length change (including the saturating
    /// revision corner) still misses. Residual assumption: a
    /// conforming `TextBuffer` whose edits all bump the revision;
    /// a same-revision, same-length byte change by a
    /// non-conforming implementation would be served stale.
    ///
    /// After layout, the hit-test source index is rebuilt from
    /// the new model (one pass over its grapheme sources), so
    /// `view`/`ensure_cursor_visible` binary-search the model
    /// they actually query instead of scanning from line 0.
    pub(crate) fn refresh(&mut self) -> Result<(), AppError> {
        self.refresh_inner(false)
    }

    /// [`App::refresh`] with an explicit force-sync override
    /// (off-thread doc §3.2): `force_sync` skips the offload
    /// eligibility check entirely. The force variant runs at the
    /// §3.2 sites — construction builders, `open_file`,
    /// `handle_external_change`, and the resize arm — so those
    /// never show a stale frame.
    pub(crate) fn refresh_force_sync(&mut self) -> Result<(), AppError> {
        self.refresh_inner(true)
    }

    /// Refreshes iff the applied model is not current for the
    /// buffer (off-thread doc §3.2: model-reading operations must
    /// force-sync before reading `self.model`, or a stale model
    /// silently mis-resolves). Wired at the §3.2 model-reader sites:
    /// `move_visual`/`move_visual_lines`, `after_cursor_move` (the
    /// funnel for find-accept/repeat and outline jumps),
    /// MoveHome/MoveEnd, and document mouse press/drag.
    pub(crate) fn require_current_model(&mut self) -> Result<(), AppError> {
        if self.model.revision != self.buffer.revision() {
            self.refresh_force_sync()?;
        }
        Ok(())
    }

    /// Folds everything `history` applied since the last take
    /// (`History::take_last_applied`, `tide-history` slice 1a) into
    /// `pending_edit`, in current-buffer coordinates.
    ///
    /// Taking here — lazily, at refresh time — instead of capturing
    /// each `EditOutcome` at its edit site (the §3.1 sketch) is a
    /// deliberate deviation that the 1a accumulator makes sound:
    /// every history-mutating path (`insert_text`, paste,
    /// `delete_selection` incl. yank-cut, Backspace/Delete arms,
    /// task toggle, undo/redo) records into the accumulator and
    /// ends in `refresh`, so one take point captures exactly what
    /// per-site capture would, and a future edit path cannot forget
    /// to stash a span. Paths that mutate history without refreshing
    /// lose nothing either: transaction begin/commit and
    /// `mark_saved` change no bytes, and an empty undo/redo
    /// (`Ok(None)`) applies nothing and leaves the accumulator
    /// intact, so the span survives until the next refresh folds it.
    ///
    /// When a span is already stashed (not yet consumed — the sync
    /// path of `refresh_inner` takes the span in the same refresh
    /// that folds it, but the offload path submits and returns
    /// without adopting a document, so the stashed span stays put
    /// for the next refresh to union into, see there), the two hulls
    /// are unioned. `AppliedEdit` carries no per-step
    /// position, so the old hull cannot be transformed exactly the
    /// way `History` transforms it internally step by step; the
    /// union below is the conservative superset: each old-hull
    /// endpoint contributes both its unshifted offset (bytes before
    /// the new edits) and its `len_delta`-shifted offset (bytes
    /// after them), with the new hull included outright. Deltas
    /// add, so the result keeps 1a's guarantee relative to the
    /// buffer before the first stashed edit. Over-approximation is
    /// safe for the future dirty-window consumer (it re-derives
    /// block boundaries from the old `Document`); under-approximation
    /// would not be.
    fn fold_history_applied_edit(&mut self) {
        fn shifted_offset(offset: ByteOffset, len_delta: isize) -> ByteOffset {
            let shifted = isize::try_from(offset.get())
                .unwrap_or(isize::MAX)
                .saturating_add(len_delta);
            ByteOffset(usize::try_from(shifted).unwrap_or(0))
        }

        let Some(applied) = self.history.take_last_applied() else {
            return;
        };
        let folded = match self.pending_edit.take() {
            None => applied,
            Some(previous) => {
                let start = previous
                    .range
                    .start
                    .get()
                    .min(shifted_offset(previous.range.start, applied.len_delta).get())
                    .min(applied.range.start.get());
                let end = previous
                    .range
                    .end
                    .get()
                    .max(shifted_offset(previous.range.end, applied.len_delta).get())
                    .max(applied.range.end.get());
                AppliedEdit {
                    range: SourceRange::from_usize_pair(start, end),
                    len_delta: previous.len_delta.saturating_add(applied.len_delta),
                }
            }
        };
        self.pending_edit = Some(AppliedEdit {
            range: folded.range.clamped_to_len(self.buffer.byte_len()),
            len_delta: folded.len_delta,
        });
    }

    fn refresh_inner(&mut self, force_sync: bool) -> Result<(), AppError> {
        // Incremental reparse (slice 4, design §3.1/§5): fold the
        // applied edit hull now; the sync path below takes it in
        // this same refresh, before parsing. Adjacency is
        // load-bearing on that path: `len_delta` is relative to the
        // buffer at the previous consumption (and `self.document`
        // still carries that revision here), so a span carried
        // across a successful sync refresh would be stale against
        // the then-current document. The offload path is the one
        // exception: it submits and returns without adopting a
        // document, so the folded span stays stashed in
        // `self.pending_edit` (relative to the still-applied old
        // document) until a sync refresh takes it or an applied
        // render clears it. Consumption on the sync path is
        // unconditional — plain/image-preview parses below simply
        // discard the span, and a parse failure leaves the next
        // refresh with `None` (a whole parse), never a stale span.
        self.fold_history_applied_edit();
        let revision = self.buffer.revision();
        let source: Arc<str> = if self.cached_source_revision == Some(revision)
            && self.cached_source.len() == self.buffer.byte_len()
        {
            self.source_cache_hits = self.source_cache_hits.saturating_add(1);
            self.cached_source.clone()
        } else {
            self.source_cache_misses = self.source_cache_misses.saturating_add(1);
            let source: Arc<str> = Arc::from(self.buffer.text());
            self.cached_source = source.clone();
            self.cached_source_revision = Some(revision);
            source
        };
        self.cursor = snap_to_grapheme_boundary(&source, self.cursor);
        self.selection_anchor = self
            .selection_anchor
            .filter(|anchor| *anchor <= source.len())
            .map(|anchor| snap_to_grapheme_boundary(&source, anchor));
        // Opened-image Preview (docs/plans/svg-support.md §2.6): the
        // buffer document is replaced by a synthetic one-line image
        // document for the bound file, so the ordinary block-image
        // pipeline (parse → resolver resolve → layout slot) renders
        // it. Cursor/selection/find semantics are suspended: the
        // cursor is pinned to 0, the selection cleared, and find
        // matches are not carried into layout below. Source view
        // (`p` toggle off) is the plain-text view of the buffer
        // (SVG text; rasters carry an empty buffer).
        let image_preview = self.file_kind == FileKind::Image && self.image_preview;
        if image_preview {
            self.cursor = 0;
            self.selection_anchor = None;
        }
        let layout_source: Arc<str> = match (image_preview, self.path.as_deref()) {
            (true, Some(path)) => Arc::from(synthetic_image_source(path)),
            _ => source.clone(),
        };
        // Diff tabs bypass layout entirely (windowing, offload, hit
        // testing): a dedicated, sourceless model is built instead.
        if self.is_diff_tab() {
            return self.refresh_diff_view(&source);
        }
        // Keep the freshly parsed document in a local until its block
        // images are resolved, so the shared image resolver can
        // borrow it while mutating its cache.
        //
        // B08: code files get an empty document, not a Markdown
        // parse (over-limit Markdown files downgrade to `Code` at
        // load time and land here too). Their layout is `plain_text`
        // (driven by `source`
        // alone), and every Markdown-semantic consumer — outline
        // headings, `<details>` folding, task toggles, link
        // activation/copy, code-block copy actions — would otherwise misfire
        // on ordinary source text (`# comment`, `[x](y)` in a string,
        // fenced-looking lines). An empty block list neutralises all
        // of them at once; selection, find and cursor movement are
        // document-independent and keep working.
        // Image Source view is plain like Code (empty document, no
        // Markdown semantics over SVG text); Image Preview parses
        // the synthetic document above (its fingerprint differs from
        // the buffer source's, so the parse cache keeps them apart).
        let plain_text = self.file_kind == FileKind::Code
            || (self.file_kind == FileKind::Image && !image_preview);
        // Off-thread submission (doc §3.1/§3.2, slice 2): the
        // synchronous prologue above (snapshot, cursor/anchor snap,
        // plain/image-preview derivation) has already run, so edits
        // apply and snap immediately. When the §3.2 predicate holds,
        // submit the same snapshot/options the sync path would use
        // and return early, leaving the previous document/model in
        // place (the stale-but-coherent previous frame, §3.7);
        // `submit_render` writes the default status so Ln/Col track
        // the cursor during flight and deliberately does not call
        // `ensure_cursor_visible` (corrected on apply). The options
        // built here mirror the sync full path below (width/tab/
        // padding/plain/reveal/collapsed/selection/search/image
        // mode; `images` starts empty because the app has not
        // parsed yet — since §3.5 slice 3 `submit_render` clones
        // the shared image resolver onto the request and the
        // worker resolves pixels against its fresh parse, whole
        // document); the worker
        // lays out the full document, so search matches ride
        // unclipped. The stashed `pending_edit` span is left in
        // place (see the fold above): no document was adopted.
        if !force_sync
            && self.should_offload(revision, layout_source.len(), plain_text, image_preview)
        {
            let mut options = LayoutOptions::new(self.document_width());
            options.tab_width = self.config.editor.tab_width;
            options.plain_text = plain_text;
            options.plain_language = if options.plain_text {
                self.plain_syntax_hint()
            } else {
                None
            };
            self.set_document_padding(&mut options);
            options.native_images = self
                .image_resolver
                .as_ref()
                .is_some_and(|resolver| resolver.native_graphics());
            options.reveal_active_block = self.mode == EditorMode::Insert && !image_preview;
            options.collapsed_details = self.collapsed_details.clone();
            options.selection = if image_preview {
                None
            } else {
                self.selection()
            };
            let image_mode_value = self.config.editor.image_mode.trim();
            options.image_mode = if image_mode_value.eq_ignore_ascii_case("card") {
                LayoutImageMode::Card
            } else if image_mode_value.eq_ignore_ascii_case("halfblock") {
                LayoutImageMode::HalfBlock
            } else {
                LayoutImageMode::Auto
            };
            options.badge_resolver = Some(self.badges.resolver(self.config.editor.file_icons));
            options.badge_epoch = self.badges.epoch;
            options.color_scheme = self.color_scheme_for_layout();
            if !image_preview && let Some(find) = &self.find {
                options.search_matches = find.matches.clone();
                options.search_current = find
                    .current
                    .and_then(|index| find.matches.get(index))
                    .copied();
            }
            // Badge fetch enqueue (Phase B) shares this collection
            // point with the sync path: the still-applied previous
            // document/model drive the viewport scan, so offload
            // submissions enqueue exactly like sync refreshes.
            self.queue_visible_badges();
            self.submit_render(revision, layout_source, options);
            return Ok(());
        }
        let pending_edit = self.take_pending_edit();
        // Incremental reparse (slice 4, design §3.1a/§3.2/§5): the
        // fallback ladder is windowed attempt → whole parse.
        // Eligibility (§5 slice 4): a span was folded+taken above,
        // this is not plain-text (the branch above, which includes
        // the empty B08 document) and not image-preview (whose
        // `layout_source` is synthetic, not the buffer source the
        // span describes), the previous document is non-empty (no
        // prefix/suffix to splice against), and its revision is
        // the pre-edit one (`!= revision`: the previous refresh
        // consumed its own span and adopted its document, so an
        // equal revision means no edit since the last parse and
        // the span cannot describe a change from `self.document`).
        // No size gate (design Q9: always-on when a span exists;
        // the fallback is the net). `expand_dirty_window` returning
        // `None` (global triggers, unsafe boundaries, 50% cap) and
        // the parser returning `Ok(None)` both fall through to the
        // whole `parse_cached` below, whose errors propagate
        // exactly as before.
        //
        // `collapsed_details` (design §3.3): the splice and its
        // remap live in the parser layer (slice 3), which discards
        // `SpliceInfo::details_remap`. That is sound v1 because the
        // §3.1a trigger declines every window containing a
        // `<details>` tag, so a successful splice has no window
        // `Open` blocks and Δ = 0 — the remap is the identity and
        // the collapsed set carries over unchanged. No remap
        // plumbing is invented here; relaxing the trigger
        // (slice 5) would need splice-in-App to surface a
        // non-identity remap.
        //
        // Height index (§7 contract with 2c): the spliced document
        // simply flows into the existing build below, which reuses
        // the candidate index only when
        // `HeightIndex::matches(parsed.revision, …)` — false after
        // any edit, windowed or not — and otherwise rebuilds from
        // `parsed` whole. `SpliceInfo::first_changed_block` never
        // reaches the app (the parser discards it with the remap),
        // so §7(a)'s "rebuild-from-there is acceptable v1" is
        // honoured in its degenerate whole-rebuild form; the
        // splice contract's element-identical prefix is what would
        // make a future incremental index splice sound.
        let parsed = if plain_text {
            Document::new(self.buffer.revision())
        } else {
            let windowed = match pending_edit {
                Some(applied)
                    if !image_preview
                        && !self.document.blocks.is_empty()
                        && self.document.revision != revision =>
                {
                    let span = applied_edit_to_span(applied);
                    expand_dirty_window(&self.document, &layout_source, span)
                        .map(|window| (window, span.len_delta))
                }
                _ => None,
            };
            match windowed {
                Some((window, len_delta)) => {
                    let req = WindowedParseRequest {
                        source: &layout_source,
                        revision,
                        window,
                        previous: &self.document,
                        len_delta,
                    };
                    match self.parser.parse_cached_windowed(req)? {
                        Some(document) => document,
                        None => self.parser.parse_cached(&layout_source, revision)?,
                    }
                }
                None => {
                    // Same revision and the very same source allocation
                    // the current document was parsed from (a cursor
                    // move or scroll): reuse it as is. This skips the
                    // cache's source hash and document clone, and keeps
                    // the document's allocation, which the height
                    // index's alignment memo is keyed on.
                    let reusable = !image_preview
                        && self.document.revision == revision
                        && self.document_source.as_ref().is_some_and(|src| {
                            Arc::ptr_eq(src, &layout_source) || **src == *layout_source
                        });
                    if reusable {
                        std::mem::replace(&mut self.document, Document::new(revision))
                    } else {
                        self.parser.parse_cached(&layout_source, revision)?
                    }
                }
            }
        };
        // Past 512 KiB syntect costs seconds on the UI thread (about 2.9 s
        // at 1.2 MB): show plain text instead of freezing.
        let async_hint = if plain_text && self.highlight_async {
            self.plain_syntax_hint()
        } else {
            None
        };
        let precomputed = if plain_text
            && self.highlight_async
            && (crate::highlight::ASYNC_MIN_BYTES..=SYNTAX_MAX_BYTES).contains(&layout_source.len())
        {
            self.async_highlighter(&layout_source, async_hint.as_deref())
        } else {
            None
        };
        let highlighter: Option<&dyn SyntaxHighlighter> = if layout_source.len() > SYNTAX_MAX_BYTES
        {
            None
        } else if let Some(ready) = &precomputed {
            Some(ready.as_ref())
        } else if plain_text
            && self.highlight_async
            && layout_source.len() >= crate::highlight::ASYNC_MIN_BYTES
        {
            // Plain text until the worker answers.
            None
        } else {
            self.syntax.as_deref()
        };
        let mut options = LayoutOptions::new(self.document_width());
        options.tab_width = self.config.editor.tab_width;
        // File kind chooses the layout shape: code files render as
        // plain source lines (line-number gutter, hard wrap, no
        // Markdown structure), Markdown files keep the rich renderer.
        options.plain_text = plain_text;
        // The plain-mode syntax hint is the bound path's extension,
        // lowercased (`script.SH` and `script.sh` both ask for `sh`);
        // an extensionless path has no hint and gets the highlighter's
        // plain fallback. Markdown mode never uses the hint.
        options.plain_language = if options.plain_text {
            self.plain_syntax_hint()
        } else {
            None
        };
        self.set_document_padding(&mut options);
        options.native_images = self
            .image_resolver
            .as_ref()
            .is_some_and(|resolver| resolver.native_graphics());
        // Hybrid reveal follows the mode: Insert reveals the active
        // block's source, Normal renders every block. Preview never
        // reveals (its synthetic source must stay an image slot).
        options.reveal_active_block = self.mode == EditorMode::Insert && !image_preview;
        options.collapsed_details = self.collapsed_details.clone();
        options.selection = if image_preview {
            None
        } else {
            self.selection()
        };
        let image_mode_value = self.config.editor.image_mode.trim();
        options.image_mode = if image_mode_value.eq_ignore_ascii_case("card") {
            LayoutImageMode::Card
        } else if image_mode_value.eq_ignore_ascii_case("halfblock") {
            LayoutImageMode::HalfBlock
        } else {
            LayoutImageMode::Auto
        };
        // Badge resolver snapshot (badges module): endpoint/specs/
        // epoch from app-owned state, `file_icons` from the live
        // config. Set before the height-index candidate below is
        // built against these options (its key carries the epoch).
        options.badge_resolver = Some(self.badges.resolver(self.config.editor.file_icons));
        options.badge_epoch = self.badges.epoch;
        options.color_scheme = self.color_scheme_for_layout();
        // Windowed-layout activation (slice 2, §2.4/§6): active only
        // when the estimated total exceeds 512 lines *and* 8× the
        // body height; below that the full path below is
        // byte-identical to the pre-windowing behaviour (including
        // the `LayoutCache`). The candidate index is built/reused
        // against `options` before search matches/images are
        // resolved — neither participates in the height key — and
        // discarded when the document stays under the threshold.
        // Slice 4 (§3.9): plain-text mode (code files and over-limit
        // Markdown downgraded to plain, plus the plain source view
        // of an image file) windows by source row under the same
        // activation threshold and hull policy as Markdown. Only
        // image *preview* stays unwindowed (a synthetic one-line
        // document; previews are tiny).
        let pending_unit = self.pending_mandate.take();
        let cursor_priority = self.cursor_priority;
        self.cursor_priority = false;
        let mut windowed: Option<(HeightIndex, Range<usize>)> = None;
        let mut hull_blocks: Range<usize> = 0..0;
        // Source byte range of the materialized hull, for find
        // clipping (§3.4): block-derived in Markdown mode, row-derived
        // in plain mode (whose document has no blocks).
        let mut hull_bytes: Range<usize> = 0..0;
        if !image_preview {
            let candidate = match self.height_index.take() {
                Some(index) if index.matches(parsed.revision, &options) => index,
                _ => HeightIndex::build(&parsed, &layout_source, &options, &|_| None),
            };
            let rows = self.body_rows();
            let total = candidate.total_lines();
            if total > 512 && total > 8 * rows {
                self.scroll_line = self.scroll_line.min(self.max_scroll_for(total));
                let cursor_unit = cursor_unit_for(&candidate, &parsed, self.cursor);
                let hull = windowed_hull(
                    &candidate,
                    self.scroll_line,
                    rows,
                    cursor_unit,
                    pending_unit,
                    cursor_priority,
                );
                if plain_text {
                    // Plain rows have no blocks: image resolution
                    // over the (empty) document resolves nothing, and
                    // the hull's byte range comes from its first and
                    // last plain rows.
                    hull_bytes = if hull.end > hull.start {
                        let start = candidate
                            .unit_byte_range(hull.start)
                            .map_or(0, |range| range.start);
                        let end = candidate
                            .unit_byte_range(hull.end - 1)
                            .map_or(layout_source.len(), |range| range.end);
                        start..end
                    } else {
                        let at = candidate
                            .unit_byte_range(hull.start)
                            .map_or(layout_source.len(), |range| range.start);
                        at..at
                    };
                } else {
                    let start_block = candidate
                        .unit_block_range(hull.start.min(candidate.unit_count()))
                        .map_or(parsed.blocks.len(), |range| range.start);
                    let end_block = if hull.end > hull.start {
                        candidate
                            .unit_block_range(hull.end - 1)
                            .map_or(start_block, |range| range.end)
                    } else {
                        start_block
                    };
                    hull_blocks = start_block..end_block;
                    let (byte_start, byte_end) = hull_byte_range(&parsed, &hull_blocks);
                    hull_bytes = byte_start..byte_end;
                }
                windowed = Some((candidate, hull));
            } else {
                self.materialized_units = 0..0;
                self.prev_cursor_unit = None;
            }
        } else {
            self.height_index = None;
            self.materialized_units = 0..0;
            self.prev_cursor_unit = None;
        }
        if !image_preview && let Some(find) = &self.find {
            if windowed.is_some() {
                // Slice 3 (§3.4): pass only matches overlapping the
                // materialized hull's source range. The find state
                // itself keeps every match (buffer-wide), so n/N
                // and accept behave exactly as before.
                let (byte_start, byte_end) = (hull_bytes.start, hull_bytes.end);
                let overlaps = |range: &tide_types::SourceRange| {
                    range.start.get() < byte_end && range.end.get() > byte_start
                };
                options.search_matches = find
                    .matches
                    .iter()
                    .copied()
                    .filter(|range| overlaps(range))
                    .collect();
                options.search_current = find
                    .current
                    .and_then(|index| find.matches.get(index))
                    .copied()
                    .filter(|range| overlaps(range));
            } else {
                options.search_matches = find.matches.clone();
                options.search_current = find
                    .current
                    .and_then(|index| find.matches.get(index))
                    .copied();
            }
        }
        options.images = if options.image_mode != LayoutImageMode::Card {
            // Slice 3 (§3.7 — windowed-layout slice 3, unrelated
            // to off-thread slice 3): while windowed, decode
            // only the destinations of materialized units;
            // off-window sole images slot as cards until
            // scrolled in. Resolution itself lives in the
            // shared `ImageResolver` (off-thread §3.5 slice 3),
            // the same instance the render worker uses.
            let blocks = if windowed.is_some() {
                hull_blocks.clone()
            } else {
                0..parsed.blocks.len()
            };
            match &self.image_resolver {
                Some(resolver) => resolver.resolve(
                    &parsed,
                    blocks,
                    self.path.as_deref(),
                    u32::try_from(options.width).unwrap_or(u32::MAX),
                ),
                None => HashMap::new(),
            }
        } else {
            HashMap::new()
        };
        self.document = parsed;
        self.document_source = (!plain_text && !image_preview).then(|| layout_source.clone());
        if let Some((mut index, hull)) = windowed {
            // Windowed path (§2.4 steps 6-7): layout the hull only,
            // bypassing the whole-model `LayoutCache`. The anchor
            // (unit containing `scroll_line`) is recorded before
            // refinement so estimate corrections above it can shift
            // the scroll position and keep the view still (§4.2).
            let anchor_unit = index.unit_at_line(self.scroll_line);
            let cursor_unit_now = cursor_unit_for(&index, &self.document, self.cursor);
            let mut model = layout_window(
                &self.document,
                &layout_source,
                Some(self.cursor),
                options.clone(),
                highlighter,
                &index,
                hull.clone(),
            );
            // Refine the units whose recorded height can differ
            // from the estimate: inexact (image) units, the
            // reveal-affected cursor unit, its predecessor from
            // the last refresh (whose revealed height must revert
            // to rendered form), and any forced pending unit.
            // `refine` takes a *content* count; the window's
            // measured advance includes the unit's effective
            // separator, so subtract the index's base separator —
            // the prefix advance (`separator + content`) then
            // equals the measured advance even where reveal
            // changed the effective separator.
            //
            // Plain rows (slice 4) never refine: their heights are
            // exact by construction (hard-wrap simulation, no reveal
            // form, syntax styles do not affect widths), so measuring
            // a single row could only re-derive the recorded count —
            // at the cost of re-highlighting the whole source per
            // measured row in `layout_window`.
            let plain = index.key().plain_text;
            let mut anchor_delta: i64 = 0;
            for unit in hull.clone() {
                let should_refine = !plain
                    && (!index.is_exact(unit).unwrap_or(true)
                        || Some(unit) == cursor_unit_now
                        || Some(unit) == self.prev_cursor_unit
                        || Some(unit) == pending_unit);
                if !should_refine {
                    continue;
                }
                let measured = layout_window(
                    &self.document,
                    &layout_source,
                    Some(self.cursor),
                    options.clone(),
                    highlighter,
                    &index,
                    unit..unit + 1,
                );
                let base_separator = index
                    .unit_height(unit)
                    .map(|height| usize::try_from(height.separator()).unwrap_or(0))
                    .unwrap_or(0);
                let content = measured.lines.len().saturating_sub(base_separator);
                let delta = index.refine(unit, content);
                if anchor_unit.is_some_and(|anchor| unit < anchor) {
                    anchor_delta = anchor_delta.saturating_add(delta);
                }
            }
            if anchor_delta != 0 {
                let adjusted = i64::try_from(self.scroll_line)
                    .unwrap_or(i64::MAX)
                    .saturating_add(anchor_delta);
                self.scroll_line = usize::try_from(adjusted.max(0)).unwrap_or(0);
            }
            let total = index.total_lines();
            model.virtual_line_count = total;
            self.scroll_line = self.scroll_line.min(self.max_scroll_for(total));
            self.model = model;
            self.materialized_units = hull;
            self.prev_cursor_unit = cursor_unit_now;
            self.height_index = Some(index);
            if cursor_priority {
                // Cursor-priority refreshes (moves/edits) must end
                // with the cursor visible (§2.4 step 5's second
                // pass, folded in here): the cursor unit was forced
                // into the hull, so this only adjusts `scroll_line`.
                self.ensure_cursor_visible();
            }
        } else {
            self.height_index = None;
            self.materialized_units = 0..0;
            self.prev_cursor_unit = None;
            self.model = self.layout_cache.layout_cached(
                &self.document,
                &layout_source,
                Some(self.cursor),
                options,
                highlighter,
                self.syntax_epoch,
            );
        }
        // Rebuild the hit-test index from the model just assigned,
        // keeping the (model, index) pair consistent: both are
        // only ever replaced here, together.
        let source_index = tide_hit_test::SourceIndex::build(&self.model);
        self.source_index = Some(source_index);
        // This synchronous adoption supersedes any render still in
        // flight (a force-sync site, a lag-budget breach, or a
        // just-disabled offload): drop the pending render and the
        // unsent outbox entry so the worker's late result finds no
        // pending render and is dropped as stale (§3.3), instead of
        // landing a second, identical swap.
        self.pending_render = None;
        self.render_outbox = None;
        // Badge fetch enqueue (Phase B): scan the just-adopted
        // document/model for dynamic badges near the viewport.
        self.queue_visible_badges();
        self.status = self.default_status();
        Ok(())
    }

    /// Whether a `refresh` at `revision` over a source of
    /// `source_len` bytes may offload parse/layout (off-thread doc
    /// §3.2 — the exhaustive v1 predicate; ALL must hold):
    ///
    /// - offload enabled ([`App::with_render_offload`], default off;
    ///   the production composition root opts in);
    /// - `source_len >= OFF_THREAD_MIN_SOURCE_BYTES` (4 MiB, doc
    ///   Q1 as ruled 2026-12-13);
    /// - not plain-text and not image-preview mode;
    /// - `revision != model.revision` (an edit happened;
    ///   cursor/selection/search/width-only changes stay
    ///   synchronous, §3.4);
    /// - (image gate removed, §3.5 slice 3: block images resolve
    ///   worker-side through the shared resolver riding the
    ///   request, so loader presence and `image_mode` —
    ///   Auto/HalfBlock/Card alike — no longer force sync; the
    ///   plain-text and image-preview terms above REMAIN);
    /// - no lag-budget breach (§3.6): a pending render older than
    ///   [`RENDER_LAG_BUDGET`] force-syncs instead of resubmitting.
    ///
    /// The §3.2 force-sync *call sites* (construction builders,
    /// `open_file`, `handle_external_change`, resize, and the
    /// model-reading operations behind `require_current_model`)
    /// bypass this predicate via `refresh_force_sync` /
    /// `require_current_model` and never submit.
    pub(crate) fn should_offload(
        &self,
        revision: Revision,
        source_len: usize,
        plain_text: bool,
        image_preview: bool,
    ) -> bool {
        if !self.render_offload_enabled
            || source_len < OFF_THREAD_MIN_SOURCE_BYTES
            || plain_text
            || image_preview
            || revision == self.model.revision
        {
            return false;
        }
        // §3.5 slice 3: no image gate — `submit_render` clones the
        // shared `Arc<ImageResolver>` onto the request and the
        // worker resolves pixels against its fresh parse (same
        // loader+cache instance; `None` resolver = no-loader sync
        // parity, all cards).
        // §3.6 lag budget.
        if let Some(pending) = &self.pending_render
            && pending.submitted_at.elapsed() > RENDER_LAG_BUDGET
        {
            return false;
        }
        true
    }

    /// Mints a render request, replacing any unsent outbox entry
    /// and any in-flight pending render (depth 1; doc §3.1).
    /// Writes the default status so Ln/Col track the cursor during
    /// flight, and records it as the submitted status for the
    /// §3.3 preservation rule. Does not touch the applied
    /// document/model (the stale frame stays drawn) and does not
    /// call `ensure_cursor_visible` (corrected on apply).
    ///
    /// Since §3.5 slice 3 `options` rides untouched (no image
    /// clearing): production `refresh` submits an empty `images`
    /// map (it has not parsed yet) plus a clone of the shared
    /// image resolver on the request, and the worker fills the
    /// map from its fresh parse. Production `refresh` calls this
    /// on the eligible path (`should_offload`); tests call it
    /// directly.
    pub(crate) fn submit_render(
        &mut self,
        revision: Revision,
        source: Arc<str>,
        options: LayoutOptions,
    ) {
        let request_id = self.next_render_id;
        self.next_render_id = if self.next_render_id == u64::MAX {
            1
        } else {
            self.next_render_id.saturating_add(1)
        };
        self.status = self.default_status();
        let submitted_status = self.status.clone();
        self.pending_render = Some(PendingRender {
            request_id,
            revision,
            width: options.width,
            syntax_epoch: self.syntax_epoch,
            badge_epoch: self.badges.epoch,
            submitted_at: std::time::Instant::now(),
            submitted_status,
        });
        self.render_outbox = Some(RenderRequest {
            request_id,
            revision,
            source,
            cursor: Some(self.cursor),
            options,
            image_resolver: self.image_resolver.clone(),
            syntax_epoch: self.syntax_epoch,
            bound_path: self.path.clone(),
            scroll_line: self.scroll_line,
            body_rows: self.body_rows(),
        });
        self.render_stats.submitted = self.render_stats.submitted.saturating_add(1);
    }

    /// Takes the queued render request for the owner (CLI) pump to
    /// forward to its worker (depth-1 outbox take; doc §2.3).
    /// Empty (`None`) when nothing was submitted (or a synchronous
    /// adoption already superseded it).
    /// Taking the request does not clear the pending render: the
    /// id/revision pair stays pending until [`App::apply_render_result`]
    /// accepts or drops its result.
    pub fn drain_render_request(&mut self) -> Option<RenderRequest> {
        self.render_outbox.take()
    }

    /// Applies one completed render (worker → app; doc §3.3).
    /// Returns whether the result changed the frame (accepted, or
    /// the `Err` synchronous fallback ran) — the CLI arms its
    /// redraw gate iff true.
    ///
    /// Stale-drop (`Ok(false)`, no state or status change) when:
    /// no render is pending (nothing submitted, or a synchronous
    /// adoption already superseded it); the request id does not
    /// match the pending one;
    /// the result revision is not the pending/buffer revision
    /// (superseded); or width/syntax epoch moved during flight
    /// (resize/config). On `Err(msg)`: clears the pending render,
    /// sync-refreshes (propagating its error if it also fails),
    /// then sets `"render failed, recomputed: {msg}"` *after* the
    /// sync refresh (fact 7 ordering). On `Ok`: swaps document,
    /// model, source index and height index together, clears the
    /// pending render and the stashed `pending_edit` span (the
    /// adopted document already reflects it), ensures cursor
    /// visibility against the new
    /// model, and resets the status to the default only when the
    /// caller left the submitted status untouched — a transient
    /// status set meanwhile is preserved.
    /// Recovers when the off-thread render worker disappears while
    /// a submitted request was in flight (its result channel
    /// disconnected before the request answered): the drained
    /// request is lost and would otherwise leave the stale frame and
    /// `pending_render` wedged (only a later edit would resubmit, and
    /// continuous typing keeps resetting the lag budget). Clears the
    /// pending render and recomputes synchronously. Returns `false`
    /// when nothing was lost (no pending render, or the request is
    /// still sitting unsent in the outbox for a respawned worker).
    pub fn recover_lost_render(&mut self) -> Result<bool, AppError> {
        if self.pending_render.is_none() || self.render_outbox.is_some() {
            return Ok(false);
        }
        self.pending_render = None;
        self.render_stats.forced_sync = self.render_stats.forced_sync.saturating_add(1);
        self.refresh_force_sync()?;
        Ok(true)
    }

    pub fn apply_render_result(&mut self, result: RenderResult) -> Result<bool, AppError> {
        let Some(pending) = self.pending_render.clone() else {
            self.render_stats.dropped_stale = self.render_stats.dropped_stale.saturating_add(1);
            return Ok(false);
        };
        let current_width = self.document_width();
        if result.request_id != pending.request_id
            || result.revision != pending.revision
            || result.revision != self.buffer.revision()
            || pending.width != current_width
            || pending.syntax_epoch != self.syntax_epoch
            || pending.badge_epoch != self.badges.epoch
        {
            self.render_stats.dropped_stale = self.render_stats.dropped_stale.saturating_add(1);
            return Ok(false);
        }
        match result.result {
            Err(message) => {
                self.pending_render = None;
                self.render_stats.forced_sync = self.render_stats.forced_sync.saturating_add(1);
                self.refresh_force_sync()?;
                self.status = format!("render failed, recomputed: {message}");
                Ok(true)
            }
            Ok(outcome) => {
                self.document = outcome.document;
                self.document_source = None;
                self.model = outcome.model;
                self.source_index = Some(outcome.source_index);
                self.height_index = outcome.height_index;
                if self.height_index.is_none() {
                    // Full-layout outcome: mirror the sync full path.
                    self.materialized_units = 0..0;
                    self.prev_cursor_unit = None;
                }
                // The adopted document now carries the submitted
                // revision, so the edit span the offload path left
                // stashed (relative to the superseded document) is
                // stale against it: drop it, exactly as a sync
                // adoption consumes it. Without this the next
                // edit's fold would union a span describing a
                // change the document already reflects.
                self.pending_edit = None;
                self.pending_render = None;
                self.ensure_cursor_visible();
                // §3.3 status preservation (fact 7): only a status
                // nobody touched since submission resets to the
                // default; a transient message wins.
                if self.status == pending.submitted_status {
                    self.status = self.default_status();
                }
                self.render_stats.applied = self.render_stats.applied.saturating_add(1);
                Ok(true)
            }
        }
    }

    pub(crate) fn default_status(&self) -> String {
        let (line, col) = self.cursor_line_col();
        let name = self
            .path
            .as_deref()
            .map(|p| p.display().to_string())
            .or_else(|| self.virtual_title.clone())
            .unwrap_or_else(|| "[No Name]".to_owned());
        let modified = if self.is_modified() { " [+]" } else { "" };
        // Persistent hint for an over-limit Markdown file opened in
        // plain mode: because it lives in the default status, it
        // shows at open/new and survives every `refresh` (including
        // the builder chain after `with_config`), unlike transient
        // status messages.
        let plain_hint = if self.over_markdown_limit {
            format!(
                "  [plain: Markdown exceeds {}-byte limit]",
                self.config.editor.max_markdown_bytes
            )
        } else {
            String::new()
        };
        // Persistent hint for an opened image file, mirroring the
        // over-limit hint above: it names the `p` toggle (the only
        // way out of Preview, and back) in both views, and calls out
        // `.svgz` source as decompressed-on-open — it is preview
        // only in the sense that saving it back would rewrite the
        // gzip file as plain XML, which `save` refuses (see `edit`).
        let image_hint = if self.file_kind == FileKind::Image {
            let view = if self.image_preview {
                "preview"
            } else {
                "source"
            };
            let compressed = self
                .path
                .as_deref()
                .and_then(Path::extension)
                .is_some_and(|ext| ext.eq_ignore_ascii_case("svgz"));
            let compressed = if compressed {
                " — compressed, preview only"
            } else {
                ""
            };
            format!("  [image {view}: p: toggle preview/source{compressed}]")
        } else {
            String::new()
        };
        // The mode word (plan §1 step 4) so users can see why a block
        // renders raw (Insert reveals the cursor block's source).
        let mode = match self.mode {
            EditorMode::Normal => "NORMAL",
            EditorMode::Insert => "INSERT",
        };
        let badge_hint = self.badge_hint_suffix();
        format!(
            "{name}{modified}  Ln {line}, Col {col}  {mode}{plain_hint}{image_hint}{badge_hint}"
        )
    }

    /// The cached source snapshot when it is still current for
    /// the buffer (same revision and same byte length; see the
    /// validity contract in `refresh`), else `None`. Read-through
    /// only: using it does not count as a cache hit in
    /// `source_cache_stats`, which counts `refresh` consultations.
    pub(crate) fn cached_source_if_current(&self) -> Option<&str> {
        if self.cached_source_revision == Some(self.buffer.revision())
            && self.cached_source.len() == self.buffer.byte_len()
        {
            Some(&self.cached_source)
        } else {
            None
        }
    }

    /// 1-based `(Ln, Col)` of the cursor under the status-line
    /// semantics this has always had: `Ln` is one plus the number
    /// of `'\n'` bytes strictly before the cursor, `Col` is one
    /// plus the grapheme count from the last such `'\n'` (or the
    /// start of the text) to the cursor. A cursor on a `'\n'` (or
    /// on the `'\n'` of a CRLF) still belongs to the line it
    /// terminates; a cursor at EOF after a trailing newline is on
    /// the final empty line; a mid-char cursor (only reachable by
    /// bypassing `refresh`'s snap) floors to its char boundary —
    /// the former code sliced `&text[..cursor]` and would have
    /// panicked there.
    ///
    /// The line *number* comes from a binary search over the
    /// buffer's line index ([`editor_line_and_start`]) instead of
    /// counting `'\n'` from byte 0 on every status render: the
    /// production buffer (`CropBuffer`) answers `line_range` from
    /// the rope's line metric, so this is O(log lines) rope seeks
    /// and never clones or scans the whole text. (A `TextBuffer`
    /// using the trait's default `line_range` pays a snapshot per
    /// probe instead — the trait contract already expects line
    /// index implementations to override it, as `CropBuffer`
    /// does.) The column still counts graphemes from the line
    /// start to the cursor — inherent to the value, bounded by
    /// the current line's length (a single-line document keeps
    /// the old O(n) column cost, with no worse constant) — over
    /// the cached snapshot slice when it is current (no copy),
    /// else over just that line-prefix slice of the buffer.
    pub(crate) fn cursor_line_col(&self) -> (usize, usize) {
        let len = self.buffer.byte_len();
        let clamped = self.cursor.min(len);
        if let Some(cached) = self.cached_source_if_current() {
            let mut byte = clamped;
            while byte > 0 && !cached.is_char_boundary(byte) {
                byte -= 1;
            }
            let (line, line_start) = editor_line_and_start(&self.buffer, byte);
            let col = tide_text::grapheme_count(&cached[line_start..byte]) + 1;
            return (line + 1, col);
        }
        // No current snapshot: snap via the buffer's char-boundary
        // probe and slice only the cursor's line prefix — never a
        // full-buffer `text()` clone.
        let byte = self
            .buffer
            .slice_around(ByteOffset(clamped), 0)
            .start
            .get()
            .min(len);
        let (line, line_start) = editor_line_and_start(&self.buffer, byte);
        let prefix = self
            .buffer
            .slice(SourceRange {
                start: ByteOffset(line_start),
                end: ByteOffset(byte),
            })
            .unwrap_or_default();
        (line + 1, tide_text::grapheme_count(&prefix) + 1)
    }
}

/// Field-for-field conversion of a folded [`AppliedEdit`] hull to
/// the window-expansion [`EditSpan`] (both carry a post-edit
/// `SourceRange` plus a net `len_delta`; `tide-app` is the crate
/// that depends on both `tide-history` and `tide-markdown-api`, so
/// no new dependency edge is introduced).
fn applied_edit_to_span(applied: AppliedEdit) -> EditSpan {
    EditSpan::new(applied.range, applied.len_delta)
}

/// Unit containing source byte `cursor`, for the cursor mandate
/// (§2.4): the index's byte lookup first, then — for bytes in the
/// gaps between blocks (blank separator lines, EOF) — the unit of
/// the first block ending after the cursor, else the last block's
/// unit. `None` only for a block-less document.
fn cursor_unit_for(index: &HeightIndex, document: &Document, cursor: usize) -> Option<usize> {
    if index.key().plain_text {
        // Plain unit_at_byte covers every in-source byte including
        // EOF (last row); a past-end byte (defensive only — refresh
        // snaps the cursor into range first) falls back to the
        // last row, mirroring the markdown last-block fallback.
        return index
            .unit_at_byte(document, cursor)
            .or_else(|| index.unit_count().checked_sub(1));
    }
    if let Some(unit) = index.unit_at_byte(document, cursor) {
        return Some(unit);
    }
    let block_index = document
        .blocks
        .iter()
        .position(|block| block.source.end.get() > cursor)
        .or_else(|| document.blocks.len().checked_sub(1))?;
    index.unit_for_block(block_index)
}

/// Source byte range covered by `blocks` (first block's start to
/// last block's end); `(0, 0)` for an empty range. Used to clip
/// find matches to the materialized hull (§3.4).
fn hull_byte_range(document: &Document, blocks: &Range<usize>) -> (usize, usize) {
    let (Some(first), Some(last)) = (
        document.blocks.get(blocks.start),
        blocks
            .end
            .checked_sub(1)
            .and_then(|index| document.blocks.get(index)),
    ) else {
        return (0, 0);
    };
    (first.source.start.get(), last.source.end.get())
}

/// The materialization hull for one windowed refresh (§2.4 steps
/// 3–5): the contiguous unit range covering the visible window
/// with a one-screen margin on each side, the cursor unit, and any
/// pending mandated unit (slice 3 targeted movement).
///
/// Estimated hull lines are capped at `6 * body_rows + 200`: under
/// the cap the mandated hull is taken whole (a single unit taller
/// than the cap is always taken whole — units are atomic). Over
/// the cap, priority goes to the forced unit when there is one (a
/// pending mandate, or the cursor on a cursor-priority refresh —
/// moves/edits, whose `ensure_cursor_visible` second pass is then
/// guaranteed to fit), else to the visible window (wheel scrolling
/// away from the cursor). The chosen core expands outward one unit
/// at a time while the estimate stays within the cap.
fn windowed_hull(
    index: &HeightIndex,
    scroll_line: usize,
    rows: usize,
    cursor_unit: Option<usize>,
    pending_unit: Option<usize>,
    cursor_priority: bool,
) -> Range<usize> {
    let count = index.unit_count();
    if count == 0 {
        return 0..0;
    }
    let cap = 6 * rows + 200;
    let estimate = |range: &Range<usize>| -> usize {
        let start = index
            .start_line_of_unit(range.start.min(count))
            .unwrap_or(0);
        let end = index
            .start_line_of_unit(range.end.min(count))
            .unwrap_or_else(|| index.total_lines());
        end.saturating_sub(start)
    };
    // Visible window ± one screen of margin (§2.4 step 3).
    let visible = index.range_for_lines(
        scroll_line.saturating_sub(rows),
        scroll_line.saturating_add(rows).saturating_add(rows),
    );
    let mut hull = visible.clone();
    if let Some(unit) = cursor_unit {
        hull.start = hull.start.min(unit);
        hull.end = hull.end.max(unit + 1);
    }
    if let Some(unit) = pending_unit {
        hull.start = hull.start.min(unit);
        hull.end = hull.end.max(unit + 1);
    }
    hull.start = hull.start.min(count);
    hull.end = hull.end.min(count).max(hull.start);
    if estimate(&hull) <= cap {
        return hull;
    }
    let forced = pending_unit.or_else(|| cursor_priority.then_some(cursor_unit).flatten());
    let mut core = match forced {
        // Cursor-priority over-cap: the core is the cursor unit's
        // own ±rows line neighbourhood, taken whole even when it
        // exceeds the cap. `ensure_cursor_visible` can only move
        // the window to within `rows` lines of the cursor line, so
        // this neighbourhood always contains the post-adjust
        // visible window. Taking the cursor unit alone would let
        // cap expansion stop above a giant unit intersecting that
        // window (units are atomic; refusing to exceed the cap
        // strands those visible lines outside the slice, and the
        // second pass would repeat forever — found by
        // `tests_fuzz`). Unioning with the *old* visible window
        // instead would materialize the whole gap on far jumps.
        Some(unit) if pending_unit.is_none() => {
            let unit = unit.min(count - 1);
            let unit_start = index.start_line_of_unit(unit).unwrap_or(0);
            let unit_end = index
                .start_line_of_unit(unit + 1)
                .unwrap_or_else(|| index.total_lines());
            let neighbourhood = index.range_for_lines(
                unit_start.saturating_sub(rows),
                unit_end.saturating_add(rows),
            );
            neighbourhood.start.min(unit)..neighbourhood.end.max(unit + 1)
        }
        Some(unit) => unit.min(count - 1)..(unit.min(count - 1) + 1),
        None => visible,
    };
    core.start = core.start.min(count);
    core.end = core.end.min(count).max(core.start);
    // Expand outward (alternating sides) while within the cap. A
    // core already over the cap (one tall unit) is taken whole.
    loop {
        let mut expanded = false;
        if core.start > 0 {
            let candidate = (core.start - 1)..core.end;
            if estimate(&candidate) <= cap {
                core.start -= 1;
                expanded = true;
            }
        }
        if core.end < count {
            let candidate = core.start..(core.end + 1);
            if estimate(&candidate) <= cap {
                core.end += 1;
                expanded = true;
            }
        }
        if !expanded {
            break;
        }
    }
    core
}

/// The synthetic one-line document laid out for an opened image
/// file in Preview (see `refresh`): `![<file name>](<absolute
/// path>)`, with the angle-bracket destination form when the path
/// contains a space or parenthesis (where the bare form would end
/// the destination early). Brackets in the file name are dropped
/// from the alt text so they cannot close it early; a path with an
/// unbalanced `)` inside angle brackets is a parser limitation
/// this app does not try to escape around.
fn synthetic_image_source(path: &Path) -> String {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::fs::canonicalize(path).unwrap_or_else(|_| {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(path)
        })
    };
    let alt: String = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "image".to_owned())
        .chars()
        .filter(|c| *c != '[' && *c != ']')
        .collect();
    let alt = if alt.is_empty() {
        "image".to_owned()
    } else {
        alt
    };
    let destination = absolute.display().to_string();
    if destination
        .chars()
        .any(|c| c.is_whitespace() || c == '(' || c == ')')
    {
        format!("![{alt}](<{destination}>)")
    } else {
        format!("![{alt}]({destination})")
    }
}

/// Truncates `text` to at most `max_width` display cells, ending
/// with `…` when anything was dropped (the ellipsis takes the last
/// cell). A zero budget yields an empty string; a budget of 1 yields
/// just the ellipsis when truncation is needed.
fn truncate_to_display_width(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if tide_text::display_width(text) <= max_width {
        return text.to_owned();
    }
    let budget = max_width.saturating_sub(1);
    let mut out = String::new();
    let mut width = 0usize;
    for ch in text.chars() {
        let w = tide_text::display_width(&ch.to_string());
        if width + w > budget {
            break;
        }
        width += w;
        out.push(ch);
    }
    out.push('…');
    out
}

/// Theme style name for a file's explorer icon, by extension
/// (case-insensitive) — the `icon_*` tokens of
/// `tide_theme::style_name`. Git dotfiles (`.gitignore` and kin,
/// which have no extension) fall through to `icon_git` once the
/// extension rules miss.
pub(crate) fn icon_style_for(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase());
    match extension.as_deref() {
        Some("md" | "markdown") => "icon_markdown",
        Some("rs") => "icon_rust",
        Some("toml" | "yaml" | "yml" | "json") => "icon_config",
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg") => "icon_image",
        Some("txt" | "pdf") => "icon_doc",
        Some("go" | "py" | "js" | "ts" | "c" | "h" | "cpp" | "java" | "sh") => "icon_code",
        _ => {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if name.starts_with(".git") || name.starts_with("git") {
                "icon_git"
            } else {
                "icon_default"
            }
        }
    }
}

/// Start byte of rope line `line` in `buffer`, or the buffer
/// length for an out-of-range index (the trait's `line_range`
/// already yields the empty EOF range at `line_count()`).
fn line_start_of<B: TextBuffer>(buffer: &B, line: usize) -> usize {
    buffer
        .line_range(line)
        .map_or(buffer.byte_len(), |range| range.start.get())
}

/// Whether `buffer` ends with `'\n'`, probing only the final byte:
/// slicing `[len-1, len)` succeeds iff that byte is a whole char,
/// so a final multi-byte char (error) and any other final char
/// both correctly report `false`.
fn buffer_ends_with_newline<B: TextBuffer>(buffer: &B) -> bool {
    let len = buffer.byte_len();
    if len == 0 {
        return false;
    }
    matches!(
        buffer
            .slice(SourceRange {
                start: ByteOffset(len - 1),
                end: ByteOffset(len),
            })
            .as_deref(),
        Ok("\n")
    )
}

/// Editor line containing `byte`: `(zero-based line, line start
/// byte)`, where the line number equals the count of `'\n'` bytes
/// strictly before `byte` (see `cursor_line_col`).
///
/// Binary-searches the buffer's line index by line start. The
/// rope's counted lines (`0..line_count()`) start at 0 and just
/// after each `'\n'` except a trailing one, and its extra
/// `line_count()` range is the empty EOF range — which coincides
/// with the editor's final empty line only when the text ends
/// with `'\n'`, so EOF is handled explicitly: trailing newline
/// → line `line_count()` starting at EOF, otherwise the last
/// counted line. For `byte < len` the editor line is simply the
/// last counted line starting at or before `byte`.
fn editor_line_and_start<B: TextBuffer>(buffer: &B, byte: usize) -> (usize, usize) {
    let len = buffer.byte_len();
    let byte = byte.min(len);
    let count = buffer.line_count();
    if count == 0 {
        return (0, 0);
    }
    if byte == len {
        if buffer_ends_with_newline(buffer) {
            return (count, len);
        }
        let line = count - 1;
        return (line, line_start_of(buffer, line));
    }
    // First counted line starting after `byte`, minus one. Line 0
    // starts at 0 <= byte, so the result is always >= 1 here.
    let (mut lo, mut hi) = (0usize, count);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if line_start_of(buffer, mid) <= byte {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let line = lo - 1;
    (line, line_start_of(buffer, line))
}

/// Clamps `offset` to `text.len()` and snaps it *down* to the nearest
/// grapheme boundary (the start of the grapheme containing it; an
/// offset at or past the end stays at `text.len()`). Used whenever a
/// cursor/anchor byte is carried across a text change — session
/// restore, `refresh`, external reload — since it may point into the
/// middle of a multi-scalar grapheme cluster. (This replaces the
/// former char-boundary-only snap, which could leave the cursor
/// inside a cluster.)
///
/// Delegates to the windowed
/// [`snap_down_to_grapheme_boundary`] in `tide-text`: the former
/// implementation segmented from the start of `text`
/// (`grapheme_at_byte` + `grapheme_to_byte`, O(n) per call on every
/// `refresh`); the windowed snap only walks back over the
/// containing cluster, falling back to that same from-start scan
/// only for a cluster/run longer than the windowed bound (see the
/// `tide-text` doc comment). Signature unchanged for existing
/// callers in `edit`/`session`/`view`.
pub(crate) fn snap_to_grapheme_boundary(text: &str, offset: usize) -> usize {
    let offset = offset.min(text.len());
    if offset == text.len() || text.is_empty() {
        return offset;
    }
    snap_down_to_grapheme_boundary(text, ByteOffset(offset)).get()
}

/// Borrowed view state for the drawing adapter.
#[derive(Debug)]
pub struct AppView<'a> {
    /// Laid-out render model.
    pub model: &'a RenderModel,
    /// First visible model line.
    pub scroll_line: usize,
    /// Cursor as model `(line, column)`, if mapped. `None` when the
    /// document cursor is hidden: the explorer pane is focused or a
    /// modal overlay (palette, outline, find, new-file prompt) is open.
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
