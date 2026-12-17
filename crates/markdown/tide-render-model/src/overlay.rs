//! Overlay data plus the *single* geometry/windowing implementation
//! shared by the Ratatui renderer (drawing) and `tide-app`
//! hit-testing (clicks). Formerly both sides re-derived sidebar width
//! and palette-box placement with hand-copied formulas that had to be
//! kept in sync by comment — and a pinned 40x10 test.

/// Fuzzy-palette overlay state, as plain strings for the renderer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PaletteData {
    /// Current query text typed by the user.
    pub query: String,
    /// Candidate labels, best match first.
    pub items: Vec<String>,
    /// Index of the currently selected item.
    pub selected: usize,
    /// Index of the first visible item. Renderers must run it through
    /// [`PaletteData::visible_window`] (which clamps and guarantees
    /// the selection is shown) rather than slicing raw.
    pub scroll_offset: usize,
    /// Whether the background palette file index is still being
    /// built (generation-tagged batches may still arrive and grow
    /// `items` under an open palette). Rendered as a prompt-line
    /// suffix; carries no geometry change (lazy-explorer doc §3.4).
    pub indexing: bool,
    /// Number of files indexed so far (`items` may be far fewer
    /// while a query filters the partial index).
    pub indexed_files: usize,
    /// Absolute index of `items[0]`. Apps with long lists send only the
    /// visible window, so `items` can be a slice of the full list;
    /// `selected`, `scroll_offset` and every index a renderer or
    /// hit-test uses stay absolute.
    pub window_start: usize,
    /// Length of the full list when `items` is only a window of it;
    /// `0` means `items` is the whole list.
    pub total: usize,
}

impl PaletteData {
    /// Length of the full list (see [`PaletteData::total`]).
    #[must_use]
    pub fn len(&self) -> usize {
        self.total.max(self.window_start + self.items.len())
    }

    /// Whether the full list is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The item at absolute index `index`, if it is in the carried window.
    #[must_use]
    pub fn item(&self, index: usize) -> Option<&String> {
        self.items.get(index.checked_sub(self.window_start)?)
    }

    /// The `(start, end)` window of `items` to draw for `capacity`
    /// visible rows. See [`visible_window`].
    #[must_use]
    pub fn visible_window(&self, capacity: usize) -> (usize, usize) {
        visible_window(self.len(), self.selected, self.scroll_offset, capacity)
    }

    /// `selected` clamped into the item list (`0` when empty). The
    /// renderer uses this for highlighting so an out-of-range
    /// selection still highlights the item the window actually shows.
    #[must_use]
    pub fn clamped_selected(&self) -> usize {
        self.selected.min(self.len().saturating_sub(1))
    }
}

/// One heading entry in the document outline picker.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OutlineItem {
    /// Heading text as displayed (inline markup stripped).
    pub label: String,
    /// Heading level, 1–6 (drives indentation).
    pub level: u8,
}

/// Modal outline-picker state (Ctrl+O): heading entries and the
/// selected index. Entries are pre-order document order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OutlineData {
    /// Heading entries.
    pub items: Vec<OutlineItem>,
    /// Selected index into `items`.
    pub selected: usize,
    /// First visible item index (kept so `selected` is in the window).
    pub scroll_offset: usize,
}

impl OutlineData {
    /// The `(start, end)` window of `items` to draw for `capacity`
    /// visible rows. See [`visible_window`].
    #[must_use]
    pub fn visible_window(&self, capacity: usize) -> (usize, usize) {
        visible_window(
            self.items.len(),
            self.selected,
            self.scroll_offset,
            capacity,
        )
    }

    /// `selected` clamped into the item list (`0` when empty), for
    /// highlighting the item the window actually shows.
    #[must_use]
    pub fn clamped_selected(&self) -> usize {
        self.selected.min(self.items.len().saturating_sub(1))
    }
}

/// Inline find-bar state drawn on the status row while searching
/// (`/` or Ctrl+F): the query being typed and match progress.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FindBarData {
    /// Query text typed so far.
    pub query: String,
    /// Number of matches for `query` in the buffer.
    pub match_count: usize,
    /// Index of the current match within `match_count`, if any.
    pub current: Option<usize>,
}

/// Modal new-file / Save-As prompt state drawn on the status row
/// (`Ctrl+N`, or `Ctrl+S` on an unnamed buffer): the prompt label
/// (`"New file:"` / `"Save as:"`, chosen by the application from the
/// flow that opened it) and the single-line path text being edited.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewFilePromptData {
    /// Prompt label shown before the query (e.g. `"New file:"`).
    pub label: String,
    /// Path text typed so far (prefilled by the application).
    pub query: String,
}

/// Which empty-state variant applies: the wired explorer root has no
/// entries at all (`EmptyFolder`), or it has entries but none is open
/// (`HasFiles` — the hint list additionally offers opening/explorer).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EmptyStateVariant {
    /// No entries in the wired tree (or no tree wired): empty folder.
    #[default]
    EmptyFolder,
    /// Tree has root entries, but no file is open in the buffer.
    HasFiles,
}

/// Empty-state landing block shown in place of an empty unnamed
/// buffer (plan §1.1/§1.2/§5): built-in constants only, assembled by
/// the application (title/tagline/footer and the mode-dependent
/// `(key, description)` hint list); renderers never read files.
///
/// `one_line` is the small-window fallback text, already chosen by
/// the application for the current editor mode (§5), e.g.
/// `"Tide — type to write · Ctrl+N new · F1 help · Ctrl+C quit"`.
/// An empty `one_line` asks the renderer to synthesise the generic
/// Insert-safe fallback (`Tide — Ctrl+N new file · …`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EmptyStateData {
    /// Empty-folder vs has-files variant.
    pub variant: EmptyStateVariant,
    /// Explorer root display label (tree root, or `"."` unwired).
    pub root_label: String,
    /// Title line (e.g. `"Tide"`).
    pub title: String,
    /// Tagline under the title.
    pub tagline: String,
    /// Dim footer line (e.g. `"<root> — empty folder"`).
    pub footer: String,
    /// Mode-dependent `(key, description)` hint rows.
    pub hints: Vec<(String, String)>,
    /// Show command icons when the editor's icon setting is enabled.
    pub icons: bool,
    /// One-line small-window fallback (mode-specific; see above).
    pub one_line: String,
}

/// Modal help overlay state (F1): static
/// `(key, action)` rows with an outline-style selection window, so
/// small terminals page instead of truncating.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HelpData {
    /// `(key, action)` rows.
    pub rows: Vec<(String, String)>,
    /// Selected row index.
    pub selected: usize,
    /// First visible row index.
    pub scroll_offset: usize,
}

impl HelpData {
    /// The `(start, end)` window of `rows` to draw for `capacity`
    /// visible rows. See [`visible_window`].
    #[must_use]
    pub fn visible_window(&self, capacity: usize) -> (usize, usize) {
        visible_window(self.rows.len(), self.selected, self.scroll_offset, capacity)
    }

    /// `selected` clamped into the row list (`0` when empty).
    #[must_use]
    pub fn clamped_selected(&self) -> usize {
        self.selected.min(self.rows.len().saturating_sub(1))
    }
}

/// One structured sidebar (explorer) row.
///
/// `segments` are `(text, style_name)` runs in left-to-right order;
/// directory/active/modified styling comes from theme tokens
/// (Phase 5), and hover/selected remain view-layer overlays applied
/// by the renderer — they are not fields here.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SidebarRow {
    /// `(text, style_name)` segments making up the row.
    pub segments: Vec<(String, String)>,
    /// Whether this row is a directory.
    pub is_dir: bool,
    /// Whether this row is the active (open) file.
    pub is_active: bool,
    /// Whether this row's file has unsaved modifications.
    pub is_modified: bool,
    /// `(text, style_name)` segments drawn flush against the right
    /// edge (counts, labels); the left segments are elided to make
    /// room, the right ones never are.
    pub right: Vec<(String, String)>,
    /// How many trailing `segments` are optional: when the row does not
    /// fit they are dropped whole (last first) before any remaining
    /// segment is elided.
    pub droppable_tail: usize,
    /// A second (or later) display line of the previous row's entry:
    /// it is highlighted together with it when that one is selected.
    pub continuation: bool,
}

impl SidebarRow {
    /// Concatenated segment texts: the row's plain display text,
    /// identical to the pre-structuring `String` rows.
    #[must_use]
    pub fn text(&self) -> String {
        self.segments
            .iter()
            .map(|(text, _)| text.as_str())
            .collect()
    }

    /// A plain row carrying `text` as a single `"text"` segment,
    /// with all flags clear.
    #[must_use]
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            segments: vec![(text.into(), "text".to_owned())],
            is_dir: false,
            is_active: false,
            is_modified: false,
            right: Vec::new(),
            droppable_tail: 0,
            continuation: false,
        }
    }
}

/// An avatar image painted over a blank gutter beside a sidebar entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarAvatar {
    /// Index into `OverlayData::sidebar` of the entry's first line.
    pub row: usize,
    pub pixels: std::sync::Arc<crate::DecodedPixels>,
}

/// Column offset (inside the sidebar content area) of the avatar gutter.
pub const AVATAR_COL: u16 = 2;
/// Gutter size in cells (a cell is ~1:2, so this is about square).
pub const AVATAR_COLS: u16 = 4;
/// Gutter height in cells.
pub const AVATAR_ROWS: u16 = 2;

/// One cell of a sidebar tab bar or bottom button strip: `text` is
/// centred in its (equal-width) cell; the active one is highlighted.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SidebarCell {
    pub text: String,
    pub active: bool,
}

/// Rows `(main, strip)` a sidebar of `total` rows (at least 10; shorter
/// sidebars keep every row for the main list) splits into when it has
/// a pinned bottom button strip (`true`, one row) or not. `main`
/// includes the header row. Shared by the renderer and the
/// application's hit-testing so they cannot drift.
#[must_use]
pub fn sidebar_split(total: usize, has_strip: bool) -> (usize, usize) {
    if has_strip && total >= 10 {
        (total - 1, 1)
    } else {
        (total, 0)
    }
}

/// Blank columns between the sidebar edge and its content (spacious
/// layouts only: taller terminals with a sidebar of at least 12 cells).
#[must_use]
pub const fn sidebar_inset(sidebar_width: usize, terminal_rows: usize) -> usize {
    if crate::pane_top(terminal_rows) > 0 && sidebar_width >= 12 {
        2
    } else {
        0
    }
}

/// Columns `(start, width)` of each of `count` equal cells laid across
/// the sidebar content (absolute sidebar columns, the divider excluded).
/// The renderer draws from this and the mouse handler hits against it.
#[must_use]
pub fn sidebar_cells(
    sidebar_width: usize,
    terminal_rows: usize,
    count: usize,
) -> Vec<(usize, usize)> {
    let inset = sidebar_inset(sidebar_width, terminal_rows);
    let content = sidebar_width.saturating_sub(1 + 2 * inset);
    (0..count)
        .map(|i| {
            let start = inset + i * content / count.max(1);
            let end = inset + (i + 1) * content / count.max(1);
            (start, end - start)
        })
        .collect()
}

/// Which of `count` cells column `column` falls in, if any.
#[must_use]
pub fn sidebar_cell_at(
    sidebar_width: usize,
    terminal_rows: usize,
    count: usize,
    column: usize,
) -> Option<usize> {
    sidebar_cells(sidebar_width, terminal_rows, count)
        .iter()
        .position(|&(start, width)| column >= start && column < start + width)
}

/// Transient UI overlays drawn on top of (or beside) the document body.
///
/// An empty `sidebar` means no sidebar is shown. `palette` is `Some`
/// while the fuzzy file palette is open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OverlayData {
    /// Sidebar rows (already indented/formatted by the application).
    pub sidebar: Vec<SidebarRow>,
    /// Index of the selected sidebar row (absolute: an index into the
    /// full list even when `sidebar` carries only a window of it).
    pub sidebar_selected: usize,
    /// Absolute index of `sidebar[0]`. Long lists (Explorer, History)
    /// send only the rows around the viewport; every other index in
    /// this struct (`sidebar_selected`, `sidebar_scroll`,
    /// `sidebar_hovered`, avatar rows) stays absolute.
    pub sidebar_window_start: usize,
    /// Length of the full list when `sidebar` is only a window of it;
    /// `0` means `sidebar` is the whole list.
    pub sidebar_total: usize,
    /// Fuzzy palette, when open.
    pub palette: Option<PaletteData>,
    /// First sidebar entry index drawn (independent scroll offset;
    /// row 0 of the sidebar is always the header, so entries start
    /// one row below it). The application owns this value: keyboard
    /// navigation adjusts it to keep the selection visible, mouse
    /// wheel moves it without touching the selection.
    pub sidebar_scroll: usize,
    /// Explicit sidebar width in cells (divider drag), clamped by
    /// [`sidebar_width_sized`]; `None` selects the automatic width.
    pub explicit_sidebar_width: Option<usize>,
    /// Whether the explorer pane currently owns keyboard focus
    /// (drives the stronger divider rendering).
    pub sidebar_focused: bool,
    /// Sidebar entry index under the pointer, if any (hover
    /// rendering only; never changes selection or focus).
    pub sidebar_hovered: Option<usize>,
    /// Explorer root label drawn in the header row (row 0) whenever
    /// the sidebar is shown.
    pub sidebar_header: String,
    /// Outline picker, when open (modal, like the palette).
    pub outline: Option<OutlineData>,
    /// Find bar, when searching: replaces the status row text.
    pub find: Option<FindBarData>,
    /// New-file / Save-As prompt, when open: replaces the status row
    /// text (and takes precedence over `find` if both are set, which
    /// the application never does — the overlays are exclusive).
    pub newfile: Option<NewFilePromptData>,
    /// Empty-state landing block, when the buffer is empty and
    /// unnamed and no modal overlay is open (mutually exclusive in
    /// practice: the application builds it only then).
    pub empty_state: Option<EmptyStateData>,
    /// Help overlay, when open (modal, like the outline).
    pub help: Option<HelpData>,
    /// Open documents, drawn as a tab bar in the top gutter row of the
    /// editor pane (taller terminals only; empty draws nothing).
    pub tabs: Vec<crate::TabItem>,
    /// The pointer rests on (or drags) the sidebar divider's grab zone.
    pub divider_hover: bool,
    /// Tab bar drawn on the sidebar header row (empty: the plain
    /// `sidebar_header` text).
    pub sidebar_tabs: Vec<SidebarCell>,
    /// Button strip pinned to the bottom sidebar row (empty: none).
    pub sidebar_strip: Vec<SidebarCell>,
    /// Avatars to paint over blank gutters of sidebar rows (native
    /// graphics only).
    pub sidebar_avatars: Vec<SidebarAvatar>,
}

impl OverlayData {
    /// Number of sidebar rows in the full list (see
    /// [`OverlayData::sidebar_total`]).
    #[must_use]
    pub fn sidebar_len(&self) -> usize {
        self.sidebar_total
            .max(self.sidebar_window_start + self.sidebar.len())
    }
}

/// Computes the visible `(start, end)` slice of a list of
/// `item_count` rows for `capacity` visible rows, keeping `selected`
/// inside the window.
///
/// `scroll_offset` is clamped so the window never starts past the
/// last full window, then adjusted so `selected` lies inside it.
/// `capacity` is clamped to at least 1; an empty list yields `(0, 0)`.
/// (Renamed from `palette_window`: the same rule now also windows the
/// sidebar, which previously drew only its first rows and could hide
/// the selected entry below the fold.)
#[must_use]
pub fn visible_window(
    item_count: usize,
    selected: usize,
    scroll_offset: usize,
    capacity: usize,
) -> (usize, usize) {
    if item_count == 0 {
        return (0, 0);
    }
    let capacity = capacity.max(1);
    let selected = selected.min(item_count - 1);
    let last_start = item_count.saturating_sub(capacity);
    let mut start = scroll_offset.min(last_start);
    if selected < start {
        start = selected;
    } else if selected >= start + capacity {
        start = selected + 1 - capacity;
    }
    let end = (start + capacity).min(item_count);
    (start, end)
}

/// Width in cells of the explorer sidebar column: a third of the
/// terminal width, clamped to `1..=28`, and never the whole width —
/// except that a 1-cell terminal gets **no** sidebar (formerly it got
/// a 1-cell sidebar and a 0-cell body). `0` when `visible` is false.
#[must_use]
pub const fn sidebar_width(terminal_width: usize, visible: bool) -> usize {
    if !visible || terminal_width <= 1 {
        return 0;
    }
    let third = terminal_width / 3;
    let wanted = if third < 1 {
        1
    } else if third > 28 {
        28
    } else {
        third
    };
    let max = terminal_width - 1;
    if wanted < max { wanted } else { max }
}

/// Minimum sidebar width (cells) an explicit (dragged) width is
/// clamped to, when the terminal is wide enough to afford it.
pub const SIDEBAR_MIN_WIDTH: usize = 12;

/// Sidebar width with an optional explicit (divider-dragged) width:
/// `None` is exactly [`sidebar_width`]; `Some(w)` clamps `w` to
/// `SIDEBAR_MIN_WIDTH..=terminal_width / 2` (never the whole
/// terminal), shrinking both bounds proportionally on terminals too
/// narrow for the minimum. `0` when hidden or on a 1-cell terminal,
/// matching [`sidebar_width`].
#[must_use]
pub const fn sidebar_width_sized(
    terminal_width: usize,
    visible: bool,
    explicit: Option<usize>,
) -> usize {
    if !visible || terminal_width <= 1 {
        return 0;
    }
    match explicit {
        None => sidebar_width(terminal_width, true),
        Some(w) => {
            let hi_by_half = terminal_width / 2;
            let hi = if hi_by_half < 1 {
                1
            } else if hi_by_half > terminal_width - 1 {
                terminal_width - 1
            } else {
                hi_by_half
            };
            let lo = if SIDEBAR_MIN_WIDTH < hi {
                SIDEBAR_MIN_WIDTH
            } else {
                hi
            };
            if w < lo {
                lo
            } else if w > hi {
                hi
            } else {
                w
            }
        }
    }
}

/// Placement of the centred fuzzy-palette box, in terminal cells
/// relative to the frame origin (the app adds nothing: its stored
/// width/height are full-frame cells, and `y` is relative to the body,
/// which starts at the frame top).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaletteBox {
    /// Left column.
    pub x: usize,
    /// Top row (relative to body top).
    pub y: usize,
    /// Box width in cells.
    pub width: usize,
    /// Box height in cells.
    pub height: usize,
}

impl PaletteBox {
    /// Whether the box can afford a border (top+bottom) around the
    /// prompt row. Below 3 rows the renderer draws borderless; the
    /// app's hit-test must use [`PaletteBox::first_item_row`] rather
    /// than assuming border+prompt offsets.
    #[must_use]
    pub const fn bordered(&self) -> bool {
        self.height >= 3 && self.width >= 2
    }

    /// Number of item rows that fit: inside the borders, below the
    /// prompt line (borderless: every row after the prompt).
    #[must_use]
    pub const fn capacity(&self) -> usize {
        if self.bordered() {
            self.height.saturating_sub(3)
        } else {
            self.height.saturating_sub(1)
        }
    }

    /// Row of the first visible item (border row + prompt row offset).
    #[must_use]
    pub const fn first_item_row(&self) -> usize {
        self.y + if self.bordered() { 2 } else { 1 }
    }

    /// Whether `column` is within the box (any row).
    #[must_use]
    pub const fn contains_column(&self, column: usize) -> bool {
        column >= self.x && column < self.x + self.width
    }
}

/// Palette box for a frame of `terminal_width` × `body_height` cells
/// (body excludes the status row) holding `item_count` candidates:
/// ~60% of the width, height grown from ~40% of the body to fit
/// prompt + items + borders, capped at the body.
///
/// Formula-identical to the former renderer/app copies at normal
/// sizes (40x10 frame, 3 items → 24x6 at (8,1)); degenerate sizes
/// clamp to the frame instead of producing a 1-cell box in a 0-cell
/// frame.
#[must_use]
pub fn palette_box(terminal_width: usize, body_height: usize, item_count: usize) -> PaletteBox {
    if terminal_width == 0 || body_height == 0 {
        return PaletteBox {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
    }
    let width = ((terminal_width * 60) / 100).max(1).min(terminal_width);
    let needed = item_count.saturating_add(3);
    let height = ((body_height * 40) / 100)
        .max(needed)
        .max(1)
        .min(body_height);
    PaletteBox {
        x: terminal_width.saturating_sub(width) / 2,
        y: body_height.saturating_sub(height) / 2,
        width,
        height,
    }
}

/// Help box: sized to its content (`content_width` cells plus a border and
/// two columns of padding per side; a title row plus `row_count` rows),
/// clamped to and centred in `terminal_width` x `body_height`.
#[must_use]
pub fn help_box(
    terminal_width: usize,
    body_height: usize,
    row_count: usize,
    content_width: usize,
) -> PaletteBox {
    if terminal_width == 0 || body_height == 0 {
        return PaletteBox {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
    }
    let width = content_width.saturating_add(6).min(terminal_width);
    let height = row_count.saturating_add(3).min(body_height);
    PaletteBox {
        x: (terminal_width - width) / 2,
        y: (body_height - height) / 2,
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette(items: usize, selected: usize, scroll_offset: usize) -> PaletteData {
        PaletteData {
            query: String::new(),
            items: (0..items).map(|i| i.to_string()).collect(),
            selected,
            scroll_offset,
            indexing: false,
            indexed_files: items,
            ..Default::default()
        }
    }

    #[test]
    fn visible_window_keeps_selected_visible() {
        assert_eq!(palette(3, 2, 0).visible_window(6), (0, 3));
        assert_eq!(palette(10, 9, 0).visible_window(4), (6, 10));
        assert_eq!(palette(10, 1, 6).visible_window(4), (1, 5));
        assert_eq!(palette(10, 5, 4).visible_window(4), (4, 8));
        assert_eq!(palette(10, 9, 99).visible_window(4), (6, 10));
        assert_eq!(palette(10, 99, 0).visible_window(4), (6, 10));
        assert_eq!(palette(3, 2, 0).visible_window(0), (2, 3));
        assert_eq!(palette(0, 0, 5).visible_window(4), (0, 0));
        assert_eq!(palette(10, 99, 0).clamped_selected(), 9);
        assert_eq!(palette(0, 5, 0).clamped_selected(), 0);
        // The sidebar uses the same rule with offset 0: a selection
        // below the fold slides the window down to it (the old
        // renderer just drew the first rows and hid the selection).
        assert_eq!(visible_window(20, 15, 0, 4), (12, 16));
    }

    #[test]
    fn visible_window_property_selected_always_visible_and_bounded() {
        for item_count in 0_usize..=12 {
            for selected in 0_usize..=(item_count + 2) {
                for scroll_offset in 0_usize..=(item_count + 2) {
                    for capacity in 0_usize..=5 {
                        let (start, end) =
                            visible_window(item_count, selected, scroll_offset, capacity);
                        assert!(
                            start <= end && end <= item_count,
                            "n={item_count} sel={selected} off={scroll_offset} cap={capacity} -> ({start},{end})"
                        );
                        if item_count == 0 {
                            assert_eq!((start, end), (0, 0));
                            continue;
                        }
                        let clamped = selected.min(item_count - 1);
                        assert!(
                            start <= clamped && clamped < end,
                            "selected {clamped} outside ({start},{end})"
                        );
                        assert_eq!(end - start, capacity.max(1).min(item_count));
                    }
                }
            }
        }
    }

    #[test]
    fn sidebar_split_reserves_a_pinned_strip() {
        assert_eq!(sidebar_split(30, false), (30, 0));
        assert_eq!(sidebar_split(30, true), (29, 1));
        // Too short for a strip: everything stays with the main list.
        assert_eq!(sidebar_split(9, true), (9, 0));
    }

    #[test]
    fn sidebar_cells_tile_the_content_and_agree_with_hit_testing() {
        let cells = sidebar_cells(30, 40, 5);
        assert_eq!(cells.len(), 5);
        // Inset 2, divider column excluded: content is columns 2..27.
        assert_eq!(cells[0].0, 2);
        assert_eq!(cells.iter().map(|c| c.1).sum::<usize>(), 30 - 1 - 4);
        for (i, &(start, width)) in cells.iter().enumerate() {
            for col in start..start + width {
                assert_eq!(sidebar_cell_at(30, 40, 5, col), Some(i), "col {col}");
            }
        }
        assert_eq!(sidebar_cell_at(30, 40, 5, 0), None, "inset is not a cell");
        assert_eq!(
            sidebar_cell_at(30, 40, 5, 29),
            None,
            "divider is not a cell"
        );
        // Short terminals have no inset.
        assert_eq!(sidebar_cells(30, 10, 2)[0].0, 0);
    }

    #[test]
    fn overlay_data_defaults_to_no_newfile_prompt() {
        assert_eq!(OverlayData::default().newfile, None);
        let prompt = NewFilePromptData {
            label: "New file:".to_owned(),
            query: "./untitled.md".to_owned(),
        };
        assert_eq!(prompt.label, "New file:");
        assert_eq!(prompt.query, "./untitled.md");
        let overlay = OverlayData {
            newfile: Some(prompt),
            ..Default::default()
        };
        assert_eq!(
            overlay.newfile.as_ref().map(|data| data.label.as_str()),
            Some("New file:")
        );
    }

    #[test]
    fn overlay_data_defaults_to_no_empty_state_or_help() {
        let overlay = OverlayData::default();
        assert_eq!(overlay.empty_state, None);
        assert_eq!(overlay.help, None);
        let empty = EmptyStateData {
            variant: EmptyStateVariant::HasFiles,
            root_label: "/tmp/proj".to_owned(),
            title: "Tide".to_owned(),
            tagline: "Markdown-first terminal workspace".to_owned(),
            footer: "/tmp/proj".to_owned(),
            hints: vec![("Ctrl+N".to_owned(), "New file".to_owned())],
            icons: true,
            one_line: "Tide — Ctrl+N new file · F1 help · Ctrl+C quit".to_owned(),
        };
        assert_eq!(empty.variant, EmptyStateVariant::HasFiles);
        assert_eq!(empty.hints[0].0, "Ctrl+N");
        let help = HelpData {
            rows: vec![("F1".to_owned(), "Help".to_owned())],
            selected: 9,
            scroll_offset: 0,
        };
        assert_eq!(help.visible_window(4), (0, 1));
        assert_eq!(help.clamped_selected(), 0);
        assert_eq!(HelpData::default().clamped_selected(), 0);
    }

    #[test]
    fn sidebar_row_text_joins_segments_and_plain_is_unflagged() {
        let plain = SidebarRow::plain("src/");
        assert_eq!(plain.text(), "src/");
        assert_eq!(plain.segments, vec![("src/".to_owned(), "text".to_owned())]);
        assert!(!plain.is_dir && !plain.is_active && !plain.is_modified);

        let row = SidebarRow {
            segments: vec![
                ("  ".to_owned(), "text".to_owned()),
                ("note.md".to_owned(), "explorer_file".to_owned()),
            ],
            is_dir: false,
            is_active: true,
            is_modified: true,
            ..SidebarRow::default()
        };
        assert_eq!(row.text(), "  note.md");
        assert!(row.is_active && row.is_modified && !row.is_dir);
        assert_eq!(SidebarRow::default().text(), "");
    }

    #[test]
    fn sidebar_width_clamps_and_never_takes_whole_terminal() {
        assert_eq!(sidebar_width(80, true), 26); // 80/3
        assert_eq!(sidebar_width(90, true), 28); // capped
        assert_eq!(sidebar_width(3, true), 1);
        assert_eq!(sidebar_width(2, true), 1);
        // The fix: a 1-cell terminal has no sidebar and a 1-cell body
        // (was: 1-cell sidebar, 0-cell body).
        assert_eq!(sidebar_width(1, true), 0);
        assert_eq!(sidebar_width(0, true), 0);
        assert_eq!(sidebar_width(80, false), 0);
        for w in 0_usize..=200 {
            assert!(sidebar_width(w, true) < w.max(1) || w == 0, "w={w}");
        }
    }

    #[test]
    fn sidebar_width_sized_clamps_explicit_widths() {
        // None is exactly the automatic width.
        assert_eq!(sidebar_width_sized(80, true, None), sidebar_width(80, true));
        // Explicit widths clamp to 12..=term/2.
        assert_eq!(sidebar_width_sized(80, true, Some(20)), 20);
        assert_eq!(sidebar_width_sized(80, true, Some(1)), SIDEBAR_MIN_WIDTH);
        assert_eq!(sidebar_width_sized(80, true, Some(999)), 40);
        // Narrow terminals shrink both bounds (never whole terminal).
        assert_eq!(sidebar_width_sized(20, true, Some(999)), 10);
        assert_eq!(sidebar_width_sized(20, true, Some(1)), 10);
        assert_eq!(sidebar_width_sized(3, true, Some(9)), 1);
        // Hidden / 1-cell terminals stay 0 regardless of explicit width.
        assert_eq!(sidebar_width_sized(80, false, Some(20)), 0);
        assert_eq!(sidebar_width_sized(1, true, Some(20)), 0);
        assert_eq!(sidebar_width_sized(0, true, Some(20)), 0);
    }

    #[test]
    fn help_box_fits_content_and_clamps() {
        let b = help_box(120, 40, 22, 69);
        assert_eq!((b.x, b.y, b.width, b.height), (22, 7, 75, 25));
        let narrow = help_box(40, 9, 22, 69);
        assert_eq!(
            (narrow.x, narrow.y, narrow.width, narrow.height),
            (0, 0, 40, 9)
        );
        let zero = help_box(0, 0, 22, 69);
        assert_eq!((zero.width, zero.height), (0, 0));
    }

    #[test]
    fn palette_box_matches_the_pinned_40x10_geometry() {
        // Frame 40x10 => body 9; 3 items => 24x6 at (8,1): border row
        // 1, prompt row 2, items rows 3..=5, bottom border row 6.
        let b = palette_box(40, 9, 3);
        assert_eq!((b.x, b.y, b.width, b.height), (8, 1, 24, 6));
        assert!(b.bordered());
        assert_eq!(b.capacity(), 3);
        assert_eq!(b.first_item_row(), 3);
        assert!(b.contains_column(8) && !b.contains_column(7) && !b.contains_column(32));
    }

    #[test]
    fn palette_box_at_extremes_is_bounded_and_border_honest() {
        for (w, h) in [(0, 0), (1, 1), (1, 5), (3, 2), (4, 3), (10, 1), (10, 2)] {
            let b = palette_box(w, h, 5);
            assert!(b.width <= w && b.height <= h, "{w}x{h}: {b:?}");
            assert!(b.x + b.width <= w.max(b.x), "{w}x{h}: {b:?}");
            assert!(b.y + b.height <= h.max(b.y), "{w}x{h}: {b:?}");
            assert_eq!(b.bordered(), b.height >= 3 && b.width >= 2);
            if b.bordered() {
                assert_eq!(b.capacity(), b.height - 3);
                assert_eq!(b.first_item_row(), b.y + 2);
            } else {
                assert_eq!(b.first_item_row(), b.y + 1);
            }
        }
        let zero = palette_box(0, 0, 0);
        assert_eq!((zero.width, zero.height, zero.capacity()), (0, 0, 0));
        // Short body: box fills the body and is borderless, capacity
        // is rows-after-prompt.
        let tiny = palette_box(10, 2, 5);
        assert_eq!(
            (tiny.height, tiny.capacity(), tiny.bordered()),
            (2, 1, false)
        );
    }
}
