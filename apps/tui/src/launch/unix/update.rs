use super::{Bundle, CHANNEL, Managed, registration};
use crate::{ui::progress::ProgressBar, wire};
use serde_json::json;
use std::{
    ffi::OsString,
    fs,
    io::{self, BufRead as _, BufReader, Read as _, Write as _},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};
use ycoding_client::Scope;
use ycoding_schema::update_record::{Outcome, Record};

// The published installer is the one verification contract (checksum, archive inventory,
// pinned designated requirements, receipt and rollback). Embedding it means the code that
// runs is covered by this executable's own signature; nothing is fetched and executed.
const INSTALLER: &str = include_str!("../../../../../script/install.sh");
const PROGRESS_PREFIX: &str = "YCODING_PROGRESS ";
const RESTART: &str = "`ycoding service restart`";
const DESKTOP_APP: &str = "YCoding Desktop.app";
const TEXTS_NOTICE: &str = "Your prompts, agents and commands were not changed. See what is new: ycoding config update --check";
const HELP: &str = "\
Usage: ycoding update [--version <version>] [--force]

Install the newest stable YCoding release when it is newer than the installed one, or the
release named by --version, which may be older. The terminal client, the runtime and an
installed YCoding Desktop (in ~/Applications or YCODING_DESKTOP_APP) are
replaced together with the same release. The archive checksums, their entries and, on macOS,
the code signatures are verified before anything is replaced, and a failed replacement restores
the previous installation. A running background server without Session work is then
restarted onto the new release; a running Desktop restarts itself onto it.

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

fn versions(selection: &str) -> io::Result<(&str, &str, bool)> {
    let resume = selection.strip_prefix("YCODING_RESUME\n");
    let invalid = || io::Error::other("the installer returned an invalid selection");
    let (installed, target) = resume
        .unwrap_or(selection)
        .strip_suffix('\n')
        .and_then(|line| line.split_once(' '))
        .ok_or_else(invalid)?;
    if (resume.is_some() && installed != target)
        || installed.chars().any(char::is_whitespace)
        || target.chars().any(char::is_whitespace)
    {
        return Err(invalid());
    }
    Ok((installed, target, resume.is_some()))
}

fn newer_release<'a>(selection: &'a str, desktop: Option<&Desktop>) -> io::Result<Option<&'a str>> {
    let (installed, target, resume) = versions(selection)?;
    if installed == "-" {
        return Err(io::Error::other("No verified YCoding installation found"));
    }
    let candidate = Version::parse(target)?;
    if candidate.pre.is_some() {
        return Err(io::Error::other("Expected a stable YCoding release"));
    }
    let installed = Version::parse(installed)?.rank();
    let desktop_behind = desktop.is_some_and(|desktop| desktop.behind(target));
    Ok(
        (resume || candidate.rank() > installed || desktop_behind && candidate.rank() == installed)
            .then_some(target),
    )
}

struct Desktop {
    app: PathBuf,
    version: Option<String>,
}

impl Desktop {
    fn installed(directory: &Path) -> Option<Self> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let app = Self::location(
            std::env::var_os("YCODING_DESKTOP_APP").map(PathBuf::from),
            std::env::var_os("HOME").map(PathBuf::from),
        )?;
        Self::at(app, directory)
    }

    fn at(app: PathBuf, directory: &Path) -> Option<Self> {
        if !app.is_absolute() {
            return None;
        }
        if !app.join("Contents/Info.plist").is_file() {
            return Self::pending(&app, directory).then_some(Self { app, version: None });
        }
        let version = Command::new("/usr/bin/plutil")
            .args(["-extract", "YCodingReleaseVersion", "raw", "-o", "-"])
            .arg(app.join("Contents/Info.plist"))
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .map(|version| version.trim().to_owned());
        Some(Self { app, version })
    }

    fn pending(app: &Path, directory: &Path) -> bool {
        let Some(parent) = app.parent() else {
            return false;
        };
        let installed = fs::symlink_metadata(directory.join(".ycoding-native-release"));
        if !app.ends_with(DESKTOP_APP)
            || !installed.is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
            || !fs::symlink_metadata(parent).is_ok_and(|meta| meta.is_dir())
        {
            return false;
        }
        let Ok(bin) = fs::symlink_metadata(directory) else {
            return false;
        };
        if !bin.is_dir() {
            return false;
        }
        let owner = bin.uid();
        let receipts: Vec<_> = staged_paths(directory, ".ycoding-native-receipt.")
            .filter_map(|path| staged_text(&path, owner))
            .collect();
        !receipts.is_empty()
            && staged_paths(parent, ".ycoding-desktop.").any(|stage| {
                let bundle = stage.join(DESKTOP_APP);
                let contents = bundle.join("Contents");
                let resources = contents.join("Resources");
                if ![&stage, &bundle, &contents, &resources]
                    .into_iter()
                    .all(|path| {
                        fs::symlink_metadata(path)
                            .is_ok_and(|meta| meta.is_dir() && meta.uid() == owner)
                    })
                    || !fs::symlink_metadata(contents.join("Info.plist"))
                        .is_ok_and(|meta| meta.is_file() && meta.uid() == owner)
                {
                    return false;
                }
                let Some(manifest) = staged_text(&resources.join("backend-manifest.json"), owner)
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                else {
                    return false;
                };
                receipts.iter().any(|receipt| {
                    let mut fields = receipt.split_whitespace();
                    let (Some(version), Some(cli), Some(runtime), None) =
                        (fields.next(), fields.next(), fields.next(), fields.next())
                    else {
                        return false;
                    };
                    [cli, runtime].into_iter().all(|digest| {
                        digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
                    }) && manifest["version"] == version
                        && manifest["files"]["backend/ycoding-runtime"] == runtime
                })
            })
    }

    fn require_present(desktop: Option<&Self>) -> io::Result<()> {
        if desktop.is_some_and(|desktop| {
            !desktop.app.join("Contents/Info.plist").is_file()
                || !desktop.app.join("Contents/MacOS/ycoding-desktop").is_file()
        }) {
            return Err(io::Error::other(
                "YCoding Desktop is missing. Run the full shell installer without --cli-only to finish the update.",
            ));
        }
        Ok(())
    }

    fn location(explicit: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
        explicit.or_else(|| Some(home?.join("Applications").join(DESKTOP_APP)))
    }

    fn behind(&self, target: &str) -> bool {
        self.version.as_deref() != Some(target)
    }
}

fn staged_paths(directory: &Path, prefix: &'static str) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(move |entry| {
            let entry = entry.ok()?;
            let name = entry.file_name();
            let suffix = name.to_str()?.strip_prefix(prefix)?;
            (suffix.len() == 6 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric()))
                .then(|| entry.path())
        })
}

fn staged_text(path: &Path, owner: u32) -> Option<String> {
    let file = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.uid() != owner || metadata.len() > 4096 {
        return None;
    }
    let mut text = String::new();
    file.take(4097).read_to_string(&mut text).ok()?;
    (text.len() <= 4096).then_some(text)
}

pub(crate) fn managed() -> bool {
    cfg!(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    )) && install_directory().is_ok()
}

pub(crate) fn interactive(confirmed: Option<&str>) -> io::Result<crate::updates::Outcome> {
    let target = install_directory()?;
    recorded_interactive(
        &target.directory,
        confirmed,
        Desktop::installed(&target.directory).as_ref(),
        |mut command| command.output(),
    )
}

fn recorded_interactive(
    directory: &Path,
    confirmed: Option<&str>,
    desktop: Option<&Desktop>,
    mut run: impl FnMut(Command) -> io::Result<std::process::Output>,
) -> io::Result<crate::updates::Outcome> {
    use crate::updates::Outcome as Answer;
    let mut calls = 0;
    let mut rolled_back = false;
    let result = run_interactive(confirmed, desktop, |mut command| {
        calls += 1;
        if calls == 1 {
            return run(command);
        }
        if let Some(version) = confirmed {
            Record::checked(directory, Some(version));
            Record::advanced(directory, "Installing", None);
        }
        command.env("YCODING_PROGRESS", "1");
        let output = run(command);
        rolled_back = output.as_ref().is_ok_and(|output| {
            output
                .stdout
                .split(|byte| *byte == b'\n')
                .any(|line| line == b"YCODING_ROLLED_BACK")
        });
        output
    });
    match &result {
        Ok(Answer::Available(version)) => Record::checked(directory, Some(version)),
        Ok(Answer::Current) => Record::checked(directory, None),
        Ok(Answer::Installed(version)) => Record::finished(directory, Outcome::Installed, version),
        Err(_) if calls > 1 => {
            if let Some(version) = confirmed {
                let outcome = if rolled_back {
                    Outcome::RolledBack
                } else {
                    Outcome::Failed
                };
                Record::finished(directory, outcome, version);
            }
        }
        _ => {}
    }
    result
}

fn run_interactive(
    confirmed: Option<&str>,
    desktop: Option<&Desktop>,
    mut run: impl FnMut(Command) -> io::Result<std::process::Output>,
) -> io::Result<crate::updates::Outcome> {
    use crate::updates::Outcome;
    let check = run(check_release(None))?;
    if !check.status.success() {
        return Err(io::Error::other("Release check failed. Try /update again."));
    }
    let selection = String::from_utf8(check.stdout).map_err(io::Error::other)?;
    let newer = newer_release(&selection, desktop)?;
    let Some(version) = confirmed else {
        if newer.is_none() {
            Desktop::require_present(desktop)?;
        }
        return Ok(newer.map_or(Outcome::Current, |version| {
            Outcome::Available(version.to_owned())
        }));
    };
    if newer != Some(version) {
        return Err(io::Error::other(
            "Release changed. Check again with /update.",
        ));
    }
    if !run(install(version, desktop))?.status.success() {
        return Err(io::Error::other(
            "Installation failed. Run `ycoding update` for details.",
        ));
    }
    Desktop::require_present(desktop)?;
    Ok(Outcome::Installed(version.to_owned()))
}

fn update(options: &Options) -> io::Result<ExitCode> {
    let target_install = install_directory()?;
    let desktop = Desktop::installed(&target_install.directory);
    let mut progress = ProgressBar::stderr("Checking ycoding release");
    progress.update(10, "Checking release");
    let check = check_release(options.version.as_deref())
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
    let (installed, target, resume) = versions(&selection).inspect_err(|_| {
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
    Record::checked(&target_install.directory, Some(target));
    let same_version = selected.core == current.core && selected.pre == current.pre;
    let desktop_behind = desktop.as_ref().filter(|desktop| desktop.behind(target));
    if !resume
        && !target_install.migrating
        && !options.force
        && same_version
        && desktop_behind.is_none()
    {
        progress.clear();
        if cfg!(target_os = "macos")
            && !installer(None, None, &["--repair-chrome-host"])
                .status()?
                .success()
        {
            eprintln!("ycoding update: warning: Chrome host registration was not repaired");
        }
        Desktop::require_present(desktop.as_ref())?;
        if options.version.is_some() {
            println!("ycoding {installed} is already installed");
        } else {
            println!("ycoding {installed} is already up to date");
        }
        announce_new_texts(&target_install.directory);
        return Ok(ExitCode::SUCCESS);
    }
    if !options.force && options.version.is_none() && selected.rank() < current.rank() {
        progress.clear();
        Desktop::require_present(desktop.as_ref())?;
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
    } else if let Some(desktop) = desktop_behind.filter(|_| same_version && !options.force) {
        println!(
            "Updating YCoding Desktop from {} to {target}",
            desktop.version.as_deref().unwrap_or("an unknown version")
        );
        progress.set_title(format!("Updating YCoding Desktop {target}"));
    } else if same_version {
        println!("Reinstalling ycoding {target}");
        progress.set_title(format!("Reinstalling ycoding {target}"));
    } else {
        println!("Updating ycoding from {installed} to {target}");
        progress.set_title(format!("Updating ycoding {target}"));
    }
    progress.update(15, "Preparing update");
    if let Err(error) = run_installer_with_progress(
        &target_install.directory,
        target,
        desktop.as_ref(),
        &mut progress,
    ) {
        progress.fail("Installation failed");
        return Err(error);
    }
    progress.clear();
    println!("Updated ycoding to {target}");
    let code = restart(
        &target_install.directory,
        target,
        options.force,
        desktop.as_ref(),
        &mut progress,
    );
    announce_new_texts(&target_install.directory);
    Ok(code)
}

fn announce_new_texts(directory: &Path) {
    if texts_differ(directory, |mut command| command.output()) {
        println!("{TEXTS_NOTICE}");
    }
}

fn texts_differ(
    directory: &Path,
    mut run: impl FnMut(Command) -> io::Result<std::process::Output>,
) -> bool {
    let mut command = Command::new(directory.join("ycoding-runtime"));
    command
        .args(["config", "update", "--check"])
        .env("YCODING_CHANNEL", CHANNEL)
        .stdin(Stdio::null());
    run(command).is_ok_and(|output| output.status.code() == Some(1) && !output.stdout.is_empty())
}

fn run_installer_with_progress(
    directory: &Path,
    target: &str,
    desktop: Option<&Desktop>,
    progress: &mut ProgressBar,
) -> io::Result<()> {
    let mut child = install(target, desktop)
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
    let mut rolled_back = false;
    let mut summary = Vec::new();
    for line in BufReader::new(stdout).lines() {
        let line = line?;
        if line == "YCODING_ROLLED_BACK" {
            rolled_back = true;
            continue;
        }
        if let Some((percent, label)) = parse_progress(&line) {
            progress.update(percent, label);
            Record::advanced(directory, label, Some(percent));
            continue;
        }
        if desktop.is_some() && (!summary.is_empty() || line.starts_with("Installed ")) {
            writeln!(summary, "{line}")?;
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
    let result = if status.success() {
        Desktop::require_present(desktop)
    } else {
        Err(io::Error::other(format!(
            "installing {target} failed; the installer reported the cause above"
        )))
    };
    let outcome = match (result.is_ok(), rolled_back) {
        (true, _) => Outcome::Installed,
        (false, true) => Outcome::RolledBack,
        (false, false) => Outcome::Failed,
    };
    Record::finished(directory, outcome, target);
    if result.is_ok() && !summary.is_empty() {
        progress.clear();
        out.write_all(&summary)?;
        out.flush()?;
    }
    result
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

fn check_release(version: Option<&str>) -> Command {
    let mut command = installer(version, None, &["--check"]);
    command.env("YCODING_PROGRESS", "1");
    command
}

fn install(version: &str, desktop: Option<&Desktop>) -> Command {
    let desktop = desktop.map(|desktop| desktop.app.as_path());
    let args: &[&str] = match desktop {
        Some(_) => &["--defer-rollback-cleanup"],
        None => &["--cli-only", "--defer-rollback-cleanup"],
    };
    installer(Some(version), desktop, args)
}

fn installer(version: Option<&str>, desktop: Option<&Path>, args: &[&str]) -> Command {
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg(INSTALLER).arg("install.sh");
    for arg in args {
        command.arg(arg);
    }
    match version {
        Some(version) => command.env("YCODING_VERSION", version),
        None => command.env_remove("YCODING_VERSION"),
    };
    match desktop {
        Some(app) => command.env("YCODING_DESKTOP_APP", app),
        None => command.env_remove("YCODING_DESKTOP_APP"),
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

fn cleanup_deferred_rollback(
    desktop: Option<&Path>,
    mut run: impl FnMut(Command) -> io::Result<std::process::Output>,
) {
    match run(installer(None, desktop, &["--cleanup-rollback"])) {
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

fn restart(
    directory: &Path,
    version: &str,
    force: bool,
    desktop: Option<&Desktop>,
    progress: &mut ProgressBar,
) -> ExitCode {
    progress.update(92, "Checking server");
    let running = compio::runtime::Runtime::new()
        .and_then(|runtime| runtime.block_on(running_sessions(directory)));
    finish_restart(
        version,
        force,
        running,
        desktop.map(|desktop| desktop.app.as_path()),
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
    desktop: Option<&Path>,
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
                cleanup_deferred_rollback(desktop, &mut run_cleanup);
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
    use ycoding_schema::update_record;

    #[test]
    fn desktop_lives_in_the_home_applications_unless_overridden() {
        let home = Some(PathBuf::from("/home/me"));
        assert_eq!(
            Desktop::location(None, home.clone()),
            Some(PathBuf::from("/home/me/Applications/YCoding Desktop.app"))
        );
        assert_eq!(
            Desktop::location(Some(PathBuf::from("/x/YCoding Desktop.app")), home),
            Some(PathBuf::from("/x/YCoding Desktop.app"))
        );
        assert_eq!(Desktop::location(None, None), None);
    }

    #[test]
    fn an_interrupted_combined_install_is_not_current_until_desktop_is_back() {
        use std::os::unix::process::ExitStatusExt;
        let root = record_directory("interrupted-desktop");
        let directory = root.join("bin");
        let app = root.join("Applications").join(DESKTOP_APP);
        let stage = app.parent().unwrap().join(".ycoding-desktop.Abc123");
        let contents = stage.join(DESKTOP_APP).join("Contents");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::create_dir_all(contents.join("Resources")).unwrap();
        std::fs::write(contents.join("Info.plist"), "fixture").unwrap();
        let runtime = "ab".repeat(32);
        std::fs::write(
            contents.join("Resources/backend-manifest.json"),
            json!({"version":"0.4.7","files":{"backend/ycoding-runtime":runtime}}).to_string(),
        )
        .unwrap();
        let candidate = directory.join(".ycoding-native-receipt.Xyz987");
        let receipt = format!("0.4.7 {} {runtime}\n", "cd".repeat(32));
        let discover = || Desktop::at(app.clone(), &directory);
        assert!(discover().is_none());
        std::fs::write(&candidate, receipt.replace(&runtime, &"ef".repeat(32))).unwrap();
        assert!(discover().is_none());
        std::fs::write(&candidate, &receipt).unwrap();
        let desktop = discover().unwrap();
        let mut calls = 0;
        let result = recorded_interactive(&directory, Some("0.4.7"), Some(&desktop), |command| {
            calls += 1;
            if calls == 2 {
                assert!(!command.get_args().any(|arg| arg == "--cli-only"));
                assert!(
                    command
                        .get_envs()
                        .any(|(key, value)| key == "YCODING_DESKTOP_APP"
                            && value == Some(app.as_os_str()))
                );
            }
            Ok(std::process::Output {
                status: std::process::ExitStatus::from_raw(0),
                stdout: b"0.4.7 0.4.7\n".to_vec(),
                stderr: vec![],
            })
        });
        assert_eq!(calls, 2);
        assert!(matches!(result, Err(error) if error.to_string().contains("Desktop")));
        assert_eq!(
            Record::read(&directory).unwrap().result,
            Some(Outcome::Failed)
        );
        std::fs::write(directory.join(".ycoding-native-release"), receipt).unwrap();
        assert!(discover().is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn in_app_update_checks_again_and_only_installs_the_confirmed_version() {
        use crate::updates::Outcome;
        use std::os::unix::process::ExitStatusExt;
        let root = record_directory("in-app-confirmed");
        let desktop = Desktop {
            app: root.join(DESKTOP_APP),
            version: Some("1.0.0".into()),
        };
        std::fs::create_dir_all(desktop.app.join("Contents/MacOS")).unwrap();
        std::fs::write(desktop.app.join("Contents/Info.plist"), "fixture").unwrap();
        std::fs::write(
            desktop.app.join("Contents/MacOS/ycoding-desktop"),
            "fixture",
        )
        .unwrap();
        for (confirmed, successful, expected_calls, desktop) in [
            (None, true, 1, None),
            (Some("2.0.0"), true, 1, None),
            (Some("1.1.0"), false, 2, None),
            (Some("1.1.0"), true, 2, None),
            (Some("1.1.0"), true, 2, Some(&desktop)),
        ] {
            let mut calls = 0;
            let result = run_interactive(confirmed, desktop, |command| {
                calls += 1;
                assert_eq!(command.get_program(), "/bin/sh");
                let args = command
                    .get_args()
                    .map(|arg| arg.to_str().unwrap())
                    .collect::<Vec<_>>();
                let env = |name: &str| {
                    command
                        .get_envs()
                        .find(|(key, _)| *key == name)
                        .unwrap()
                        .1
                        .map(|value| value.to_str().unwrap().to_owned())
                };
                if calls == 1 {
                    assert_eq!(args, ["-c", INSTALLER, "install.sh", "--check"]);
                    assert_eq!(env("YCODING_VERSION"), None);
                } else {
                    assert_eq!(&args[..3], ["-c", INSTALLER, "install.sh"]);
                    assert_eq!(env("YCODING_VERSION").as_deref(), Some("1.1.0"));
                    match desktop {
                        Some(desktop) => {
                            assert_eq!(&args[3..], ["--defer-rollback-cleanup"]);
                            assert_eq!(
                                env("YCODING_DESKTOP_APP").map(PathBuf::from),
                                Some(desktop.app.clone())
                            );
                        }
                        None => {
                            assert_eq!(&args[3..], ["--cli-only", "--defer-rollback-cleanup"]);
                            assert_eq!(env("YCODING_DESKTOP_APP"), None);
                        }
                    }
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
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn in_app_update_does_not_skip_an_incomplete_install_with_an_equal_version() {
        use crate::updates::Outcome;
        use std::os::unix::process::ExitStatusExt;
        for confirmed in [None, Some("0.5.0"), Some("0.5.1")] {
            let mut calls = 0;
            let result = run_interactive(confirmed, None, |command| {
                calls += 1;
                if calls == 1 {
                    assert!(
                        command
                            .get_envs()
                            .any(|(key, value)| key == "YCODING_PROGRESS"
                                && value == Some(std::ffi::OsStr::new("1")))
                    );
                } else {
                    assert_eq!(confirmed, Some("0.5.0"));
                    assert!(
                        command
                            .get_envs()
                            .any(|(key, value)| key == "YCODING_VERSION"
                                && value == Some(std::ffi::OsStr::new("0.5.0")))
                    );
                }
                Ok(std::process::Output {
                    status: std::process::ExitStatus::from_raw(0),
                    stdout: b"YCODING_RESUME\n0.5.0 0.5.0\n".to_vec(),
                    stderr: vec![],
                })
            });
            assert_eq!(calls, if confirmed == Some("0.5.0") { 2 } else { 1 });
            match confirmed {
                None => {
                    assert!(matches!(result, Ok(Outcome::Available(version)) if version == "0.5.0"))
                }
                Some("0.5.0") => {
                    assert!(matches!(result, Ok(Outcome::Installed(version)) if version == "0.5.0"))
                }
                _ => assert!(result.is_err()),
            }
        }
        assert!(newer_release("YCODING_RESUME\n0.5.1 0.5.0\n", None).is_err());
    }

    #[test]
    fn in_app_update_selects_only_newer_verified_stable_versions() {
        assert_eq!(
            newer_release("1.2.9 1.2.10\n", None).unwrap(),
            Some("1.2.10")
        );
        assert_eq!(
            newer_release("1.2.10-rc.1 1.2.10\n", None).unwrap(),
            Some("1.2.10")
        );
        for pair in ["1.2.9 1.2.9\n", "2.0.0 1.2.9\n", "1.2.9 1.2.9+build\n"] {
            assert_eq!(newer_release(pair, None).unwrap(), None);
        }
        let desktop = |version: Option<&str>| Desktop {
            app: PathBuf::from("/fixture/YCoding Desktop.app"),
            version: version.map(str::to_owned),
        };
        for (version, expected) in [
            (Some("1.2.8"), Some("1.2.9")),
            (None, Some("1.2.9")),
            (Some("1.2.9"), None),
        ] {
            assert_eq!(
                newer_release("1.2.9 1.2.9\n", Some(&desktop(version))).unwrap(),
                expected
            );
        }
        assert_eq!(
            newer_release("2.0.0 1.2.9\n", Some(&desktop(Some("1.0.0")))).unwrap(),
            None
        );
        for pair in [
            "- 1.2.10\n",
            "bad",
            "1.0.0 2.0.0-beta\n",
            "1.0.0 2.0.0\n3.0.0\n",
        ] {
            assert!(newer_release(pair, None).is_err(), "{pair:?}");
        }
    }

    #[test]
    fn update_mentions_new_texts_only_when_the_installed_check_lists_a_change() {
        use std::os::unix::process::ExitStatusExt;
        for (status, stdout, expected) in [
            (256, "updated   prompts/main.md\n", true),
            (0, "Already up to date\n", false),
            (256, "", false),
            (512, "usage", false),
        ] {
            let differs = texts_differ(Path::new("/fixture/bin"), |command| {
                assert_eq!(command.get_program(), "/fixture/bin/ycoding-runtime");
                assert_eq!(
                    command.get_args().collect::<Vec<_>>(),
                    ["config", "update", "--check"]
                );
                Ok(std::process::Output {
                    status: std::process::ExitStatus::from_raw(status),
                    stdout: stdout.into(),
                    stderr: vec![],
                })
            });
            assert_eq!(differs, expected, "{status} {stdout:?}");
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
        cleanup_deferred_rollback(None, |command| {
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
            None,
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
            None,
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
            None,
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
            None,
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

    fn record_directory(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("ycoding-record-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn in_app(directory: &Path, installs: bool) -> io::Result<crate::updates::Outcome> {
        use std::os::unix::process::ExitStatusExt;
        let mut calls = 0;
        recorded_interactive(directory, Some("0.4.3"), None, |_| {
            calls += 1;
            Ok(std::process::Output {
                status: std::process::ExitStatus::from_raw(if calls == 1 || installs {
                    0
                } else {
                    256
                }),
                stdout: b"0.4.2 0.4.3\n".to_vec(),
                stderr: Vec::new(),
            })
        })
    }

    #[test]
    fn an_in_app_update_records_success_and_failure() {
        let directory = record_directory("in-app");
        in_app(&directory, true).unwrap();
        let record = Record::read(&directory).unwrap();
        assert_eq!(record.result, Some(Outcome::Installed));
        assert_eq!(record.available.as_deref(), Some("0.4.3"));
        assert!(record.last_checked_at.is_some());
        assert!(in_app(&directory, false).is_err());
        let record = Record::read(&directory).unwrap();
        assert_eq!(record.failure(), Some("The installer failed"));
        assert_eq!(record.progress_at, None);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn two_updaters_at_once_leave_one_valid_record() {
        let directory = record_directory("concurrent");
        std::thread::scope(|scope| {
            for installs in [true, false] {
                let directory = &directory;
                scope.spawn(move || {
                    for _ in 0..50 {
                        let _ = in_app(directory, installs);
                    }
                });
            }
        });
        assert!(Record::read(&directory).unwrap().result.is_some());
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 2);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_stale_rolled_back_or_broken_record_reads_truthfully() {
        let directory = record_directory("reading");
        Record::finished(&directory, Outcome::RolledBack, "0.4.3");
        assert_eq!(
            Record::read(&directory).unwrap().rolled_back(),
            Some("0.4.3")
        );
        Record::change(&directory, |record| {
            record.progress_percent = Some(40);
            record.progress_at = Some(0);
        });
        assert_eq!(
            Record::read(&directory)
                .unwrap()
                .progress(update_record::now_ms()),
            None
        );
        std::fs::write(directory.join(update_record::FILE), "{broken").unwrap();
        assert_eq!(Record::read(&directory), None);
        Record::checked(&directory.join("absent"), None);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn two_writers_at_once_keep_each_others_fields() {
        let directory = record_directory("fields");
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..200 {
                    Record::checked(&directory, Some("0.4.3"));
                }
            });
            scope.spawn(|| {
                for _ in 0..200 {
                    Record::advanced(&directory, "Installing", Some(40));
                }
            });
        });
        let record = Record::read(&directory).unwrap();
        assert_eq!(record.available.as_deref(), Some("0.4.3"));
        assert_eq!(record.progress_percent, Some(40));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_held_lock_skips_the_write_after_one_second() {
        let directory = record_directory("held");
        Record::checked(&directory, Some("0.4.2"));
        let held = std::fs::File::open(directory.join(update_record::LOCK_FILE)).unwrap();
        held.lock().unwrap();
        let started = std::time::Instant::now();
        Record::checked(&directory, Some("0.4.3"));
        Record::checked(&directory, Some("0.4.3"));
        assert!(started.elapsed() >= std::time::Duration::from_secs(1));
        assert!(started.elapsed() < std::time::Duration::from_millis(1900));
        assert_eq!(
            Record::read(&directory).unwrap().available.as_deref(),
            Some("0.4.2")
        );
        drop(held);
        Record::checked(&directory, Some("0.4.3"));
        assert_eq!(
            Record::read(&directory).unwrap().available.as_deref(),
            Some("0.4.3")
        );
        std::fs::remove_dir_all(directory).unwrap();
    }
}
