# tide-cli

Binary entry point (`tide`) and command-line interface, built on
`usage-rs`: an optional file or directory to open and a `--config`
option (default: `$XDG_CONFIG_HOME/tide/config.toml` or
`~/.config/tide/config.toml` when present). A directory argument roots
the explorer there and opens an empty, unbound buffer; with no
argument the explorer roots at the current directory. It resolves the
configuration, builds the terminal and application via
`tide-bootstrap`, runs the event loop, and saves the session on clean
exit.
