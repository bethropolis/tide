# Syntax coverage, multi-file tabs, scrollbar fix

Source: user request, 2026-12-17. Work packages are independent; do them in this order: A (small bug), B (syntax), C (tabs, large).

## A. Scrollbar thumb stops mid-track at end of file (document and explorer)
Cause: `draw_scrollbar` (`crates/markdown/tide-render-ratatui/src/draw.rs`) builds `ScrollbarState::new(content_length).position(position).viewport_content_length(viewport)`. Both callers pass `position <= content_length - viewport`. Ratatui treats the maximum position as `content_length - 1` and scales by `max_position + viewport`, so at the real maximum scroll the thumb ends well short of the track end (the "centre" in both screenshots).
- [x] In `draw_scrollbar`, pass `content_length - viewport + 1` (so the maximum position equals the maximum scroll). The early return `content_length <= viewport` stays. Confirm against the pinned ratatui version's `ScrollbarState` math.
- [x] Tests in `draw.rs`: at scroll 0 the thumb starts on the first track row; at the maximum scroll the thumb ends on the last track row; thumb length is about `viewport / content_length` of the track. Cover both the body scrollbar and the explorer scrollbar (`draw_explorer_scrollbar` shares the function).
- [x] Check the existing `body_scrollbar_*` tests still pass.

## B. Syntax highlighting coverage
Findings: `tide-syntax-syntect` uses syntect's bundled default syntaxes (Rust, JavaScript, JSON, YAML, Python, Go, C/C++, Java, Ruby, PHP, SQL, shell, HTML, CSS, XML, Markdown, Makefile, and others). TOML, INI, dotenv and properties already use the hand-written lexer in `src/config.rs`. Gaps: **TypeScript / TSX (`.ts`, `.tsx`, `.mts`, `.cts`), Dockerfile, and likely Kotlin, Swift, Svelte/Vue**, which are not in the default set. TypeScript is the most visible gap (the screenshots are all `.ts`/`.tsx`).
Decision needed from the user before step B2 (new dependency, so ask first):
- Option 1 (recommended): add the `two-face` crate, which bundles extra syntaxes (TypeScript, TSX, Dockerfile, TOML, Kotlin, Swift and more). Cost: a new dependency and a larger binary; needs a documented reason, the version in root `[workspace.dependencies]`, and a clean `scripts/check-dependency-boundaries.sh`.
- Option 2: no new dependency. Map `ts`/`tsx`/`mts`/`cts` onto the bundled JavaScript grammar (approximate: type annotations are mis-coloured) and write a small Dockerfile lexer in `config.rs` (instructions, comments, strings, `$VAR`).
- [x] B1. Add tests proving which extensions and filenames resolve today: `rs js jsx json yaml yml toml sh py go c cpp java html css md sql`, `Dockerfile`, `Dockerfile.dev`, `Makefile`, `.env`, `ts`, `tsx`. Record the gaps.
- [x] B2. Implement the chosen option in `crates/features/tide-syntax-syntect/src/{lib,config}.rs` (`find_syntax`, around line 166). Filename-based lookup is needed for `Dockerfile` (no extension); check what hint `plain_syntax_hint` (`tide-app/src/view.rs`) passes (path or extension).
- [x] B3. Map any new scope names to the existing `tide_syntax_api::style::*` constants only; no `syntect` types leave the crate.
- [x] B4. Update `crates/features/tide-syntax-syntect/README.md` and the supported-languages note in `README.md`.

## C. Multiple open files with a tab bar (VS Code style)
Current state: `App` (`crates/application/tide-app/src/app.rs`) owns exactly one document. Opening a file replaces it (`open_file`, `edit.rs:49`, guarded by a dirty check).
Design: keep per-document state in a `TabState` bundle and swap it with the live fields on tab switch. Do not move the live fields into a nested struct (thousands of references and tests).
- [x] C1. Define `TabState` in `tide-app/src/types.rs` holding the per-document fields: `buffer`, `parser`, `history`, `pending_edit`, `path`, `file_kind`, `read_only`, `over_markdown_limit`, `image_preview`, `cursor`, `selection_anchor`, `document`, `model`, `scroll_line`, `saved_disk_state`, `pending_quit`, `save_overwrite_armed`, `edit_group`, `edit_group_end`, `line_ending`, `layout_cache`, `source_index`, `height_index`, `materialized_units`, `pending_mandate`, `cursor_priority`, `prev_cursor_unit`, `cached_source`, `cached_source_revision`, `collapsed_details`. Keep global state (config, clipboard, explorer, palette, session, width/height) on `App`. Verify this list against the struct before starting.
- [x] C2. Add `tabs: Vec<TabState>` (inactive tabs) plus `active_tab` index. `swap_tab(i)` swaps the live fields with `tabs[i]` with `std::mem::swap`, then calls `refresh()` (re-snaps the cursor and re-lays-out for the current width).
- [x] C3. Open policy: opening a path that is already open activates that tab; otherwise it opens a new tab (the explorer, palette and Ctrl+N paths all go through `open_file`). The dirty-guard on open goes away; dirty state is per tab. The empty unnamed startup buffer is replaced by the first opened file instead of becoming a tab.
- [x] C4. Close: `Ctrl+W` closes the active tab (first press warns if dirty, second closes, as `Ctrl+S`/`Ctrl+C` do). Closing the last tab leaves an empty unnamed buffer (the empty state). `Ctrl+C` quit warns if any tab is dirty.
- [x] C5. Switching keys: `Alt+Left` / `Alt+Right` (previous / next), and mouse click on a tab. `Ctrl+Tab` is not delivered by most terminals, so do not rely on it. Check for conflicts in `input.rs` and the README keymap; add the rows to the help overlay (`HELP_ROWS`) and `tide-app/README.md`.
- [x] C6. Tab strip rendering: a one-row bar at the top of the editor pane (to the right of the sidebar), added to `tide_render_model` row geometry next to `pane_top`/`status_rows`/`body_rows` so the renderer, mouse code and app share it. Show it only with 2 or more tabs, or always on tall terminals (pick one and document it). Each tab shows the file name, a `●` marker when dirty and a close affordance. The active tab uses the surface/accent theme style; use semantic theme style names (add `tab_active`, `tab_inactive`, bump the `entries` array length in `tide-theme`). Truncate long names and scroll or elide overflowing tabs by cell width.
- [x] C7. Mouse: map clicks on the strip to activate or close tabs (`mouse.rs`). Reconcile every row computation that assumes the body starts at `pane_top` (`mouse.rs` lines near 166, 315, 380, 445, `view.rs`, `draw.rs` `body_rect_with_width`). Read `docs/bug-log.md` before touching `mouse.rs`, `input.rs` or `edit.rs`.
- [x] C8. External changes and the watcher: `handle_external_change` must apply to the tab whose path changed, including inactive tabs (a dirty inactive tab keeps its edits and warns on next switch).
- [x] C9. Session: persist open tab paths and the active tab in `tide-session`, restore non-fatally (skip missing files). The existing single-file restore keeps working.
- [x] C10. Tests in `tide-app/src/tests.rs` or a new `tests_tabs.rs`: open two files and switch with cursor/scroll/undo history preserved per tab; open an already-open file; close a dirty tab; quit with a dirty background tab; mouse hit-testing with the strip; tall and short terminals.

## Out of scope
- Split panes, drag-to-reorder tabs, tab pinning.

## Implementation notes (2026-12-17, Claude Code)
- A done. B done with option 2 (no new dependency): TypeScript/JSX reuse the JS grammar plus an overlay (`typescript.rs`); Dockerfile has a hand-written lexer (`dockerfile.rs`).
- C done with deviations from the checklist above:
  - Inactive tabs are parked as snapshots (text + `History` + view state) rather than swapped field bundles. `App` has no way to construct a second buffer generically, and `History` is buffer-independent. Switching goes through `replace_buffer_contents`.
  - The tab bar uses the existing top gutter row, so it shows only on terminals of 20+ rows and costs no document space. No new theme styles were added; it reuses `surface`, `status_file`, `status_position` and `status_modified`.
  - C8: an inactive clean tab is reloaded from disk when switched to (no watcher events for inactive tabs). Dirty ones keep their edits and the usual external-change warning applies on save.
  - C9 (restoring open tabs across launches) is NOT done.
  - Ctrl+N from a named document opens the new file in a new tab; the old "refuse when dirty" guard is gone (open_file no longer refuses to open while dirty).
