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
//! - `input` — key mapping and top-level event dispatch.
//! - `mouse` — pointer handling (click/drag/wheel, sidebar & palette).
//! - `palette` — fuzzy palette filtering, paging, modal keys/clicks.
//! - `outline` — heading picker collection, paging, modal keys/clicks.
//! - `find` — inline find bar matching, cycling, accept/cancel, n/N repeat.
//! - `explorer` — explorer sidebar tree, navigation, refresh.
//! - `session` — per-document view-state restore/save.
//! - `workspace` — multi-root workspace state restore/save.
//! - `edit` — editing operations (insert/delete/clipboard/tasks/save/open).
//! - `view` — render-model building, cursor visibility, status, overlay.
//! - `types` — [`AppError`], [`Action`], and palette state.

mod app;
mod edit;
mod explorer;
mod find;
mod input;
mod mouse;
mod outline;
mod palette;
mod session;
mod types;
mod view;
mod workspace;

#[cfg(test)]
mod tests;

pub use app::App;
pub use types::{Action, AppError, EditorMode, ImageLoader, PaneFocus};
pub use view::AppView;
