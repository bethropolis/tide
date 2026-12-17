//! Source-control sidebar (Changes list + Graph sheet) and read-only
//! diff tabs.
//!
//! The sidebar always ends in a pinned bar. In the file-tree view it is
//! the **Source Control** button; `Ctrl+G` or a click on it swaps the
//! tree for the Source Control view: a **Changes** list (working-tree
//! files) with the **Graph** bar pinned at the bottom. Opening the Graph
//! (click or `g`) grows a bottom sheet upward from that bar; the sheet
//! and the Changes list scroll independently (`Tab` switches focus).
//! `Enter` on a commit expands its changed files inline; `Enter` on any
//! file opens its unified diff in a read-only, unbound tab
//! (highlighted with the `diff` syntax hint).
//!
//! Nothing here runs at launch: no request is queued, so the CLI never
//! spawns a worker or runs `git`, until the user first opens Source
//! Control. Like directory listings the app only queues
//! [`VcsRequest`]s (`drain_vcs_requests`) and applies tagged results
//! (`apply_vcs_response`); failures set `status`, never `Err`.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use tide_buffer_api::TextBuffer;
use tide_history::History;
use tide_markdown_api::MarkdownParser;
use tide_render_model::{SidebarRow, SidebarSheet};
use tide_terminal_api::{KeyCode, KeyEvent};
use tide_vcs_api::{ChangedFile, Commit, DiffTarget, VcsQuery, VcsReply, VcsRequest, VcsResponse};

use crate::App;
use crate::types::{Action, AppError, EditorMode, FileKind};

/// Commits fetched per page.
const LOG_PAGE: usize = 100;

/// Which list the sidebar shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SidebarView {
    #[default]
    Files,
    /// Source Control: Changes list + Graph sheet.
    Commits,
}

/// Which of the two Source Control lists a row belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pane {
    Changes,
    Graph,
}

/// One selectable entry of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Item {
    /// Section label (not activatable).
    Label,
    WorkFile(usize),
    Commit(usize),
    CommitFile(usize, usize),
    More,
    /// Non-activating status row (`Loading…`, `No changes`, …).
    Info,
}

/// A list laid out as display lines: `lines[i].0` is the index into
/// `items` of the entry that line belongs to (a commit takes two).
struct Layout {
    items: Vec<Item>,
    lines: Vec<(usize, SidebarRow)>,
}

impl Layout {
    fn push(&mut self, item: Item, rows: Vec<SidebarRow>) {
        let index = self.items.len();
        self.items.push(item);
        self.lines.extend(rows.into_iter().map(|row| (index, row)));
    }

    /// Display-line range `(first, last)` of entry `item`.
    fn span(&self, item: usize) -> (usize, usize) {
        let first = self.lines.iter().position(|(i, _)| *i == item).unwrap_or(0);
        let last = self
            .lines
            .iter()
            .rposition(|(i, _)| *i == item)
            .unwrap_or(first);
        (first, last)
    }
}

/// Viewer state; `Default` is the untouched, request-free state.
#[derive(Debug, Default)]
pub(crate) struct VcsState {
    pub(crate) view: SidebarView,
    commits: Vec<Commit>,
    log_loaded: bool,
    exhausted: bool,
    work: Vec<ChangedFile>,
    work_loaded: bool,
    commit_files: HashMap<String, Vec<ChangedFile>>,
    expanded: HashSet<String>,
    /// The Graph sheet is open.
    sheet_open: bool,
    /// Keyboard focus is in the Graph sheet (else the Changes list).
    focus_sheet: bool,
    changes_sel: usize,
    changes_scroll: usize,
    graph_sel: usize,
    graph_scroll: usize,
    outbox: Vec<VcsRequest>,
    next_id: u64,
    /// Ids of replies the app still wants (anything else is stale).
    awaiting: HashSet<u64>,
}

impl VcsState {
    fn queue(&mut self, query: VcsQuery) {
        self.next_id += 1;
        self.awaiting.insert(self.next_id);
        self.outbox.push(VcsRequest {
            id: self.next_id,
            query,
        });
    }

    fn sel(&self, pane: Pane) -> usize {
        match pane {
            Pane::Changes => self.changes_sel,
            Pane::Graph => self.graph_sel,
        }
    }

    fn sel_mut(&mut self, pane: Pane) -> &mut usize {
        match pane {
            Pane::Changes => &mut self.changes_sel,
            Pane::Graph => &mut self.graph_sel,
        }
    }

    fn scroll_mut(&mut self, pane: Pane) -> &mut usize {
        match pane {
            Pane::Changes => &mut self.changes_scroll,
            Pane::Graph => &mut self.graph_scroll,
        }
    }

    fn scroll(&self, pane: Pane) -> usize {
        match pane {
            Pane::Changes => self.changes_scroll,
            Pane::Graph => self.graph_scroll,
        }
    }

    fn active_pane(&self) -> Pane {
        if self.sheet_open && self.focus_sheet {
            Pane::Graph
        } else {
            Pane::Changes
        }
    }
}

fn row(segments: Vec<(&str, &str)>, right: Vec<(String, &str)>, continuation: bool) -> SidebarRow {
    SidebarRow {
        segments: segments
            .into_iter()
            .map(|(t, s)| (t.to_owned(), s.to_owned()))
            .collect(),
        right: right.into_iter().map(|(t, s)| (t, s.to_owned())).collect(),
        continuation,
        ..SidebarRow::default()
    }
}

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// `(main, sheet)` rows of the sidebar right now (see
    /// `tide_render_model::sidebar_split`): the pinned bar exists
    /// whenever the sidebar is shown, and grows into a sheet while the
    /// Graph is open.
    pub(crate) fn sidebar_split_now(&self) -> (usize, usize) {
        let total = tide_render_model::sidebar_rows(usize::from(self.height));
        let sheet = (self.sidebar_width() > 0)
            .then_some(self.vcs.view == SidebarView::Commits && self.vcs.sheet_open);
        tide_render_model::sidebar_split(total, sheet)
    }

    /// Rows available to the Graph list inside its sheet.
    fn graph_capacity(&self) -> usize {
        self.sidebar_split_now().1.saturating_sub(1).max(1)
    }

    fn file_row(&self, file: &ChangedFile, prefix: &str) -> SidebarRow {
        let path = Path::new(&file.path);
        let name = path
            .file_name()
            .map_or_else(|| file.path.clone(), |n| n.to_string_lossy().into_owned());
        let dir = path
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let mut segments = vec![(prefix.to_owned(), "explorer_guide".to_owned())];
        if self.config.editor.file_icons {
            segments.push((
                format!("{} ", tide_explorer::file_icon(path)),
                crate::view::icon_style_for(path).to_owned(),
            ));
        }
        segments.push((name, "text".to_owned()));
        if !dir.is_empty() {
            segments.push((format!("  {dir}"), "status_position".to_owned()));
        }
        let right = if file.untracked {
            vec![("U ".to_owned(), "status_msg_ok".to_owned())]
        } else if let (Some(added), Some(removed)) = (file.added, file.removed) {
            vec![
                (format!("+{added}"), "status_msg_ok".to_owned()),
                (format!(" −{removed} "), "status_msg_err".to_owned()),
            ]
        } else {
            vec![("bin ".to_owned(), "status_position".to_owned())]
        };
        SidebarRow {
            segments,
            right,
            // The dimmed directory goes first when the row is too
            // narrow, so file names are not cut short for it.
            droppable_tail: usize::from(!dir.is_empty()),
            ..SidebarRow::default()
        }
    }

    fn changes_layout(&self) -> Layout {
        let state = &self.vcs;
        let mut layout = Layout {
            items: Vec::new(),
            lines: Vec::new(),
        };
        let count = state
            .work_loaded
            .then(|| (format!("{} ", state.work.len()), "status_position"));
        layout.push(
            Item::Label,
            vec![row(
                vec![("  Changes", "explorer_dir")],
                count.into_iter().collect(),
                false,
            )],
        );
        if !state.work_loaded {
            layout.push(
                Item::Info,
                vec![row(
                    vec![("    Loading…", "status_position")],
                    vec![],
                    false,
                )],
            );
        } else if state.work.is_empty() {
            layout.push(
                Item::Info,
                vec![row(
                    vec![("    Working tree clean", "status_position")],
                    vec![],
                    false,
                )],
            );
        }
        for (index, file) in state.work.iter().enumerate() {
            let line = self.file_row(file, "    ");
            layout.push(Item::WorkFile(index), vec![line]);
        }
        layout
    }

    fn graph_layout(&self) -> Layout {
        let state = &self.vcs;
        let mut layout = Layout {
            items: Vec::new(),
            lines: Vec::new(),
        };
        if !state.log_loaded {
            layout.push(
                Item::Info,
                vec![row(vec![("  Loading…", "status_position")], vec![], false)],
            );
        } else if state.commits.is_empty() {
            layout.push(
                Item::Info,
                vec![row(
                    vec![("  No commits yet", "status_position")],
                    vec![],
                    false,
                )],
            );
        }
        let last = state.commits.len().saturating_sub(1);
        for (index, commit) in state.commits.iter().enumerate() {
            let node_style = if commit.is_agent {
                "status_msg_warn"
            } else {
                "explorer_dir"
            };
            let node = if index == 0 { "◉" } else { "●" };
            let mut right: Vec<(String, &str)> = commit
                .refs
                .iter()
                .map(|label| (format!(" {label} "), "mode_normal"))
                .collect();
            if commit.is_agent {
                right.push((" ✦ ".to_owned(), "status_msg_warn"));
            }
            let more_below = index < last || (state.log_loaded && !state.exhausted);
            let rail = if more_below || state.expanded.contains(&commit.hash) {
                "  │  "
            } else {
                "     "
            };
            let meta = format!("{} · {} · {}", commit.short, commit.author, commit.date);
            let lines = vec![
                row(
                    vec![
                        ("  ", "text"),
                        (node, node_style),
                        ("  ", "text"),
                        (commit.subject.as_str(), "text"),
                    ],
                    right,
                    false,
                ),
                row(
                    vec![(rail, "explorer_guide"), (meta.as_str(), "status_position")],
                    vec![],
                    true,
                ),
            ];
            layout.push(Item::Commit(index), lines);
            if state.expanded.contains(&commit.hash) {
                match state.commit_files.get(&commit.hash) {
                    Some(files) => {
                        for (f, file) in files.iter().enumerate() {
                            let line = self.file_row(file, "  │    ");
                            layout.push(Item::CommitFile(index, f), vec![line]);
                        }
                    }
                    None => layout.push(
                        Item::Info,
                        vec![row(
                            vec![("  │    Loading…", "status_position")],
                            vec![],
                            false,
                        )],
                    ),
                }
            }
        }
        if state.log_loaded && !state.exhausted && !state.commits.is_empty() {
            layout.push(
                Item::More,
                vec![row(
                    vec![("     Load more…", "status_position")],
                    vec![],
                    false,
                )],
            );
        }
        layout
    }

    fn layout_of(&self, pane: Pane) -> Layout {
        match pane {
            Pane::Changes => self.changes_layout(),
            Pane::Graph => self.graph_layout(),
        }
    }

    fn pane_capacity(&self, pane: Pane) -> usize {
        match pane {
            Pane::Changes => self.explorer_rows_visible(),
            Pane::Graph => self.graph_capacity(),
        }
    }

    /// Requests queued for the VCS worker (drained by the CLI pump).
    pub fn drain_vcs_requests(&mut self) -> Vec<VcsRequest> {
        std::mem::take(&mut self.vcs.outbox)
    }

    /// `Ctrl+G` / the pinned bar: file tree ⇄ Source Control. Opening
    /// it queues the working-tree status (every time) and the log (first
    /// time only): these are the first git requests of the session.
    pub(crate) fn toggle_commits_view(&mut self) -> Action {
        if self.vcs.view != SidebarView::Files {
            self.vcs.view = SidebarView::Files;
            self.vcs.sheet_open = false;
            self.vcs.focus_sheet = false;
            return Action::Redraw;
        }
        self.show_explorer = true;
        self.reflow_sidebar();
        if self.sidebar_width() == 0 {
            self.show_explorer = false;
            self.status = "Source control needs an open folder".to_owned();
            return Action::Redraw;
        }
        self.vcs.view = SidebarView::Commits;
        self.vcs.changes_sel = 0;
        self.vcs.changes_scroll = 0;
        self.vcs.focus_sheet = false;
        self.focus_explorer();
        self.vcs.queue(VcsQuery::Files(DiffTarget::Working));
        if !self.vcs.log_loaded {
            self.vcs.queue(VcsQuery::Log {
                skip: 0,
                limit: LOG_PAGE,
            });
        }
        Action::Redraw
    }

    /// Opens or closes the Graph sheet (the pinned bar), focusing it
    /// when it opens.
    pub(crate) fn toggle_graph_sheet(&mut self) {
        self.vcs.sheet_open = !self.vcs.sheet_open;
        self.vcs.focus_sheet = self.vcs.sheet_open;
        if self.vcs.sheet_open {
            self.vcs_keep_selection_visible(Pane::Graph);
        }
        self.vcs_keep_selection_visible(Pane::Changes);
    }

    /// Applies one worker result; `true` when it changed the view.
    pub fn apply_vcs_response(&mut self, response: VcsResponse) -> bool {
        if !self.vcs.awaiting.remove(&response.id) {
            return false;
        }
        let reply = match response.reply {
            Ok(reply) => reply,
            Err(message) => {
                self.status = format!("git: {message}");
                // Stop showing "Loading…" forever.
                self.vcs.work_loaded = true;
                self.vcs.log_loaded = true;
                self.vcs.exhausted = true;
                return true;
            }
        };
        match reply {
            VcsReply::Log { skip, commits } => {
                if skip == 0 {
                    self.vcs.commits.clear();
                }
                self.vcs.exhausted = commits.len() < LOG_PAGE;
                self.vcs.commits.extend(commits);
                self.vcs.log_loaded = true;
            }
            VcsReply::Files(DiffTarget::Working, files) => {
                self.vcs.work = files;
                self.vcs.work_loaded = true;
            }
            VcsReply::Files(DiffTarget::Commit(hash), files) => {
                self.vcs.commit_files.insert(hash, files);
            }
            VcsReply::Diff { target, path, text } => {
                let title = match &target {
                    DiffTarget::Commit(hash) => {
                        format!("{} {path}", hash.chars().take(7).collect::<String>())
                    }
                    DiffTarget::Working => format!("working {path}"),
                };
                if let Err(error) = self.open_diff_tab(title, &text) {
                    self.status = error.to_string();
                }
            }
        }
        true
    }

    /// The pinned bottom bar / Graph sheet for the overlay. In the file
    /// tree view it is the Source Control button; `None` when no
    /// sidebar is drawn.
    pub(crate) fn vcs_sheet(&self) -> Option<SidebarSheet> {
        let (_, sheet_rows) = self.sidebar_split_now();
        if sheet_rows == 0 {
            return None;
        }
        let state = &self.vcs;
        let seg = |t: &str, s: &str| (t.to_owned(), s.to_owned());
        if state.view == SidebarView::Files {
            let right = if state.work_loaded {
                vec![seg(&format!("{} ", state.work.len()), "status_position")]
            } else {
                vec![seg("Ctrl+G ", "status_position")]
            };
            return Some(SidebarSheet {
                title: vec![
                    seg("⎇  ", "explorer_dir"),
                    seg("Source Control", "explorer_dir"),
                ],
                title_right: right,
                ..SidebarSheet::default()
            });
        }
        let layout = self.graph_layout();
        let selected_item = state.graph_sel.min(layout.items.len().saturating_sub(1));
        let selected = layout.span(selected_item).0;
        let cap = self.graph_capacity();
        let scroll = state
            .graph_scroll
            .min(layout.lines.len().saturating_sub(cap));
        let right = if state.log_loaded {
            vec![seg(&format!("{} ", state.commits.len()), "status_position")]
        } else {
            Vec::new()
        };
        Some(SidebarSheet {
            title: vec![
                seg(if state.sheet_open { "▾ " } else { "▴ " }, "explorer_dir"),
                seg("Graph", "explorer_dir"),
            ],
            title_right: right,
            open: state.sheet_open,
            rows: layout.lines.into_iter().map(|(_, row)| row).collect(),
            selected,
            scroll,
            focused: state.sheet_open && state.focus_sheet,
        })
    }

    /// Main-list rows for the Source Control view:
    /// `(rows, selected, header, scroll)`.
    pub(crate) fn vcs_sidebar(&self) -> Option<(Vec<SidebarRow>, usize, String, usize)> {
        if self.vcs.view == SidebarView::Files {
            return None;
        }
        let layout = self.changes_layout();
        let selected_item = self
            .vcs
            .changes_sel
            .min(layout.items.len().saturating_sub(1));
        let selected = layout.span(selected_item).0;
        let cap = self.explorer_rows_visible();
        let scroll = self
            .vcs
            .changes_scroll
            .min(layout.lines.len().saturating_sub(cap));
        let rows = layout.lines.into_iter().map(|(_, row)| row).collect();
        Some((rows, selected, "Source Control".to_owned(), scroll))
    }

    fn vcs_keep_selection_visible(&mut self, pane: Pane) {
        let layout = self.layout_of(pane);
        let cap = self.pane_capacity(pane);
        let item = self.vcs.sel(pane).min(layout.items.len().saturating_sub(1));
        *self.vcs.sel_mut(pane) = item;
        let (first, last) = layout.span(item);
        let scroll = self.vcs.scroll_mut(pane);
        if first < *scroll {
            *scroll = first;
        } else if last >= *scroll + cap {
            *scroll = last + 1 - cap;
        }
        *scroll = (*scroll).min(layout.lines.len().saturating_sub(cap));
    }

    /// Re-requests the working status and the first log page.
    fn vcs_refresh(&mut self) {
        self.vcs.work_loaded = false;
        self.vcs.log_loaded = false;
        self.vcs.commit_files.clear();
        self.vcs.queue(VcsQuery::Files(DiffTarget::Working));
        self.vcs.queue(VcsQuery::Log {
            skip: 0,
            limit: LOG_PAGE,
        });
    }

    /// Keys while the sidebar is focused on the Source Control view.
    pub(crate) fn handle_vcs_key(&mut self, key: &KeyEvent) -> Action {
        let pane = self.vcs.active_pane();
        let layout = self.layout_of(pane);
        let len = layout.items.len();
        let page = self.pane_capacity(pane);
        let step = |app: &mut Self, to: usize| {
            *app.vcs.sel_mut(pane) = to.min(len.saturating_sub(1));
            app.vcs_keep_selection_visible(pane);
            Action::Redraw
        };
        let sel = self.vcs.sel(pane);
        match key.code {
            KeyCode::Esc => {
                self.focus_document();
                Action::Redraw
            }
            KeyCode::Tab if self.vcs.sheet_open => {
                self.vcs.focus_sheet = !self.vcs.focus_sheet;
                Action::Redraw
            }
            KeyCode::Char('g') if !key.modifiers.control() => {
                self.toggle_graph_sheet();
                Action::Redraw
            }
            KeyCode::Up => step(self, sel.saturating_sub(1)),
            KeyCode::Down => step(self, sel + 1),
            KeyCode::PageUp => step(self, sel.saturating_sub(page)),
            KeyCode::PageDown => step(self, sel + page),
            KeyCode::Home => step(self, 0),
            KeyCode::End => step(self, len.saturating_sub(1)),
            KeyCode::Enter | KeyCode::Right => self.vcs_activate(pane, sel),
            KeyCode::Left => {
                // Collapse an expanded commit.
                if let Some(Item::Commit(index)) = layout.items.get(sel)
                    && self.vcs.expanded.contains(&self.vcs.commits[*index].hash)
                {
                    return self.vcs_activate(pane, sel);
                }
                Action::None
            }
            KeyCode::Char('r') if !key.modifiers.control() => {
                self.vcs_refresh();
                self.status = "Refreshing source control…".to_owned();
                Action::Redraw
            }
            _ => Action::None,
        }
    }

    /// Activates entry `index` of `pane` (Enter/click): opens a file's
    /// diff, expands/collapses a commit, pages the log.
    pub(crate) fn vcs_activate(&mut self, pane: Pane, index: usize) -> Action {
        let layout = self.layout_of(pane);
        let Some(item) = layout.items.get(index).cloned() else {
            return Action::None;
        };
        *self.vcs.sel_mut(pane) = index;
        match item {
            Item::WorkFile(file) => {
                let path = self.vcs.work[file].path.clone();
                self.vcs.queue(VcsQuery::Diff(DiffTarget::Working, path));
            }
            Item::Commit(commit) => {
                let hash = self.vcs.commits[commit].hash.clone();
                if !self.vcs.expanded.remove(&hash) {
                    if !self.vcs.commit_files.contains_key(&hash) {
                        self.vcs
                            .queue(VcsQuery::Files(DiffTarget::Commit(hash.clone())));
                    }
                    self.vcs.expanded.insert(hash);
                }
            }
            Item::CommitFile(commit, file) => {
                let hash = self.vcs.commits[commit].hash.clone();
                let path = self
                    .vcs
                    .commit_files
                    .get(&hash)
                    .and_then(|files| files.get(file))
                    .map(|f| f.path.clone());
                if let Some(path) = path {
                    self.vcs
                        .queue(VcsQuery::Diff(DiffTarget::Commit(hash), path));
                }
            }
            Item::More => {
                let skip = self.vcs.commits.len();
                self.vcs.queue(VcsQuery::Log {
                    skip,
                    limit: LOG_PAGE,
                });
            }
            Item::Label | Item::Info => return Action::Redraw,
        }
        self.vcs_keep_selection_visible(pane);
        Action::Redraw
    }

    /// Mouse wheel over a Source Control list.
    pub(crate) fn vcs_wheel(&mut self, pane: Pane, down: bool, lines: usize) {
        let total = self.layout_of(pane).lines.len();
        let max = total.saturating_sub(self.pane_capacity(pane));
        let scroll = self.vcs.scroll_mut(pane);
        *scroll = if down {
            (*scroll + lines).min(max)
        } else {
            scroll.saturating_sub(lines)
        };
    }

    /// A click on sidebar row `row` (row 0 = header) while the Source
    /// Control view is shown. Returns `None` when the click is not on
    /// the Source Control UI.
    pub(crate) fn vcs_click(&mut self, row: usize) -> Option<Action> {
        let (main_rows, sheet_rows) = self.sidebar_split_now();
        if sheet_rows > 0 && row >= main_rows {
            if row == main_rows {
                self.toggle_graph_sheet();
                self.focus_explorer();
                return Some(Action::Redraw);
            }
            if !self.vcs.sheet_open {
                return Some(Action::Redraw);
            }
            self.focus_explorer();
            self.vcs.focus_sheet = true;
            let layout = self.graph_layout();
            let line = self.vcs.scroll(Pane::Graph) + (row - main_rows - 1);
            return Some(match layout.lines.get(line) {
                Some((item, _)) => self.vcs_activate(Pane::Graph, *item),
                None => Action::Redraw,
            });
        }
        if row == 0 {
            // The header acts as a back button to the file tree.
            self.focus_explorer();
            return Some(self.toggle_commits_view());
        }
        self.focus_explorer();
        self.vcs.focus_sheet = false;
        let layout = self.changes_layout();
        let line = self.vcs.scroll(Pane::Changes) + (row - 1);
        Some(match layout.lines.get(line) {
            Some((item, _)) => self.vcs_activate(Pane::Changes, *item),
            None => Action::Redraw,
        })
    }

    /// Which list a sidebar row (row 0 = header) belongs to.
    pub(crate) fn vcs_pane_at(&self, row: usize) -> Pane {
        let (main_rows, sheet_rows) = self.sidebar_split_now();
        if sheet_rows > 0 && row > main_rows && self.vcs.sheet_open {
            Pane::Graph
        } else {
            Pane::Changes
        }
    }

    /// Opens `text` as a read-only, unbound diff tab named `title`.
    pub(crate) fn open_diff_tab(&mut self, title: String, text: &str) -> Result<(), AppError> {
        // Re-opening the same diff replaces the live tab's text instead
        // of stacking duplicates.
        if self.virtual_title.as_deref() != Some(title.as_str()) && !self.is_blank_document() {
            self.park_active_into_new_tab();
        } else {
            self.capture_current_view_state();
        }
        self.replace_buffer_contents(text)?;
        self.collapsed_details.clear();
        self.pending_reveal = None;
        self.history = History::new();
        self.edit_group = None;
        self.pending_quit = false;
        self.save_overwrite_armed = false;
        self.find = None;
        self.outline = None;
        self.palette = None;
        self.newfile = None;
        self.cursor = 0;
        self.selection_anchor = None;
        self.scroll_line = 0;
        self.path = None;
        self.virtual_title = Some(title);
        self.file_kind = FileKind::Code;
        self.over_markdown_limit = false;
        self.read_only = true;
        self.image_preview = false;
        self.mode = EditorMode::Normal;
        self.saved_disk_state = None;
        self.badges.hint_pending = true;
        self.badges.seen_refresh = false;
        self.refresh_force_sync()?;
        self.capture_current_view_state();
        self.focus_document();
        Ok(())
    }
}
