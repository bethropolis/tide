//! View/render-model building: re-parse + re-layout (`refresh`),
//! cursor visibility (`scroll_off` margin), status line, the borrowed
//! [`AppView`] handed to the drawing adapter, and overlay construction
//! (explorer sidebar lines + palette data).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tide_buffer_api::TextBuffer;
use tide_document::{BlockKind, Document, InlineKind};
use tide_hit_test::{CellPosition, position_of_source_snapped};
use tide_layout::{LayoutImageMode, LayoutOptions};
use tide_markdown_api::MarkdownParser;
use tide_render_model::{
    DecodedPixels, FindBarData, OutlineData, OverlayData, PaletteData, RenderModel, SidebarRow,
};
use tide_terminal_api::TerminalCursorShape;
use tide_text::{grapheme_at_byte, grapheme_to_byte};
use tide_types::ByteOffset;

use crate::App;
use crate::app::{ImageCacheEntry, MAX_CACHED_IMAGES};
use crate::types::{AppError, EditorMode, FileKind, PaneFocus};

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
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
        // outline, find) owns keyboard input.
        let document_cursor_hidden = self.palette.is_some()
            || self.outline.is_some()
            || self.find.is_some()
            || self.focus == PaneFocus::Explorer;
        let cursor = if document_cursor_hidden {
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
        let sidebar_scroll = self.effective_explorer_scroll(self.visible_explorer_entries().len());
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
        OverlayData {
            sidebar,
            sidebar_selected,
            palette,
            sidebar_scroll,
            explicit_sidebar_width: self.explorer_width,
            sidebar_focused: self.focus == PaneFocus::Explorer,
            sidebar_hovered: self.explorer_hover,
            sidebar_header,
            outline,
            find,
        }
    }

    pub(crate) fn body_rows(&self) -> usize {
        (self.height.saturating_sub(1).max(1)) as usize
    }

    /// First source-backed cell on model `line`: the column where its
    /// first sourced grapheme starts, with that grapheme's source byte.
    /// Leading sourceless spans (the Markdown content padding) are
    /// skipped; `None` when the line has no source mapping at all.
    /// Hit-testing helpers use this so a click or Home in the left
    /// padding resolves to the line start rather than the clamped end.
    pub(crate) fn first_source_on_line(&self, line: usize) -> Option<(usize, usize)> {
        let node = self.model.lines.get(line)?;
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
        let max_scroll = self.model.line_count().saturating_sub(rows);
        self.scroll_line = self.scroll_line.min(max_scroll);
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
        // Keep the freshly parsed document in a local until its block
        // images are resolved, so `resolve_images` can borrow it while
        // mutating the cache fields of `self`.
        let parsed = self.parser.parse_cached(&source, self.buffer.revision())?;
        let mut options = LayoutOptions::new(usize::from(self.width.max(1)));
        options.tab_width = self.config.editor.tab_width;
        // File kind chooses the layout shape: code files render as
        // plain source lines (line-number gutter, hard wrap, no
        // Markdown structure), Markdown files keep the rich renderer.
        options.plain_text = self.file_kind == FileKind::Code;
        // The plain-mode syntax hint is the bound path's extension,
        // lowercased (`script.SH` and `script.sh` both ask for `sh`);
        // an extensionless path has no hint and gets the highlighter's
        // plain fallback. Markdown mode never uses the hint.
        options.plain_language = if options.plain_text {
            self.path
                .as_deref()
                .and_then(Path::extension)
                .map(|extension| extension.to_string_lossy().to_lowercase())
        } else {
            None
        };
        // Content padding: Markdown gets one cell on each side (a
        // visual margin around rendered prose). Plain code keeps its
        // left edge free because the line-number gutter already
        // separates it from the sidebar, and reserves one trailing
        // cell so the last column never touches the edge.
        if options.plain_text {
            options.left_padding = 0;
            options.right_padding = 1;
        } else {
            options.left_padding = 1;
            options.right_padding = 1;
        }
        // Hybrid reveal follows the mode: Insert reveals the active
        // block's source, Normal renders every block.
        options.reveal_active_block = self.mode == EditorMode::Insert;
        options.collapsed_details = self.collapsed_details.clone();
        options.selection = self.selection();
        if let Some(find) = &self.find {
            options.search_matches = find.matches.clone();
            options.search_current = find
                .current
                .and_then(|index| find.matches.get(index))
                .copied();
        }
        let image_mode_value = self.config.editor.image_mode.trim();
        options.image_mode = if image_mode_value.eq_ignore_ascii_case("card") {
            LayoutImageMode::Card
        } else if image_mode_value.eq_ignore_ascii_case("halfblock") {
            LayoutImageMode::HalfBlock
        } else {
            LayoutImageMode::Auto
        };
        options.images =
            if self.image_loader.is_some() && options.image_mode != LayoutImageMode::Card {
                self.resolve_images(&parsed)
            } else {
                HashMap::new()
            };
        self.document = parsed;
        self.model = self.layout_cache.layout_cached(
            &self.document,
            &source,
            Some(self.cursor),
            options,
            self.syntax.as_deref(),
            self.syntax_epoch,
        );
        // Rebuild the hit-test index from the model just assigned,
        // keeping the (model, index) pair consistent: both are
        // only ever replaced here, together.
        let source_index = tide_hit_test::SourceIndex::build(&self.model);
        self.source_index = Some(source_index);
        self.status = self.default_status();
        Ok(())
    }

    /// Resolves the document's sole block images to decoded pixels,
    /// keyed by destination exactly as written in the source (the key
    /// layout looks up). Destinations that cannot be resolved to a
    /// readable local file simply get no entry, so layout slots them
    /// as cards.
    ///
    /// Collection mirrors the predicate in tide-layout's
    /// `pending_image_slot`: a paragraph or blockquote block whose
    /// inlines are exactly one `Image` span with a destination and
    /// whose block text is exactly that span's text — the text check
    /// is what keeps mixed prose (`See ![a](i.png) end`, whose block
    /// text carries the surrounding words) out. Destinations are
    /// deduplicated in document order.
    ///
    /// Safety/performance (guide §8.1): only local files are ever
    /// touched — destinations containing `://` (remote), starting
    /// with `data:` (case-insensitive), empty once any `#fragment` is
    /// stripped, or relative with no bound document path are rejected
    /// before any filesystem or loader call. Everything else resolves
    /// against the bound document's parent directory and must pass
    /// `metadata` before the loader is invoked, so missing files
    /// never reach the decoder. Decoding itself is synchronous on the
    /// `refresh` path (the composition root's loader owns its cost
    /// and its own file-size/pixel safety limits); unchanged files
    /// are served from the bounded cache instead of being re-decoded.
    ///
    /// Cache validity is the `(modified, len, target)` triple from
    /// the metadata taken *before* the load, keyed by resolved path.
    /// That ordering has a TOCTOU window: a file changed *during* the
    /// load can leave pixels whose bytes postdate the recorded
    /// metadata; the next refresh's metadata comparison usually
    /// catches the change, but a same-length/same-mtime swap inside
    /// the window would go unnoticed until the file changes again.
    /// Failures (missing file, loader error) are deliberately not
    /// cached — there is no negative cache — so the next refresh
    /// retries them: a file created or fixed after a failed attempt
    /// is picked up without any invalidation plumbing, at the cost
    /// of re-checking (re-decoding only when the loader is reached
    /// again) on every refresh while it stays broken.
    fn resolve_images(&mut self, document: &Document) -> HashMap<String, DecodedPixels> {
        // Clone the loader `Arc` up front so cache mutation below does
        // not hold a borrow of `self.image_loader` across loader calls.
        let Some(loader) = self.image_loader.clone() else {
            return HashMap::new();
        };
        // 20 slot rows (layout's cap) at 2 half-block pixel rows each.
        let target = (u32::from(self.width.max(1)), 40);

        let mut destinations: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for block in &document.blocks {
            if !matches!(
                block.kind,
                BlockKind::Paragraph | BlockKind::BlockQuote { .. }
            ) {
                continue;
            }
            if block.inlines.len() != 1 {
                continue;
            }
            let span = &block.inlines[0];
            if span.kind != InlineKind::Image || block.text != span.text {
                continue;
            }
            let Some(destination) = &span.destination else {
                continue;
            };
            if seen.insert(destination.clone()) {
                destinations.push(destination.clone());
            }
        }

        let mut images: HashMap<String, DecodedPixels> = HashMap::new();
        for destination in &destinations {
            let Some(resolved) = self.resolve_image_path(destination) else {
                continue;
            };
            // Metadata first: a missing/unreadable file skips the
            // loader entirely (card fallback), and its `(modified,
            // len)` pair is the cache key recorded *before* any load
            // (see the TOCTOU note above).
            let Ok(metadata) = std::fs::metadata(&resolved) else {
                continue;
            };
            let modified = metadata.modified().ok();
            let len = metadata.len();

            let cached = match self.image_cache.get_mut(&resolved) {
                Some(entry)
                    if entry.modified == modified && entry.len == len && entry.target == target =>
                {
                    self.image_cache_clock = self.image_cache_clock.saturating_add(1);
                    entry.last_used = self.image_cache_clock;
                    Some(entry.pixels.clone())
                }
                _ => None,
            };
            let pixels = match cached {
                Some(pixels) => pixels,
                None => match loader(&resolved, target.0, target.1) {
                    Ok(decoded) => {
                        self.image_cache_clock = self.image_cache_clock.saturating_add(1);
                        self.image_cache.insert(
                            resolved.clone(),
                            ImageCacheEntry {
                                modified,
                                len,
                                target,
                                pixels: decoded.clone(),
                                last_used: self.image_cache_clock,
                            },
                        );
                        decoded
                    }
                    // No negative caching: retry on the next refresh.
                    Err(_) => continue,
                },
            };
            images.insert(destination.clone(), pixels);
        }

        // Evict least-recently-used entries until the cache fits its
        // bound (the returned map above is unaffected: it already
        // holds clones for every resolved destination this pass).
        while self.image_cache.len() > MAX_CACHED_IMAGES {
            let victim = self
                .image_cache
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(path, _)| path.clone());
            match victim {
                Some(path) => {
                    self.image_cache.remove(&path);
                }
                None => break,
            }
        }
        images
    }

    /// Maps one destination to the local path to decode: `#fragment`
    /// stripped (the map key stays the exact destination), remote /
    /// `data:` / empty destinations and unbound relative destinations
    /// rejected (`None` → card fallback). Absolute paths are used
    /// as-is; relative paths join the bound document's parent dir.
    fn resolve_image_path(&self, destination: &str) -> Option<PathBuf> {
        let stripped = destination
            .split_once('#')
            .map_or(destination, |(head, _)| head);
        if stripped.is_empty()
            || stripped.contains("://")
            || stripped
                .get(.."data:".len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
        {
            return None;
        }
        let candidate = PathBuf::from(stripped);
        if candidate.is_absolute() {
            return Some(candidate);
        }
        let parent = self.path.as_deref()?.parent()?;
        Some(parent.join(candidate))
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

    /// The cached source snapshot when it is still current for
    /// the buffer (same revision and same byte length; see the
    /// validity contract in `refresh`), else `None`. Read-through
    /// only: using it does not count as a cache hit in
    /// `source_cache_stats`, which counts `refresh` consultations.
    fn cached_source_if_current(&self) -> Option<&str> {
        if self.cached_source_revision == Some(self.buffer.revision())
            && self.cached_source.len() == self.buffer.byte_len()
        {
            Some(&self.cached_source)
        } else {
            None
        }
    }

    pub(crate) fn cursor_line_col(&self) -> (usize, usize) {
        let line_col = |text: &str| {
            let upto = &text[..self.cursor.min(text.len())];
            let line = upto.matches('\n').count() + 1;
            let line_start = upto.rfind('\n').map_or(0, |i| i + 1);
            let col = tide_text::grapheme_count(&upto[line_start..]) + 1;
            (line, col)
        };
        if let Some(cached) = self.cached_source_if_current() {
            return line_col(cached);
        }
        line_col(&self.buffer.text())
    }
}

/// Theme style name for a file's explorer icon, by extension
/// (case-insensitive) — the `icon_*` tokens of
/// `tide_theme::style_name`. Git dotfiles (`.gitignore` and kin,
/// which have no extension) fall through to `icon_git` once the
/// extension rules miss.
fn icon_style_for(path: &Path) -> &'static str {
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
