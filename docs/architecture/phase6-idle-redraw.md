# Phase 6 experiment — idle-redraw gating in the CLI loop (2026-12-12)

Source revision: branch `agent/p6-idle-redraw` from `dev` @ `ea889a0`
(guide §10.4, slice (5) of the Phase 6 brief). Owned crate: `tide-cli`
only. No public API, contract, dependency, root-manifest, or CI changes:
the gate is private to the binary crate, and it honours the existing
`tide_app::Action` contract (`None` = "nothing changed visibly",
`Redraw` = redraw) that the loop previously ignored.

## Problem

The `run` loop in `crates/application/tide-cli/src/main.rs` drew
unconditionally at the top of every iteration, then polled with a
200 ms timeout. Idle, that is five full frames per second forever:
each one rebuilds `app.view()` — whose `overlay_data()` allocates a
`SidebarRow` (with per-segment strings) for **every** flattened
explorer entry, not just the visible window, clones any open palette
state, and linearly scans for the cursor — then re-renders the frame
through ratatui (whose cell diff suppresses output bytes for unchanged
cells, so the terminal traffic understates the CPU spent), re-checks
OSC 8 presentation, and rewrites the cursor-shape escape. Guide §10.4
requires "do not redraw continuously on idle polling timeouts", and
§13.2 lists "idle polling does not trigger unnecessary redraws" as a
gate item. The p6 layout-cache slice (`phase6-layout-cache-cursor.md`,
follow-up 4) flagged the same unconditional draw from the other side.

## Producer audit (why gating on `Action` is sound)

`App::handle_event` and its callees in `tide-app` already classify
every event: `types.rs` documents `Action::None` as "nothing changed
visibly". Auditing every producer at `ea889a0`:

- `None` paths are genuine no-ops: unchanged mouse hover
  (`mouse.rs`), ignored clicks/drags outside targets, Normal-mode
  unbound Ctrl/Alt chords (`input.rs`), explorer fallback keys
  (`explorer.rs`), palette clicks on empty space, and paste with an
  empty clipboard/yank buffer.
- Paths that merely set the status line ("Nothing selected",
  "No task at cursor", boundary Backspace with nothing to delete,
  palette keys the modal ignores) return `Redraw` — producers err
  conservative, so gating may rarely *over*-draw but cannot strand a
  status change.
- Resize always returns `Redraw` (`input.rs` `handle_event`), as do
  paste, explorer toggles, and mode switches.
- There is no other asynchronous completion source in the loop to
  miss: image decoding is synchronous inside `refresh`, the fuzzy
  matcher is synchronous, and there is no Tokio/worker pool. The one
  exception is the filesystem watcher, handled below.

The watcher path reports no `Action`: `refresh_explorer_and_files`
and `handle_external_change` return `()`, mutating the tree/file list
or the buffer+status on some paths and no-oping on others (content
unchanged, e.g. the echo of our own save). The loop therefore arms a
draw on **any non-empty coalesced watcher batch** — at most one extra
frame per burst when the reload turned out to be a no-op. That is the
conservative direction and it is bounded by the coalescer drain that
already exists.

## Change

`crates/application/tide-cli/src/main.rs` only:

- New private `RedrawGate { pending: bool }`, starting pending so the
  first frame always draws. `take_pending()` clears the flag;
  `note_action(Redraw)` and `note_watcher_events(count > 0)` arm it;
  `note_action(None | Quit)` does not.
- The draw block (view build + `draw_frame_with_body` + OSC 8
  presentation + cursor shape) now runs only when
  `redraw_gate.take_pending()` is true. Cursor-shape and OSC 8 state
  persist on the terminal between frames, so re-applying them only on
  drawn frames changes nothing observable.
- `Action::Quit` still breaks the loop before any further draw; a
  `Redraw` action and a watcher batch arriving in the same iteration
  coalesce into one frame at the top of the next iteration.

## Measurements (before / after)

### Per-draw cost that idle polls were paying

Temporary harness (run, recorded, then deleted — the committed
evidence is the gate tests below): `tide_bootstrap::build_app` over a
temp directory with 401 files, 120x40, sidebar shown; 1,000
`app.view()` calls (the part that runs before every draw):

| Build | `view()` per call | Idle cost before (5 draws/s) |
|---|---|---|
| debug | 3.47 ms | ~17 ms CPU/s, for 401 files |
| release | 1.01 ms | ~5 ms CPU/s, for 401 files |

`overlay_data()` is O(all flattened entries), so this scales with
tree size: extrapolated (not measured) ~25 ms per `view()` at 10,000
entries would be ~125 ms/s (~12% of a core) idle, from the view alone
and before frame rendering. After the gate, idle draws are 0/s, so
this cost is paid only on frames that actually change.

### Terminal output under a pty (debug binary, 120x40)

Same probe both sides (fork a pty, run `tide <note.md>`, count bytes
per phase; chunk counts are flush groupings and approximate):

| Phase | Before (`ea889a0`) | After (this branch) |
|---|---|---|
| Initial 1.0 s | 1223 B / 12 chunks, title drawn | 1075 B / 3 chunks, title drawn |
| Idle 2.0 s | **370 B / 23 chunks** | **0 B / 0 chunks** |
| One `l` move (Normal) 0.6 s | 142 B / 5 chunks (idle frames interleaved) | 68 B / 2 chunks (exactly one frame) |
| Idle again 1.0 s | 185 B / 9 chunks | 0 B / 0 chunks |
| Ctrl+Q | exit 0 | exit 0 |

## Tests

Five new unit tests for the gate in `tide-cli` (15 → 20 tests):

- `redraw_gate_first_frame_pending_exactly_once`
- `redraw_gate_idle_polls_never_rearm` — ten empty iterations (2 s at
  the 200 ms poll) draw nothing after the first frame
- `redraw_gate_rearms_only_on_redraw_action` — `None` and `Quit` do
  not arm; `Redraw` arms exactly one frame
- `redraw_gate_watcher_batch_rearms_without_action` — empty drain
  does not arm, non-empty batch does (the no-`Action` reload path)
- `redraw_gate_coalesces_multiple_arms_into_one_frame`

The loop wiring itself needs a tty and is covered by the pty probe
above rather than a unit test; the gate decision is what is pinned.

## Limitations / follow-ups (proposed, not in this slice)

1. The watcher arm is conservative by design: a burst whose reload
   no-ops (own-save echo) still draws once. Making
   `handle_external_change`/`refresh_explorer_and_files` report
   whether anything visibly changed would be a `tide-app` contract
   change for the integrator; the waste is one frame per burst.
2. Soundness rests on `Action::None` producers staying honest
   (documented on the enum). A future producer that mutates visible
   state but returns `None` would miss a frame until the next
   `Redraw`/watcher batch. The audit above found no such producer at
   `ea889a0`; the existing app tests pin most `None` returns already.
3. Drawn frames still pay the O(entries) `overlay_data()` rebuild —
   the explorer projection cache of guide §10.3 is a separate slice,
   as are the `buffer.text()` hot-path clones flagged by the layout
   slice (slice (2)).
4. Synchronized output and other §10.4 items are capability-gated
   elsewhere (Phase 4); nothing here emits new protocol bytes.

## Verification (this branch)

- `cargo fmt --all -- --check` — pass
- `cargo test -p tide-cli` — pass (20 tests, incl. 5 new)
- `cargo clippy -p tide-cli --all-targets -- -D warnings` — pass
- `cargo check --workspace` — pass
- `bash scripts/check-dependency-boundaries.sh` — pass
- PTY probe before/after (above) — idle output 370 B/2 s → 0 B/2 s;
  single move draws exactly one frame; clean Ctrl+Q exit both sides.
