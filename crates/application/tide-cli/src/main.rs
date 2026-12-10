//! Tide command-line entry point.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use tide_app::Action;
use tide_bootstrap::{build_app_with_config, build_terminal, theme_for_config};
use tide_terminal_api::Terminal;
use tide_watch_api::Watcher as _;
use usage_rs::Cli;

/// Tide — a lightweight, Markdown-first terminal workspace.
#[derive(Debug, Cli)]
#[usage(bin = "tide", version = env!("CARGO_PKG_VERSION"))]
struct TideCli {
    /// Markdown file to open.
    #[usage(arg, value_hint = usage_rs::ValueHint::FilePath)]
    file: Option<PathBuf>,

    /// Configuration file to load (default: $XDG_CONFIG_HOME/tide/config.toml
    /// or ~/.config/tide/config.toml when present).
    #[usage(long, value_hint = usage_rs::ValueHint::FilePath)]
    config: Option<PathBuf>,
}

/// Renders a usage-rs parse outcome (help / version / failure) and returns
/// the process exit code: 0 for help and version, 2 for parse failures.
fn report_cli_error(err: &usage_rs::Error<'_, '_>, argv: &[&std::ffi::OsStr]) -> i32 {
    match err {
        usage_rs::Error::Help { cmd, long } => {
            if let Some(text) = usage_rs::help::render(TideCli::spec(), cmd, *long) {
                print!("{text}");
            }
            0
        }
        usage_rs::Error::HelpAll { cmd } => {
            if let Some(text) = usage_rs::help::render_all(TideCli::spec(), cmd) {
                print!("{text}");
            }
            0
        }
        usage_rs::Error::MissingArgsHelp { cmd } => {
            if let Some(text) = usage_rs::help::render(TideCli::spec(), cmd, false) {
                print!("{text}");
            }
            0
        }
        usage_rs::Error::Version { .. } => {
            println!("tide {}", env!("CARGO_PKG_VERSION"));
            0
        }
        other => {
            eprint!("{}", usage_rs::render_failure(TideCli::spec(), argv, other));
            2
        }
    }
}

/// Resolves the effective configuration: the `--config` path when given
/// (a missing file yields defaults via `tide_config_toml::load`), else
/// the per-user config file when it exists
/// (`$XDG_CONFIG_HOME/tide/config.toml`, or `~/.config/tide/config.toml`),
/// else defaults.
fn resolve_config(flag: Option<PathBuf>) -> anyhow::Result<tide_config_toml::Config> {
    if let Some(path) = flag {
        return tide_config_toml::load(&path)
            .with_context(|| format!("failed to load config {}", path.display()));
    }
    if let Some(path) = default_config_path()
        && path.exists()
    {
        return tide_config_toml::load(&path)
            .with_context(|| format!("failed to load config {}", path.display()));
    }
    Ok(tide_config_toml::Config::default())
}

/// `$XDG_CONFIG_HOME/tide/config.toml` when `XDG_CONFIG_HOME` is set and
/// non-empty, else `$HOME/.config/tide/config.toml`.
fn default_config_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("tide").join("config.toml"));
    }
    let home = std::env::var_os("HOME")?;
    if home.is_empty() {
        return None;
    }
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("tide")
            .join("config.toml"),
    )
}

/// Whether an event path and the app's current path denote the same
/// file: exact equality, or equal canonical paths (watchers may report
/// absolute/canonicalised paths for a relatively-opened file).
fn same_path(event_path: &Path, current: &Path) -> bool {
    if event_path == current {
        return true;
    }
    match (event_path.canonicalize(), current.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn main() -> anyhow::Result<()> {
    let argv: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let arg_refs: Vec<&std::ffi::OsStr> = argv.iter().map(|a| a.as_os_str()).collect();
    let cli = match TideCli::parse_from(&arg_refs[1..]) {
        Ok(cli) => cli,
        Err(err) => std::process::exit(report_cli_error(&err, &arg_refs)),
    };
    let path = cli.file;
    let config = resolve_config(cli.config)?;

    let mut terminal = build_terminal().context("failed to initialise terminal")?;
    terminal.start().context("failed to start terminal")?;

    let result = run(&mut terminal, path, config);

    terminal.stop().context("failed to restore terminal")?;
    result
}

fn run(
    terminal: &mut tide_bootstrap::CrosstermTerminal,
    path: Option<PathBuf>,
    config: tide_config_toml::Config,
) -> anyhow::Result<()> {
    let (width, height) = terminal.size().context("failed to query terminal size")?;
    let theme = theme_for_config(&config);
    let mut app = build_app_with_config(path.clone(), config, width, height)
        .context("failed to build editor")?;

    // Filesystem watcher: created when the backend is available, then
    // aimed at the opened file's parent directory (non-recursive). Watch
    // failures are non-fatal — editing continues without auto-reload.
    let (mut watcher, receiver) = match tide_bootstrap::watcher() {
        Ok((watcher, receiver)) => (Some(watcher), Some(receiver)),
        Err(_) => (None, None),
    };
    if let (Some(watcher), Some(file)) = (&mut watcher, &path) {
        let dir = file
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let _ = watcher.watch(&dir, false);
    }

    loop {
        {
            let view = app.view();
            terminal
                .draw(|frame| tide_bootstrap::draw_frame(frame, &view, &theme))
                .context("failed to draw frame")?;
        }

        // Poll with a timeout so watcher events are drained promptly
        // even while the user is idle.
        let event = terminal
            .next_event_timeout(Duration::from_millis(200))
            .context("failed to read terminal event")?;
        if let Some(event) = event {
            match app.handle_event(event).context("editor error")? {
                Action::Quit => break,
                Action::Redraw | Action::None => {}
            }
        }

        if let Some(receiver) = &receiver
            && let Some(current) = app.path().cloned()
        {
            let mut changed = false;
            while let Ok(watch_event) = receiver.try_recv() {
                if watch_event
                    .paths
                    .iter()
                    .any(|path| same_path(path, &current))
                {
                    changed = true;
                }
            }
            if changed {
                app.handle_external_change()
                    .context("failed to reload externally changed file")?;
            }
        }
    }
    Ok(())
}
