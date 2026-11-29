#[cfg(unix)]
mod decision;
mod launch;
#[cfg(unix)]
mod session;
mod terminal;
#[cfg(unix)]
mod transcript;
#[cfg(unix)]
mod view;
#[cfg(unix)]
mod wire;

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
