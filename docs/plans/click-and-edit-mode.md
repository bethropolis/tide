# Plan: single-click open + explicit edit-mode toggle (`Ctrl+R`)

Trigger (user, 2026-12-13): explorer needs "double click" to open; opening a `.md` shows raw markdown / editable state on one click. Asked: double-click vs `Ctrl+I`.

## 0. Findings (code, HEAD ab6e621 + working tree)
- `tide-app/src/mouse.rs:216-221`: first click on an explorer row only **selects** (`was_selected == false` -> Redraw); a click on the **already selected** row calls `activate_explorer_selected`. So "double click" = click twice (not timed).
- Bound file starts **Normal** (`app.rs:443-449`); body click (`mouse.rs:234-246`) never changes mode. Raw source shows only in Insert (README "Reveal follows the mode") or via contextual reveal of the block under the cursor (README ~l.374). The "raw on one click" report is **not reproduced**: step 1 below pins it down before changing anything.
- `Ctrl+I` == Tab byte (0x09) in terminals (indistinguishable without the kitty keyboard protocol) and Tab is bound (focus explorer) -> rejected. Double-click in body conventionally selects a word -> not used for mode.
- Key audit: bound Ctrl keys: A C D E F G N O P Q S T U V X Y Z (+Home/End); `Ctrl+H`=Backspace. **`Ctrl+R` is unbound** -> chosen.

## 1. Steps
1. **Repro test first** (`tide-app/src/tests_clickmode.rs`, new): open a bound `.md` via `App::new(path)`; assert `mode == Normal`; simulate body click; assert still Normal and no block raw except contextual-reveal cases; also via session restore (`session.rs`) check whether a saved Insert mode is restored for a bound file. Report which path produced raw view; if session restore is the cause, decide: always start bound files in Normal (recommended, matches the owner decision in `app.rs:443`).
2. **Explorer single click** (`mouse.rs` ~212-223): on a click of a file row -> select + `activate_explorer_selected()` (open) + `focus_document()`; on a directory row -> select + toggle (expand/collapse) and keep explorer focus. Drop the `was_selected` gate. Synthetic rows (Loading/Error/Truncated) keep today's behaviour (focus, no open). Keep keyboard: Up/Down select, Enter activate.
3. **`Ctrl+R` toggle** (`input.rs` near `:103-116` global Ctrl map + the overlay/explorer guards): in Normal -> `enter_insert_mode_at(cursor)`; in Insert -> Normal (same as Esc, cursor/selection kept). No-op + status hint on read-only/code files (`"Read-only file"`). Ignored while palette/outline/find/newfile/help are open (modal overlays claim keys first). Not forwarded as text.
4. **Mode visibility**: status line shows `NORMAL` / `INSERT` (check `view.rs` status builder; add if missing) so users know why a block is raw.
5. **Optional (default OFF, ask later)**: `editor.click_to_edit` — double-click in body enters Insert at that spot while keeping word-select. Not in this task.
6. **Docs**: `tide-app/README.md` keymap table (Ctrl+R; explorer single-click), root README, `help.rs` help overlay list. README text "second click activates" must change; update tests asserting the old behaviour.

## 2. Files
Modify: `crates/application/tide-app/src/{mouse.rs,input.rs,view.rs}`, `.../README.md`, `README.md`, help overlay source. Create: `.../src/tests_clickmode.rs` (declare in `lib.rs`). Existing tests asserting two-click open (`tests.rs`, grep `explorer` + `click`) must be updated, not deleted.

## 3. Constraints
- No new deps. `handle_event` must not return `Err` for recoverable cases. Hot files (`mouse.rs`, `input.rs`, `view.rs`): do NOT run in parallel with other tasks touching them (fits Wave-3 slot I3, or run alone before the parallel work).
- Don't change `Esc`/`i`/`a`/`o` behaviour. `Ctrl+R` must not shadow redo (`Ctrl+Y`, `Ctrl+Shift+Z` remain).

## 4. Tests
- single click on file row opens it, focus = document, mode unchanged; on dir toggles; second click on same file doesn't reopen/reload (no-op).
- click on Loading/Error rows unchanged. Wheel/hover unchanged.
- `Ctrl+R`: Normal->Insert->Normal, cursor kept; read-only file hint; ignored under each modal overlay; not inserted as text.
- repro test from step 1.

## 5. Verify
```bash
cargo test -p tide-app
cargo clippy -p tide-app --all-targets -- -D warnings
cargo fmt --all -- --check
bash scripts/check-dependency-boundaries.sh
```
