# tide-bootstrap

Composition root: selects concrete providers and wires them together, so
domain crates depend only on Tide-owned contracts. This is where the
`crop`, `pulldown-cmark`, `crossterm`, and `ratatui` implementations are
chosen, along with the `nucleo`, `syntect`, `ignore`, `notify`, and
`arboard` providers (with an in-memory clipboard fallback when no system
clipboard is available; since wave 1 `ArboardClipboard::new()` itself is
the availability probe — there is no separate `probe()`). No plugin code
is executed (the plugin host is contracts/registry only and is not
constructed by the app). Frame drawing goes through
`tide_render_ratatui::draw` with a `FrameParams` value, and the watcher is
created with `NotifyWatcher::open(WatchFilter::default())`.

The loaded configuration is passed to the app (`with_config`), so the
default-on Nerd Font file icons in the explorer sidebar and fuzzy
palette follow `editor.file_icons`: set `file_icons = false` under
`[editor]` in `config.toml` to render plain names instead. The icons
require a terminal font with Nerd Font glyphs.

Explorer root policy (`initial_explorer_root`, from the explicit
startup path alone, independent of any restored session): an explicit
directory argument roots the explorer at that directory and opens an
empty, unbound buffer (session restore suppressed); an explicit file
roots it at the file's parent (the current directory for a bare
relative filename); with no argument it roots at the current
directory, even if a restored document elsewhere opens in the buffer.
Watcher-driven refreshes preserve the startup tree root.

Workspace restore/save (`workspace.toml`, same config-dir rules as the
session): `build_app_with_config` loads it non-fatally (even with an
explicit path), prunes roots that no longer exist, and moves the
startup explorer root to the front as primary (`resolve_workspace`);
the explorer tree itself still builds from the startup root alone.
`Workspace`/`default_workspace_path` are re-exported for the CLI,
which saves via `App::save_workspace_to` on clean exit.

On Unix, `build_app_with_config` wires an external-link opener that
spawns `xdg-open` with the URL as a single argv entry (never via a
shell); non-Unix targets leave the opener unset. Startup mode is
Normal for an existing file and Insert with no file; Esc no longer
quits (Ctrl+C quits when nothing is selected).

## Dependencies

`tracing-subscriber` sets `default-features = false` with only the `fmt`
feature: the sole use is `init_logging` here — a `fmt` subscriber writing
to stderr with a `LevelFilter` from `log_level` and `with_ansi(false)`.
The defaults would also compile `ansi` (`nu-ansi-term`, already disabled
at runtime by that builder call), `tracing-log` (the `log` bridge is
never installed — no `LogTracer` anywhere in the workspace), and the
`smallvec` feature. Phase 0 measured experiment (guide §10.7), Linux
x86_64 against `dev` @ `886a0cf`, package counts via
`cargo tree --edges normal --prefix none | sort -u`:

- Workspace and `tide-cli` graphs: **221 → 219** unique packages; this
  crate's subtree **209 → 207**. `nu-ansi-term` and `tracing-log` leave
  the graph entirely (their only path was `tracing-subscriber →
  tide-bootstrap`); the local `Cargo.lock` also drops the now-
  unreferenced `valuable` entry. The `smallvec` and `log` packages
  remain via other crates (`parking_lot_core`, `arboard`, `mio`,
  `ignore`) — only tracing-subscriber's feature use of them goes.
- `tide` release binary: 8,620,736 → 8,590,712 bytes (−30,024, −0.35%);
  `--help` exits 0 before and after.
- Behaviour unchanged: ANSI output was already off, and no `log`-bridge
  installation exists to lose. The `env-filter`, `json`, and `valuable`
  features were not enabled before and remain off.

The feature choice lives on this crate's dependency line for now; the
integrator should centralise it in the root workspace manifest
(`tracing-subscriber = { version = "0.3", default-features = false,
features = ["fmt"] }`) and regenerate `Cargo.lock` (root manifests are
integrator-owned; the local lock is deliberately left untouched in this
slice).
