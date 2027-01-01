mod account;
mod actions;
mod alerts;
#[cfg(unix)]
mod answer;
mod api;
mod atelier;
mod attachment;
mod attention;
#[cfg(any(target_os = "linux", all(unix, test)))]
mod audio_linux;
mod authorize;
mod board;
mod browse;
mod chrome;
mod clipboard;
mod completion;
mod composer;
mod composer_editor;
mod confirm;
mod connect;
mod context_page;
mod controls;
mod cycle;
mod decision;
#[cfg(unix)]
mod decision_cli;
mod decision_history;
mod dialog;
mod diff;
mod dock;
mod dot_thread;
mod drafting;
mod editor_buffer;
mod export;
mod farewell;
mod feed;
mod files;
mod find;
mod fork;
mod frontend_extensions;
mod fuzzy;
mod graphics;
mod highlight;
mod history;
mod home;
mod image_view;
mod ink;
mod inspector;
mod interaction;
mod intro;
mod keymap;
mod launch;
mod listing;
mod live;
mod machine_menu;
mod manage;
mod mcp;
#[cfg(unix)]
mod mcp_stdio;
mod meeting;
mod message;
mod message_menu;
mod model;
mod navigate;
mod operations;
mod pages;
mod palette;
mod pictures;
mod prediction;
mod project_form;
mod project_home;
mod project_members;
mod project_views;
mod projects;
mod rail;
mod recall;
#[cfg(unix)]
mod remote_cli;
mod review_dialog;
mod river;
mod services;
mod session;
mod session_memory;
mod settings;
mod sheet;
mod sheet_view;
mod shell;
mod shortcuts;
mod skills;
mod slash;
mod spine;
mod style;
mod swarm;
mod switcher;
mod system;
mod target;
mod team;
mod team_motion;
mod terminal;
mod terminal_text;
#[cfg(test)]
mod testing;
mod text_selection;
mod theme;
mod tool_page;
mod transcript;
mod ui;
mod undo;
mod updates;
mod usage;
mod video;
mod view;
mod voice;
mod whole;
mod wire;
mod wires;
mod workspaces;

use std::{io, process::ExitCode};

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    dispatch(args)
}

fn subcommand_position(args: &[std::ffi::OsString]) -> Option<usize> {
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        let text = arg.to_str()?;
        match text {
            "--standalone" | "--managed" | "-c" | "--continue" => {
                index += 1;
            }
            "--server" | "-s" | "--session" | "--workspace" => {
                index += 2;
            }
            value
                if value.starts_with("--server=")
                    || value.starts_with("--session=")
                    || value.starts_with("--workspace=") =>
            {
                index += 1;
            }
            "--" => break,
            value if value.starts_with('-') => break,
            "update" | "service" | "config" | "api" | "decision" | "mcp" | "remote" => {
                return Some(index);
            }
            _ => break,
        }
    }
    None
}

fn dispatch(args: Vec<std::ffi::OsString>) -> ExitCode {
    use launch::{Arguments, Invocation, USAGE, VERSION};
    #[cfg(target_os = "macos")]
    if matches!(args.as_slice(), [arg] if arg == "--ycoding-clipboard-write-helper") {
        return match clipboard::write_helper() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Clipboard write failed: {error}");
                ExitCode::FAILURE
            }
        };
    }
    ycoding_crash::install(
        "tui",
        VERSION,
        match option_env!("YCODING_CHANNEL") {
            Some(channel) if !channel.is_empty() => channel,
            _ => "latest",
        },
    );
    if let Some(position) = subcommand_position(&args) {
        let mut args = args;
        let command = args.remove(position);
        if command == "update" {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            return launch::update::run(&args);
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            {
                eprintln!("ycoding: update requires macOS or Linux");
                return ExitCode::FAILURE;
            }
        }
        if command == "config" {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            return launch::config::run(&args);
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            {
                eprintln!("ycoding: config commands require macOS or Linux");
                return ExitCode::FAILURE;
            }
        }
        if command == "service" {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            return launch::service::run(&args);
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            {
                eprintln!("ycoding: managed service controls require macOS or Linux");
                return ExitCode::FAILURE;
            }
        }
        #[cfg(not(unix))]
        {
            eprintln!(
                "ycoding: the {} command requires macOS or Linux",
                command.to_string_lossy()
            );
            return ExitCode::FAILURE;
        }
        #[cfg(unix)]
        {
            if command == "remote" {
                return remote_cli::run(args);
            }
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
                println!(
                    "Remote commands: ycoding remote <enroll|connect|disconnect|status|sessions> --help"
                );
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                {
                    println!(
                        "Service commands: ycoding service <start|stop|restart|status|compact>"
                    );
                    println!("Config commands: ycoding config <update|restore>");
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
    match run(options) {
        Ok(Some(session)) => farewell::print(&session),
        Ok(None) => {}
        Err(error) => {
            eprintln!("ycoding-tui: {}", terminal_text::safe(&error.to_string()));
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

fn run(options: launch::Arguments) -> io::Result<Option<String>> {
    use futures_util::{FutureExt as _, select_biased};

    let location = options.location()?;
    let options = options.with_saved(&settings::Settings::load());
    ui::Terminal::require_tty()?;
    let (notify, triggered) = async_channel::bounded::<()>(1);
    #[cfg(unix)]
    let _handlers =
        ycoding_crash::signals::install(&[libc::SIGTERM, libc::SIGINT, libc::SIGHUP], move || {
            let _ = notify.try_send(());
        })?;
    #[cfg(windows)]
    let _handlers = ui::Shutdown::install(move || {
        let _ = notify.try_send(());
    })?;
    let repairable = options.repairable();
    let selects_session = options.selects_session();
    compio::runtime::Runtime::new()?.block_on(async {
        let shutdown = async move {
            let _ = triggered.recv().await;
        }
        .fuse();
        let mut shutdown = std::pin::pin!(shutdown);
        let prepared =
            launch::Target::prepare(options, location.clone(), shutdown.as_mut()).await;
        let failure = match prepared {
            Ok(None) => return Ok(None),
            Ok(Some((mut target, location, selection))) => {
                let mut opened = false;
                let result = select_biased! {
                    _ = shutdown => Ok(None),
                    result = session::run(&mut target, location, selection, &mut opened).fuse() => result,
                };
                let closed = target.close().await;
                match result.and_then(|session| closed.map(|()| session)) {
                    Err(error)
                        if repairable
                            && !opened
                            && !(selects_session && error.kind() == io::ErrorKind::NotFound) =>
                    {
                        error
                    }
                    result => return result,
                }
            }
            Err(error) if repairable => error,
            Err(error) => return Err(error),
        };
        #[cfg(unix)]
        if let Some(notice) = launch::repair_notice(&failure) {
            for builtin_settings in [false, true] {
                let mut target =
                    match launch::Target::repair(&notice, builtin_settings, shutdown.as_mut()).await
                    {
                        Ok(Some(target)) => target,
                        Ok(None) => return Ok(None),
                        Err(_) => continue,
                    };
                let location = ycoding_client::Location {
                    directory: location.directory.clone(),
                    workspace_id: None,
                };
                let mut opened = false;
                let result = select_biased! {
                    _ = shutdown => Ok(None),
                    result = session::run(&mut target, location, launch::Selection::Home, &mut opened).fuse() => result,
                };
                let closed = target.close().await;
                if result.is_ok() || opened {
                    return result.and_then(|_| closed.map(|()| None));
                }
            }
        }
        Err(failure)
    })
}

#[cfg(test)]
pub(crate) mod allocations {
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        cell::Cell,
    };

    thread_local! {
        static TALLY: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    }

    fn record(bytes: usize) {
        let _ = TALLY.try_with(|tally| {
            let (count, total) = tally.get();
            tally.set((count + 1, total + bytes as u64));
        });
    }

    struct Counting;

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            record(layout.size());
            unsafe { System.alloc(layout) }
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            record(layout.size());
            unsafe { System.alloc_zeroed(layout) }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            record(size);
            unsafe { System.realloc(ptr, layout, size) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    /// Allocation count and requested bytes made by the calling thread so far.
    pub(crate) fn tally() -> (u64, u64) {
        TALLY.with(Cell::get)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn os(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn flags_before_subcommands_resolve_to_the_subcommand() {
        assert_eq!(
            subcommand_position(&os(&[
                "--server",
                "http://127.0.0.1:0",
                "service",
                "status"
            ])),
            Some(2)
        );
        assert_eq!(
            subcommand_position(&os(&["--standalone", "update"])),
            Some(1)
        );
        assert_eq!(
            subcommand_position(&os(&[
                "--server",
                "http://127.0.0.1:0",
                "--standalone",
                "api",
                "session.list"
            ])),
            Some(3)
        );
        assert_eq!(
            subcommand_position(&os(&["--workspace", "ws_1", "service", "status"])),
            Some(2)
        );
        assert_eq!(
            subcommand_position(&os(&["-c", "remote", "status"])),
            Some(1)
        );
        assert_eq!(
            subcommand_position(&os(&[
                "--server=http://127.0.0.1:0",
                "--standalone",
                "decision",
                "list"
            ])),
            Some(2)
        );
        assert_eq!(subcommand_position(&os(&["--workspace", "service"])), None);
        assert_eq!(subcommand_position(&os(&["--", "api"])), None);

        assert_eq!(
            dispatch(os(&["--standalone", "service"])),
            ExitCode::from(2)
        );
        assert_eq!(dispatch(os(&["--standalone", "update"])), ExitCode::from(2));
        assert_eq!(
            dispatch(os(&[
                "--server",
                "http://127.0.0.1:0",
                "--standalone",
                "api",
                "session.list"
            ])),
            ExitCode::from(1)
        );
    }
}
