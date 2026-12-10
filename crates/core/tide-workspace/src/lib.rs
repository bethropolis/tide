//! tide-workspace: multi-root workspace model.
//!
//! A pure value type holding an insertion-ordered, de-duplicated list of
//! root paths. No filesystem access: equality/dedup use [`Path`]
//! equality, which is lexical (component-based), so `/a/b` and `/a/b/`
//! are the same root, but symlinks or `..` segments are *not* resolved.
//!
//! Modules: [`model`] (workspace), [`snapshot`] (serialisable snapshot
//! with sanitise/prune), and [`store`] (TOML persistence).

#![forbid(unsafe_code)]

pub mod model;
pub mod snapshot;
pub mod store;

pub use model::Workspace;
pub use snapshot::WorkspaceSnapshot;
pub use store::{
    WORKSPACE_FILE_NAME, WorkspaceStoreError, WorkspaceTomlError, default_workspace_path,
    load_restored_workspace, load_workspace_snapshot, resolve_config_dir, save_workspace_snapshot,
    workspace_path_with_config_dir,
};
