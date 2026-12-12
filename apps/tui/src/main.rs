#[cfg(unix)]
mod actions;
#[cfg(unix)]
mod api;
#[cfg(unix)]
mod attachment;
#[cfg(unix)]
mod attention;
#[cfg(any(target_os = "linux", all(unix, test)))]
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
mod completion;
#[cfg(unix)]
mod composer;
#[cfg(unix)]
mod composer_editor;
#[cfg(unix)]
mod confirm;
#[cfg(unix)]
mod connect;
#[cfg(unix)]
mod cycle;
#[cfg(unix)]
mod decision;
#[cfg(unix)]
mod decision_cli;
#[cfg(unix)]
mod dialog;
#[cfg(unix)]
mod diff;
#[cfg(unix)]
mod dock;
#[cfg(unix)]
mod dot_thread;
#[cfg(unix)]
mod drafting;
#[cfg(unix)]
mod editor_buffer;
#[cfg(unix)]
mod export;
#[cfg(unix)]
mod feed;
#[cfg(unix)]
mod find;
#[cfg(unix)]
mod fork;
mod frontend_extensions;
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
mod mcp_stdio;
#[cfg(unix)]
mod message;
#[cfg(unix)]
mod message_menu;
#[cfg(unix)]
mod model;
#[cfg(unix)]
mod navigate;
#[cfg(unix)]
mod palette;
#[cfg(unix)]
mod prediction;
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
mod review_dialog;
#[cfg(unix)]
mod services;
#[cfg(unix)]
mod session;
#[cfg(unix)]
mod session_memory;
#[cfg(unix)]
mod settings;
#[cfg(unix)]
mod shell;
#[cfg(unix)]
mod skills;
#[cfg(unix)]
mod slash;
#[cfg(unix)]
mod swarm;
#[cfg(unix)]
mod switcher;
#[cfg(unix)]
mod system;
#[cfg(unix)]
mod target;
#[cfg(unix)]
mod terminal;
mod terminal_text;
#[cfg(all(test, unix))]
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
    ycoding_crash::install(
        "tui",
        VERSION,
        match option_env!("YCODING_CHANNEL") {
            Some(channel) if !channel.is_empty() => channel,
            _ => "latest",
        },
    );
    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "update") {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        return launch::update::run(&args[1..]);
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            eprintln!("ycoding: update requires macOS or Linux");
            return ExitCode::FAILURE;
        }
    }
    if args.first().is_some_and(|arg| arg == "service") {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        return launch::service::run(&args[1..]);
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            eprintln!("ycoding: managed service controls require macOS or Linux");
            return ExitCode::FAILURE;
        }
    }
    #[cfg(unix)]
    {
        let is_cli_subcommand =
            |arg: &std::ffi::OsString| arg == "api" || arg == "decision" || arg == "mcp";
        let position = if args.first().is_some_and(is_cli_subcommand) {
            Some(0)
        } else if args.first().is_some_and(|arg| arg == "--standalone")
            && args
                .get(1)
                .is_some_and(|arg| arg == "decision" || arg == "mcp" || arg == "api")
        {
            Some(1)
        } else if args.first().is_some_and(|arg| arg == "--server")
            && args.get(2).is_some_and(is_cli_subcommand)
        {
            Some(2)
        } else if args
            .first()
            .and_then(|arg| arg.to_str())
            .is_some_and(|arg| arg.starts_with("--server="))
            && args.get(1).is_some_and(is_cli_subcommand)
        {
            Some(1)
        } else {
            None
        };
        if let Some(position) = position {
            let command = args.remove(position);
            if command == "decision" {
                return decision_cli::run(args);
            }
            if command == "mcp" {
                return match mcp_stdio::parse(args) {
                    Ok(mcp_stdio::Invocation::Help) => {
                        print!("{}", mcp_stdio::HELP);
                        ExitCode::SUCCESS
                    }
                    Ok(mcp_stdio::Invocation::Run(options)) => {
                        if let Err(error) = mcp_stdio::run(options) {
                            eprintln!("ycoding: MCP bridge failed: {error}");
                            return ExitCode::FAILURE;
                        }
                        ExitCode::SUCCESS
                    }
                    Err(error) => {
                        eprintln!("ycoding: MCP bridge failed: {error}");
                        ExitCode::FAILURE
                    }
                };
            }
            match api::parse(args) {
                Ok(api::Invocation::Help) => {
                    print!("{}", api::HELP);
                    return ExitCode::SUCCESS;
                }
                Ok(api::Invocation::Request(request)) => {
                    if let Err(error) = api::run(*request) {
                        eprintln!("ycoding: API request failed: {error}");
                        return ExitCode::FAILURE;
                    }
                    return ExitCode::SUCCESS;
                }
                Err(error) => {
                    eprintln!("ycoding: API request failed: {error}");
                    return ExitCode::FAILURE;
                }
            }
        }
    }
    let options = match Arguments::parse(args) {
        Ok(Invocation::Help) => {
            print!("{USAGE}");
            #[cfg(unix)]
            {
                println!("\nDecision commands: ycoding decision <list|watch> --help");
                println!("MCP stdio bridge: ycoding mcp --help");
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                {
                    println!(
                        "Service commands: ycoding service <start|stop|restart|status|compact>"
                    );
                    println!("Update: ycoding update [--version <version>] [--force]");
                }
            }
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
        eprintln!("ycoding-tui: {}", terminal_text::safe(&error.to_string()));
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(unix)]
fn run(options: launch::Arguments) -> io::Result<()> {
    use futures_util::{FutureExt as _, select_biased};

    let location = options.location()?;
    terminal::Terminal::require_tty()?;
    let (notify, triggered) = async_channel::bounded::<()>(1);
    let _handlers =
        ycoding_crash::signals::install(&[libc::SIGTERM, libc::SIGINT, libc::SIGHUP], move || {
            let _ = notify.try_send(());
        })?;
    compio::runtime::Runtime::new()?.block_on(async {
        let shutdown = async move {
            let _ = triggered.recv().await;
        }
        .fuse();
        let mut shutdown = std::pin::pin!(shutdown);
        let Some((mut target, location, selection)) =
            launch::Target::prepare(options, location, shutdown.as_mut()).await?
        else {
            return Ok(());
        };
        let result = select_biased! {
            _ = shutdown => Ok(()),
            result = session::run(&mut target, location, selection).fuse() => result,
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
