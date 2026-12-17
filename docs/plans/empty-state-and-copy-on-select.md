# Plan: empty state + highlight-to-copy

Status: PLAN ONLY. Sequence after the bug-fix pass is reviewed/committed (same files: `tide-app/*`, `tide-render-*`).

## 0. Findings (verified 2026-12-13 on clean HEAD ab6e621)
- `tide` in an empty dir (or `tide <empty dir>`) starts an **unnamed empty buffer in Insert mode**. The screen is blank except the status line `[No Name]  Ln 1, Col 1`; the sidebar is hidden (no entries).
- `Ctrl+S` there says `No file name — cannot save` and nothing else: **there is no way to name/create a file** (no Save As, no New File). An empty state without this is a dead end, so it is in scope.
- **Samples are not bundled today**: nothing references `samples/` (no `include_str!`, `scripts/install.sh` only copies the binary). Keep it that way — see §1.6.
- Selection by mouse drag / Shift+arrows already highlights (`"selection"` style, `tide-theme`). Copy happens only on `Ctrl+C` / `Ctrl+X` / `y` (`edit.rs::copy_or_cut`); mouse release (`mouse.rs`, `Up(Left)`) never copies. Mouse capture is on, so the terminal's own select-to-copy is unavailable unless the user holds Shift/Option — this is why "highlight = copy" is expected.

## 1. Empty state

### 1.1 When it shows
Document pane, **buffer is empty AND unnamed** (path `None`). Covers: empty dir, dir with files but nothing opened, fresh `tide`. Disappears the moment the buffer has any text or a file is bound (opening a file, New file). Not shown for a named-but-empty file (user is editing it).
Variants (text adapts, not separate screens):
- **A. Empty directory** (no files in root): "This folder is empty."
- **B. Directory has files, none open**: also shows `Ctrl+P` open file / `Ctrl+E` explorer.

### 1.2 Content (built-in constants in `tide-app`, ~10 lines; NOT read from `samples/`)
```
            Tide
   Markdown-first terminal workspace

   n         New file
   i         Start writing (scratch buffer)
   Ctrl+P    Open file          (variant B only)
   Ctrl+E    Explorer           (variant B only)
   ?         Keys / help
   Ctrl+Q    Quit

   ~/projects/foo — empty folder        (root path, dimmed)
```
Centered in the body area (below the sidebar). Height < 8 or width < 36: collapse to one line `Tide — n new file · ? help · Ctrl+Q quit`. Typing in Insert mode removes it instantly (first char). Mode stays Insert for unnamed buffer (unchanged), but `n`/`?` must work **in Normal mode**; in Insert mode they type text — so show the hints with Insert-compatible chords too: `Ctrl+N` new file, `F1` help (works in both modes), and list `n`/`?` only when in Normal mode. Decision below.

### 1.3 New-file / Save-As flow (required for the state to be useful)
- `Ctrl+N` (both modes) opens a one-line modal prompt "New file:" (like find/palette; modal, mutually exclusive with palette/outline/find), prefilled with the explorer root + `/`. Enter creates the file (parents created, fail with status if exists or invalid), binds the buffer, switches kind from extension (default suggestion `untitled.md`; no extension -> `.md` appended), keeps any scratch text, saves immediately.
- `Ctrl+S` on an unnamed buffer opens the same prompt ("Save as:") instead of the dead-end message.
- Reuse `open_file`/atomic save from the fix pass (B04); reject when target exists (no silent overwrite); path must stay a plain path (no shell/expansion). Explorer + palette file list refresh via the existing watcher/refresh path.
- Esc cancels, buffer untouched.

### 1.4 Files
- `crates/markdown/tide-render-model/src/overlay.rs`: `OverlayData.empty_state: Option<EmptyStateData { variant, root_label, lines: Vec<(String /*key*/, String /*desc*/)> }>`.
- `crates/application/tide-app/src/view.rs::overlay_data`: build it when buffer empty && path none && no modal open.
- `crates/markdown/tide-render-ratatui/src/draw.rs`: `draw_empty_state(frame, body, data, theme)`; centered, no scroll, no cursor interference.
- `crates/markdown/tide-theme/src/style_name.rs` + `theme.rs`: `empty_title`, `empty_tagline`, `empty_key`, `empty_hint` (dark + light).
- `crates/application/tide-app/src/input.rs` + new `newfile.rs` (prompt state `NewFileState`, `handle_newfile_key`, mouse ignore like palette), `types.rs`, `app.rs`; `F1`/`?` help overlay (static keymap table, one screen) can be a follow-up if the scope is too large — **ask**.
- `README.md` + `tide-app/README.md` keymap: `Ctrl+N`, Save-As behaviour, empty state.

### 1.5 Tests
- render: TestBackend draws title + keys centered for 80x24; one-line fallback for 30x5; no panic at 1x1, 1 row.
- app: empty unnamed buffer -> `overlay.empty_state.is_some()`; typing a char -> `None`; named empty file -> `None`; palette open -> hidden; variant A vs B follows explorer entries.
- new-file: Ctrl+N creates `untitled.md` in a temp dir, binds path, file exists; existing target refused; Ctrl+S unnamed opens prompt; Esc leaves buffer unchanged.
- boundary script still passes (no new deps).

### 1.6 "Do not bundle samples" guard
- [x] `scripts/check-no-bundled-samples.sh`: fails if any non-test Rust source contains `include_str!`/`include_bytes!` with a path containing `samples/` or `fixtures/`, if `scripts/install.sh` references `samples/`, or if any `[package] include` mentions `samples/`. Wired into CI (`.github/workflows/ci.yml`) and `scripts/check-workspace.sh`. Verified both ways (clean tree passes; synthetic bundled include in a temp copy fails). Test-only includes stay in `tests.rs`/`tests/` files, which the guard skips.
- Empty state text lives in code as short constants, never loaded from files.

## 2. Highlight-to-copy

"Highlight to copy" is ambiguous; this plan implements the most common reading (A) and offers (B) as optional:
- **A (default): copy on select.** When a mouse drag/Shift+click selection finishes (`MouseEventKind::Up(Left)` after a drag with a non-empty selection), copy it to the internal yank buffer and the system clipboard, status `Copied N chars` (graphemes, not bytes — current text says bytes). Same path as `copy_or_cut(false)`. Keyboard selections (Shift+arrows) do NOT auto-copy (would overwrite the clipboard on every key); they keep `Ctrl+C`/`y`.
- **B (optional): copy flash.** On any copy, restyle the copied range with a `"copied"` style for ~150 ms so the user sees it happened. Needs a transient timer: `App.copy_flash: Option<(SourceRange, Instant)>`; the CLI loop (200 ms poll) must wake at expiry and request one redraw; layout gets the range via `LayoutOptions` (like `search_current`), so it is part of the layout cache key.
- **C (optional, remote/SSH): OSC 52** clipboard write when `arboard` is unavailable or `terminal.osc52 = true`, via `tide-terminal-*` (capability-gated, off by default).

### 2.1 Config + files
- `editor.copy_on_select` (bool, default **true**) in `tide-config-model` (`EditorConfig` + `EditorConfigOverlay`), `tide-config-toml` parsing/merge/validation, README config section, `tide-bootstrap::build_app_with_config` passes it through `Config`.
- `crates/application/tide-app/src/mouse.rs` (`Up(Left)` arm): if `was_dragging` and `selection().is_some()` and `config.editor.copy_on_select` -> `self.copy_selection_to_clipboard()`; factor the copy half out of `edit.rs::copy_or_cut` (no cut).
- Do not copy for: divider drags, palette/outline/find modal clicks, explorer clicks, click without movement (empty selection), read-only status messages must not be overwritten wrongly.
- Shift+click release counts as a selection finish (anchor != cursor) -> copies.
- Edge: clipboard provider failure -> still yank; status `Copied N chars (internal only)` when provider errored.
- (B) `tide-theme` style `copied`; `tide-layout` option; CLI wake-up.
### 2.2 Tests
- drag-select then release -> `yanked_text()` == selection and a recording `Clipboard` mock received it; click without drag -> nothing copied, previous yank kept; `copy_on_select=false` -> no copy; Shift+arrow selection -> no auto-copy; drag on divider/palette -> no copy; status text uses chars.
- (B) flash set on copy and cleared by tick; layout cache differs while flash active.

## 3. Order of work
1. 1.6 guard script (tiny, protects the "no samples" rule).
2. 2 (copy-on-select A) — small, independent.
3. 1.3 new-file / Save-As prompt (needed by the empty state).
4. Help overlay (`F1`, `?`) — empty state links to it.
5. 1 (empty state render + data).
6. Optional: 2B flash, 2C OSC 52.

## 4. Decisions (answered by user 2026-12-13)
1. **Highlight = auto-copy**: when the user highlights text in Tide (mouse selection finished), it is copied to the clipboard automatically — §2 option A, on by default (`editor.copy_on_select = true`). Flash (B) and OSC 52 (C) remain optional extras, not requested.
2. **`Ctrl+N` new file + `Ctrl+S` on unnamed buffer = Save As: YES.**
3. **Which hints the empty state lists (n / ? vs Insert-safe chords): delegated to an Opus advisor** — result recorded in §5 below before implementation.
4. **Help screen (`F1` and `?` in Normal mode): YES, in scope now.** A static one-screen keymap overlay, modal like outline/palette, Esc/F1 closes; content generated from one table shared with README keymap where practical.
5. **New-file default: `untitled.md` in the explorer root; `.md` appended when no extension is given: YES.**

## 5. Advisor result (Opus, 2026-12-13) — adopted
Verified against code: `n` in Normal mode = repeat find (`input.rs::handle_normal_char`), so it must NOT be advertised as "new file"; `Ctrl+G` is unbound; `?` is unbound in Normal mode.
- **Keep the unnamed buffer starting in Insert mode** (tests at `app.rs` ctor and `tests.rs` rely on it; "just type" works instantly). Hints use keys that work in both modes.
- **Help binding: `Ctrl+G` primary, `F1` alias, `?` alias in Normal mode.** F1 alone is unsafe on Mac keyboards (brightness/Fn) and some terminals. Avoid `Ctrl+/` (legacy 0x1F maps inconsistently in crossterm).
- **Variant A (empty folder), Insert mode:** `Type` Start writing · `Ctrl+N` New file · `Ctrl+G` Help · `Ctrl+Q` Quit; dim footer `<root> — empty folder`.
- **Variant B (files exist, none open), Insert mode:** `Ctrl+P` Open file · `Ctrl+E` Toggle explorer · `Type` Start writing · `Ctrl+N` New file · `Ctrl+G` Help · `Ctrl+Q` Quit (optional `Tab` Focus explorer).
- **Normal mode:** same lists, `Type` -> `i` Start writing, `Ctrl+G` -> `? / Ctrl+G`.
- **One-line fallback** (small window): `Tide — type to write · Ctrl+N new · Ctrl+G help · Ctrl+Q quit` (Normal: `i`, `?`).
- **Edge cases to implement/test:**
  - Hide permanently after the first edit of the session's fresh buffer (flag e.g. `buffer.revision() != initial_revision`), so Backspace-to-empty does not bring the screen back mid-scratch.
  - Paste hides it (already inserts in both modes). Clicking it = click on an empty document: cursor 0, no selection, **copy-on-select must not fire**, hints are not buttons.
  - Insert mode: keep the terminal cursor visible at line 1 col 1; draw the block below row 0.
  - Explorer focused (variant B): show explorer hints or status `Explorer focused — Tab to return` (typing is ignored there).
  - Hidden while palette/outline/find/help/new-file prompt is open (Ctrl+N is "next match" inside find — no conflict as the empty state is hidden).
  - `Ctrl+S` on an empty unnamed buffer opens Save As and may create an empty file; fine.
- **Tests to add:** Insert vs Normal hint sets; `Ctrl+G` and `F1` open help in both modes; `n` in Normal still repeats find; state stays hidden after type-then-delete-to-empty.
