//! Tide command-line entry point.

use std::path::PathBuf;

use anyhow::Context;
use tide_app::Action;
use tide_bootstrap::{build_app, build_terminal, builtin_theme};
use tide_terminal_api::Terminal;
use usage_rs::Cli;

/// Tide — a lightweight, Markdown-first terminal workspace.
#[derive(Debug, Cli)]
#[usage(bin = "tide", version = env!("CARGO_PKG_VERSION"))]
struct TideCli {
    /// Markdown file to open.
    #[usage(arg, value_hint = usage_rs::ValueHint::FilePath)]
    file: Option<PathBuf>,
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

fn main() -> anyhow::Result<()> {
    let argv: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let arg_refs: Vec<&std::ffi::OsStr> = argv.iter().map(|a| a.as_os_str()).collect();
    let cli = match TideCli::parse_from(&arg_refs[1..]) {
        Ok(cli) => cli,
        Err(err) => std::process::exit(report_cli_error(&err, &arg_refs)),
    };
    let path = cli.file;

    let mut terminal = build_terminal().context("failed to initialise terminal")?;
    terminal.start().context("failed to start terminal")?;

    let result = run(&mut terminal, path);

    terminal.stop().context("failed to restore terminal")?;
    result
}

fn run(
    terminal: &mut tide_bootstrap::CrosstermTerminal,
    path: Option<PathBuf>,
) -> anyhow::Result<()> {
    let (width, height) = terminal.size().context("failed to query terminal size")?;
    let mut app = build_app(path, width, height).context("failed to build editor")?;
    let theme = builtin_theme();

    loop {
        {
            let view = app.view();
            let status = view.status.to_owned();
            let scroll_line = view.scroll_line;
            let cursor = view.cursor;
            let selection = view.selection;
            terminal
                .draw(|frame| {
                    tide_bootstrap::draw_frame(
                        frame,
                        &tide_app::AppView {
                            model: view.model,
                            scroll_line,
                            cursor,
                            selection,
                            status: &status,
                        },
                        &theme,
                    );
                })
                .context("failed to draw frame")?;
        }

        let event = terminal
            .next_event()
            .context("failed to read terminal event")?;
        match app.handle_event(event).context("editor error")? {
            Action::Quit => break,
            Action::Redraw | Action::None => {}
        }
    }
    Ok(())
}
