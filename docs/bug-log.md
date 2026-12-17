# Bug log — static hunt, 2026-12-12

> **Update 2026-12-13 (fix pass):** B01–B09, B11–B15, B18–B20 FIXED,
> B10 + B16 PARTIAL, B17 deferred — see "Fix status" at the end of this
> file. Regression tests are `bug_bNN_*` in `tide-app/src/tests.rs`
> plus history/walker/watch/bootstrap/cli unit tests.
>
> **Update 2026-12-13:** items marked CONFIRMED below were reproduced with
> throwaway failing tests (source: `docs/plans/bughunt-probes.rs.txt`, not compiled).
> Baseline: `cargo test --workspace` 837 pass / 0 fail, `cargo fmt --check` and
> `cargo clippy --workspace --all-targets -D warnings` clean. A deterministic
> event fuzzer (6 documents x 40 seeds x 400 random key/mouse/resize/paste
> events; checks no panic, cursor/anchor on char boundary) found **no panics**.

Method: manual read of `tide-app` (all modules except the 4.7k-line tests),
`tide-cli/src/main.rs`, `tide-bootstrap`, `tide-history`, `tide-buffer-crop`,
parts of `tide-hit-test`, `tide-layout/search.rs`, walker/image/session store.
**Nothing was executed** (no Rust toolchain was installed at the time). Every
item is from reading code; "Verify" says how to confirm with a test.

**Not audited**: `tide-layout/src/lib.rs` (4.2k lines), `tide-markdown-pulldown`,
`tide-document/block.rs`, `tide-render-ratatui/draw.rs`, `tide-syntax-syntect`,
`tide-config-toml`, plugin crates, `tide-text/width.rs`.

Severity: **H** data loss / crash, **M** wrong behaviour, **L** minor / UX.

| ID | Sev | Area | Summary |
|---|---|---|---|
| B01 | H | cli/app | Any `Err` from `handle_event` quits the editor |
| B02 | H | edit | Opening a file silently discards unsaved edits |
| B03 | H | cli | External-change reload failure quits the editor |
| B04 | M | edit | `save` is a non-atomic truncating write |
| B05 | M | input | Resize never re-clamps/re-reveals `scroll_line` |
| B06 | M | mouse/find | Find bar stays open with stale matches after mouse opens a file |
| B07 | M | bootstrap | Link opener uses `xdg-open` (absent on macOS); child never reaped |
| B08 | M | app | Code files are parsed as Markdown: outline/details/link/yank misfire |
| B09 | M | bootstrap | Non-Markdown/new files are read-only, so `tide notes.txt` can't create content |
| B10 | M | walker/cli | Unbounded synchronous tree walk on startup and on every watcher burst |
| B11 | M | walker | One unreadable subdirectory aborts the whole walk (flat fallback) |
| B12 | L | input | Ctrl+Q quits with unsaved changes, no prompt |
| B13 | L | edit | Save/reload ignore on-disk changes (no mtime check) |
| B14 | L | app | Undo back to the saved state still shows modified |
| B15 | L | history | Every keystroke is its own undo step |
| B16 | L | input | Bracketed paste not newline-normalised; `\n` inserted into CRLF files |
| B17 | L | perf | Full re-snapshot/parse/layout + O(n) grapheme snap per keystroke |
| B18 | L | edit | Local link target not percent-decoded / `?query` kept |
| B19 | L | cli | Own-save watcher event can give false "File changed on disk" warning |
| B20 | L | watch | Watch filter excludes only root-level `.git`/`target`/`node_modules` |

---

## B01 (H) Any recoverable error terminates the editor
`tide-cli/src/main.rs:410` — `app.handle_event(event).context("editor error")?`
propagates every `AppError` out of `run`, which exits without saving the session
or the buffer. Reachable errors:
- `open_file` (`edit.rs:28`) on a non-UTF-8/binary file, deleted file or
  permission error — e.g. click a `.png` in the explorer, or Enter on it, or
  pick it in the palette (`palette.rs:168`, `explorer.rs:278`).
- `save` (`edit.rs:567`) failing (read-only dir, disk full, file replaced by a
  directory).
- `activate_link_destination` is the only caller that already handles the error.

Fix: in `App::handle_event` (or at each call site) convert `AppError::Io` into
`self.status = …` + `Ok(Action::Redraw)`; reserve `Err` for invariant breaks.
Verify: test that `open_file` of invalid UTF-8 / missing path leaves buffer,
path and mode untouched and returns `Ok`.

## B02 (H) Opening a file discards unsaved changes
`edit.rs:27-70` `open_file` never checks `is_modified()`. Palette Enter/click,
explorer Enter/click and local-link activation all call it. Edits and history
are lost silently (`history = History::new()`).
Fix: refuse with a status ("Unsaved changes — Ctrl+S first") or add a confirm
step; guard in one place (`open_file`) so all three paths are covered.
Note: `activate_link_destination` doc claims it preserves unsaved edits only
for in-place `#fragment` jumps; cross-file links lose them too.

## B03 (H) Reload error kills the editor
`main.rs:458` `app.handle_external_change().context(…)?`. When the bound file is
deleted/renamed (git checkout, atomic-save by another tool, `mv`) and the
buffer is unmodified, `read_to_string` fails and the whole editor exits.
Fix: on `NotFound`/IO error set a status ("File removed on disk") and keep the
buffer. Same root cause as B01.

## B04 (M) Non-atomic save
`edit.rs:567` uses `std::fs::write` (truncate then write). A crash, disk-full or
kill mid-write loses the user's document. `tide-session/store.rs` already has a
correct `atomic_write` (temp sibling + rename + permission copy + symlink
resolve) — reuse that pattern for documents. Also no fsync.

## B05 (M) Resize doesn't fix scroll
`input.rs:163-173` refreshes layout and clamps palette/outline/explorer but
never clamps `scroll_line` to `line_count - body_rows` nor calls
`ensure_cursor_visible`. Growing the window can leave blank rows after the last
line; shrinking can push the cursor below the visible body.
Fix: call `ensure_cursor_visible()` (it clamps to `max_scroll`) after the
refresh. Verify: test at `tests.rs:~3872` area asserting `scroll_line` and
cursor visibility after resize.

## B06 (M) Find bar not modal for mouse; stale state after open
`mouse.rs:81-105` handles palette/outline modality but not `self.find`. While
the find bar is open a click moves the cursor/starts a selection, and a click
on an explorer row calls `open_file` while `find.matches`, `saved_cursor`,
`saved_anchor` still refer to the old buffer; Esc then restores the old
cursor offset into the new document, Enter jumps to a stale match.
Likewise watcher reload (`handle_external_change`) leaves `find`, `outline.sources`
and `palette` stale.
Fix: ignore mouse press/drag while find is open (like palette) and clear/
recompute overlay state in `open_file` and `handle_external_change`.

## B07 (M) Links don't open on macOS
`tide-bootstrap/src/lib.rs` (`with_link_opener`, `#[cfg(unix)]`) spawns
`xdg-open`, which doesn't exist on macOS (should be `open`), the spawn error is
discarded and the status still says "opening link…". The `Child` is dropped
without `wait`, leaving zombies on Linux.
Fix: `cfg(target_os = "macos")` → `open`; report spawn failure via status;
reap in a detached thread.

## B08 (M) Code files are parsed as Markdown
`view.rs::refresh` always parses with the Markdown parser; only layout switches
to `plain_text`. Consequences on read-only code files: Ctrl+O outline lists `#`
comment lines (e.g. `samples/script.sh`) as headings; Enter folds text that
looks like `<details>`; Enter on `[x](y)` text in source "activates" a link;
`y` yanks "code block" for fenced text; `Ctrl+T`-style task detection reads
list syntax. Fix: skip/neutralise document semantics when
`file_kind == FileKind::Code` (empty `Document` blocks, outline "not
available").

## B09 (M) New non-Markdown files can't be created
`FileKind::from_path` makes every non-Markdown (and extensionless) path
read-only. `bootstrap` still advertises "Naming a file that does not exist yet
starts from an empty buffer bound to that path; saving creates the file"
(README), but `tide todo.txt` / `tide Makefile` open read-only in Normal mode
so nothing can be typed. Decide: allow editing of *empty/new* code files, or
document and surface a clear status on launch.

## B10 (M) Unbounded synchronous walk
`WalkOptions::default()` has `max_entries: None`, `max_depth: None`.
`rebuild_explorer_and_files` runs on the UI thread at startup and after
**every** non-empty watcher batch (`main.rs:450`), including the batch caused
by Tide's own save. Launching in `$HOME` or a large repo freezes the UI and
re-walks the tree on each change. Fix: cap entries/depth, move to a worker
thread with revision/request-id (per `event-model.md`), debounce, and skip the
rebuild when the batch contains only content-modify events of known files.

## B11 (M) One bad directory aborts the walk
`tide-walker-ignore/src/lib.rs:98-108`: `result.map_err(...)?` and
non-partial `entry.error()` return `Err` for the entire walk (e.g. one
permission-denied subdirectory, common under macOS-protected folders). Bootstrap
then silently falls back to a single-level listing (`build_explorer_and_files`),
so the explorer and palette lose all nested files. Fix: skip unreadable entries
and continue.

## B12 (L) Quit without prompt
`Ctrl+Q` → `Action::Quit` immediately, even with `[+]`. The session is saved
but the buffer is not. Consider confirm-on-dirty or autosave/recovery file.

## B13 (L) No on-disk change check on save/reload
`save` overwrites a file that changed externally while the buffer was modified
(the status only warned once). Compare mtime/len captured at load/save.

## B14 (L) Undo to clean state still shows `[+]`
`is_modified` is `revision != saved_revision`; undo/redo bump the revision.
Track a history "save point" instead.

## B15 (L) Undo granularity
`insert_text` records one `Change` per call and the app never uses
`begin_transaction/end_transaction`, so each typed character is a separate undo
step. Group consecutive inserts/backspaces (time or word boundary).

## B16 (L) Newline handling
`Event::Paste` text is inserted verbatim; terminals may deliver `\r`/`\r\n`.
Enter always inserts `\n` (also `o`/`O`), producing mixed endings in CRLF files.
Verify what crossterm delivers per terminal; normalise on paste.

## B17 (L) Per-keystroke cost
Each edit: `buffer.text()` full clone, full Markdown reparse (cache is keyed by
revision), `snap_to_grapheme_boundary` (O(n) `grapheme_at_byte`),
`SourceIndex::build`, `cursor_line_col` O(n), find recompute O(n). Known and
documented, but will lag on multi-MB files. Candidate for a perf test/budget.

## B18 (L) Link target resolution
`edit.rs:391` `parent.join(path_part)`: no percent-decoding (`my%20note.md`), no
stripping of `?query`; absolute paths and `..` are followed (fine for a local
editor, but worth a status when leaving the workspace root).

## B19 (L) Spurious watcher warning
After `Ctrl+S`, if the user types before the 200 ms watcher drain, the own-save
event sees `is_modified()` and shows "File changed on disk (buffer modified…)".
Record the revision/mtime of own writes and ignore matching events.

## B20 (L) Watch filter
`explorer_watch_filter` excludes only `root/.git`, `root/target`,
`root/node_modules`; nested `node_modules`/`target` (monorepos) still flood the
loop with events and trigger B10.

---

## Suggested fix order
1. B01 + B03 (shared fix: status instead of `Err`), B02, B04 — data-loss set.
2. B05, B06, B07 — small, well-scoped.
3. B10 + B11 + B20 — explorer/watcher robustness as one task.
4. B08/B09 — product decisions needed first.
5. L items as backlog.

## Not bugs, noted
- Normal-mode paste (`Event::Paste`, Ctrl+V) inserts text although Normal mode
  "never inserts" — intentional per code comment.
- `a`/`o`/`O` use source-line bounds, not visual lines — intentional.


---

## Verification results (2026-12-13)

| ID | Status | Evidence |
|---|---|---|
| B01 | CONFIRMED | palette Enter on non-UTF-8 file -> `handle_event` = `Err(Io("... valid UTF-8"))`; Ctrl+S into missing dir -> `Err(Io(...No such file...))` |
| B02 | CONFIRMED | typed "precious", `open_file(other.md)` -> buffer `"other\n"`, edit gone, no prompt |
| B03 | CONFIRMED | `handle_external_change` after file deleted -> `Err(Io(No such file))` |
| B04 | by reading only | not probed (needs fault injection) |
| B05 | CONFIRMED | wheel to bottom, resize 40x10 -> 40x200: `scroll_line 110 > max 0` (blank screen); shrink to height 5: cursor on line 60, window `[25,29)` |
| B06 | CONFIRMED | find bar open, mouse click moved cursor 0 -> 17 |
| B07 | by reading only | needs macOS runtime check (`xdg-open` absent) |
| B08 | CONFIRMED | Ctrl+O on `s.sh` containing `# a shell comment` opens the outline |
| B09 | CONFIRMED | `/work/todo.txt` empty buffer: `i`, `x` -> buffer stays `""` |
| B10, B11, B20 | by reading only | |
| B12, B13 | by reading only | |
| B14 | CONFIRMED | type, Ctrl+S, type, Ctrl+Z -> `is_modified()` still true |
| B15 | CONFIRMED | typed `hello`, one Ctrl+Z -> `"hell"` |
| B16 | CONFIRMED | paste `"a\r\nb\rc"` is stored verbatim with `\r` |
| B17-B19 | by reading only | |

Tooling note: `blaze` (ix.dev/blaze 0.20261203.1, stable and canary) crashes with
SIGILL on macOS 27.2.1 arm64, so all runs used `mise exec -- cargo ...`.

---

## Fix status (2026-12-13, fix pass)

All fixes below landed in one working-tree pass (not committed);
workspace tests 867 pass / 0 fail, clippy `-D warnings` clean,
dependency-boundary script passes.

| ID | Status | Fix |
|---|---|---|
| B01 | FIXED | `open_file`/`save`/`handle_external_change` convert recoverable I/O failures to status lines (`Ok(false)`/`Ok(())` with buffer untouched); `handle_event` also maps any escaping `AppError::Io` to status+redraw; the CLI loop logs editor errors and keeps running instead of exiting |
| B02 | FIXED | `open_file` refuses while `is_modified()` ("Unsaved changes — save first (Ctrl+S)"), one guard covering palette/explorer/link; palette stays open on refusal |
| B03 | FIXED | Reload of a deleted/unreadable bound file sets "File removed on disk (buffer kept)" and returns `Ok`; CLI watcher path also logs instead of `?` |
| B04 | FIXED | Document save is atomic: temp sibling in the same directory + `sync_all` + permission copy + rename + best-effort parent-dir fsync, symlink resolved to its target; missing parent dir is an error status (no silent `create_dir_all`) |
| B05 | FIXED | Resize arm calls `ensure_cursor_visible()` after refresh (clamps scroll, reveals cursor) |
| B06 | FIXED | Find bar is modal for mouse press/drag/move/wheel; successful `open_file` and external reload clear find/outline/palette state |
| B07 | FIXED | macOS uses `open`, other unix `xdg-open`; spawn failure is returned and shown on the status line (`LinkOpener` now returns `Result`); child reaped on a detached thread. Program choice is unit-tested; an actual `open` launch was not exercised against a browser |
| B08 | FIXED | Code files get an empty `Document` in `refresh` (plain layout is source-driven), so outline/details/task/link/code-block-yank have no Markdown semantics to misfire on; outline reports "not available for code files" |
| B09 | FIXED | Empty/new code files are editable (`FileKind::is_read_only` = Code && non-empty); non-empty code files stay read-only, so a created `todo.txt` becomes read-only again when reopened (flagged for review in `bridge.md`) |
| B10 | PARTIAL | Explorer walks capped at 50,000 entries (`explorer_walk_options`); watcher bursts that are only content changes to the bound file skip the rebuild. The walk is still synchronous on the UI thread — worker thread + request-id + debounce remain open (see `bridge.md`) |
| B11 | FIXED | Walker skips unreadable/vanishing entries and continues; only a missing root errors (`Walker` trait doc updated) |
| B12 | FIXED | `Ctrl+Q` with unsaved changes warns first; a second consecutive `Ctrl+Q` quits (any other event disarms) |
| B13 | FIXED | `(mtime, len)` fingerprint captured at load/save/reload; first save over a detected external change warns, second consecutive Ctrl+S overwrites |
| B14 | FIXED | `tide-history` groups carry unique ids; `mark_saved`/`is_at_saved_point` compare tip identity (open transactions count as modified), so undo/redo to the saved text is clean and a new branch at the same depth is not |
| B15 | FIXED | Consecutive single non-whitespace inserts, Backspaces and forward Deletes coalesce into one undo step (contiguity-checked); whitespace/paste/selection-replace/moves/commands break the run |
| B16 | PARTIAL | Paste (Event::Paste and clipboard Ctrl+V) is CR/CRLF-normalised to LF in `insert_text`. Enter/`o`/`O` still always insert `\n`, so CRLF files can still gain mixed endings from typing Enter — deferred decision (see `bridge.md`) |
| B17 | DEFERRED | No change (known, documented per-keystroke full reparse/layout cost; needs a perf budget/test, not a bug fix) |
| B18 | FIXED | Local link targets: `?query` stripped and `%XX` percent-decoded before resolving (`my%20note.md`); block-image destinations deliberately unchanged (flagged in `bridge.md`) |
| B19 | FIXED | `handle_external_change` ignores events while the on-disk fingerprint still equals the load/last-save fingerprint (own-save echo), so typing right after Ctrl+S no longer draws a false "changed on disk" warning |
| B20 | FIXED | `WatchFilter::excluding_name` drops `node_modules`/`target` components at any depth (root `.git`/`target`/`node_modules` prefixes retained) |

Known residual limitations of the fix pass (also in `bridge.md` for
Claude's review): B10's walk is still synchronous; B13/B19 fingerprints
are `(mtime, len)` only, so a same-length rewrite preserving mtime is
missed; B16 does not yet match Enter to a CRLF file's line ending.
