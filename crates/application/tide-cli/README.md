# tide-cli

Binary entry point (`tide`) and command-line interface, built on
`usage-rs`: an optional file to open and a `--config` option (default:
`$XDG_CONFIG_HOME/tide/config.toml` or `~/.config/tide/config.toml` when
present). It resolves the configuration, builds the terminal and
application via `tide-bootstrap`, runs the event loop, and saves the
session on clean exit.
