# tide-cli

Binary entry point (`tide`) and command-line interface, built on
`usage-rs`: an optional file or directory to open and a `--config`
option. Configuration is layered (`layered_config`): built-in defaults,
then the per-user file (`$XDG_CONFIG_HOME/tide/config.toml` or
`~/.config/tide/config.toml`) when present, then the `--config` file as
an overlay — keys a layer sets replace lower layers, omitted keys keep
their values, and a missing `--config` file contributes no layer. A
directory argument roots
the explorer there and opens an empty, unbound buffer; with no
argument the explorer roots at the current directory. It resolves the
configuration, builds the terminal and application via
`tide-bootstrap`, runs the event loop, and saves the session and the
multi-root workspace on clean exit (warnings only on failure). After
each frame it applies the view's cursor shape (`Hidden` when none).
Startup opens an existing file in Normal mode and starts in Insert
mode with no file; Esc no longer quits (Ctrl+C quits when nothing is selected). External links
open via `xdg-open` on Unix.
