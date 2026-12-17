//! Source-control sidebar (Zed-style **Changes** and **History** tabs),
//! the bottom button strip, and read-only diff tabs.
//!
//! `Ctrl+G` (or the git button of the strip) swaps the file tree for
//! the Source Control view: its header row becomes a two-tab bar —
//! **Changes** (working-tree files) and **History** (the commit list,
//! newest first, `subject` over `author • time • hash`). Each tab keeps
//! its own selection and scroll (`Tab` switches). `Enter` / a click on
//! a changed file opens its unified diff, on a commit the whole
//! commit's diff ("View Commit Diff"), in a read-only, unbound tab
//! highlighted with the `diff` syntax hint.
//!
//! The bottom row of every sidebar view is a strip of buttons (files,
//! source control, outline, find files, help) that mirror their
//! keyboard shortcuts; the active view's button is highlighted.
//!
//! Nothing here runs at launch: no request is queued, so the CLI never
//! spawns a worker or runs `git`, until the user first opens Source
//! Control (the `Changes` status) or its History tab (the log). Like
//! directory listings the app only queues [`VcsRequest`]s
//! (`drain_vcs_requests`) and applies tagged results
//! (`apply_vcs_response`); failures set `status`, never `Err`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use tide_buffer_api::TextBuffer;
use tide_history::History;
use tide_markdown_api::MarkdownParser;
use tide_render_model::{DecodedPixels, SidebarAvatar, SidebarCell, SidebarRow};
use tide_terminal_api::{KeyCode, KeyEvent};
use tide_vcs_api::{
    ChangedFile, Commit, CommitAuthor, DiffTarget, VcsQuery, VcsReply, VcsRequest, VcsResponse,
};

use crate::App;
use crate::types::{Action, AppError, EditorMode, FileKind};

/// Commits fetched per page.
const LOG_PAGE: usize = 100;

/// Which list the sidebar shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SidebarView {
    #[default]
    Files,
    /// Source Control, **Changes** tab.
    Changes,
    /// Source Control, **History** tab.
    History,
}

impl SidebarView {
    /// The Source Control tab this view is, if any.
    pub(crate) fn pane(self) -> Option<Pane> {
        match self {
            Self::Files => None,
            Self::Changes => Some(Pane::Changes),
            Self::History => Some(Pane::History),
        }
    }
}

/// The two Source Control lists (tabs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pane {
    Changes,
    History,
}

/// A button of the bottom strip, in display order (trailing ones are
/// dropped first when the sidebar is too narrow).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StripButton {
    Files,
    SourceControl,
    Outline,
    Find,
    Help,
}

const STRIP: [StripButton; 5] = [
    StripButton::Files,
    StripButton::SourceControl,
    StripButton::Outline,
    StripButton::Find,
    StripButton::Help,
];

/// Narrowest cell a strip button may get (glyph + a space each side).
const STRIP_CELL_MIN: usize = 3;

impl StripButton {
    /// Nerd Font glyphs when `file_icons` is on, plain characters otherwise.
    fn glyph(self, nerd: bool) -> &'static str {
        match (self, nerd) {
            (Self::Files, true) => "\u{f07b}",
            (Self::SourceControl, true) => "\u{e725}",
            (Self::Outline, true) => "\u{f0ca}",
            (Self::Find, true) => "\u{f002}",
            (Self::Help, true) => "\u{f059}",
            (Self::Files, false) => "▤",
            (Self::SourceControl, false) => "⎇",
            (Self::Outline, false) => "≡",
            (Self::Find, false) => "/",
            (Self::Help, false) => "?",
        }
    }
}

/// One selectable entry of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Item {
    /// Section label (not activatable).
    Label,
    WorkFile(usize),
    Commit(usize),
    More,
    /// Non-activating status row (`Loading…`, `No changes`, …).
    Info,
}

/// A list laid out as display lines. Geometry (`starts`, `total`) is
/// kept for every entry; the rows themselves only for the entries a
/// caller asked for (all of them for the short Changes list, the
/// visible window for History), so a 3000-commit log costs a few
/// integers per commit instead of three formatted rows.
struct Layout {
    items: Vec<Item>,
    /// First display line of each entry.
    starts: Vec<usize>,
    /// Total display lines.
    total: usize,
    /// Built rows, contiguous from display line `rows_from`.
    rows: Vec<SidebarRow>,
    rows_from: usize,
}

impl Layout {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            starts: Vec::new(),
            total: 0,
            rows: Vec::new(),
            rows_from: 0,
        }
    }

    /// Adds an entry with its rows built.
    fn push(&mut self, item: Item, rows: Vec<SidebarRow>) {
        if self.rows.is_empty() {
            self.rows_from = self.total;
        }
        self.items.push(item);
        self.starts.push(self.total);
        self.total += rows.len();
        self.rows.extend(rows);
    }

    /// Adds an entry of `lines` display lines whose rows are built (by
    /// `build`) only when they overlap the display-line `window`.
    fn push_in(
        &mut self,
        item: Item,
        lines: usize,
        window: Option<(usize, usize)>,
        build: impl FnOnce() -> Vec<SidebarRow>,
    ) {
        let first = self.total;
        let wanted = window.is_some_and(|(lo, hi)| first < hi && first + lines > lo);
        if wanted {
            self.push(item, build());
            debug_assert_eq!(self.total, first + lines);
        } else {
            self.items.push(item);
            self.starts.push(first);
            self.total += lines;
        }
    }

    /// Display-line range `(first, last)` of entry `item`.
    fn span(&self, item: usize) -> (usize, usize) {
        let first = self.starts.get(item).copied().unwrap_or(0);
        let end = self.starts.get(item + 1).copied().unwrap_or(self.total);
        (first, end.saturating_sub(1).max(first))
    }

    /// The entry display line `line` belongs to.
    fn item_at(&self, line: usize) -> Option<usize> {
        (line < self.total).then(|| self.starts.partition_point(|&start| start <= line) - 1)
    }
}

/// Rows for the Source Control sidebar, windowed (see `vcs_sidebar`).
pub(crate) struct VcsSidebar {
    pub(crate) rows: Vec<SidebarRow>,
    pub(crate) selected: usize,
    pub(crate) scroll: usize,
    pub(crate) window_start: usize,
    pub(crate) total: usize,
}

/// Viewer state; `Default` is the untouched, request-free state.
#[derive(Debug, Default)]
pub(crate) struct VcsState {
    pub(crate) view: SidebarView,
    /// The tab Source Control reopens on.
    last_pane: Option<Pane>,
    commits: Vec<Commit>,
    log_loaded: bool,
    exhausted: bool,
    work: Vec<ChangedFile>,
    work_loaded: bool,
    changes_sel: usize,
    changes_scroll: usize,
    history_sel: usize,
    history_scroll: usize,
    outbox: Vec<VcsRequest>,
    next_id: u64,
    /// Ids of replies the app still wants (anything else is stale).
    awaiting: HashMap<u64, VcsQuery>,
    /// Subset of `awaiting` whose failure is silent (cosmetic lookups).
    cosmetic: HashSet<u64>,
    /// Hosting-service author per full commit hash.
    authors: HashMap<String, CommitAuthor>,
    /// Decoded avatar per URL (`None` = asked for, not arrived/failed).
    avatars: HashMap<String, Option<Arc<DecodedPixels>>>,
    /// Log pages (`skip`) whose author lookup is in flight.
    author_pages: HashSet<usize>,
    /// A further log page has been requested and not yet answered.
    loading_more: bool,
}

impl VcsState {
    fn queue(&mut self, query: VcsQuery) {
        self.next_id += 1;
        self.awaiting.insert(self.next_id, query.clone());
        self.outbox.push(VcsRequest {
            id: self.next_id,
            query,
        });
    }

    fn queue_cosmetic(&mut self, query: VcsQuery) {
        self.queue(query);
        self.cosmetic.insert(self.next_id);
    }

    fn sel(&self, pane: Pane) -> usize {
        match pane {
            Pane::Changes => self.changes_sel,
            Pane::History => self.history_sel,
        }
    }

    fn sel_mut(&mut self, pane: Pane) -> &mut usize {
        match pane {
            Pane::Changes => &mut self.changes_sel,
            Pane::History => &mut self.history_sel,
        }
    }

    fn scroll_mut(&mut self, pane: Pane) -> &mut usize {
        match pane {
            Pane::Changes => &mut self.changes_scroll,
            Pane::History => &mut self.history_scroll,
        }
    }

    fn scroll(&self, pane: Pane) -> usize {
        match pane {
            Pane::Changes => self.changes_scroll,
            Pane::History => self.history_scroll,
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

fn plural(n: i64, unit: &str) -> String {
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

/// Zed-style relative time (`3 min ago`, `Yesterday`, `2 weeks ago`).
/// Pure so it can be tested; "yesterday" is the 24–48 h window (no
/// calendar/timezone needed).
pub(crate) fn relative_time(then: i64, now: i64) -> String {
    const MIN: i64 = 60;
    const HOUR: i64 = 60 * MIN;
    const DAY: i64 = 24 * HOUR;
    let delta = now.saturating_sub(then);
    if delta < MIN {
        "just now".to_owned()
    } else if delta < HOUR {
        format!("{} min ago", delta / MIN)
    } else if delta < DAY {
        plural(delta / HOUR, "hour")
    } else if delta < 2 * DAY {
        "Yesterday".to_owned()
    } else if delta < 14 * DAY {
        plural(delta / DAY, "day")
    } else if delta < 60 * DAY {
        plural(delta / (7 * DAY), "week")
    } else if delta < 365 * DAY {
        plural(delta / (30 * DAY), "month")
    } else {
        plural(delta / (365 * DAY), "year")
    }
}

/// Test hook: "now" for building fixtures relative to the clock the
/// layout uses.
#[cfg(test)]
pub(crate) fn unix_now_for_tests() -> i64 {
    unix_now()
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// `(main, strip)` rows of the sidebar right now (see
    /// `tide_render_model::sidebar_split`): the button strip exists
    /// whenever the sidebar is shown and tall enough.
    pub(crate) fn sidebar_split_now(&self) -> (usize, usize) {
        let total = tide_render_model::sidebar_rows(usize::from(self.height));
        tide_render_model::sidebar_split(total, self.sidebar_width() > 0)
    }

    /// Strip buttons that fit the current sidebar width.
    fn strip_buttons(&self) -> Vec<StripButton> {
        let width = self.sidebar_width();
        let rows = usize::from(self.height);
        let inset = tide_render_model::sidebar_inset(width, rows);
        let content = width.saturating_sub(1 + 2 * inset);
        let fit = (content / STRIP_CELL_MIN).clamp(1, STRIP.len());
        STRIP[..fit].to_vec()
    }

    /// The bottom button strip for the overlay (empty when no strip row
    /// is available).
    pub(crate) fn sidebar_strip_cells(&self) -> Vec<SidebarCell> {
        if self.sidebar_split_now().1 == 0 {
            return Vec::new();
        }
        let nerd = self.config.editor.file_icons;
        self.strip_buttons()
            .into_iter()
            .map(|button| SidebarCell {
                text: button.glyph(nerd).to_owned(),
                active: match button {
                    StripButton::Files => self.vcs.view == SidebarView::Files,
                    StripButton::SourceControl => self.vcs.view != SidebarView::Files,
                    _ => false,
                },
            })
            .collect()
    }

    /// The Changes / History tab bar (empty in the file-tree view).
    pub(crate) fn sidebar_tab_cells(&self) -> Vec<SidebarCell> {
        let Some(active) = self.vcs.view.pane() else {
            return Vec::new();
        };
        let changes = if self.vcs.work_loaded && !self.vcs.work.is_empty() {
            format!("Changes {}", self.vcs.work.len())
        } else {
            "Changes".to_owned()
        };
        vec![
            SidebarCell {
                text: changes,
                active: active == Pane::Changes,
            },
            SidebarCell {
                text: "History".to_owned(),
                active: active == Pane::History,
            },
        ]
    }

    fn file_row(&self, file: &ChangedFile) -> SidebarRow {
        let path = Path::new(&file.path);
        let name = path
            .file_name()
            .map_or_else(|| file.path.clone(), |n| n.to_string_lossy().into_owned());
        let dir = path
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let mut segments = vec![("  ".to_owned(), "text".to_owned())];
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
        let mut layout = Layout::new();
        if !state.work_loaded {
            layout.push(
                Item::Info,
                vec![row(vec![("  Loading…", "status_position")], vec![], false)],
            );
            return layout;
        }
        if state.work.is_empty() {
            layout.push(
                Item::Info,
                vec![row(
                    vec![("  Working tree clean", "status_position")],
                    vec![],
                    false,
                )],
            );
            return layout;
        }
        // Zed groups the list: tracked changes first, then new files.
        let groups: [(&str, bool); 2] = [("Tracked", false), ("Untracked", true)];
        for (label, untracked) in groups {
            let members: Vec<usize> = state
                .work
                .iter()
                .enumerate()
                .filter(|(_, file)| file.untracked == untracked)
                .map(|(index, _)| index)
                .collect();
            if members.is_empty() {
                continue;
            }
            layout.push(
                Item::Label,
                vec![row(
                    vec![(&format!("  {label}"), "explorer_dir")],
                    vec![(format!("{} ", members.len()), "status_position")],
                    false,
                )],
            );
            for index in members {
                let line = self.file_row(&state.work[index]);
                layout.push(Item::WorkFile(index), vec![line]);
            }
        }
        layout
    }

    /// The History list. Rows are built only for entries overlapping
    /// the display-line `window` (none when `None`); geometry covers
    /// the whole log.
    fn history_layout(&self, window: Option<(usize, usize)>) -> Layout {
        let state = &self.vcs;
        let mut layout = Layout::new();
        if !state.log_loaded {
            layout.push_in(Item::Info, 1, window, || {
                vec![row(vec![("  Loading…", "status_position")], vec![], false)]
            });
        } else if state.commits.is_empty() {
            layout.push_in(Item::Info, 1, window, || {
                vec![row(
                    vec![("  No commits yet", "status_position")],
                    vec![],
                    false,
                )]
            });
        }
        let now = unix_now();
        let gutter = self.native_graphics_enabled();
        for (index, commit) in state.commits.iter().enumerate() {
            layout.push_in(Item::Commit(index), 3, window, || {
                self.commit_rows(commit, now, gutter)
            });
        }
        if state.log_loaded && !state.exhausted && !state.commits.is_empty() {
            layout.push_in(Item::More, 1, window, || {
                vec![row(
                    vec![("  Load more…", "status_position")],
                    vec![],
                    false,
                )]
            });
        }
        layout
    }

    /// The three display rows of one commit.
    fn commit_rows(&self, commit: &Commit, now: i64, gutter: bool) -> Vec<SidebarRow> {
        // Like Zed, the subject owns the line; only the agent marker
        // sits at the right edge (branch labels are not shown).
        let mut right: Vec<(String, &str)> = Vec::new();
        if commit.is_agent {
            right.push((" ✦ ".to_owned(), "status_msg_warn"));
        }
        let when = relative_time(commit.timestamp, now);
        // With graphics, a 4-cell gutter holds the avatar; until (or
        // unless) it arrives, the author's initials stand in.
        let has_avatar = self.avatar_of(commit).is_some();
        let (pad_top, pad_bottom) = if !gutter {
            ("  ".to_owned(), "  ".to_owned())
        } else if has_avatar {
            (" ".repeat(7), " ".repeat(7))
        } else {
            (format!("   {:<4}", initials(&commit.author)), " ".repeat(7))
        };
        vec![
            row(
                vec![
                    (pad_top.as_str(), "status_position"),
                    (commit.subject.as_str(), "text"),
                ],
                right,
                false,
            ),
            SidebarRow {
                segments: vec![
                    (pad_bottom, "text".to_owned()),
                    (commit.author.clone(), "status_position".to_owned()),
                    (format!(" • {when}"), "status_position".to_owned()),
                    (format!(" • {}", commit.short), "status_position".to_owned()),
                ],
                // Narrow sidebars shed the hash, then the time.
                droppable_tail: 2,
                continuation: true,
                ..SidebarRow::default()
            },
            // A blank row of breathing space: part of the entry (it
            // shares the selection wash), so commits read apart.
            row(vec![("", "text")], vec![], true),
        ]
    }

    /// Layout of `pane`; `window` (display lines) limits which History
    /// rows are built.
    fn layout_of(&self, pane: Pane, window: Option<(usize, usize)>) -> Layout {
        match pane {
            Pane::Changes => self.changes_layout(),
            Pane::History => self.history_layout(window),
        }
    }

    pub(crate) fn pane_capacity(&self) -> usize {
        self.explorer_rows_visible()
    }

    /// Requests queued for the VCS worker (drained by the CLI pump).
    pub fn drain_vcs_requests(&mut self) -> Vec<VcsRequest> {
        std::mem::take(&mut self.vcs.outbox)
    }

    /// `Ctrl+G`: file tree ⇄ Source Control (reopening on the tab it
    /// was left on).
    pub(crate) fn toggle_commits_view(&mut self) -> Action {
        if self.vcs.view != SidebarView::Files {
            return self.show_file_tree();
        }
        let pane = self.vcs.last_pane.unwrap_or(Pane::Changes);
        self.show_source_control(pane)
    }

    /// Back to the file tree (the files button).
    pub(crate) fn show_file_tree(&mut self) -> Action {
        self.vcs.view = SidebarView::Files;
        self.focus_explorer();
        Action::Redraw
    }

    /// Shows Source Control on `pane`. Each tab queues only what it
    /// needs: **Changes** the working status (every time it is shown),
    /// **History** the first log page (first time only) — these are the
    /// first git requests of the session.
    pub(crate) fn show_source_control(&mut self, pane: Pane) -> Action {
        if self.vcs.view == SidebarView::Files {
            self.show_explorer = true;
            self.reflow_sidebar();
            if self.sidebar_width() == 0 {
                self.show_explorer = false;
                self.status = "Source control needs an open folder".to_owned();
                return Action::Redraw;
            }
        }
        self.vcs.view = match pane {
            Pane::Changes => SidebarView::Changes,
            Pane::History => SidebarView::History,
        };
        self.vcs.last_pane = Some(pane);
        self.focus_explorer();
        match pane {
            Pane::Changes => {
                self.vcs.changes_sel = 0;
                self.vcs.changes_scroll = 0;
                self.vcs.queue(VcsQuery::Files(DiffTarget::Working));
            }
            Pane::History => {
                if !self.vcs.log_loaded {
                    self.vcs.queue(VcsQuery::Log {
                        skip: 0,
                        limit: LOG_PAGE,
                    });
                }
                self.vcs_keep_selection_visible(pane);
            }
        }
        Action::Redraw
    }

    /// Whether any worker result is still awaited for the UI to show:
    /// an off-thread render, a directory listing or a user-visible git
    /// request (cosmetic avatar lookups do not count). The CLI polls
    /// fast while this holds and idles at 200 ms otherwise.
    #[must_use]
    pub fn has_inflight_work(&self) -> bool {
        self.pending_render.is_some()
            || self.render_outbox.is_some()
            || self.highlight_inflight()
            || !self.dir_inflight.is_empty()
            || self
                .vcs
                .awaiting
                .keys()
                .any(|id| !self.vcs.cosmetic.contains(id))
    }

    /// The git worker died: forget everything awaited except the ids in
    /// `keep` (still queued for the respawned worker) so nothing polls
    /// for results that cannot arrive, and stop the "Loading…" rows.
    pub fn abandon_vcs_requests(&mut self, keep: &[u64]) {
        let lost = self.vcs.awaiting.len();
        self.vcs.awaiting.retain(|id, _| keep.contains(id));
        self.vcs.cosmetic.retain(|id| keep.contains(id));
        if self.vcs.awaiting.len() == lost {
            return;
        }
        self.vcs.work_loaded = true;
        self.vcs.log_loaded = true;
        self.vcs.loading_more = false;
        self.vcs.author_pages.clear();
        self.status = "git: worker stopped unexpectedly".to_owned();
    }

    /// Applies one worker result; `true` when it changed the view.
    pub fn apply_vcs_response(&mut self, response: VcsResponse) -> bool {
        let Some(query) = self.vcs.awaiting.remove(&response.id) else {
            return false;
        };
        let cosmetic = self.vcs.cosmetic.remove(&response.id);
        let reply = match response.reply {
            Ok(reply) => reply,
            // Avatars are decoration: a failed lookup changes nothing.
            Err(_) if cosmetic => {
                self.vcs.author_pages.clear();
                return false;
            }
            Err(message) => {
                self.status = format!("git: {message}");
                // Only the failed request's own state changes: a failed
                // diff must not end History paging, and a failed later
                // log page stays retryable.
                match query {
                    // Stop showing "Loading…" forever.
                    VcsQuery::Files(DiffTarget::Working) => self.vcs.work_loaded = true,
                    VcsQuery::Log { skip: 0, .. } => {
                        self.vcs.log_loaded = true;
                        self.vcs.exhausted = true;
                        self.vcs.loading_more = false;
                    }
                    VcsQuery::Log { .. } => self.vcs.loading_more = false,
                    _ => {}
                }
                return true;
            }
        };
        match reply {
            VcsReply::Log { skip, commits } => {
                if skip == 0 {
                    self.vcs.commits.clear();
                }
                self.vcs.loading_more = false;
                self.vcs.exhausted = commits.len() < LOG_PAGE;
                self.vcs.commits.extend(commits);
                self.vcs.log_loaded = true;
                // Avatars are only fetched where the terminal can draw
                // them, and only once the History tab asked for a page.
                let missing = self
                    .vcs
                    .commits
                    .iter()
                    .skip(skip)
                    .any(|commit| !self.vcs.authors.contains_key(&commit.hash));
                if missing {
                    self.request_authors(skip);
                }
            }
            VcsReply::Authors { skip, authors } => {
                self.vcs.author_pages.remove(&skip);
                let mut wanted = Vec::new();
                for author in authors {
                    if !self.vcs.avatars.contains_key(&author.avatar_url)
                        && !wanted.contains(&author.avatar_url)
                    {
                        wanted.push(author.avatar_url.clone());
                    }
                    self.vcs.authors.insert(author.sha.clone(), author);
                }
                for url in wanted {
                    self.vcs.avatars.insert(url.clone(), None);
                    self.vcs.queue_cosmetic(VcsQuery::Avatar(url));
                }
            }
            VcsReply::Avatar { url, image } => {
                self.vcs.avatars.insert(
                    url,
                    Some(Arc::new(DecodedPixels {
                        width: image.width,
                        height: image.height,
                        rgba: image.rgba,
                    })),
                );
            }
            VcsReply::Files(DiffTarget::Working, files) => {
                self.vcs.work = files;
                self.vcs.work_loaded = true;
            }
            // Not requested by the sidebar (a commit opens as one diff).
            VcsReply::Files(DiffTarget::Commit(_), _) => return false,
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
            VcsReply::CommitDiff { hash, text } => {
                let title = self
                    .vcs
                    .commits
                    .iter()
                    .find(|commit| commit.hash == hash)
                    .map_or_else(
                        || hash.chars().take(7).collect(),
                        |commit| format!("{} {}", commit.short, commit.subject),
                    );
                if let Err(error) = self.open_diff_tab(title, &text) {
                    self.status = error.to_string();
                }
            }
        }
        true
    }

    /// Main-list rows for the Source Control view:
    /// `(rows, selected, scroll)`; `None` in the file-tree view.
    ///
    /// Only the rows around the viewport are built (`window_start`
    /// is the display line of `rows[0]`, `total` the full line count)
    /// so a long log costs the same as a short one. The window begins
    /// at the selected entry when that entry overlaps the viewport,
    /// so the renderer can still wash its continuation lines.
    pub(crate) fn vcs_sidebar(&self) -> Option<VcsSidebar> {
        let pane = self.vcs.view.pane()?;
        let cap = self.pane_capacity();
        // Geometry first (cheap), rows for the viewport second.
        let geometry = self.layout_of(pane, None);
        let scroll = self
            .vcs
            .scroll(pane)
            .min(geometry.total.saturating_sub(cap));
        let selected_item = self
            .vcs
            .sel(pane)
            .min(geometry.items.len().saturating_sub(1));
        let selected = geometry.span(selected_item).0;
        let layout = self.layout_of(pane, Some((scroll, scroll + cap)));
        Some(VcsSidebar {
            rows: layout.rows,
            selected,
            scroll,
            window_start: layout.rows_from,
            total: layout.total,
        })
    }

    /// Queues the author lookup for log page `skip` (once at a time).
    fn request_authors(&mut self, skip: usize) {
        if self.native_graphics_enabled() && self.vcs.author_pages.insert(skip) {
            self.vcs.queue_cosmetic(VcsQuery::Authors {
                skip,
                limit: LOG_PAGE,
            });
        }
    }

    /// Whether native terminal graphics are active (avatars shown).
    pub(crate) fn native_graphics_enabled(&self) -> bool {
        self.image_resolver
            .as_ref()
            .is_some_and(|resolver| resolver.native_graphics())
    }

    fn avatar_of(&self, commit: &Commit) -> Option<Arc<DecodedPixels>> {
        let author = self.vcs.authors.get(&commit.hash)?;
        self.vcs.avatars.get(&author.avatar_url)?.clone()
    }

    /// Avatar placements for the History sidebar rows (entry first lines).
    pub(crate) fn vcs_avatars(&self) -> Vec<SidebarAvatar> {
        if self.vcs.view != SidebarView::History || !self.native_graphics_enabled() {
            return Vec::new();
        }
        let layout = self.history_layout(None);
        let cap = self.pane_capacity();
        let scroll = self
            .vcs
            .scroll(Pane::History)
            .min(layout.total.saturating_sub(cap));
        // Entries overlapping the viewport only.
        let first_item = layout.item_at(scroll).unwrap_or(0);
        let mut out = Vec::new();
        for position in first_item..layout.items.len() {
            let first = layout.span(position).0;
            if first >= scroll + cap {
                break;
            }
            if let Item::Commit(index) = layout.items[position]
                && let Some(pixels) = self
                    .vcs
                    .commits
                    .get(index)
                    .and_then(|commit| self.avatar_of(commit))
            {
                out.push(SidebarAvatar { row: first, pixels });
            }
        }
        out
    }

    fn vcs_keep_selection_visible(&mut self, pane: Pane) {
        let layout = self.layout_of(pane, None);
        let cap = self.pane_capacity();
        let item = self.vcs.sel(pane).min(layout.items.len().saturating_sub(1));
        *self.vcs.sel_mut(pane) = item;
        let (first, last) = layout.span(item);
        let scroll = self.vcs.scroll_mut(pane);
        if first < *scroll {
            *scroll = first;
        } else if last >= *scroll + cap {
            *scroll = last + 1 - cap;
        }
        *scroll = (*scroll).min(layout.total.saturating_sub(cap));
    }

    /// Re-requests what the visible tab shows.
    fn vcs_refresh(&mut self) {
        self.vcs.work_loaded = false;
        self.vcs.queue(VcsQuery::Files(DiffTarget::Working));
        if self.vcs.log_loaded || self.vcs.view == SidebarView::History {
            self.vcs.log_loaded = false;
            self.vcs.queue(VcsQuery::Log {
                skip: 0,
                limit: LOG_PAGE,
            });
        }
    }

    /// Keys while the sidebar is focused on the Source Control view.
    pub(crate) fn handle_vcs_key(&mut self, key: &KeyEvent) -> Action {
        let Some(pane) = self.vcs.view.pane() else {
            return Action::None;
        };
        let layout = self.layout_of(pane, None);
        let len = layout.items.len();
        let page = self.pane_capacity();
        let step = |app: &mut Self, to: usize| {
            *app.vcs.sel_mut(pane) = to.min(len.saturating_sub(1));
            app.vcs_keep_selection_visible(pane);
            // Arrowing onto the trailing "Load more…" row loads it.
            if pane == Pane::History && *app.vcs.sel_mut(pane) + 1 >= len {
                app.vcs_load_more();
            }
            Action::Redraw
        };
        let sel = self.vcs.sel(pane);
        match key.code {
            KeyCode::Esc => {
                self.focus_document();
                Action::Redraw
            }
            KeyCode::Tab | KeyCode::BackTab => self.show_source_control(match pane {
                Pane::Changes => Pane::History,
                Pane::History => Pane::Changes,
            }),
            KeyCode::Up => step(self, sel.saturating_sub(1)),
            KeyCode::Down => step(self, sel + 1),
            KeyCode::PageUp => step(self, sel.saturating_sub(page)),
            KeyCode::PageDown => step(self, sel + page),
            KeyCode::Home => step(self, 0),
            KeyCode::End => step(self, len.saturating_sub(1)),
            KeyCode::Enter | KeyCode::Right => self.vcs_activate(pane, sel),
            KeyCode::Char('r') if !key.modifiers.control() => {
                self.vcs_refresh();
                self.status = "Refreshing source control…".to_owned();
                Action::Redraw
            }
            _ => Action::None,
        }
    }

    /// Activates entry `index` of `pane` (Enter/click): opens a file's
    /// diff or a commit's whole diff, pages the log.
    pub(crate) fn vcs_activate(&mut self, pane: Pane, index: usize) -> Action {
        let layout = self.layout_of(pane, None);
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
                self.vcs.queue(VcsQuery::CommitDiff(hash));
            }
            Item::More => self.vcs_load_more(),
            Item::Label | Item::Info => return Action::Redraw,
        }
        self.vcs_keep_selection_visible(pane);
        Action::Redraw
    }

    /// Requests the next log page unless one is already on its way.
    fn vcs_load_more(&mut self) {
        if self.vcs.loading_more || !self.vcs.log_loaded || self.vcs.exhausted {
            return;
        }
        self.vcs.loading_more = true;
        let skip = self.vcs.commits.len();
        self.vcs.queue(VcsQuery::Log {
            skip,
            limit: LOG_PAGE,
        });
    }

    /// Infinite scroll: once History is scrolled to its last line, the
    /// next page loads without a click.
    fn vcs_autoload(&mut self) {
        if self.vcs.view != SidebarView::History || self.vcs.commits.is_empty() {
            return;
        }
        let total = self.layout_of(Pane::History, None).total;
        let max = total.saturating_sub(self.pane_capacity());
        if self.vcs.scroll(Pane::History) >= max {
            self.vcs_load_more();
        }
    }

    /// Mouse wheel over the visible Source Control list.
    pub(crate) fn vcs_wheel(&mut self, down: bool, lines: usize) {
        let Some(pane) = self.vcs.view.pane() else {
            return;
        };
        let total = self.layout_of(pane, None).total;
        let max = total.saturating_sub(self.pane_capacity());
        let scroll = self.vcs.scroll_mut(pane);
        *scroll = if down {
            (*scroll + lines).min(max)
        } else {
            scroll.saturating_sub(lines)
        };
        self.vcs_autoload();
    }

    /// A click at sidebar `column` on sidebar row `row` (row 0 = header)
    /// while the Source Control view is shown. The strip row is handled
    /// by `strip_click` first.
    pub(crate) fn vcs_click(&mut self, row: usize, column: usize) -> Option<Action> {
        let pane = self.vcs.view.pane()?;
        let (main_rows, strip_rows) = self.sidebar_split_now();
        if strip_rows > 0 && row >= main_rows {
            return Some(self.strip_click(column));
        }
        self.focus_explorer();
        if row == 0 {
            // The header row is the tab bar.
            let cells = self.sidebar_tab_cells();
            let rows = usize::from(self.height);
            return Some(
                match tide_render_model::sidebar_cell_at(
                    self.sidebar_width(),
                    rows,
                    cells.len(),
                    column,
                ) {
                    Some(0) if pane != Pane::Changes => self.show_source_control(Pane::Changes),
                    Some(1) if pane != Pane::History => self.show_source_control(Pane::History),
                    _ => Action::Redraw,
                },
            );
        }
        let layout = self.layout_of(pane, None);
        let line = self.vcs.scroll(pane) + (row - 1);
        Some(match layout.item_at(line) {
            Some(item) => self.vcs_activate(pane, item),
            None => Action::Redraw,
        })
    }

    /// A click on the bottom button strip at sidebar `column`.
    pub(crate) fn strip_click(&mut self, column: usize) -> Action {
        let buttons = self.strip_buttons();
        let rows = usize::from(self.height);
        let Some(index) =
            tide_render_model::sidebar_cell_at(self.sidebar_width(), rows, buttons.len(), column)
        else {
            return Action::Redraw;
        };
        match buttons[index] {
            StripButton::Files => self.show_file_tree(),
            StripButton::SourceControl => {
                if self.vcs.view == SidebarView::Files {
                    self.toggle_commits_view()
                } else {
                    self.focus_explorer();
                    Action::Redraw
                }
            }
            StripButton::Outline => self.toggle_outline(),
            StripButton::Find => {
                self.open_palette();
                Action::Redraw
            }
            StripButton::Help => self.open_help(),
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

/// Up to two initials of `name` (uppercase), `?` when it has none.
fn initials(name: &str) -> String {
    let mut out: String = name
        .split_whitespace()
        .filter_map(|word| word.chars().find(|c| c.is_alphanumeric()))
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if out.is_empty() {
        out.push('?');
    }
    out
}
