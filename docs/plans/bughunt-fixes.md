# Plan: fix confirmed bugs from docs/bug-log.md

Order (each = one commit-sized change, regression test first, test name `bug_bNN_*`):

- [x] **B01/B03 recoverable errors** — `crates/application/tide-app/src/input.rs::handle_event`: map `AppError::Io` from open/save/reload to `self.status` + `Ok(Action::Redraw)`. Also `crates/application/tide-cli/src/main.rs:458` (`handle_external_change`) must not `?` on IO errors. Done, plus `open_file`/`save`/`handle_external_change` themselves return status-not-error, and the CLI loop logs-and-continues on any editor error.
- [x] **B02 unsaved edits** — `edit.rs::open_file`: if `is_modified()` refuse with status "Unsaved changes — save first (Ctrl+S)". Covers palette, explorer, links.
- [x] **B05 resize** — `input.rs` Resize arm: call `ensure_cursor_visible()` after `refresh()`.
- [x] **B06 find modality** — `mouse.rs::handle_mouse_press/drag`: ignore while `self.find.is_some()`. In `open_file` and `handle_external_change`: `self.find = None; self.outline = None;` (palette recompute is already handled; wheel/move also ignored).
- [x] **B04 atomic save** — `edit.rs::save`: temp sibling + rename, copy permissions (mirror `tide-session/src/store.rs::atomic_write`; do not add a dependency). Also fsync file + parent dir, symlink resolved; missing parent is an error status.
- [x] **B14/B15** — history save-point (per-group ids in `tide-history`) + coalesce typing (contiguous inserts/backspaces/deletes in `tide-app`).
- [x] **B07** — `tide-bootstrap/src/lib.rs` link opener: `open` on macOS, surface spawn errors via `Result`-returning `LinkOpener`, reap child on a thread.
- [x] **B08/B09** — decided and done in the fix pass (see `docs/bug-log.md` "Fix status" and the review questions in `bridge.md`): code files get an empty document; empty/new code files are editable, non-empty stay read-only.
- [x] **B10/B11/B20** — B11/B20 fixed; B10 partial (50k-entry walk cap + skip rebuild for own-save-only batches; worker-thread walk still open).
- [x] **B12/B13/B16/B18/B19** — two-step dirty quit, external-change save confirmation via `(mtime, len)` fingerprint, paste CR normalisation, link `?query`-strip + percent-decode, own-save watcher-echo suppression. B16 partial (Enter still inserts `\n` in CRLF files); B17 deferred.
