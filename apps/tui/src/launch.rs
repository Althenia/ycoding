use std::{ffi::OsString, io};

pub(crate) const VERSION: &str = match option_env!("YCODING_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};
pub(crate) const USAGE: &str = "\
Usage: ycoding-tui [--server <url> | --standalone | --managed] [-c | -s <session>] [--workspace <id>] [directory]

Options:
  --server <url>     Connect only to this endpoint (YCODING_PASSWORD if needed)
  --standalone       Own a private sibling runtime for this terminal
  --managed          Use the managed local backend, ignoring the saved choice
  -c, --continue     Open the most recent root Session in this Location
  -s, --session      Open a specific Session in its saved Location
  --workspace <id>   Select a workspace within the Location
  -h, --help         Print this help without a backend
  -V, --version      Print the terminal client version without a backend
";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Selection {
    Home,
    Latest,
    Exact(String),
}

#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Managed,
    Explicit(String),
    Private,
    Local,
    Saved(String),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Arguments {
    mode: Mode,
    directory: Option<OsString>,
    workspace: Option<String>,
    selection: Selection,
    operator: bool,
}

pub(crate) enum Invocation {
    Help,
    Version,
    Run(Arguments),
}

impl Arguments {
    pub(crate) fn with_saved(mut self, settings: &crate::settings::Settings) -> Self {
        use crate::controls::backend::{self, Choice};
        if self.mode == Mode::Managed {
            self.mode = match backend::saved(settings) {
                Choice::Managed => Mode::Managed,
                Choice::Private => Mode::Private,
                Choice::Machine(url) => Mode::Saved(url),
            };
        }
        self
    }

    #[cfg(unix)]
    pub(crate) fn operator(server: Option<String>, standalone: bool) -> Self {
        Self {
            mode: server.map(Mode::Explicit).unwrap_or(if standalone {
                Mode::Private
            } else {
                Mode::Managed
            }),
            directory: None,
            workspace: None,
            selection: Selection::Home,
            operator: true,
        }
    }

    pub(crate) fn repairable(&self) -> bool {
        !self.operator && matches!(self.mode, Mode::Managed | Mode::Local | Mode::Private)
    }

    pub(crate) fn selects_session(&self) -> bool {
        matches!(self.selection, Selection::Exact(_))
    }

    pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> io::Result<Invocation> {
        use clap::{
            Arg, ArgAction, Command,
            builder::{NonEmptyStringValueParser, OsStringValueParser},
            error::ErrorKind,
        };
        let value = NonEmptyStringValueParser::new();
        let command = Command::new("ycoding-tui")
            .version(VERSION)
            .arg(
                Arg::new("server")
                    .long("server")
                    .value_parser(value)
                    .conflicts_with("standalone"),
            )
            .arg(
                Arg::new("standalone")
                    .long("standalone")
                    .action(ArgAction::SetTrue),
            )
            .arg(
                Arg::new("managed")
                    .long("managed")
                    .action(ArgAction::SetTrue)
                    .conflicts_with_all(["server", "standalone"]),
            )
            .arg(
                Arg::new("continue")
                    .short('c')
                    .long("continue")
                    .action(ArgAction::SetTrue)
                    .conflicts_with("session"),
            )
            .arg(
                Arg::new("session")
                    .short('s')
                    .long("session")
                    .value_parser(value),
            )
            .arg(Arg::new("workspace").long("workspace").value_parser(value))
            .arg(Arg::new("directory").value_parser(OsStringValueParser::new()));
        let matches = match command
            .try_get_matches_from(std::iter::once(OsString::from("ycoding-tui")).chain(args))
        {
            Ok(matches) => matches,
            Err(error) if error.kind() == ErrorKind::DisplayHelp => return Ok(Invocation::Help),
            Err(error) if error.kind() == ErrorKind::DisplayVersion => {
                return Ok(Invocation::Version);
            }
            Err(error) => return Err(io::Error::other(error.to_string())),
        };
        let mode = if let Some(server) = matches.get_one::<String>("server") {
            Mode::Explicit(server.clone())
        } else if matches.get_flag("standalone") {
            Mode::Private
        } else if matches.get_flag("managed") {
            Mode::Local
        } else {
            Mode::Managed
        };
        let selection = if let Some(session) = matches.get_one::<String>("session") {
            Selection::Exact(session.clone())
        } else if matches.get_flag("continue") {
            Selection::Latest
        } else {
            Selection::Home
        };
        Ok(Invocation::Run(Self {
            mode,
            directory: matches.get_one::<OsString>("directory").cloned(),
            workspace: matches.get_one::<String>("workspace").cloned(),
            selection,
            operator: false,
        }))
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use unix::{config, service, update};

const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

pub(crate) enum Target {
    Explicit(ycoding_client::Endpoint, bool),
    Saved(ycoding_client::Endpoint, bool, String),
    #[cfg(unix)]
    Managed(unix::Managed),
    #[cfg(unix)]
    Private(Box<unix::Private>),
    #[cfg(unix)]
    Repair(Box<unix::Private>, String),
}

#[cfg(unix)]
#[derive(Debug)]
struct Fault {
    message: String,
    reason: String,
    owned: bool,
}

#[cfg(unix)]
impl std::fmt::Display for Fault {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

#[cfg(unix)]
impl std::error::Error for Fault {}

#[cfg(unix)]
fn fault_of(error: &io::Error) -> Option<&Fault> {
    error.get_ref().and_then(|source| source.downcast_ref())
}

#[cfg(unix)]
pub(crate) fn repair_notice(error: &io::Error) -> Option<String> {
    let fault = fault_of(error);
    if fault.is_some_and(|fault| fault.owned) {
        return None;
    }
    let reason = fault.map_or_else(|| error.to_string(), |fault| fault.reason.clone());
    let reason = reason.trim_end_matches('.');
    let waiting = if error.kind() == io::ErrorKind::TimedOut {
        ". It may still be upgrading your saved Sessions and must not be stopped"
    } else {
        ""
    };
    Some(format!(
        "Your saved Sessions couldn't be opened: {reason}{waiting}. This is a repair Session: nothing of yours was changed, and this Session isn't kept. Fix the cause here, then close it and start ycoding again."
    ))
}

#[cfg(unix)]
fn repair_hint(error: io::Error) -> io::Error {
    if fault_of(&error).is_some_and(|fault| fault.owned) {
        return error;
    }
    let message = error.to_string();
    io::Error::new(
        error.kind(),
        format!(
            "{}. Run ycoding in a terminal to repair it.",
            message.trim_end_matches('.')
        ),
    )
}

impl Arguments {
    /// Resolves the starting Location; a positional that is neither a subcommand nor an
    /// existing directory is named in the error instead of surfacing a bare OS error.
    pub(crate) fn location(&self) -> io::Result<ycoding_client::Location> {
        use std::path::Path;
        let directory = match &self.directory {
            Some(argument) => {
                let path = Path::new(argument);
                let directory = path.canonicalize().map_err(|error| {
                    let message = if error.kind() == io::ErrorKind::NotFound {
                        format!(
                            "\"{}\" is not a ycoding command or an existing directory",
                            path.display()
                        )
                    } else {
                        format!(
                            "cannot open the starting directory \"{}\": {error}",
                            path.display()
                        )
                    };
                    io::Error::new(error.kind(), message)
                })?;
                if !directory.is_dir() {
                    return Err(io::Error::other(format!(
                        "\"{}\" is not a directory",
                        path.display()
                    )));
                }
                directory
            }
            None => std::env::current_dir()?.canonicalize()?,
        };
        #[cfg(windows)]
        let directory = directory
            .to_str()
            .and_then(|path| path.strip_prefix(r"\\?\"))
            .filter(|path| !path.starts_with(r"UNC\"))
            .map(std::path::PathBuf::from)
            .unwrap_or(directory);
        Ok(ycoding_client::Location {
            directory: directory
                .into_os_string()
                .into_string()
                .map_err(|_| io::Error::other("the starting directory is not valid UTF-8"))?,
            workspace_id: self.workspace.clone(),
        })
    }
}

impl Target {
    #[cfg(unix)]
    pub(crate) async fn repair(
        notice: &str,
        builtin_settings: bool,
        shutdown: std::pin::Pin<&mut impl std::future::Future<Output = ()>>,
    ) -> io::Result<Option<Self>> {
        let environment = [
            ("YCODING_DB", ":memory:"),
            (
                "YCODING_REPAIR_SETTINGS",
                if builtin_settings { "builtin" } else { "user" },
            ),
        ];
        let private =
            unix::Private::start(&unix::Bundle::resolve()?, &environment, shutdown).await?;
        Ok(private.map(|private| Self::Repair(Box::new(private), notice.to_owned())))
    }

    pub(crate) fn repair_notice(&self) -> Option<&str> {
        match self {
            #[cfg(unix)]
            Self::Repair(_, notice) => Some(notice),
            _ => None,
        }
    }

    pub(crate) fn is_remote(&self) -> bool {
        matches!(self, Self::Explicit(_, true) | Self::Saved(_, true, _))
    }

    pub(crate) fn frontend_package_cache(&self) -> Option<std::path::PathBuf> {
        use std::path::PathBuf;
        if matches!(self, Self::Explicit(_, _) | Self::Saved(..)) {
            return None;
        }
        #[cfg(unix)]
        if matches!(self, Self::Repair(..)) {
            return None;
        }
        if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
        {
            return Some(xdg.join("ycoding/packages"));
        }
        let home = std::env::var_os("HOME")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())?;
        Some(home.join(".ycoding/cache/packages"))
    }

    pub(crate) async fn prepare(
        options: Arguments,
        location: ycoding_client::Location,
        mut shutdown: std::pin::Pin<&mut impl std::future::Future<Output = ()>>,
    ) -> io::Result<Option<(Self, ycoding_client::Location, Selection)>> {
        use futures_util::{FutureExt as _, select_biased};
        select_biased! {
            _ = shutdown.as_mut().fuse() => return Ok(None),
            () = std::future::ready(()).fuse() => {},
        }
        let saved = match &options.mode {
            Mode::Saved(url) => Some(url.clone()),
            _ => None,
        };
        let target = match options.mode {
            Mode::Explicit(url) | Mode::Saved(url) => {
                let remote = url::Url::parse(&url).ok().is_some_and(|parsed| {
                    !matches!(
                        parsed.host(),
                        Some(url::Host::Domain(host)) if host.eq_ignore_ascii_case("localhost")
                    ) && !matches!(
                        parsed.host(),
                        Some(url::Host::Ipv4(ip)) if ip.is_loopback()
                    ) && !matches!(
                        parsed.host(),
                        Some(url::Host::Ipv6(ip)) if ip.is_loopback()
                    )
                });
                let password = explicit_password();
                #[cfg(unix)]
                let discover = password.is_none() && unix::local_origin(&url);
                let endpoint =
                    ycoding_client::Endpoint::explicit(&url, password).map_err(|_| {
                        io::Error::other("--server requires an HTTP(S) origin without credentials")
                    })?;
                #[cfg(unix)]
                let endpoint = if discover {
                    select_biased! {
                        _ = shutdown.as_mut().fuse() => return Ok(None),
                        found = unix::matching_registration(url).fuse() => found.unwrap_or(endpoint),
                    }
                } else {
                    endpoint
                };
                match saved {
                    Some(url) => Self::Saved(endpoint, remote, url),
                    None => Self::Explicit(endpoint, remote),
                }
            }
            #[cfg(unix)]
            Mode::Managed | Mode::Local => {
                select_biased! {
                    _ = shutdown.as_mut().fuse() => return Ok(None),
                    managed = unix::Managed::resolve().fuse() => Self::Managed(managed?),
                }
            }
            #[cfg(unix)]
            Mode::Private => {
                let started = unix::Private::start(&unix::Bundle::resolve()?, &[], shutdown).await;
                let started = if options.operator {
                    started.map_err(repair_hint)
                } else {
                    started
                };
                let Some(private) = started? else {
                    return Ok(None);
                };
                Self::Private(Box::new(private))
            }
            #[cfg(not(unix))]
            Mode::Managed | Mode::Local | Mode::Private => {
                return Err(io::Error::other(
                    "a local runtime needs macOS or Linux; connect to a remote runtime with --server <url>",
                ));
            }
        };
        crate::controls::backend::started(target.backend());
        Ok(Some((target, location, options.selection)))
    }

    fn backend(&self) -> String {
        match self {
            Self::Saved(_, _, url) => url.clone(),
            Self::Explicit(_, false) => "Local server given with --server".into(),
            Self::Explicit(_, true) => "Remote server given with --server".into(),
            #[cfg(unix)]
            Self::Managed(_) => crate::controls::backend::MANAGED.into(),
            #[cfg(unix)]
            Self::Private(_) | Self::Repair(..) => crate::controls::backend::PRIVATE.into(),
        }
    }

    pub(crate) async fn connect(&mut self) -> io::Result<ycoding_client::Client> {
        match self {
            Self::Saved(endpoint, _, url) => connect(endpoint.clone())
                .await
                .map_err(|error| unreachable_machine(url, client_error(error))),
            Self::Explicit(endpoint, _) => connect(endpoint.clone()).await.map_err(client_error),
            #[cfg(unix)]
            Self::Managed(managed) => managed.connect().await,
            #[cfg(unix)]
            Self::Private(private) | Self::Repair(private, _) => private.connect().await,
        }
    }

    pub(crate) fn retry_initial_connect(&self, error: &io::Error) -> bool {
        match self {
            #[cfg(unix)]
            Self::Managed(_) | Self::Private(_) | Self::Repair(..) => false,
            Self::Saved(..) => false,
            Self::Explicit(_, _) => {
                matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionRefused
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                ) || error.to_string() == ycoding_client::Error::EndpointStatus(503).to_string()
            }
        }
    }

    pub(crate) async fn close(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        if let Self::Private(private) | Self::Repair(private, _) = self {
            private.close().await?;
        }
        Ok(())
    }
}

fn unreachable_machine(url: &str, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!(
            "The saved machine {url} is unreachable: {error}. YCoding did not switch to another backend. Run `ycoding --managed` to use the managed local backend."
        ),
    )
}

fn explicit_password() -> Option<String> {
    ["YCODING_PASSWORD", "YCODING_SERVER_PASSWORD"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|value| !value.is_empty())
}

async fn connect(
    endpoint: ycoding_client::Endpoint,
) -> Result<ycoding_client::Client, ycoding_client::Error> {
    compio::time::timeout(CONNECT_TIMEOUT, ycoding_client::Client::connect(endpoint))
        .await
        .map_err(|_| ycoding_client::Error::Transport("connection timed out"))?
}

fn client_error(error: ycoding_client::Error) -> io::Error {
    use ycoding_client::Error;
    use ycoding_protocol::connection::ProtocolError;
    let kind = match error {
        Error::Transport("health connection refused") => io::ErrorKind::ConnectionRefused,
        Error::Transport(
            "connection timed out"
            | "MoQ handshake timeout"
            | "health request timed out"
            | "service response timed out",
        ) => io::ErrorKind::TimedOut,
        Error::Authentication | Error::EndpointStatus(401 | 403) => io::ErrorKind::PermissionDenied,
        Error::IdentityMismatch
        | Error::InvalidRegistration
        | Error::InvalidHealth
        | Error::Protocol(
            ProtocolError::Incompatible
            | ProtocolError::Revision(_)
            | ProtocolError::Malformed
            | ProtocolError::UnsupportedVariant
            | ProtocolError::Direction,
        )
        | Error::Transport(
            "MoQ handshake TLS failure"
            | "MoQ handshake subprotocol mismatch"
            | "MoQ handshake protocol violation"
            | ycoding_client::UNCONFIRMED_RETIREMENT,
        ) => io::ErrorKind::InvalidData,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, error.to_string())
}

pub(crate) fn random_hex() -> io::Result<String> {
    use ring::rand::SecureRandom as _;
    use std::fmt::Write as _;
    let mut bytes = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("system randomness is unavailable"))?;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(output, "{byte:02x}");
    }
    Ok(output)
}

#[cfg(unix)]
mod unix {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) mod config;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) mod service;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) mod update;
    #[cfg(target_os = "macos")]
    use super::CONNECT_TIMEOUT;
    use super::{Fault, Target, VERSION, client_error, connect, random_hex, repair_hint};
    use crate::wire;
    use compio::{
        runtime::fd::PollFd,
        time::{sleep, timeout},
    };
    use futures_util::{FutureExt as _, select_biased};
    use serde_json::{Value, json};
    use std::{
        fs::File,
        future::Future,
        io::{self, Read},
        net::IpAddr,
        os::{
            fd::{AsRawFd as _, OwnedFd},
            unix::{fs::OpenOptionsExt, process::CommandExt},
        },
        path::{Component, Path, PathBuf},
        pin::Pin,
        process::{Child, ChildStdin, Command, Stdio},
        time::Duration,
    };
    use url::{Host, Url};
    use ycoding_client::{Client, Endpoint, Error, Scope};

    const CHANNEL: &str = match option_env!("YCODING_CHANNEL") {
        Some(channel) if !channel.is_empty() => channel,
        _ => "latest",
    };
    const PATHS_TIMEOUT: Duration = Duration::from_secs(60);
    /// The runtime's managed shutdown deadline: a retiring owner may hold its leases this long.
    const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(60);
    const RETIRE_TIMEOUT: Duration = Duration::from_secs(SHUTDOWN_DEADLINE.as_secs() + 20);
    const READY_TIMEOUT: Duration = Duration::from_secs(300);
    const START_TIMEOUT: Duration =
        Duration::from_secs(RETIRE_TIMEOUT.as_secs() + READY_TIMEOUT.as_secs());
    const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(8);
    const MANAGED_STARTUP_FAILED: &str =
        "managed runtime startup failed; inspect the runtime log or use service stop";

    pub(crate) struct Managed {
        registration: PathBuf,
        bundle: Bundle,
        initial: bool,
    }

    pub(crate) struct Private {
        child: Child,
        stdin: Option<ChildStdin>,
        pid: u32,
        endpoint: Endpoint,
    }

    impl Drop for Private {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.try_wait();
        }
    }

    pub(super) struct Bundle {
        runtime: PathBuf,
        frontend: PathBuf,
    }

    impl Bundle {
        pub(super) fn resolve() -> io::Result<Self> {
            Self::beside(std::env::current_exe()?.canonicalize()?)
        }

        fn beside(frontend: PathBuf) -> io::Result<Self> {
            let runtime = frontend.with_file_name("ycoding-runtime");
            if !std::fs::symlink_metadata(&runtime).is_ok_and(|entry| entry.file_type().is_file()) {
                return Err(io::Error::other(
                    "the sibling ycoding-runtime executable is missing",
                ));
            }
            Ok(Self { runtime, frontend })
        }

        fn command(&self) -> Command {
            let mut command = Command::new(&self.runtime);
            command
                .env("YCODING_VERSION", VERSION)
                .env("YCODING_CHANNEL", CHANNEL)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            command.process_group(0);
            command
        }

        fn serve(&self, mode: &str) -> Command {
            let mut command = self.command();
            command
                .args(["serve", mode, "--frontend-executable"])
                .arg(&self.frontend);
            command
        }
    }

    impl Target {
        pub(crate) async fn connect_operator(&mut self) -> io::Result<Client> {
            let local = matches!(self, Self::Managed(_) | Self::Private(_));
            let connected = match self {
                Self::Managed(managed) => match registration(&managed.registration).await? {
                    Some(current) => match Box::pin(managed.authenticate(&current)).await {
                        Err(error)
                            if error.kind() == io::ErrorKind::ConnectionRefused
                                || error.to_string() == MANAGED_STARTUP_FAILED =>
                        {
                            Box::pin(managed.connect()).await
                        }
                        result => result,
                    },
                    None => Box::pin(managed.connect()).await,
                },
                _ => Box::pin(self.connect()).await,
            };
            if local {
                connected.map_err(repair_hint)
            } else {
                connected
            }
        }
    }

    pub(super) fn local_origin(url: &str) -> bool {
        url.strip_suffix('/')
            .unwrap_or(url)
            .strip_prefix("http://")
            .and_then(|address| address.parse::<std::net::SocketAddr>().ok())
            .is_some_and(|address| address.ip().is_loopback() && address.port() != 0)
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum LeaseState {
        Held,
        Released,
        Absent,
        Invalid,
    }

    fn registration_lease_state(path: &Path) -> LeaseState {
        let file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return LeaseState::Absent,
            Err(_) => return LeaseState::Invalid,
        };
        if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
            return LeaseState::Invalid;
        }
        match file.try_lock_shared() {
            Ok(()) => {
                let _ = file.unlock();
                LeaseState::Released
            }
            Err(std::fs::TryLockError::WouldBlock) => LeaseState::Held,
            Err(std::fs::TryLockError::Error(_)) => LeaseState::Invalid,
        }
    }

    fn is_channel_registration_name(name: &str) -> bool {
        if matches!(name, "service.json" | "service-local.json") {
            return true;
        }
        let Some(hash) = name
            .strip_prefix("service-")
            .and_then(|rest| rest.strip_suffix(".json"))
        else {
            return false;
        };
        hash.len() == 40
            && hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }

    fn default_state_dir() -> Option<PathBuf> {
        let xdg = std::env::var_os("XDG_STATE_HOME")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute());
        if let Some(xdg) = xdg {
            return Some(xdg.join(if CHANNEL == "beta" {
                "ycoding-beta"
            } else {
                "ycoding"
            }));
        }
        let home = std::env::var_os("HOME")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())?;
        Some(home.join(if CHANNEL == "beta" {
            ".ycoding/beta/state"
        } else {
            ".ycoding/state"
        }))
    }

    fn registration_candidates(state_dir: &Path, primary: Option<PathBuf>) -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        let mut push_unique = |path: PathBuf| {
            if !candidates.contains(&path) {
                candidates.push(path);
            }
        };
        if let Some(primary) = primary {
            push_unique(primary);
        }
        push_unique(state_dir.join("service.json"));
        push_unique(state_dir.join("service-local.json"));
        if let Ok(entries) = std::fs::read_dir(state_dir) {
            let mut extra: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .filter_map(|entry| {
                    let name = entry.file_name();
                    let name = name.to_str()?;
                    is_channel_registration_name(name).then(|| entry.path())
                })
                .collect();
            extra.sort();
            for path in extra {
                push_unique(path);
            }
        }
        candidates
    }

    fn matching_registration_in(
        state_dir: &Path,
        primary: Option<PathBuf>,
        url: &str,
    ) -> Option<Endpoint> {
        use std::os::unix::fs::MetadataExt;
        let mut fallback = None;
        for path in registration_candidates(state_dir, primary) {
            let Ok(file) = File::options()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&path)
            else {
                continue;
            };
            let Ok(metadata) = file.metadata() else {
                continue;
            };
            if !metadata.is_file()
                || metadata.uid() != unsafe { libc::geteuid() }
                || metadata.mode() & 0o077 != 0
            {
                continue;
            }
            let lease = registration_lease_state(&lease_path(&path));
            if matches!(lease, LeaseState::Released | LeaseState::Invalid) {
                continue;
            }
            let Ok(endpoint) = Endpoint::registered_for_origin(&path, file, url) else {
                continue;
            };
            if lease == LeaseState::Held {
                return Some(endpoint);
            }
            if fallback.is_none() {
                fallback = Some(endpoint);
            }
        }
        fallback
    }

    pub(super) async fn matching_registration(url: String) -> Option<Endpoint> {
        let primary = if std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .is_some()
        {
            Managed::resolve()
                .await
                .ok()
                .map(|managed| managed.registration)
        } else {
            None
        };
        let state_dir = primary
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(default_state_dir)?;
        compio::runtime::spawn_blocking(move || matching_registration_in(&state_dir, primary, &url))
            .await
            .ok()
            .flatten()
    }

    impl Managed {
        pub(super) async fn resolve() -> io::Result<Self> {
            Self::locate(Bundle::resolve()?).await
        }

        async fn locate(bundle: Bundle) -> io::Result<Self> {
            let mut command = compio::process::Command::new(&bundle.runtime);
            command
                .env("YCODING_VERSION", VERSION)
                .env("YCODING_CHANNEL", CHANNEL)
                .arg("--paths")
                .stdin(Stdio::null())
                .unwrap()
                .stdout(Stdio::piped())
                .unwrap()
                .stderr(Stdio::null())
                .unwrap()
                .process_group(0);
            let child = command.spawn()?;
            let pid = child.id();
            let output = match timeout(PATHS_TIMEOUT, child.wait_with_output()).await {
                Ok(result) => result?,
                Err(_) => {
                    unsafe {
                        libc::kill(pid as libc::pid_t, libc::SIGKILL);
                    }
                    return Err(io::Error::other(
                        "the sibling runtime did not report its paths",
                    ));
                }
            };
            if !output.status.success() {
                return Err(io::Error::other(
                    "the sibling runtime could not resolve its paths",
                ));
            }
            Ok(Self {
                registration: registration_path(&output.stdout)?,
                bundle,
                initial: true,
            })
        }

        pub(super) async fn connect(&mut self) -> io::Result<Client> {
            let mut replaced = false;
            let client = timeout(START_TIMEOUT, async {
                loop {
                    match self.connect_once(&mut replaced).await {
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            sleep(Duration::from_millis(100)).await;
                        }
                        result => return result,
                    }
                }
            })
            .await
            .map_err(managed_readiness_timeout)??;
            self.initial = false;
            Ok(client)
        }

        async fn connect_once(&self, replaced: &mut bool) -> io::Result<Client> {
            let stale = match registration(&self.registration).await? {
                Some(current) => match self.authenticate(&current).await {
                    Ok(client) if current.version == VERSION => return Ok(client),
                    Ok(owner) if self.initial => match self.replace(&current, owner).await? {
                        Replaced::Connected(client) => return Ok(client),
                        Replaced::Retired(stale) => stale,
                    },
                    Ok(owner) => {
                        owner.shutdown().await.map_err(client_error)?;
                        return Err(io::Error::other(
                            "managed runtime version differs from this terminal",
                        ));
                    }
                    Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                        // A refused endpoint whose owner still holds the
                        // service lease is retiring; a replacement would only
                        // wait behind it, so retry once the lease is released.
                        if lease_held(&lease_path(&self.registration))? {
                            return Err(io::Error::new(
                                io::ErrorKind::WouldBlock,
                                "the managed runtime is shutting down",
                            ));
                        }
                        Some(current)
                    }
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    Err(error)
                        if !*replaced
                            && error.to_string() == MANAGED_STARTUP_FAILED
                            && lease_held(&lease_path(&self.registration))? =>
                    {
                        *replaced = true;
                        match service::retire_failed(self).await {
                            Ok(stale) => stale,
                            Err(_) => {
                                if registration(&self.registration).await?.as_ref()
                                    != Some(&current)
                                {
                                    return Err(io::Error::new(
                                        io::ErrorKind::WouldBlock,
                                        "managed registration changed while replacing a failed owner",
                                    ));
                                }
                                return Err(error);
                            }
                        }
                    }
                    Err(error) => return Err(error),
                },
                None => {
                    // An owner withdraws its registration before it releases the election
                    // lease, so a held lease without a registration is an owner retiring
                    // (or one starting); a contender would only fail behind it.
                    if lease_held(&lease_path(&self.registration))? {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "the managed runtime is starting or shutting down",
                        ));
                    }
                    None
                }
            };
            self.start(stale.as_ref()).await
        }

        async fn start(&self, stale: Option<&Identity>) -> io::Result<Client> {
            if registration(&self.registration).await?.as_ref() != stale {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "managed registration changed before startup",
                ));
            }
            let error_file = StartupErrorFile::new()?;
            let mut child = self
                .bundle
                .serve("--service")
                .env("YCODING_SERVICE_STARTUP_ERROR_FILE", error_file.path())
                .spawn()?;
            timeout(READY_TIMEOUT, async {
                loop {
                    let status = child.try_wait()?;
                    let current = registration(&self.registration).await?;
                    if let Some(current) = current
                        && (Some(&current) != stale || status.is_some_and(|status| status.success()))
                    {
                        return self.authenticate_started(&current, &error_file).await;
                    }
                    if let Some(status) = status {
                        if status.success() {
                            // A yield with a recorded reason (another runtime
                            // owns the store) cannot succeed on retry.
                            if let Some(detail) = error_file.detail() {
                                return Err(start_fault(
                                    format!("the managed runtime did not start: {detail}"),
                                    Some(detail),
                                    error_file.code().as_deref(),
                                ));
                            }
                            return Err(io::Error::new(
                                io::ErrorKind::WouldBlock,
                                "managed runtime yielded before registration appeared",
                            ));
                        }
                        let detail = error_file.detail();
                        let message = match &detail {
                            Some(detail) => format!(
                                "the managed runtime exited ({status}) before readiness: {detail}"
                            ),
                            None => format!(
                                "the managed runtime exited ({status}) before readiness; check the service port and runtime log"
                            ),
                        };
                        return Err(start_fault(message, detail, error_file.code().as_deref()));
                    }
                    sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the managed runtime did not report readiness",
                )
            })?
        }

        async fn authenticate_started(
            &self,
            current: &Identity,
            error_file: &StartupErrorFile,
        ) -> io::Result<Client> {
            if current.version != VERSION {
                return Err(io::Error::other(
                    "managed runtime version differs from this terminal",
                ));
            }
            match self.authenticate(current).await {
                Err(error) if error.to_string() == MANAGED_STARTUP_FAILED => {
                    if let Some(detail) = error_file.detail() {
                        let message = format!(
                            "managed runtime startup failed: {detail}; inspect the runtime log or use service stop"
                        );
                        return Err(start_fault(
                            message,
                            Some(detail),
                            error_file.code().as_deref(),
                        ));
                    }
                    Err(error)
                }
                result => result,
            }
        }

        async fn replace(&self, current: &Identity, owner: Client) -> io::Result<Replaced> {
            if let Err(error) = self.confirm_registration(current).await {
                owner.shutdown().await.map_err(client_error)?;
                return Err(error);
            }
            let stop = wire::read(
                &owner,
                "health.stop",
                Scope::Machine,
                json!({"payload": {"instanceID": current.epoch}}),
            )
            .await;
            owner.shutdown().await.map_err(client_error)?;
            let stop = stop.map_err(|_| {
                io::Error::other("managed shutdown was not confirmed; no replacement was started")
            })?;
            if stop["data"]["accepted"].as_bool() != Some(true) {
                return Err(io::Error::other(
                    "the runtime did not accept managed replacement",
                ));
            }
            self.wait_replaced(current).await
        }

        async fn wait_replaced(&self, current: &Identity) -> io::Result<Replaced> {
            let lease = lease_path(&self.registration);
            timeout(RETIRE_TIMEOUT, async {
                loop {
                    match registration(&self.registration).await? {
                        None if !lease_held(&lease)? => return Ok(Replaced::Retired(None)),
                        Some(next) if &next == current && !lease_held(&lease)? => {
                            return Ok(Replaced::Retired(Some(next)));
                        }
                        None => sleep(Duration::from_millis(100)).await,
                        Some(next) if &next == current => sleep(Duration::from_millis(100)).await,
                        Some(next) if next.version == VERSION => {
                            return self.authenticate(&next).await.map(Replaced::Connected);
                        }
                        Some(_) => {
                            return Err(io::Error::other(
                                "a different managed runtime now owns the registration",
                            ));
                        }
                    }
                }
            })
            .await
            .map_err(|_| io::Error::other("managed shutdown did not release its registration"))?
        }

        async fn confirm_registration(&self, expected: &Identity) -> io::Result<()> {
            if registration(&self.registration).await?.as_ref() != Some(expected) {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "managed registration changed while connecting",
                ));
            }
            Ok(())
        }

        async fn authenticate(&self, expected: &Identity) -> io::Result<Client> {
            let ready = async {
                self.confirm_registration(expected).await?;
                let path = self.registration.clone();
                let current_version = expected.version == VERSION;
                let endpoint = compio::runtime::spawn_blocking(move || {
                    if current_version {
                        Endpoint::managed(&path, VERSION)
                    } else {
                        Endpoint::registered(&path)
                    }
                })
                .await
                .map_err(io::Error::from)?;
                let endpoint = match endpoint {
                    Ok(endpoint) => endpoint,
                    Err(error) => {
                        self.confirm_registration(expected).await?;
                        return Err(client_error(error));
                    }
                };
                loop {
                    match connect(endpoint.clone()).await {
                        Ok(client) => return Ok(client),
                        Err(error) if still_starting(&error) => {
                            sleep(Duration::from_millis(100)).await
                        }
                        Err(
                            error @ (Error::IdentityMismatch
                            | Error::RegistrationIo(io::ErrorKind::NotFound)),
                        ) => {
                            self.confirm_registration(expected).await?;
                            return Err(client_error(error));
                        }
                        Err(Error::EndpointStatus(500)) => {
                            return Err(io::Error::other(MANAGED_STARTUP_FAILED));
                        }
                        Err(error) => return Err(client_error(error)),
                    }
                }
            };
            let client = timeout(READY_TIMEOUT, ready)
                .await
                .map_err(managed_readiness_timeout)??;
            if let Err(error) = self.confirm_registration(expected).await {
                client.shutdown().await.map_err(client_error)?;
                return Err(error);
            }
            if !expected.matches(&client) {
                client.shutdown().await.map_err(client_error)?;
                return Err(client_error(Error::IdentityMismatch));
            }
            Ok(client)
        }
    }

    impl Private {
        pub(super) async fn connect(&mut self) -> io::Result<Client> {
            if self.child.try_wait()?.is_some() {
                return Err(io::Error::other("the owned private runtime exited"));
            }
            let client = connect(self.endpoint.clone()).await.map_err(client_error)?;
            if client.pid() != self.pid
                || client.version() != VERSION
                || self.child.try_wait()?.is_some()
            {
                client.shutdown().await.map_err(client_error)?;
                return Err(io::Error::other(
                    "private runtime health did not identify the owned child",
                ));
            }
            Ok(client)
        }

        pub(super) async fn start(
            bundle: &Bundle,
            environment: &[(&str, &str)],
            shutdown: Pin<&mut impl Future<Output = ()>>,
        ) -> io::Result<Option<Self>> {
            let credential = random_hex()?;
            let error_file = StartupErrorFile::new()?;
            let mut child = bundle
                .serve("--stdio")
                .args(["--port", "0", "--hostname", "127.0.0.1"])
                .env("YCODING_PASSWORD", &credential)
                .env_remove("YCODING_SERVER_PASSWORD")
                .env("YCODING_SERVICE_STARTUP_ERROR_FILE", error_file.path())
                .envs(environment.iter().copied())
                .env("YCODING_LAUNCH_RESTORE", launch_restore(environment))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?;
            let mut stdin = child.stdin.take();
            let stdout =
                File::from(OwnedFd::from(child.stdout.take().ok_or_else(|| {
                    io::Error::other("private readiness pipe is missing")
                })?));
            let flags = unsafe { libc::fcntl(stdout.as_raw_fd(), libc::F_GETFL) };
            if flags < 0
                || unsafe {
                    libc::fcntl(stdout.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK)
                } != 0
            {
                let error = io::Error::last_os_error();
                let _ = close_child(&mut child, &mut stdin).await;
                return Err(error);
            }
            let stdout = PollFd::new(stdout)?;
            let result = {
                let readiness = async {
                    let pid = child.id();
                    let mut exit_check = compio::time::interval(Duration::from_millis(25));
                    let mut line = Vec::new();
                    let url = timeout(READY_TIMEOUT, async {
                        loop {
                            select_biased! {
                                received = read_readiness_line(&stdout, &mut line).fuse() => {
                                    break match received {
                                        Ok(length)
                                            if (1..=4096).contains(&length)
                                                && line.last() == Some(&b'\n') =>
                                        {
                                            private_url(&line)
                                        }
                                        _ => match child.try_wait()? {
                                            Some(status) => Err(io::Error::other(format!(
                                                "the private runtime exited ({status}) before readiness"
                                            ))),
                                            None => Err(io::Error::other(
                                                "the private runtime did not provide readiness",
                                            )),
                                        },
                                    };
                                }
                                _ = exit_check.tick().fuse() => {
                                    if let Some(status) = child.try_wait()? {
                                        break Err(io::Error::other(format!(
                                            "the private runtime exited ({status}) before readiness"
                                        )));
                                    }
                                }
                            }
                        }
                    })
                    .await
                    .map_err(|_| {
                        io::Error::new(
                            io::ErrorKind::TimedOut,
                            "the private runtime did not provide readiness",
                        )
                    })??;
                    let endpoint = Endpoint::private(&url, credential, pid, VERSION)
                        .map_err(|_| io::Error::other("invalid private runtime identity"))?;
                    if stdin.is_none() {
                        return Err(io::Error::other("private ownership pipe is missing"));
                    }
                    Ok((pid, endpoint))
                };
                select_biased! {
                    _ = shutdown.fuse() => Ok(None),
                    result = readiness.fuse() => result.map(Some),
                }
            };
            match result {
                Ok(Some((pid, endpoint))) => {
                    compio::runtime::spawn(async move {
                        let mut buf = [0u8; 8192];
                        loop {
                            match (&*stdout).read(&mut buf) {
                                Ok(0) => break,
                                Ok(_) => continue,
                                Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                                    continue;
                                }
                                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                                    if stdout.read_ready().await.is_err() {
                                        break;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                    })
                    .detach();
                    Ok(Some(Self {
                        child,
                        stdin,
                        pid,
                        endpoint,
                    }))
                }
                Ok(None) => {
                    close_child(&mut child, &mut stdin).await?;
                    Ok(None)
                }
                Err(error) => {
                    let _ = close_child(&mut child, &mut stdin).await;
                    Err(match error_file.detail() {
                        Some(detail) => start_fault(
                            format!("{error}: {detail}"),
                            Some(detail),
                            error_file.code().as_deref(),
                        ),
                        None => error,
                    })
                }
            }
        }

        pub(super) async fn close(&mut self) -> io::Result<()> {
            close_child(&mut self.child, &mut self.stdin).await
        }
    }

    async fn read_readiness_line(stdout: &PollFd<File>, line: &mut Vec<u8>) -> io::Result<usize> {
        let mut byte = [0u8; 1];
        while line.len() < 4097 {
            match (&**stdout).read(&mut byte) {
                Ok(0) => break,
                Ok(_) => {
                    line.push(byte[0]);
                    if byte[0] == b'\n' {
                        break;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    stdout.read_ready().await?;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(line.len())
    }

    async fn close_child(child: &mut Child, stdin: &mut Option<ChildStdin>) -> io::Result<()> {
        drop(stdin.take());
        let deadline = std::time::Instant::now() + SHUTDOWN_TIMEOUT;
        loop {
            if child.try_wait()?.is_some() {
                return Ok(());
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(());
            }
            sleep(Duration::from_millis(10)).await;
        }
    }

    fn managed_readiness_timeout(_: compio::time::Elapsed) -> io::Error {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "timed out waiting for managed runtime readiness",
        )
    }

    fn launch_restore(repair: &[(&str, &str)]) -> std::ffi::OsString {
        let mut names = vec!["YCODING_SERVICE_STARTUP_ERROR_FILE"];
        if !repair.is_empty() {
            names.extend([
                "YCODING_VERSION",
                "YCODING_CHANNEL",
                "YCODING_PASSWORD",
                "YCODING_SERVER_PASSWORD",
            ]);
            names.extend(repair.iter().map(|(name, _)| *name));
        }
        let mut restore = std::ffi::OsString::new();
        for name in names {
            if !restore.is_empty() {
                restore.push("\x1f");
            }
            restore.push(name);
            if let Some(value) = std::env::var_os(name) {
                restore.push("=");
                restore.push(value);
            }
        }
        restore
    }

    fn start_fault(message: String, detail: Option<String>, code: Option<&str>) -> io::Error {
        let kind = if code == Some("starting") {
            io::ErrorKind::TimedOut
        } else {
            io::ErrorKind::Other
        };
        let reason = detail.unwrap_or_else(|| message.clone());
        io::Error::new(
            kind,
            Fault {
                message,
                reason,
                owned: code == Some("owned"),
            },
        )
    }

    struct StartupErrorFile(PathBuf);

    impl StartupErrorFile {
        fn new() -> io::Result<Self> {
            Ok(Self(std::env::temp_dir().join(format!(
                "ycoding-startup-error-{}.txt",
                random_hex()?
            ))))
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn detail(&self) -> Option<String> {
            let report = self.report()?;
            let line = report
                .split_once('\t')
                .map_or(report.as_str(), |(_, line)| line);
            let detail = crate::terminal_text::safe(line);
            let detail = detail.trim();
            (!detail.is_empty()).then(|| detail.to_owned())
        }

        fn code(&self) -> Option<String> {
            self.report()?
                .split_once('\t')
                .map(|(code, _)| code.to_owned())
        }

        fn report(&self) -> Option<String> {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&self.0)
                .ok()?;
            if !file.metadata().ok()?.is_file() {
                return None;
            }
            let mut bytes = Vec::new();
            file.take(4096).read_to_end(&mut bytes).ok()?;
            Some(String::from_utf8_lossy(&bytes).into_owned())
        }
    }

    impl Drop for StartupErrorFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn lease_path(registration: &Path) -> PathBuf {
        let mut path = registration.as_os_str().to_owned();
        path.push(".lock");
        PathBuf::from(path)
    }

    fn lease_held(path: &Path) -> io::Result<bool> {
        let file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) if file.metadata()?.is_file() => file,
            Ok(_) => {
                return Err(io::Error::other(
                    "managed service lease is not a regular file",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        match file.try_lock_shared() {
            Ok(()) => file.unlock().map(|()| false),
            Err(std::fs::TryLockError::WouldBlock) => Ok(true),
            Err(std::fs::TryLockError::Error(error)) => Err(error),
        }
    }

    fn still_starting(error: &Error) -> bool {
        matches!(error, Error::EndpointStatus(503))
    }

    enum Replaced {
        Connected(Client),
        Retired(Option<Identity>),
    }

    #[derive(PartialEq, Eq)]
    struct Identity {
        version: String,
        pid: u64,
        epoch: String,
        snapshot: Value,
    }

    impl Identity {
        fn matches(&self, client: &Client) -> bool {
            self.version == client.version()
                && self.pid == u64::from(client.pid())
                && self.epoch == client.source_epoch()
        }

        fn parse(value: Value) -> Option<Self> {
            Some(Self {
                version: wire::field(&value, "version")?.to_owned(),
                pid: value["pid"]
                    .as_u64()
                    .filter(|pid| (1..=u32::MAX.into()).contains(pid))?,
                epoch: wire::field(&value, "id")?.to_owned(),
                snapshot: value,
            })
        }
    }

    async fn registration(path: &Path) -> io::Result<Option<Identity>> {
        let metadata = match compio::fs::symlink_metadata(path).await {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if !metadata.is_file() {
            return Err(io::Error::other(
                "managed runtime registration is not a regular file",
            ));
        }
        let path = path.to_path_buf();
        let Some(data) = compio::runtime::spawn_blocking(move || -> io::Result<Option<Vec<u8>>> {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
                .open(&path);
            let file = match file {
                Ok(file) if file.metadata()?.is_file() => file,
                Ok(_) => {
                    return Err(io::Error::other(
                        "managed runtime registration is not a regular file",
                    ));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            };
            let mut data = Vec::new();
            file.take(65_537).read_to_end(&mut data)?;
            Ok(Some(data))
        })
        .await
        .map_err(io::Error::from)??
        else {
            return Ok(None);
        };
        if data.len() > 65_536 {
            return Err(io::Error::other(
                "managed runtime registration is too large",
            ));
        }
        serde_json::from_slice(&data)
            .ok()
            .and_then(Identity::parse)
            .map(Some)
            .ok_or_else(|| io::Error::other("managed runtime registration is invalid"))
    }

    fn registration_path(bytes: &[u8]) -> io::Result<PathBuf> {
        let invalid = || io::Error::other("the sibling runtime returned invalid paths");
        let value: Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        let state = Path::new(wire::field(&value, "state").ok_or_else(invalid)?);
        let filename = Path::new(wire::field(&value, "serviceFilename").ok_or_else(invalid)?);
        let mut components = filename.components();
        if !state.is_absolute()
            || !matches!(components.next(), Some(Component::Normal(_)))
            || components.next().is_some()
        {
            return Err(invalid());
        }
        Ok(state.join(filename))
    }

    fn private_url(bytes: &[u8]) -> io::Result<String> {
        let invalid = || io::Error::other("private readiness did not identify a loopback endpoint");
        let value: Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        let url =
            Url::parse(wire::field(&value, "url").ok_or_else(invalid)?).map_err(|_| invalid())?;
        let ip = match url.host() {
            Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
            Some(Host::Ipv6(ip)) => IpAddr::V6(ip),
            _ => return Err(invalid()),
        };
        if url.scheme() != "http"
            || !ip.is_loopback()
            || !url.port().is_some_and(|port| port != 0)
            || url.path() != "/"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(invalid());
        }
        Ok(url.into())
    }

    #[cfg(test)]
    mod tests {
        use super::{
            Bundle, Identity, Managed, Private, Replaced, Target, VERSION, client_error,
            lease_held, lease_path, private_url, random_hex, registration, registration_path,
            still_starting,
        };
        use std::{fs, io, os::unix::fs::PermissionsExt, path::PathBuf, time::Duration};
        use ycoding_client::{Endpoint, Error};

        #[test]
        fn explicit_loopback_discovery_requires_a_literal_http_socket() {
            for origin in ["http://127.0.0.1:42889", "http://[::1]:42889/"] {
                assert!(super::local_origin(origin), "{origin}");
            }
            for origin in [
                "https://127.0.0.1:42889",
                "http://localhost:42889",
                "http://example.test:42889",
                "http://192.0.2.1:42889",
                "http://0.0.0.0:42889",
                "http://127.1:42889",
                "http://127.0.0.1:42889/a/..",
                "http://user@127.0.0.1:42889",
            ] {
                assert!(!super::local_origin(origin), "{origin}");
            }
        }

        #[test]
        fn explicit_loopback_discovery_scans_channels_and_skips_stale_leases() {
            assert!(super::is_channel_registration_name("service.json"));
            assert!(super::is_channel_registration_name("service-local.json"));
            assert!(super::is_channel_registration_name(
                "service-0123456789abcdef0123456789abcdef01234567.json"
            ));
            for invalid in [
                "chrome-service.json",
                "service.json.lock",
                "service-local.json.lock",
                "service-0123456789ABCDEF0123456789abcdef01234567.json",
                "service-short.json",
                "other.json",
            ] {
                assert!(!super::is_channel_registration_name(invalid), "{invalid}");
            }

            let root = std::env::temp_dir()
                .join(format!("ycoding-tui-loopback-{}", random_hex().unwrap()));
            fs::create_dir(&root).unwrap();
            struct Cleanup(PathBuf);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
            let _cleanup = Cleanup(root.clone());

            let write_reg = |name: &str, url: &str, password: &str, mode: u32| {
                let path = root.join(name);
                fs::write(
                    &path,
                    serde_json::json!({
                        "id": "source-a",
                        "version": VERSION,
                        "pid": 101,
                        "url": url,
                        "password": password,
                    })
                    .to_string(),
                )
                .unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
                path
            };

            let custom = "service-0123456789abcdef0123456789abcdef01234567.json";
            let local_path = write_reg(
                "service-local.json",
                "http://127.0.0.1:42889",
                "local-secret",
                0o600,
            );
            let custom_path = write_reg(custom, "http://127.0.0.1:43123", "custom-secret", 0o600);
            let _public = write_reg(
                "service.json",
                "http://127.0.0.1:44000",
                "public-secret",
                0o644,
            );

            assert!(
                super::matching_registration_in(
                    &root,
                    Some(root.join("service.json")),
                    "http://127.0.0.1:42889",
                )
                .is_some()
            );
            assert!(
                super::matching_registration_in(
                    &root,
                    Some(root.join("service.json")),
                    "http://127.0.0.1:43123",
                )
                .is_some()
            );
            assert!(
                super::matching_registration_in(
                    &root,
                    Some(root.join("service.json")),
                    "http://127.0.0.1:44000",
                )
                .is_none()
            );

            let stale_lock = fs::File::create(lease_path(&local_path)).unwrap();
            drop(stale_lock);
            assert!(
                super::matching_registration_in(
                    &root,
                    Some(root.join("service.json")),
                    "http://127.0.0.1:42889",
                )
                .is_none()
            );

            let live_lock = fs::File::create(lease_path(&custom_path)).unwrap();
            live_lock.lock().unwrap();
            assert!(
                super::matching_registration_in(&root, None, "http://127.0.0.1:43123").is_some()
            );
            live_lock.unlock().unwrap();
            assert!(
                super::matching_registration_in(&root, None, "http://127.0.0.1:43123").is_none()
            );
        }

        #[compio::test]
        async fn managed_launcher_starts_on_cold_absence_stale_refusal_and_reconnect() {
            let root =
                std::env::temp_dir().join(format!("ycoding-tui-launch-{}", random_hex().unwrap()));
            fs::create_dir(&root).unwrap();
            struct Cleanup(PathBuf);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    fs::remove_dir_all(&self.0).unwrap();
                }
            }
            let _cleanup = Cleanup(root.clone());
            let registration = root.join("service.json");
            let runtime = root.join("ycoding-runtime");
            let marker = root.join("started");
            fs::write(&runtime, "#!/bin/sh\n[ \"$1:$2\" = 'serve:--service' ] || exit 2\n: > \"${0%/*}/started\"\nexit 1\n").unwrap();
            fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
            let socket = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
            let origin = format!("http://{}", socket.local_addr().unwrap());
            drop(socket);
            for (initial, version) in [
                (true, None),
                (true, Some(VERSION)),
                (false, None),
                (false, Some("0.1.0")),
            ] {
                if let Some(version) = version {
                    fs::write(&registration, serde_json::json!({"id":"stale-fixture", "version":version, "pid":101, "url":origin, "password":"synthetic"}).to_string()).unwrap();
                }
                let mut managed = Managed {
                    registration: registration.clone(),
                    bundle: Bundle {
                        runtime: runtime.clone(),
                        frontend: root.join("ycoding-tui"),
                    },
                    initial,
                };
                assert!(managed.connect().await.is_err());
                assert!(
                    marker.is_file(),
                    "service did not start: initial={initial}, stale={version:?}"
                );
                fs::remove_file(&marker).unwrap();
                if version.is_some() {
                    fs::remove_file(&registration).unwrap();
                }
            }

            use compio::{
                BufResult,
                io::{AsyncReadExt, AsyncWriteExt},
            };
            for status in [401, 500] {
                let listener = compio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                    .await
                    .unwrap();
                let origin = format!("http://{}", listener.local_addr().unwrap());
                fs::write(&registration, serde_json::json!({"id":"responding-fixture", "version":VERSION, "pid":101, "url":origin, "password":"synthetic"}).to_string()).unwrap();
                let peer = async {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut query = Vec::new();
                    while !query.ends_with(b"\r\n\r\n") {
                        let BufResult(res, byte) = socket.read_exact([0u8; 1]).await;
                        res.unwrap();
                        query.push(byte[0]);
                        assert!(query.len() < 4096);
                    }
                    assert!(query.starts_with(b"GET /api/health HTTP/1.1"));
                    socket
                        .write_all(format!("HTTP/1.1 {status} Fixture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"))
                        .await
                        .0
                        .unwrap();
                };
                let mut managed = Managed {
                    registration: registration.clone(),
                    bundle: Bundle {
                        runtime: runtime.clone(),
                        frontend: root.join("ycoding-tui"),
                    },
                    initial: true,
                };
                let (connection, ()) =
                    compio::time::timeout(std::time::Duration::from_secs(5), async {
                        futures_util::join!(managed.connect(), peer)
                    })
                    .await
                    .unwrap();
                assert!(connection.is_err());
                assert!(!marker.exists(), "HTTP {status} did not authorize startup");
            }
        }

        #[test]
        fn private_readiness_accepts_only_numeric_loopback_origins() {
            assert_eq!(
                private_url(br#"{"url":"http://127.0.0.1:32109"}"#).unwrap(),
                "http://127.0.0.1:32109/"
            );
            for url in [
                "http://example.invalid:32109",
                "http://localhost:32109",
                "http://127.0.0.1:0",
                "http://user@127.0.0.1:32109",
                "http://127.0.0.1:32109/x",
            ] {
                assert!(private_url(format!("{{\"url\":\"{url}\"}}").as_bytes()).is_err());
            }
        }

        #[test]
        fn managed_retry_classifies_only_startup_health_status() {
            assert!(still_starting(&Error::EndpointStatus(503)));
            for error in [
                Error::EndpointStatus(500),
                Error::Authentication,
                Error::IdentityMismatch,
                Error::Unknown,
            ] {
                assert!(!still_starting(&error));
            }
        }

        #[test]
        fn runtime_paths_cannot_escape_the_state_directory() {
            assert_eq!(
                registration_path(
                    br#"{"state":"/state/ycoding","serviceFilename":"service.json"}"#
                )
                .unwrap(),
                PathBuf::from("/state/ycoding/service.json")
            );
            assert!(
                registration_path(
                    br#"{"state":"/state/ycoding","serviceFilename":"../service.json"}"#
                )
                .is_err()
            );
        }

        #[compio::test]
        async fn managed_connect_preserves_initial_across_failed_attempt() {
            let root =
                std::env::temp_dir().join(format!("ycoding-tui-initial-{}", random_hex().unwrap()));
            fs::create_dir(&root).unwrap();
            struct Cleanup(PathBuf);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
            let _cleanup = Cleanup(root.clone());
            let runtime = root.join("ycoding-runtime");
            fs::write(&runtime, "#!/bin/sh\nexit 1\n").unwrap();
            fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
            let mut managed = Managed {
                registration: root.join("service.json"),
                bundle: Bundle {
                    runtime,
                    frontend: root.join("ycoding-tui"),
                },
                initial: true,
            };
            assert!(managed.connect().await.is_err());
            assert!(managed.initial);
        }

        #[compio::test]
        async fn managed_start_surfaces_startup_error_file_and_handles_incumbent_handoff() {
            use compio::{
                BufResult,
                io::{AsyncReadExt, AsyncWriteExt},
            };

            let root =
                std::env::temp_dir().join(format!("ycoding-tui-start-{}", random_hex().unwrap()));
            fs::create_dir(&root).unwrap();
            struct Cleanup(PathBuf);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
            let _cleanup = Cleanup(root.clone());
            let registration = root.join("service.json");
            let runtime = root.join("ycoding-runtime");
            let recorded_error_path = root.join("recorded-error-path");
            let managed = Managed {
                registration: registration.clone(),
                bundle: Bundle {
                    runtime: runtime.clone(),
                    frontend: root.join("ycoding-tui"),
                },
                initial: true,
            };

            fs::write(
                &runtime,
                "#!/bin/sh\n\
                 [ -n \"$YCODING_SERVICE_STARTUP_ERROR_FILE\" ] || exit 2\n\
                 [ ! -e \"$YCODING_SERVICE_STARTUP_ERROR_FILE\" ] || exit 3\n\
                 printf '%s' \"$YCODING_SERVICE_STARTUP_ERROR_FILE\" > \"${0%/*}/recorded-error-path\"\n\
                 printf 'line1\\nport 4096 in use\\033[31m!' > \"$YCODING_SERVICE_STARTUP_ERROR_FILE\"\n\
                 exit 1\n",
            )
            .unwrap();
            fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
            let failure = managed.start(None).await.err().unwrap();
            assert!(super::super::repair_notice(&failure).is_some(), "{failure}");
            let error = failure.to_string();
            assert!(error.contains("before readiness"), "{error}");
            assert!(error.contains("line1 port 4096 in use"), "{error}");
            assert!(!error.contains('\x1b'), "{error}");
            assert!(!error.contains('\n'), "{error}");
            let error_path = fs::read_to_string(&recorded_error_path).unwrap();
            assert!(!PathBuf::from(error_path).exists());

            let listener = compio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let payload = serde_json::json!({
                "id": "failed-fixture",
                "version": VERSION,
                "pid": 101,
                "url": origin,
                "password": "synthetic"
            })
            .to_string();
            fs::write(
                &runtime,
                format!(
                    "#!/bin/sh\n\
                     printf 'missing model config' > \"$YCODING_SERVICE_STARTUP_ERROR_FILE\"\n\
                     printf '%s' '{payload}' > \"${{0%/*}}/next.json\"\n\
                     {REGISTERS}\n\
                     exit 1\n"
                ),
            )
            .unwrap();
            fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
            let peer = async {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut query = Vec::new();
                while !query.ends_with(b"\r\n\r\n") {
                    let BufResult(res, byte) = socket.read_exact([0u8; 1]).await;
                    res.unwrap();
                    query.push(byte[0]);
                    assert!(query.len() < 4096);
                }
                socket
                    .write_all(
                        b"HTTP/1.1 500 Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await
                    .0
                    .unwrap();
            };
            let (result, ()) = compio::time::timeout(Duration::from_secs(5), async {
                futures_util::join!(managed.start(None), peer)
            })
            .await
            .unwrap();
            let error = result.err().unwrap().to_string();
            assert!(error.contains("startup failed"), "{error}");
            assert!(error.contains("missing model config"), "{error}");
            fs::remove_file(&registration).unwrap();

            fs::write(&runtime, "#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
            let error = managed.start(None).await.err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::WouldBlock, "{error}");

            let stale_value = serde_json::json!({
                "id": "stale-incumbent",
                "version": format!("{VERSION}-stale"),
                "pid": 101,
                "url": "http://127.0.0.1:1",
                "password": "synthetic"
            });
            fs::write(&registration, stale_value.to_string()).unwrap();
            let stale = Identity::parse(stale_value).unwrap();
            let error = managed.start(Some(&stale)).await.err().unwrap().to_string();
            assert_eq!(error, "managed runtime version differs from this terminal");
        }

        #[compio::test]
        async fn connect_operator_recovers_from_stale_connection_refused() {
            let root = std::env::temp_dir()
                .join(format!("ycoding-tui-operator-{}", random_hex().unwrap()));
            fs::create_dir(&root).unwrap();
            struct Cleanup(PathBuf);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
            let _cleanup = Cleanup(root.clone());
            let registration = root.join("service.json");
            let runtime = root.join("ycoding-runtime");
            let marker = root.join("started");
            fs::write(
                &runtime,
                "#!/bin/sh\n[ \"$1:$2\" = 'serve:--service' ] || exit 2\n: > \"${0%/*}/started\"\nexit 1\n",
            )
            .unwrap();
            fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
            let socket = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
            let origin = format!("http://{}", socket.local_addr().unwrap());
            drop(socket);
            fs::write(
                &registration,
                serde_json::json!({
                    "id": "stale-operator",
                    "version": VERSION,
                    "pid": 101,
                    "url": origin,
                    "password": "synthetic"
                })
                .to_string(),
            )
            .unwrap();
            let mut target = Target::Managed(Managed {
                registration,
                bundle: Bundle {
                    runtime,
                    frontend: root.join("ycoding-tui"),
                },
                initial: true,
            });
            assert!(target.connect_operator().await.is_err());
            assert!(marker.is_file());
        }

        #[compio::test]
        async fn managed_reconnect_rediscovers_only_a_replaced_health_identity() {
            use compio::io::{AsyncReadExt, AsyncWriteExt};

            let root =
                std::env::temp_dir().join(format!("ycoding-rotation-{}", random_hex().unwrap()));
            fs::create_dir(&root).unwrap();
            struct Cleanup(PathBuf);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    let _ = fs::remove_file(self.0.join("service.json"));
                    let _ = fs::remove_dir(&self.0);
                }
            }
            let _cleanup = Cleanup(root.clone());
            let managed = Managed {
                registration: root.join("service.json"),
                bundle: Bundle {
                    runtime: root.join("ycoding-runtime"),
                    frontend: root.join("ycoding-tui"),
                },
                initial: false,
            };
            for replaced in [false, true] {
                let listener = compio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                    .await
                    .unwrap();
                let record = |id: &str| {
                    serde_json::json!({
                        "id": id,
                        "version": VERSION,
                        "pid": 101,
                        "url": format!("http://{}", listener.local_addr().unwrap()),
                        "password": "synthetic"
                    })
                    .to_string()
                };
                fs::write(&managed.registration, record("original")).unwrap();
                let peer = async {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut query = Vec::new();
                    while !query.ends_with(b"\r\n\r\n") {
                        let compio::BufResult(res, byte) = socket.read_exact([0u8; 1]).await;
                        res.unwrap();
                        query.push(byte[0]);
                        assert!(query.len() < 4096);
                    }
                    assert!(query.starts_with(b"GET /api/health HTTP/1.1\r\n"));
                    assert!(String::from_utf8(query).unwrap().lines().any(|line| {
                        line.split_once(": ").is_some_and(|(key, value)| {
                            key.eq_ignore_ascii_case("authorization")
                                && value == "Basic eWNvZGluZzpzeW50aGV0aWM="
                        })
                    }));
                    if replaced {
                        fs::write(&managed.registration, record("replacement")).unwrap();
                    }
                    let body = serde_json::json!({
                        "healthy": true,
                        "pid": 101,
                        "version": VERSION,
                        "sourceEpoch": "replacement",
                        "moq": {"port": 4433, "certificateSha256": ["aa".repeat(32)]}
                    })
                    .to_string();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    socket.write_all(response).await.0.unwrap();
                };
                let mut replaced_owner = false;
                let (result, ()) = compio::time::timeout(Duration::from_secs(5), async {
                    futures_util::join!(managed.connect_once(&mut replaced_owner), peer)
                })
                .await
                .unwrap();
                let error = result.err().unwrap();
                assert_eq!(
                    error.kind(),
                    if replaced {
                        io::ErrorKind::WouldBlock
                    } else {
                        io::ErrorKind::InvalidData
                    },
                    "{error}"
                );
            }
        }

        #[compio::test]
        async fn refused_registration_of_a_live_owner_waits_instead_of_starting() {
            let root = std::env::temp_dir()
                .join(format!("ycoding-tui-retiring-{}", random_hex().unwrap()));
            fs::create_dir(&root).unwrap();
            struct Cleanup(PathBuf);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
            let _cleanup = Cleanup(root.clone());
            let registration = root.join("service.json");
            let runtime = root.join("ycoding-runtime");
            let marker = root.join("started");
            fs::write(
                &runtime,
                "#!/bin/sh\n[ \"$1:$2\" = 'serve:--service' ] || exit 2\n: > \"${0%/*}/started\"\nexit 1\n",
            )
            .unwrap();
            fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
            let socket = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
            let origin = format!("http://{}", socket.local_addr().unwrap());
            drop(socket);
            fs::write(
                &registration,
                serde_json::json!({
                    "id": "retiring-owner",
                    "version": VERSION,
                    "pid": 101,
                    "url": origin,
                    "password": "synthetic"
                })
                .to_string(),
            )
            .unwrap();
            let lease = fs::File::create(lease_path(&registration)).unwrap();
            lease.lock().unwrap();
            let managed = Managed {
                registration: registration.clone(),
                bundle: Bundle {
                    runtime,
                    frontend: root.join("ycoding-tui"),
                },
                initial: true,
            };
            let error = managed.connect_once(&mut false).await.err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::WouldBlock, "{error}");
            assert!(!marker.exists(), "a live owner's refusal started a runtime");

            drop(lease);
            assert!(managed.connect_once(&mut false).await.is_err());
            assert!(
                marker.is_file(),
                "a stale registration did not start a runtime"
            );
        }

        #[compio::test]
        async fn a_held_lease_without_registration_waits_for_the_retiring_owner() {
            let root = std::env::temp_dir().join(format!(
                "ycoding-tui-unregistered-{}",
                random_hex().unwrap()
            ));
            fs::create_dir(&root).unwrap();
            struct Cleanup(PathBuf);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
            let _cleanup = Cleanup(root.clone());
            let registration = root.join("service.json");
            let runtime = root.join("ycoding-runtime");
            let marker = root.join("started");
            fs::write(
                &runtime,
                "#!/bin/sh\n[ \"$1:$2\" = 'serve:--service' ] || exit 2\n: > \"${0%/*}/started\"\nexit 1\n",
            )
            .unwrap();
            fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
            let lease = fs::File::create(lease_path(&registration)).unwrap();
            lease.lock().unwrap();
            let managed = Managed {
                registration: registration.clone(),
                bundle: Bundle {
                    runtime,
                    frontend: root.join("ycoding-tui"),
                },
                initial: true,
            };
            let error = managed.connect_once(&mut false).await.err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::WouldBlock, "{error}");
            assert!(
                !marker.exists(),
                "a retiring owner's lease started a contender"
            );

            drop(lease);
            assert!(managed.connect_once(&mut false).await.is_err());
            assert!(marker.is_file(), "a released lease did not start a runtime");
        }

        #[compio::test]
        async fn replace_finishes_on_lease_release_despite_a_stale_registration() {
            let root = std::env::temp_dir().join(format!(
                "ycoding-tui-replace-stale-{}",
                random_hex().unwrap()
            ));
            fs::create_dir(&root).unwrap();
            struct Cleanup(PathBuf);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
            let _cleanup = Cleanup(root.clone());
            let managed = Managed {
                registration: root.join("service.json"),
                bundle: Bundle {
                    runtime: root.join("ycoding-runtime"),
                    frontend: root.join("ycoding-tui"),
                },
                initial: true,
            };
            fs::write(
                &managed.registration,
                serde_json::json!({
                    "id": "owner-old",
                    "version": "0.1.0",
                    "pid": 101,
                    "url": "http://127.0.0.1:9",
                    "password": "synthetic"
                })
                .to_string(),
            )
            .unwrap();
            let lease = fs::File::create(lease_path(&managed.registration)).unwrap();
            lease.lock().unwrap();
            let expected = registration(&managed.registration).await.unwrap().unwrap();

            let exited = async {
                compio::time::sleep(Duration::from_millis(300)).await;
                drop(lease);
            };
            let (replaced, ()) = compio::time::timeout(Duration::from_secs(5), async {
                futures_util::join!(managed.wait_replaced(&expected), exited)
            })
            .await
            .expect("a released lease proves the retiring owner exited");
            assert!(
                matches!(replaced.unwrap(), Replaced::Retired(Some(stale)) if stale == expected)
            );

            fs::remove_file(&managed.registration).unwrap();
            let withdrawn =
                compio::time::timeout(Duration::from_secs(5), managed.wait_replaced(&expected))
                    .await
                    .unwrap()
                    .unwrap();
            assert!(matches!(withdrawn, Replaced::Retired(None)));
        }

        struct FailedOwner {
            root: PathBuf,
            managed: Managed,
            stops: std::rc::Rc<std::cell::Cell<u32>>,
        }

        impl Drop for FailedOwner {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.root);
            }
        }

        impl FailedOwner {
            async fn serving(version: &str, health: u16, restart: &str, next: u16) -> Self {
                use compio::io::{AsyncReadExt as _, AsyncWriteExt as _};
                let root = std::env::temp_dir()
                    .join(format!("ycoding-tui-failed-{}", random_hex().unwrap()));
                fs::create_dir(&root).unwrap();
                let registration = root.join("service.json");
                let runtime = root.join("ycoding-runtime");
                fs::write(
                    &runtime,
                    format!("#!/bin/sh\necho start >> \"${{0%/*}}/starts\"\n{restart}\n"),
                )
                .unwrap();
                fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
                let mut moq = ycoding_moq::Listener::bind("127.0.0.1".parse().unwrap()).unwrap();
                let listener = compio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                    .await
                    .unwrap();
                let url = format!("http://{}", listener.local_addr().unwrap());
                let record = |id: &str, version: &str| {
                    serde_json::json!({"id": id, "version": version, "pid": std::process::id(), "url": url, "password": "synthetic"})
                        .to_string()
                };
                let document = |id: &str, version: &str| {
                    serde_json::json!({"healthy": true, "version": version, "pid": std::process::id(), "sourceEpoch": id, "moq": {"port": moq.port(), "certificateSha256": moq.certificate_sha256()}})
                        .to_string()
                };
                let failed = document("failed_owner", version);
                let replacement = document("next_owner", VERSION);
                fs::write(&registration, record("failed_owner", version)).unwrap();
                fs::write(root.join("next.json"), record("next_owner", VERSION)).unwrap();
                let lease = fs::OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .open(lease_path(&registration))
                    .unwrap();
                lease.lock().unwrap();
                let stops = std::rc::Rc::new(std::cell::Cell::new(0));
                let counted = stops.clone();
                let record_path = registration.clone();
                compio::runtime::spawn(async move {
                    let mut lease = Some(lease);
                    let mut carriers = Vec::new();
                    loop {
                        let (mut socket, _) = listener.accept().await.unwrap();
                        let mut query = Vec::new();
                        while !query.ends_with(b"\r\n\r\n") {
                            let compio::BufResult(res, byte) = socket.read_exact([0u8; 1]).await;
                            res.unwrap();
                            query.push(byte[0]);
                        }
                        let stopping = query.starts_with(b"POST /api/service/stop ");
                        while stopping && !query.ends_with(b"}") {
                            let compio::BufResult(res, byte) = socket.read_exact([0u8; 1]).await;
                            res.unwrap();
                            query.push(byte[0]);
                        }
                        let (status, body) = if stopping {
                            (200, r#"{"accepted":true}"#.to_owned())
                        } else if counted.get() == 0 {
                            (health, failed.clone())
                        } else {
                            (next, replacement.clone())
                        };
                        let response = format!(
                            "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        socket.write_all(response.into_bytes()).await.0.unwrap();
                        if stopping {
                            counted.set(counted.get() + 1);
                            fs::remove_file(&record_path).unwrap();
                            drop(lease.take());
                        } else if status == 200 {
                            carriers.push(crate::testing::accept_peer(&mut moq, "next_owner").await);
                        }
                    }
                })
                .detach();
                let managed = Managed {
                    registration,
                    bundle: Bundle {
                        runtime,
                        frontend: root.join("ycoding-tui"),
                    },
                    initial: true,
                };
                Self {
                    root,
                    managed,
                    stops,
                }
            }

            fn starts(&self) -> usize {
                fs::read_to_string(self.root.join("starts"))
                    .unwrap_or_default()
                    .lines()
                    .count()
            }
        }

        const REGISTERS: &str = "mv \"${0%/*}/next.json\" \"${0%/*}/service.json\" || exit 2";

        #[compio::test]
        async fn a_failed_owner_of_any_version_is_replaced_once_its_cause_is_gone() {
            for version in ["0.4.5", VERSION] {
                let mut owner =
                    FailedOwner::serving(version, 500, &format!("{REGISTERS}\nexit 0"), 200).await;
                let client =
                    compio::time::timeout(Duration::from_secs(20), owner.managed.connect())
                        .await
                        .unwrap()
                        .unwrap();
                assert_eq!(client.source_epoch(), "next_owner");
                assert_eq!((owner.stops.get(), owner.starts()), (1, 1), "{version}");
                client.shutdown().await.unwrap();
            }
        }

        #[compio::test]
        async fn a_replacement_that_fails_too_reports_its_own_reason_and_is_not_replaced_again() {
            let restart = format!(
                "printf 'failed\\tfresh reason' > \"$YCODING_SERVICE_STARTUP_ERROR_FILE\"\n{REGISTERS}\nexit 1"
            );
            let mut owner = FailedOwner::serving(VERSION, 500, &restart, 500).await;
            let error = compio::time::timeout(Duration::from_secs(20), owner.managed.connect())
                .await
                .unwrap()
                .err()
                .unwrap();
            assert!(error.to_string().contains("fresh reason"), "{error}");
            assert_eq!((owner.stops.get(), owner.starts()), (1, 1));
        }

        #[compio::test]
        async fn a_starting_owner_is_neither_stopped_nor_replaced() {
            let mut owner = FailedOwner::serving(VERSION, 503, "exit 0", 200).await;
            let waited =
                compio::time::timeout(Duration::from_secs(2), owner.managed.connect()).await;
            assert!(waited.is_err());
            assert_eq!((owner.stops.get(), owner.starts()), (0, 0));
        }

        #[compio::test]
        async fn managed_yield_with_a_recorded_reason_fails_without_retrying() {
            let root =
                std::env::temp_dir().join(format!("ycoding-tui-yield-{}", random_hex().unwrap()));
            fs::create_dir(&root).unwrap();
            struct Cleanup(PathBuf);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
            let _cleanup = Cleanup(root.clone());
            let runtime = root.join("ycoding-runtime");
            fs::write(
                &runtime,
                "#!/bin/sh\n\
                 printf 'owned\\tAnother runtime owns the selected store.' > \"$YCODING_SERVICE_STARTUP_ERROR_FILE\"\n\
                 exit 0\n",
            )
            .unwrap();
            fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
            let managed = Managed {
                registration: root.join("service.json"),
                bundle: Bundle {
                    runtime,
                    frontend: root.join("ycoding-tui"),
                },
                initial: true,
            };
            let error = managed.start(None).await.err().unwrap();
            assert_ne!(error.kind(), io::ErrorKind::WouldBlock, "{error}");
            assert!(
                error
                    .to_string()
                    .contains("Another runtime owns the selected store"),
                "{error}"
            );
            assert!(!error.to_string().contains("owned\t"), "{error}");
            assert_eq!(super::super::repair_notice(&error), None);
        }

        #[compio::test]
        async fn private_start_fails_promptly_on_early_exit_with_open_stdout_and_preserves_error() {
            let root =
                std::env::temp_dir().join(format!("ycoding-tui-private-{}", random_hex().unwrap()));
            fs::create_dir(&root).unwrap();
            let pidfile = root.join("sleeper.pid");
            struct Cleanup(PathBuf, PathBuf);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    if let Ok(pid) = fs::read_to_string(&self.1)
                        && let Ok(pid) = pid.trim().parse::<libc::pid_t>()
                    {
                        unsafe {
                            libc::kill(pid, libc::SIGKILL);
                        }
                    }
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
            let _cleanup = Cleanup(root.clone(), pidfile.clone());
            let runtime = root.join("ycoding-runtime");
            fs::write(
                &runtime,
                "#!/bin/sh\nsleep 15 &\nprintf '%s' \"$!\" > \"${0%/*}/sleeper.pid\"\nexit 1\n",
            )
            .unwrap();
            fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
            let bundle = Bundle {
                runtime,
                frontend: root.join("ycoding-tui"),
            };
            let shutdown = std::future::pending::<()>();
            let shutdown = std::pin::pin!(shutdown);
            let result = compio::time::timeout(
                Duration::from_secs(3),
                Private::start(&bundle, &[], shutdown),
            )
            .await
            .expect("Private::start must not hang when child exits with open stdout");
            let error = result.err().unwrap().to_string();
            assert!(error.contains("exited"), "{error}");
            assert!(error.contains("before readiness"), "{error}");
        }

        #[compio::test]
        async fn target_retry_initial_connect_fails_fast_for_managed_and_private() {
            let managed = Target::Managed(Managed {
                registration: PathBuf::from("/tmp/unused-service.json"),
                bundle: Bundle {
                    runtime: PathBuf::from("/tmp/unused-runtime"),
                    frontend: PathBuf::from("/tmp/unused-tui"),
                },
                initial: true,
            });
            let explicit = Target::Explicit(
                Endpoint::explicit("http://127.0.0.1:1", None).unwrap(),
                false,
            );
            let child = std::process::Command::new("/bin/sh")
                .args(["-c", "exit 0"])
                .spawn()
                .unwrap();
            let private = Target::Private(Box::new(Private {
                child,
                stdin: None,
                pid: 1,
                endpoint: Endpoint::private("http://127.0.0.1:1", "synthetic".into(), 1, VERSION)
                    .unwrap(),
            }));

            for error in [
                io::Error::other("managed runtime startup failed"),
                io::Error::new(io::ErrorKind::ConnectionRefused, "refused"),
                io::Error::new(io::ErrorKind::TimedOut, "timed out"),
                io::Error::new(io::ErrorKind::WouldBlock, "retry"),
            ] {
                assert!(!managed.retry_initial_connect(&error), "{error}");
                assert!(!private.retry_initial_connect(&error), "{error}");
            }

            assert!(
                explicit.retry_initial_connect(&client_error(Error::Transport(
                    "health connection refused"
                )))
            );
            assert!(
                explicit
                    .retry_initial_connect(&client_error(Error::Transport("connection timed out")))
            );
            assert!(
                explicit.retry_initial_connect(&io::Error::new(io::ErrorKind::WouldBlock, "retry"))
            );
            assert!(explicit.retry_initial_connect(&client_error(Error::EndpointStatus(503))));
            assert!(!explicit.retry_initial_connect(&client_error(Error::Authentication)));
            assert!(!explicit.retry_initial_connect(&client_error(Error::EndpointStatus(500))));
        }

        #[test]
        fn managed_lease_held_tracks_exclusive_lock() {
            let root =
                std::env::temp_dir().join(format!("ycoding-tui-lease-{}", random_hex().unwrap()));
            fs::create_dir(&root).unwrap();
            struct Cleanup(PathBuf);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
            let _cleanup = Cleanup(root.clone());
            let lease = lease_path(&root.join("service.json"));
            assert!(!lease_held(&lease).unwrap());
            let file = fs::File::create(&lease).unwrap();
            assert!(!lease_held(&lease).unwrap());
            file.lock().unwrap();
            assert!(lease_held(&lease).unwrap());
            file.unlock().unwrap();
            assert!(!lease_held(&lease).unwrap());
        }

        #[compio::test]
        async fn private_start_drains_stdout_without_epipe() {
            let root =
                std::env::temp_dir().join(format!("ycoding-tui-drain-{}", random_hex().unwrap()));
            fs::create_dir(&root).unwrap();
            struct Cleanup(PathBuf);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
            let _cleanup = Cleanup(root.clone());
            let runtime = root.join("ycoding-runtime");
            let done = root.join("drained");
            fs::write(
                &runtime,
                "#!/bin/sh\n\
                 printf '{\"url\":\"http://127.0.0.1:32109\"}\\n'\n\
                 dd if=/dev/zero bs=4096 count=64 2>/dev/null || exit 1\n\
                 : > \"${0%/*}/drained\"\n\
                 cat >/dev/null\n",
            )
            .unwrap();
            fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
            let bundle = Bundle {
                runtime,
                frontend: root.join("ycoding-tui"),
            };
            let shutdown = std::future::pending::<()>();
            let shutdown = std::pin::pin!(shutdown);
            let mut private = compio::time::timeout(
                Duration::from_secs(5),
                Private::start(&bundle, &[], shutdown),
            )
            .await
            .unwrap()
            .unwrap()
            .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while !done.is_file() {
                assert!(std::time::Instant::now() < deadline);
                compio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(private.child.try_wait().unwrap().is_none());
            private.close().await.unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Arguments, Invocation, Mode, Selection, Target, unreachable_machine};
    use std::io;

    #[test]
    fn reconnect_rejects_terminal_handshake_failures_but_not_link_loss() {
        use std::io::ErrorKind;
        use ycoding_client::Error;
        use ycoding_protocol::connection::ProtocolError;

        for error in [
            Error::Transport("MoQ handshake TLS failure"),
            Error::Transport("MoQ handshake subprotocol mismatch"),
            Error::Transport("MoQ handshake protocol violation"),
            Error::Transport(ycoding_client::UNCONFIRMED_RETIREMENT),
            Error::Protocol(ProtocolError::Incompatible),
            Error::Protocol(ProtocolError::Revision(42)),
            Error::Protocol(ProtocolError::Malformed),
        ] {
            let mapped = super::client_error(error);
            assert_eq!(mapped.kind(), ErrorKind::InvalidData, "{mapped}");
        }
        assert_eq!(
            super::client_error(Error::Authentication).kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            super::client_error(Error::Transport("MoQ handshake timeout")).kind(),
            ErrorKind::TimedOut
        );
        assert_ne!(
            super::client_error(Error::Protocol(ProtocolError::Closed)).kind(),
            ErrorKind::InvalidData
        );
    }

    #[test]
    fn launch_options_preserve_values_and_reject_conflicts() {
        let parse = |args: &[&str]| Arguments::parse(args.iter().map(|arg| (*arg).into()));
        assert!(
            matches!(parse(&["--server=https://example.invalid", "--session=ses_child", "--workspace", "space", "./repo"]), Ok(Invocation::Run(Arguments { mode: Mode::Explicit(server), directory: Some(directory), workspace: Some(workspace), selection: Selection::Exact(session), .. })) if server == "https://example.invalid" && directory == "./repo" && workspace == "space" && session == "ses_child")
        );
        assert!(
            matches!(parse(&["--continue", "--", "-directory"]), Ok(Invocation::Run(Arguments { selection: Selection::Latest, directory: Some(directory), .. })) if directory == "-directory")
        );
        for args in [
            &["--continue", "--session", "ses"] as &[_],
            &["--server", "a", "--standalone"],
            &["--workspace", "a", "--workspace", "b"],
            &["--server"],
            &["--session="],
            &["--unknown"],
            &["first", "second"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_directory_survives_argument_parsing() {
        use std::os::unix::ffi::OsStringExt;
        let directory = std::ffi::OsString::from_vec(vec![b'a', 0xff]);
        let Ok(Invocation::Run(options)) = Arguments::parse([directory.clone()]) else {
            panic!("directory argument")
        };
        assert_eq!(options.directory, Some(directory));
    }

    #[test]
    fn a_saved_machine_applies_only_without_flags_and_says_when_unreachable() {
        let settings = crate::settings::Settings::with(serde_json::json!({
            "backend": {"machines": ["https://box.example"], "use": "https://box.example"}
        }));
        let mode = |args: &[&str]| {
            let Ok(Invocation::Run(options)) =
                Arguments::parse(args.iter().map(|arg| (*arg).into()))
            else {
                panic!("run arguments")
            };
            options.with_saved(&settings).mode
        };
        assert_eq!(mode(&[]), Mode::Saved("https://box.example".into()));
        assert_eq!(mode(&["--managed"]), Mode::Local);
        assert_eq!(mode(&["--standalone"]), Mode::Private);
        assert_eq!(
            mode(&["--server", "https://other.example"]),
            Mode::Explicit("https://other.example".into())
        );
        let saved = Target::Saved(
            ycoding_client::Endpoint::explicit("https://box.example", None).unwrap(),
            true,
            "https://box.example".into(),
        );
        let error = io::Error::new(
            io::ErrorKind::ConnectionRefused,
            "health connection refused",
        );
        assert!(!saved.retry_initial_connect(&error));
        let message = unreachable_machine("https://box.example", error).to_string();
        assert!(
            message.contains("https://box.example is unreachable"),
            "{message}"
        );
        assert!(message.contains("did not switch"), "{message}");
    }

    #[test]
    fn launch_modes_are_disjoint_and_information_flags_need_no_target() {
        let parse = |args: &[&str]| Arguments::parse(args.iter().map(|arg| (*arg).into()));
        assert!(matches!(parse(&["--version"]), Ok(Invocation::Version)));
        assert!(matches!(parse(&["--help"]), Ok(Invocation::Help)));
        assert!(matches!(
            parse(&["--server", "https://example.invalid"]),
            Ok(Invocation::Run(Arguments {
                mode: Mode::Explicit(_),
                ..
            }))
        ));
        assert!(parse(&["--standalone", "--server", "https://example.invalid"]).is_err());
    }
}
