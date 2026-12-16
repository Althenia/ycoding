use super::{Bundle, Managed, registration};
use crate::{ui::progress::ProgressBar, wire};
use serde_json::json;
use std::{
    ffi::OsString,
    io::{self, BufRead as _, BufReader, Write as _},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};
use ycoding_client::Scope;

// The published installer is the one verification contract (checksum, archive inventory,
// pinned designated requirements, receipt and rollback). Embedding it means the code that
// runs is covered by this executable's own signature; nothing is fetched and executed.
const INSTALLER: &str = include_str!("../../../../../script/install.sh");
const PROGRESS_PREFIX: &str = "YCODING_PROGRESS ";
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
  -f, --force          Reinstall even when already up to date and restart the background
                       server regardless of its state or running Sessions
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

fn versions(selection: &str) -> io::Result<(&str, &str)> {
    selection
        .strip_suffix('\n')
        .and_then(|line| line.split_once(' '))
        .ok_or_else(|| io::Error::other("the installer returned an invalid selection"))
}

fn newer_release(selection: &str) -> io::Result<Option<&str>> {
    let (installed, target) = versions(selection)?;
    if installed == "-" {
        return Err(io::Error::other("No verified YCoding installation found"));
    }
    let candidate = Version::parse(target)?;
    if candidate.pre.is_some() || target.chars().any(char::is_whitespace) {
        return Err(io::Error::other("Expected a stable YCoding release"));
    }
    Ok((candidate.rank() > Version::parse(installed)?.rank()).then_some(target))
}

pub(crate) fn managed() -> bool {
    cfg!(all(target_os = "macos", target_arch = "aarch64")) && install_directory().is_ok()
}

pub(crate) fn interactive(confirmed: Option<&str>) -> io::Result<crate::updates::Outcome> {
    install_directory()?;
    run_interactive(confirmed, |mut command| command.output())
}

fn run_interactive(
    confirmed: Option<&str>,
    mut run: impl FnMut(Command) -> io::Result<std::process::Output>,
) -> io::Result<crate::updates::Outcome> {
    use crate::updates::Outcome;
    let check = run(installer(None, &["--check"]))?;
    if !check.status.success() {
        return Err(io::Error::other("Release check failed. Try /update again."));
    }
    let selection = String::from_utf8(check.stdout).map_err(io::Error::other)?;
    let newer = newer_release(&selection)?;
    let Some(version) = confirmed else {
        return Ok(newer.map_or(Outcome::Current, |version| {
            Outcome::Available(version.to_owned())
        }));
    };
    if newer != Some(version) {
        return Err(io::Error::other(
            "Release changed. Check again with /update.",
        ));
    }
    if !run(installer(
        Some(version),
        &["--cli-only", "--defer-rollback-cleanup"],
    ))?
    .status
    .success()
    {
        return Err(io::Error::other(
            "Installation failed. Run `ycoding update` for details.",
        ));
    }
    Ok(Outcome::Installed(version.to_owned()))
}

fn update(options: &Options) -> io::Result<ExitCode> {
    let target_install = install_directory()?;
    let mut progress = ProgressBar::stderr("Checking ycoding release");
    progress.update(10, "Checking release");
    let check = installer(options.version.as_deref(), &["--check"])
        .stdout(Stdio::piped())
        .output()?;
    if !check.status.success() {
        progress.fail("Release check failed");
        let _ = io::stderr().write_all(&check.stderr);
        return Err(io::Error::other(
            "could not select a release; the installer reported the cause above",
        ));
    }
    let selection = String::from_utf8(check.stdout).unwrap_or_default();
    let (installed, target) = versions(&selection).inspect_err(|_| {
        progress.fail("Invalid release selection");
    })?;
    if installed == "-" {
        progress.fail("Installation not verified");
        return Err(io::Error::other(format!(
            "no verified YCoding installation was found in {}; reinstall with the shell installer",
            target_install.directory.display()
        )));
    }
    let (current, selected) = (Version::parse(installed)?, Version::parse(target)?);
    let same_version = selected.core == current.core && selected.pre == current.pre;
    if !target_install.migrating && !options.force && same_version {
        progress.clear();
        if cfg!(target_os = "macos")
            && !installer(None, &["--repair-chrome-host"])
                .status()?
                .success()
        {
            eprintln!("ycoding update: warning: Chrome host registration was not repaired");
        }
        if options.version.is_some() {
            println!("ycoding {installed} is already installed");
        } else {
            println!("ycoding {installed} is already up to date");
        }
        return Ok(ExitCode::SUCCESS);
    }
    if !target_install.migrating
        && !options.force
        && options.version.is_none()
        && selected.rank() < current.rank()
    {
        progress.clear();
        println!(
            "ycoding {installed} is newer than the latest release {target}; nothing to update"
        );
        return Ok(ExitCode::SUCCESS);
    }

    progress.clear();
    if same_version && target_install.migrating {
        println!(
            "Migrating ycoding {target} to {}",
            target_install.directory.display()
        );
        progress.set_title(format!("Migrating ycoding {target}"));
    } else if same_version {
        println!("Reinstalling ycoding {target}");
        progress.set_title(format!("Reinstalling ycoding {target}"));
    } else {
        println!("Updating ycoding from {installed} to {target}");
        progress.set_title(format!("Updating ycoding {target}"));
    }
    progress.update(15, "Preparing update");
    if let Err(error) = run_installer_with_progress(target, &mut progress) {
        progress.fail("Installation failed");
        return Err(error);
    }
    progress.clear();
    println!("Updated ycoding to {target}");
    Ok(restart(
        &target_install.directory,
        target,
        options.force,
        &mut progress,
    ))
}

fn run_installer_with_progress(target: &str, progress: &mut ProgressBar) -> io::Result<()> {
    let mut child = installer(Some(target), &["--cli-only", "--defer-rollback-cleanup"])
        .env("YCODING_PROGRESS", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("installer stdout was not captured"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("installer stderr was not captured"))?;
    let stderr_handle = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let mut reader = stderr;
        let _ = io::Read::read_to_end(&mut reader, &mut buffer);
        buffer
    });

    let mut out = io::stdout();
    for line in BufReader::new(stdout).lines() {
        let line = line?;
        if let Some((percent, label)) = parse_progress(&line) {
            progress.update(percent, label);
            continue;
        }
        progress.clear();
        writeln!(out, "{line}")?;
        out.flush()?;
        progress.redraw();
    }

    let status = child.wait()?;
    let stderr_bytes = stderr_handle.join().unwrap_or_default();
    if !stderr_bytes.is_empty() {
        progress.clear();
        let _ = io::stderr().write_all(&stderr_bytes);
        let _ = io::stderr().flush();
    }
    if !status.success() {
        return Err(io::Error::other(format!(
            "installing {target} failed; the installer reported the cause above"
        )));
    }
    Ok(())
}

fn parse_progress(line: &str) -> Option<(u8, &'static str)> {
    let rest = line.strip_prefix(PROGRESS_PREFIX)?;
    let (percent, stage) = rest.split_once(' ')?;
    let percent = percent.parse::<u8>().ok()?.min(100);
    let label = match stage.trim() {
        "checksums" => "Fetching checksums",
        "download" => "Downloading release",
        "verify" => "Verifying archive",
        "extract" => "Extracting archive",
        "signatures" => "Verifying signatures",
        "install" => "Installing files",
        _ => "Installing release",
    };
    Some((percent, label))
}

struct InstallTarget {
    directory: PathBuf,
    migrating: bool,
}

fn install_directory() -> io::Result<InstallTarget> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .ok_or_else(|| io::Error::other("HOME must name an absolute directory"))?;
    let directory = home.join(".ycoding/bin");
    let expected = directory.join("ycoding");
    let executable = std::env::current_exe()?;
    let current = executable.canonicalize().ok();
    if current.is_some() && current == expected.canonicalize().ok() {
        return Ok(InstallTarget {
            directory,
            migrating: false,
        });
    }
    if current.is_some() && current == home.join(".local/bin/ycoding").canonicalize().ok() {
        return Ok(InstallTarget {
            directory,
            migrating: true,
        });
    }
    Err(io::Error::other(format!(
        "self-update is unavailable: {} is not the installer-managed {}; install a release with the shell installer or rebuild a development build from the repository",
        executable.display(),
        expected.display()
    )))
}

fn installer(version: Option<&str>, args: &[&str]) -> Command {
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg(INSTALLER).arg("install.sh");
    for arg in args {
        command.arg(arg);
    }
    match version {
        Some(version) => command.env("YCODING_VERSION", version),
        None => command.env_remove("YCODING_VERSION"),
    };
    command
        .env_remove("YCODING_REPLACE_BUN")
        .env_remove("YCODING_EXPECTED_CLI_SHA256")
        .env_remove("YCODING_EXPECTED_RUNTIME_SHA256")
        .env_remove("YCODING_PROGRESS")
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

fn cleanup_deferred_rollback(mut run: impl FnMut(Command) -> io::Result<std::process::Output>) {
    match run(installer(None, &["--cleanup-rollback"])) {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            let detail = String::from_utf8_lossy(&output.stderr);
            let detail = detail.trim();
            if !detail.is_empty() {
                eprintln!(
                    "ycoding update: warning: deferred rollback cleanup did not complete ({}); backups remain for retry",
                    crate::terminal::safe(detail)
                );
            } else {
                eprintln!(
                    "ycoding update: warning: deferred rollback cleanup exited {}; backups remain for retry",
                    output.status
                );
            }
        }
        Err(error) => {
            eprintln!(
                "ycoding update: warning: deferred rollback cleanup could not run ({}); backups remain for retry",
                crate::terminal::safe(&error.to_string())
            );
        }
    }
}

fn restart(directory: &Path, version: &str, force: bool, progress: &mut ProgressBar) -> ExitCode {
    progress.update(92, "Checking server");
    let running = compio::runtime::Runtime::new()
        .and_then(|runtime| runtime.block_on(running_sessions(directory)));
    finish_restart(
        version,
        force,
        running,
        progress,
        || {
            Command::new(directory.join("ycoding"))
                .args(["service", "restart"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output()
        },
        |mut command| command.output(),
    )
}

fn finish_restart(
    version: &str,
    force: bool,
    running: io::Result<Option<usize>>,
    progress: &mut ProgressBar,
    mut run_restart: impl FnMut() -> io::Result<std::process::Output>,
    mut run_cleanup: impl FnMut(Command) -> io::Result<std::process::Output>,
) -> ExitCode {
    let interrupted = match running {
        Ok(None) if !force => {
            progress.finish(format!("Updated to {version}"));
            println!("No background server is running; nothing to restart");
            return ExitCode::SUCCESS;
        }
        Ok(None) => None,
        Ok(Some(0)) => None,
        Ok(Some(count)) if !force => {
            progress.finish(format!("Updated to {version}"));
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
                progress.finish(format!("Updated to {version}"));
                eprintln!(
                    "Could not check the background server for running work ({error}), so it was not restarted. Run {RESTART} to apply the update."
                );
                return ExitCode::SUCCESS;
            }
            progress.clear();
            eprintln!(
                "Could not check the background server for running work ({error}); restarting it anyway because --force was given."
            );
            None
        }
    };
    progress.clear();
    match interrupted {
        Some(count) => println!(
            "Interrupting {count} running {} to restart the background server...",
            sessions(count)
        ),
        None => println!("Restarting the background server..."),
    }
    progress.update(95, "Restarting server");
    let output = run_restart();
    let failure = match output {
        Ok(output) => {
            progress.clear();
            if !output.stdout.is_empty() {
                let _ = io::stdout().write_all(&output.stdout);
                let _ = io::stdout().flush();
            }
            if !output.stderr.is_empty() {
                let _ = io::stderr().write_all(&output.stderr);
                let _ = io::stderr().flush();
            }
            if output.status.success() {
                cleanup_deferred_rollback(&mut run_cleanup);
                progress.finish(format!("Updated to {version}"));
                match interrupted {
                    Some(count) => println!(
                        "Restarted the background server; interrupted {count} running {}",
                        sessions(count)
                    ),
                    None => println!("Restarted the background server"),
                }
                return ExitCode::SUCCESS;
            }
            output.status.to_string()
        }
        Err(error) => error.to_string(),
    };
    progress.fail("Server restart failed");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_app_update_checks_again_and_only_installs_the_confirmed_version() {
        use crate::updates::Outcome;
        use std::os::unix::process::ExitStatusExt;
        for (confirmed, successful, expected_calls) in [
            (None, true, 1),
            (Some("2.0.0"), true, 1),
            (Some("1.1.0"), false, 2),
            (Some("1.1.0"), true, 2),
        ] {
            let mut calls = 0;
            let result = run_interactive(confirmed, |command| {
                calls += 1;
                assert_eq!(command.get_program(), "/bin/sh");
                let args = command
                    .get_args()
                    .map(|arg| arg.to_str().unwrap())
                    .collect::<Vec<_>>();
                let pin = command
                    .get_envs()
                    .find(|(key, _)| *key == "YCODING_VERSION")
                    .unwrap()
                    .1;
                if calls == 1 {
                    assert_eq!(args, ["-c", INSTALLER, "install.sh", "--check"]);
                    assert!(pin.is_none());
                } else {
                    assert_eq!(&args[3..], ["--cli-only", "--defer-rollback-cleanup"]);
                    assert_eq!(&args[..3], ["-c", INSTALLER, "install.sh"]);
                    assert_eq!(pin.unwrap(), "1.1.0");
                }
                Ok(std::process::Output {
                    status: std::process::ExitStatus::from_raw(if calls == 1 || successful {
                        0
                    } else {
                        256
                    }),
                    stdout: b"1.0.0 1.1.0\n".to_vec(),
                    stderr: vec![],
                })
            });
            assert_eq!(calls, expected_calls);
            match confirmed {
                None => {
                    assert!(matches!(result, Ok(Outcome::Available(version)) if version == "1.1.0"))
                }
                Some("1.1.0") if successful => {
                    assert!(matches!(result, Ok(Outcome::Installed(version)) if version == "1.1.0"))
                }
                _ => assert!(result.is_err()),
            }
        }
    }

    #[test]
    fn in_app_update_selects_only_newer_verified_stable_versions() {
        assert_eq!(newer_release("1.2.9 1.2.10\n").unwrap(), Some("1.2.10"));
        assert_eq!(
            newer_release("1.2.10-rc.1 1.2.10\n").unwrap(),
            Some("1.2.10")
        );
        for pair in ["1.2.9 1.2.9\n", "2.0.0 1.2.9\n", "1.2.9 1.2.9+build\n"] {
            assert_eq!(newer_release(pair).unwrap(), None);
        }
        for pair in [
            "- 1.2.10\n",
            "bad",
            "1.0.0 2.0.0-beta\n",
            "1.0.0 2.0.0\n3.0.0\n",
        ] {
            assert!(newer_release(pair).is_err(), "{pair:?}");
        }
    }

    #[test]
    fn parse_progress_maps_known_and_unknown_stages() {
        assert_eq!(
            parse_progress("YCODING_PROGRESS 20 checksums"),
            Some((20, "Fetching checksums"))
        );
        assert_eq!(
            parse_progress("YCODING_PROGRESS 30 download"),
            Some((30, "Downloading release"))
        );
        assert_eq!(
            parse_progress("YCODING_PROGRESS 65 verify"),
            Some((65, "Verifying archive"))
        );
        assert_eq!(
            parse_progress("YCODING_PROGRESS 75 extract"),
            Some((75, "Extracting archive"))
        );
        assert_eq!(
            parse_progress("YCODING_PROGRESS 82 signatures"),
            Some((82, "Verifying signatures"))
        );
        assert_eq!(
            parse_progress("YCODING_PROGRESS 90 install"),
            Some((90, "Installing files"))
        );
        assert_eq!(
            parse_progress("YCODING_PROGRESS 150 custom"),
            Some((100, "Installing release"))
        );
        assert_eq!(parse_progress("Installed ycoding 0.15.2"), None);
    }

    #[test]
    fn deferred_rollback_cleanup_invokes_cleanup_flag_only_without_pinning_version() {
        use std::os::unix::process::ExitStatusExt;
        let mut called = 0;
        cleanup_deferred_rollback(|command| {
            called += 1;
            assert_eq!(command.get_program(), "/bin/sh");
            let args = command
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(args, ["-c", INSTALLER, "install.sh", "--cleanup-rollback"]);
            let pin = command
                .get_envs()
                .find(|(key, _)| *key == "YCODING_VERSION")
                .unwrap()
                .1;
            assert!(pin.is_none());
            Ok(std::process::Output {
                status: std::process::ExitStatus::from_raw(0),
                stdout: vec![],
                stderr: vec![],
            })
        });
        assert_eq!(called, 1);
    }

    #[test]
    fn idle_update_without_running_server_keeps_rollback_until_verified_readiness() {
        use std::os::unix::process::ExitStatusExt;

        let mut progress = ProgressBar::stderr("test");
        let mut restart_calls = 0;
        let mut cleanup_calls = 0;
        let idle = finish_restart(
            "0.15.0",
            false,
            Ok(None),
            &mut progress,
            || {
                restart_calls += 1;
                panic!("restart should not run when no server is running without --force")
            },
            |_| {
                cleanup_calls += 1;
                Ok(std::process::Output {
                    status: std::process::ExitStatus::from_raw(0),
                    stdout: vec![],
                    stderr: vec![],
                })
            },
        );
        assert_eq!(idle, ExitCode::SUCCESS);
        assert_eq!(restart_calls, 0);
        assert_eq!(
            cleanup_calls, 0,
            "idle --version alone must not prove runtime readiness or trigger rollback cleanup"
        );

        let mut active_cleanup_calls = 0;
        let deferred = finish_restart(
            "0.15.0",
            false,
            Ok(Some(2)),
            &mut progress,
            || panic!("restart should not run while sessions are active"),
            |_| {
                active_cleanup_calls += 1;
                Ok(std::process::Output {
                    status: std::process::ExitStatus::from_raw(0),
                    stdout: vec![],
                    stderr: vec![],
                })
            },
        );
        assert_eq!(deferred, ExitCode::SUCCESS);
        assert_eq!(active_cleanup_calls, 0);

        let mut failed_cleanup_calls = 0;
        let failed = finish_restart(
            "0.15.0",
            false,
            Ok(Some(0)),
            &mut progress,
            || {
                Ok(std::process::Output {
                    status: std::process::ExitStatus::from_raw(256),
                    stdout: vec![],
                    stderr: vec![],
                })
            },
            |_| {
                failed_cleanup_calls += 1;
                Ok(std::process::Output {
                    status: std::process::ExitStatus::from_raw(0),
                    stdout: vec![],
                    stderr: vec![],
                })
            },
        );
        assert_eq!(failed, ExitCode::FAILURE);
        assert_eq!(failed_cleanup_calls, 0);

        let mut ready_cleanup_calls = 0;
        let restarted = finish_restart(
            "0.15.0",
            false,
            Ok(Some(0)),
            &mut progress,
            || {
                Ok(std::process::Output {
                    status: std::process::ExitStatus::from_raw(0),
                    stdout: vec![],
                    stderr: vec![],
                })
            },
            |command| {
                ready_cleanup_calls += 1;
                let args = command
                    .get_args()
                    .map(|arg| arg.to_str().unwrap())
                    .collect::<Vec<_>>();
                assert_eq!(args, ["-c", INSTALLER, "install.sh", "--cleanup-rollback"]);
                Ok(std::process::Output {
                    status: std::process::ExitStatus::from_raw(0),
                    stdout: vec![],
                    stderr: vec![],
                })
            },
        );
        assert_eq!(restarted, ExitCode::SUCCESS);
        assert_eq!(ready_cleanup_calls, 1);
    }
}
