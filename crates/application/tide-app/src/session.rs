//! Open-document session state: restoring/saving per-document view
//! state (cursor, selection anchor, scroll line).

use std::path::Path;

use tide_buffer_api::TextBuffer;
use tide_markdown_api::MarkdownParser;
use tide_session::{DocumentViewState, Session, SessionStoreError};
use tide_types::ByteOffset;

use crate::App;
use crate::types::{AppError, EditorMode};
use crate::view::snap_to_grapheme_boundary;

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Current open-document session state (open/active paths and
    /// stored per-document view states).
    #[must_use]
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Restores a previously saved [`Session`] (builder style).
    ///
    /// The restored session replaces the app's session, the currently
    /// bound path becomes its active path (opened if the restored
    /// session did not know it), and any view state stored for the
    /// bound path is applied: cursor and selection anchor are snapped
    /// *down* to grapheme boundaries and clamped to the buffer length,
    /// and `scroll_line` is clamped to the laid-out model (see
    /// `apply_document_view_state`).
    #[must_use]
    pub fn with_restored_session(mut self, session: Session) -> Self {
        self.session = session;
        if let Some(path) = self.path.clone() {
            // A restored session that binds a path starts in Normal
            // mode (as at construction); set it before any refresh
            // below so the restored layout is the rendered one.
            self.mode = EditorMode::Normal;
            if self.session.is_open(&path) {
                self.session.set_active(&path);
            } else {
                self.session.open(path.clone());
            }
            if let Some(state) = self.session.view_state(&path).cloned() {
                let _ = self.apply_document_view_state(&state);
            } else {
                let _ = self.refresh();
            }
            // Persist the snapped/clamped values back into the session
            // so the next snapshot is already sanitised.
            self.capture_current_view_state();
        }
        self
    }

    /// Captures fresh view state for the currently bound document
    /// (cursor byte, selection anchor, scroll line) into the session
    /// and saves the session snapshot to `path` via
    /// `tide_session::save_session`. The persisted snapshot is pruned
    /// of paths that no longer exist on disk (`SessionSnapshot::pruned`
    /// with `Path::exists`), so deleted or moved files — and their
    /// view states — are not carried forward; the live session is
    /// left untouched.
    ///
    /// The error type is [`SessionStoreError`] directly (not wrapped
    /// in [`AppError`]): session persistence is a composition-root
    /// concern that callers treat as non-fatal (the CLI warns and
    /// still exits cleanly), so surfacing the store error unwrapped
    /// keeps that handling simple and loss-free.
    ///
    /// # Errors
    ///
    /// Returns [`SessionStoreError`] if serialisation or I/O fails.
    pub fn save_session_to(&mut self, path: &Path) -> Result<(), SessionStoreError> {
        self.capture_current_view_state();
        // Persist a snapshot pruned of paths that no longer exist
        // (deleted/moved since they were opened); the live session is
        // left untouched. A bound document whose file was deleted
        // therefore loses its persisted view state.
        let (snapshot, _pruned) = self.session.snapshot().pruned(|p| p.exists());
        tide_session::save_session(path, &snapshot)
    }

    /// Records the live view state of the currently bound document in
    /// the session. No-op when no file is bound. The path must already
    /// be open in the session (`set_view_state` drops unknown paths).
    pub(crate) fn capture_current_view_state(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        self.session.set_view_state(DocumentViewState {
            path,
            cursor_byte: ByteOffset(self.cursor),
            anchor_byte: self.selection_anchor.map(ByteOffset),
            scroll_line: self.scroll_line,
        });
    }

    /// Applies a stored [`DocumentViewState`] to the bound document:
    /// cursor/anchor snapped down to grapheme boundaries and clamped
    /// to the text length, then a refresh, `scroll_line` clamped to
    /// the freshly laid-out model, and finally the cursor scrolled
    /// into view.
    ///
    /// Note on scroll clamping: `refresh` itself does not clamp
    /// `scroll_line`, so the clamp here is explicit (bounded by the
    /// model's line count and body rows) before
    /// `ensure_cursor_visible` makes any final adjustment.
    pub(crate) fn apply_document_view_state(
        &mut self,
        state: &DocumentViewState,
    ) -> Result<(), AppError> {
        let source = self.buffer.text();
        self.cursor = snap_to_grapheme_boundary(&source, state.cursor_byte.get());
        self.selection_anchor = state
            .anchor_byte
            .map(|anchor| snap_to_grapheme_boundary(&source, anchor.get()));
        self.scroll_line = state.scroll_line;
        self.refresh()?;
        let max_scroll = self.virtual_line_count().saturating_sub(self.body_rows());
        self.scroll_line = self.scroll_line.min(max_scroll);
        self.ensure_cursor_visible();
        Ok(())
    }
}
