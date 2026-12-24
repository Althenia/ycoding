use super::{Bundle, CHANNEL, VERSION};
use std::{
    ffi::OsString,
    io,
    process::{Command, ExitCode},
};

const HELP: &str = "\
Usage: ycoding config <update|restore>

  update          Bring the prompts, agents and commands in the global config folder to the
                  shipped version; the previous files are backed up first
  update --check  List what update would change and write nothing; exits 1 when something would
  restore         Put back the files the last update replaced
";

pub(crate) fn run(args: &[OsString]) -> ExitCode {
    let words = args.iter().map(|arg| arg.to_str()).collect::<Vec<_>>();
    match words[..] {
        [Some("-h" | "--help")] | [Some("update" | "restore"), Some("-h" | "--help")] => {
            print!("{HELP}");
            ExitCode::SUCCESS
        }
        [Some("update")] | [Some("update"), Some("--check")] | [Some("restore")] => runtime(args)
            .unwrap_or_else(|error| {
                eprintln!(
                    "ycoding config: {}",
                    crate::terminal::safe(&error.to_string())
                );
                ExitCode::FAILURE
            }),
        _ => {
            eprint!("{HELP}");
            ExitCode::from(2)
        }
    }
}

fn runtime(args: &[OsString]) -> io::Result<ExitCode> {
    let status = Command::new(Bundle::resolve()?.runtime)
        .arg("config")
        .args(args)
        .env("YCODING_VERSION", VERSION)
        .env("YCODING_CHANNEL", CHANNEL)
        .status()?;
    Ok(status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from))
}
