use super::{Bundle, Managed, registration};
use crate::wire;
use serde_json::json;
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};
use ycoding_client::Scope;

// The published installer is the one verification contract (checksum, archive inventory,
// pinned designated requirements, receipt and rollback). Embedding it means the code that
// runs is covered by this executable's own signature; nothing is fetched and executed.
const INSTALLER: &str = include_str!("../../../../../script/install.sh");
const RESTART: &str = "`ycoding service restart`";
const HELP: &str = "\
Usage: ycoding update [--version <version>] [--force]

Install the newest stable YCoding release when it is newer than the installed one, or the
release named by --version, which may be older. The archive checksum, its entries and the
macOS code signatures are verified before anything is replaced, and a failed replacement
restores the previous installation. A running background server without Session work is
then restarted onto the new release.

Options:
  --version <version>  Install this published release instead of the newest one
  -f, --force          Restart the background server even while Sessions have running
                       work, interrupting them
  -h, --help           Print this help
";

struct Options {
    version: Option<String>,
    force: bool,
}

pub(crate) fn run(args: &[OsString]) -> ExitCode {
    let options = match parse(args) {
        Ok(Some(options)) => options,
        Ok(None) => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprint!("ycoding update: {error}\n\n{HELP}");
            return ExitCode::from(2);
        }
    };
    match update(&options) {
        Ok(code) => code,
        Err(error) => {
            eprintln!(
                "ycoding update: {}",
                crate::terminal::safe(&error.to_string())
            );
            ExitCode::FAILURE
        }
    }
}

fn parse(args: &[OsString]) -> Result<Option<Options>, String> {
    let mut options = Options {
        version: None,
        force: false,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let value = match arg.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("-f" | "--force") => {
                options.force = true;
                continue;
            }
            Some("--version") => args.next().and_then(|value| value.to_str()),
            Some(arg) if arg.starts_with("--version=") => arg.strip_prefix("--version="),
            _ => return Err(format!("unexpected argument {}", arg.to_string_lossy())),
        };
        let Some(value) = value.filter(|value| !value.is_empty()) else {
            return Err("--version needs a release version".into());
        };
        if options.version.replace(value.to_owned()).is_some() {
            return Err("--version may be given only once".into());
        }
    }
    Ok(Some(options))
}

fn update(options: &Options) -> io::Result<ExitCode> {
    let directory = install_directory()?;
    let check = installer(options.version.as_deref(), true)
        .stdout(Stdio::piped())
        .output()?;
    if !check.status.success() {
        return Err(io::Error::other(
            "could not select a release; the installer reported the cause above",
        ));
    }
    let selection = String::from_utf8(check.stdout).unwrap_or_default();
    let Some((installed, target)) = selection
        .strip_suffix('\n')
        .and_then(|line| line.split_once(' '))
    else {
        return Err(io::Error::other(
            "the installer returned an invalid selection",
        ));
    };
    if installed == "-" {
        return Err(io::Error::other(format!(
            "no verified YCoding installation was found in {}; reinstall with the shell installer",
            directory.display()
        )));
    }
    let (current, selected) = (Version::parse(installed)?, Version::parse(target)?);
    if selected.core == current.core && selected.pre == current.pre {
        if options.version.is_some() {
            println!("ycoding {installed} is already installed");
        } else {
            println!("ycoding {installed} is already up to date");
        }
        return Ok(ExitCode::SUCCESS);
    }
    if options.version.is_none() && selected.rank() < current.rank() {
        println!(
            "ycoding {installed} is newer than the latest release {target}; nothing to update"
        );
        return Ok(ExitCode::SUCCESS);
    }
    println!("Updating ycoding from {installed} to {target}");
    if !installer(Some(target), false).status()?.success() {
        return Err(io::Error::other(format!(
            "installing {target} failed; the installer reported the cause above"
        )));
    }
    println!("Updated ycoding to {target}");
    Ok(restart(&directory, target, options.force))
}

/// The installer manages exactly `$HOME/.local/bin`; updating any other copy (a development
/// build, a moved executable) would replace an installation this process does not belong to.
fn install_directory() -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .ok_or_else(|| io::Error::other("HOME must name an absolute directory"))?;
    let directory = home.join(".local/bin");
    let expected = directory.join("ycoding");
    let executable = std::env::current_exe()?;
    if !executable
        .canonicalize()
        .ok()
        .is_some_and(|executable| expected.canonicalize().ok() == Some(executable))
    {
        return Err(io::Error::other(format!(
            "self-update is unavailable: {} is not the installer-managed {}; install a release with the shell installer or rebuild a development build from the repository",
            executable.display(),
            expected.display()
        )));
    }
    Ok(directory)
}

fn installer(version: Option<&str>, check: bool) -> Command {
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg(INSTALLER).arg("install.sh");
    if check {
        command.arg("--check");
    }
    match version {
        Some(version) => command.env("YCODING_VERSION", version),
        None => command.env_remove("YCODING_VERSION"),
    };
    command
        .env_remove("YCODING_REPLACE_BUN")
        .stdin(Stdio::null());
    command
}

struct Version<'a> {
    core: [u64; 3],
    pre: Option<&'a str>,
}

impl<'a> Version<'a> {
    fn parse(text: &'a str) -> io::Result<Self> {
        let invalid =
            || io::Error::other(format!("the installer reported an invalid version {text}"));
        let release = text.split_once('+').map_or(text, |(release, _)| release);
        let (core, pre) = match release.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (release, None),
        };
        let core: Vec<u64> = core
            .split('.')
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|_| invalid())?;
        Ok(Self {
            core: core.try_into().map_err(|_| invalid())?,
            pre,
        })
    }

    /// Precedence against a stable release: a prerelease sorts before its release.
    fn rank(&self) -> ([u64; 3], bool) {
        (self.core, self.pre.is_none())
    }
}

fn sessions(count: usize) -> &'static str {
    if count == 1 { "Session" } else { "Sessions" }
}

fn restart(directory: &Path, version: &str, force: bool) -> ExitCode {
    let running = compio::runtime::Runtime::new()
        .and_then(|runtime| runtime.block_on(running_sessions(directory)));
    let interrupted = match running {
        Ok(None) => {
            println!("No background server is running; nothing to restart");
            return ExitCode::SUCCESS;
        }
        Ok(Some(0)) => None,
        Ok(Some(count)) if !force => {
            let verb = if count == 1 { "has" } else { "have" };
            println!(
                "{count} {} {verb} running work, so the background server was not restarted. Run {RESTART} to apply the update once they finish.",
                sessions(count)
            );
            return ExitCode::SUCCESS;
        }
        Ok(Some(count)) => Some(count),
        Err(error) => {
            let error = crate::terminal::safe(&error.to_string());
            if !force {
                eprintln!(
                    "Could not check the background server for running work ({error}), so it was not restarted. Run {RESTART} to apply the update."
                );
                return ExitCode::SUCCESS;
            }
            eprintln!(
                "Could not check the background server for running work ({error}); restarting it anyway because --force was given."
            );
            None
        }
    };
    match interrupted {
        Some(count) => println!(
            "Interrupting {count} running {} to restart the background server...",
            sessions(count)
        ),
        None => println!("Restarting the background server..."),
    }
    let failure = match Command::new(directory.join("ycoding"))
        .args(["service", "restart"])
        .stdin(Stdio::null())
        .status()
    {
        Ok(status) if status.success() => {
            match interrupted {
                Some(count) => println!(
                    "Restarted the background server; interrupted {count} running {}",
                    sessions(count)
                ),
                None => println!("Restarted the background server"),
            }
            return ExitCode::SUCCESS;
        }
        Ok(status) => status.to_string(),
        Err(error) => error.to_string(),
    };
    eprintln!(
        "ycoding {version} is installed, but the background server could not be restarted ({}). Run {RESTART} to apply the update.",
        crate::terminal::safe(&failure)
    );
    ExitCode::FAILURE
}

/// Counts Sessions with running work on the registered managed service of this installation,
/// or `None` when no service is running.
async fn running_sessions(directory: &Path) -> io::Result<Option<usize>> {
    let managed = Managed::locate(Bundle::beside(directory.join("ycoding"))?).await?;
    let Some(current) = registration(&managed.registration).await? else {
        return Ok(None);
    };
    let client = match managed.authenticate(&current).await {
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => return Ok(None),
        result => result?,
    };
    let outstanding = wire::read(
        &client,
        "session.outstanding",
        Scope::Machine,
        json!({"query":{}}),
    )
    .await;
    let _ = client.shutdown().await;
    outstanding?["running"]
        .as_array()
        .map(|running| Some(running.len()))
        .ok_or_else(|| io::Error::other("session.outstanding did not list running Sessions"))
}
