//! tide-session: open-document / session state model.
//!
//! A pure value type tracking the set of open paths (first-opened order),
//! the most-recently-used order, the active path, and per-document view
//! states. Invariants: every open path appears exactly once in both lists;
//! `active` is `None` (no open paths) or one of the open paths. Closing
//! the active path activates the most-recent remaining path.
//!
//! Modules: [`model`] (session + view state), [`snapshot`] (serialisable
//! snapshot with sanitise/prune), and [`store`] (TOML persistence).

#![forbid(unsafe_code)]

pub mod model;
pub mod snapshot;
pub mod store;

pub use model::{DocumentViewState, Session};
pub use snapshot::SessionSnapshot;
pub use store::{
    SESSION_FILE_NAME, SessionStoreError, SessionTomlError, default_session_path,
    load_restored_session, load_session, resolve_config_dir, save_session,
    session_path_with_config_dir,
};
