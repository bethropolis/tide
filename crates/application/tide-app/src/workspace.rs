//! Multi-root workspace state: the ordered set of project roots the
//! editor knows about, restored at startup by the composition root
//! and persisted on clean exit (mirrors the session wiring in
//! [`super::session`]).
//!
//! The explorer tree itself still roots at the single startup root
//! chosen by `tide-bootstrap`; carrying additional roots here is the
//! persistence half of multiple project roots, not yet a multi-tree
//! explorer UI.

use std::path::{Path, PathBuf};

use tide_buffer_api::TextBuffer;
use tide_markdown_api::MarkdownParser;
use tide_workspace::{Workspace, WorkspaceStoreError};

use crate::App;

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Current multi-root workspace state.
    #[must_use]
    pub fn workspace(&self) -> &Workspace {
        &self.workspace
    }

    /// Attaches a restored [`Workspace`] (builder style, like
    /// [`Self::with_restored_session`]).
    #[must_use]
    pub fn with_workspace(mut self, workspace: Workspace) -> Self {
        self.workspace = workspace;
        self
    }

    /// Adds `root` to the workspace. Returns `true` if it was newly
    /// added (roots are de-duplicated by lexical `Path` equality; see
    /// `tide_workspace::Workspace::add_root`).
    pub fn add_workspace_root(&mut self, root: impl Into<PathBuf>) -> bool {
        self.workspace.add_root(root)
    }

    /// Saves the workspace snapshot to `path` via
    /// `tide_workspace::save_workspace_snapshot`. The persisted
    /// snapshot is pruned of roots that no longer exist on disk
    /// (`WorkspaceSnapshot::pruned` with `Path::exists`, exactly as
    /// [`Self::save_session_to`] prunes session paths); the live
    /// workspace is left untouched.
    ///
    /// Unlike `save_session_to` this takes `&self`: persisting a
    /// workspace needs no view-state capture first.
    ///
    /// The error type is [`WorkspaceStoreError`] directly (not wrapped
    /// in `AppError`): workspace persistence is a composition-root
    /// concern that callers treat as non-fatal (the CLI warns and
    /// still exits cleanly), mirroring `save_session_to`.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceStoreError`] if serialisation or I/O fails.
    pub fn save_workspace_to(&self, path: &Path) -> Result<(), WorkspaceStoreError> {
        let (snapshot, _pruned) = self.workspace.snapshot().pruned(|p| p.exists());
        tide_workspace::save_workspace_snapshot(path, &snapshot)
    }
}
