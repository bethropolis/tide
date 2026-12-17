//! Application state, event handling, and coordination of user-facing
//! workflows.
//!
//! Input interpretation (which key does what) lives here as a pure mapping
//! from [`tide_terminal_api`] events to editor actions, deliberately
//! separate from buffer logic so configurable keybindings can be
//! introduced later without restructuring. Editing is modal:
//! [`EditorMode::Normal`] (navigation/commands, printable keys never
//! insert) and [`EditorMode::Insert`] (typing inserts), orthogonal to
//! [`PaneFocus`] (document vs. explorer pane); the fuzzy palette is a
//! further modal overlay. See the crate README for the keymap.
//!
//! Module map (each module holds one inherent-impl block of [`App`], so
//! behaviour is unchanged from the former single-file layout):
//!
//! - `app` — struct definition, construction, accessors, wiring builders.
//! - `badges` — app-owned badge resolver state (endpoint, spec map, epoch).
//! - `input` — key mapping and top-level event dispatch.
//! - `mouse` — pointer handling (click/drag/wheel, sidebar & palette).
//! - `palette` — fuzzy palette filtering, paging, modal keys/clicks.
//! - `outline` — heading picker collection, paging, modal keys/clicks.
//! - `find` — inline find bar matching, cycling, accept/cancel, n/N repeat.
//! - `newfile` — new-file / Save-As prompt (Ctrl+N, Ctrl+S on an unnamed buffer).
//! - `help` — static keymap overlay (F1).
//! - `images` — shared block-image resolver (loader + decode cache)
//!   used by both the sync refresh path and the render worker.
//! - `explorer` — explorer sidebar tree, navigation, refresh.
//! - `session` — per-document view-state restore/save.
//! - `workspace` — multi-root workspace state restore/save.
//! - `edit` — editing operations (insert/delete/clipboard/tasks/save/open).
//! - `view` — render-model building, cursor visibility, status, overlay.
//! - `types` — [`AppError`], [`Action`], and palette state.

mod app;
mod badges;
mod diffview;
mod edit;
mod explorer;
mod find;
mod help;
mod highlight;
mod images;
mod input;
mod mouse;
mod newfile;
mod outline;
mod palette;
mod session;
mod tabs;
mod types;
mod vcs;
mod view;
mod workspace;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_badges;
#[cfg(test)]
mod tests_badges_net;
#[cfg(test)]
mod tests_click_edit;
#[cfg(test)]
mod tests_empty_help;
#[cfg(test)]
mod tests_fuzz;
#[cfg(test)]
mod tests_html_headers;
#[cfg(test)]
mod tests_incremental;
#[cfg(test)]
mod tests_lazy;
#[cfg(test)]
mod tests_line_endings;
#[cfg(test)]
mod tests_newfile;
#[cfg(test)]
mod tests_palette_index;
#[cfg(test)]
mod tests_pending_edit;
#[cfg(test)]
mod tests_prompt_render;
#[cfg(test)]
mod tests_render_offload;
#[cfg(test)]
mod tests_svg;
#[cfg(test)]
mod tests_tabs;
#[cfg(test)]
mod tests_theme_scheme;
#[cfg(test)]
mod tests_vcs;
#[cfg(test)]
mod tests_windowed;
#[cfg(test)]
mod tests_windowed_plain;

pub use app::App;
pub use badges::{
    BadgeCacheEntry, BadgeFetchData, BadgeFetchKind, BadgeRequest, BadgeResult, BadgesMode,
    default_badge_cache_path, load_badge_cache, save_badge_cache,
};
pub use highlight::{HighlightRequest, HighlightResult};
pub use images::ImageResolver;
pub use types::{
    Action, AppError, DirLister, DirListingRequest, DirListingResult, EditorMode, ImageLoader,
    ImageSource, PaneFocus, RenderOutcome, RenderRequest, RenderResult, RenderStats,
};
pub use view::AppView;
