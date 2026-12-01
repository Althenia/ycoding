#[cfg(unix)]
mod actions;
mod attachment;
#[cfg(unix)]
mod attention;
#[cfg(any(target_os = "linux", test))]
mod audio_linux;
#[cfg(unix)]
mod authorize;
#[cfg(unix)]
mod board;
#[cfg(unix)]
mod browse;
#[cfg(unix)]
mod chrome;
mod clipboard;
#[cfg(unix)]
mod composer;
#[cfg(unix)]
mod confirm;
#[cfg(unix)]
mod connect;
#[cfg(unix)]
mod cycle;
#[cfg(unix)]
mod decision;
#[cfg(unix)]
mod dialog;
#[cfg(unix)]
mod diff;
#[cfg(unix)]
mod drafting;
#[cfg(unix)]
mod editor;
#[cfg(unix)]
mod editor_socket;
#[cfg(unix)]
mod export;
#[cfg(unix)]
mod find;
#[cfg(unix)]
mod fork;
mod fuzzy;
#[cfg(unix)]
mod highlight;
#[cfg(unix)]
mod history;
#[cfg(unix)]
mod inspector;
#[cfg(unix)]
mod keymap;
mod launch;
#[cfg(unix)]
mod listing;
#[cfg(unix)]
mod mcp;
#[cfg(unix)]
mod message;
#[cfg(unix)]
mod model;
#[cfg(unix)]
mod navigate;
#[cfg(unix)]
mod palette;
#[cfg(unix)]
mod project_form;
#[cfg(unix)]
mod project_members;
#[cfg(unix)]
mod project_views;
#[cfg(unix)]
mod projects;
#[cfg(unix)]
mod rail;
#[cfg(unix)]
mod recall;
#[cfg(unix)]
mod services;
#[cfg(unix)]
mod session;
#[cfg(unix)]
mod settings;
#[cfg(unix)]
mod shell;
#[cfg(unix)]
mod skills;
#[cfg(unix)]
mod slash;
#[cfg(unix)]
mod switcher;
#[cfg(unix)]
mod system;
#[cfg(unix)]
mod target;
mod terminal;
#[cfg(test)]
mod testing;
#[cfg(unix)]
mod text_selection;
#[cfg(unix)]
mod theme;
#[cfg(unix)]
mod transcript;
#[cfg(unix)]
mod usage;
#[cfg(unix)]
mod view;
#[cfg(unix)]
mod wire;
#[cfg(unix)]
mod workspaces;

use std::{io, process::ExitCode};

fn main() -> ExitCode {
    use launch::{Arguments, Invocation, USAGE, VERSION};
    let options = match Arguments::parse(std::env::args_os().skip(1)) {
        Ok(Invocation::Help) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(Invocation::Version) => {
            println!("ycoding-tui {VERSION}");
            return ExitCode::SUCCESS;
        }
        Ok(Invocation::Run(options)) => options,
        Err(error) => {
            eprintln!("ycoding-tui: {error}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if let Err(error) = run(options) {
        eprintln!("ycoding-tui: {}", terminal::safe(&error.to_string()));
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(unix)]
fn run(options: launch::Arguments) -> io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    terminal::Terminal::require_tty()?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut terminate = signal(SignalKind::terminate())?;
            let mut interrupt = signal(SignalKind::interrupt())?;
            let mut hangup = signal(SignalKind::hangup())?;
            let shutdown = async {
                tokio::select! {
                    _ = terminate.recv() => {},
                    _ = interrupt.recv() => {},
                    _ = hangup.recv() => {},
                }
            };
            tokio::pin!(shutdown);
            let Some((mut target, location, selection)) =
                launch::Target::prepare(options, shutdown.as_mut()).await?
            else {
                return Ok(());
            };
            let result = tokio::select! {
                biased;
                _ = &mut shutdown => Ok(()),
                result = session::run(&mut target, location, selection) => result,
            };
            let closed = target.close().await;
            result.and(closed)
        })
}

#[cfg(not(unix))]
fn run(_: launch::Arguments) -> io::Result<()> {
    Err(io::Error::other(
        "interactive mode requires a Unix terminal",
    ))
}
