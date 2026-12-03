use std::{ffi::OsString, io};

pub(crate) const VERSION: &str = match option_env!("YCODING_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};
pub(crate) const USAGE: &str = "\
Usage: ycoding-tui [--server <url> | --standalone] [-c | -s <session>] [--workspace <id>] [directory]

Options:
  --server <url>     Connect only to this endpoint (YCODING_PASSWORD if needed)
  --standalone       Own a private sibling runtime for this terminal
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
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Arguments {
    mode: Mode,
    directory: Option<OsString>,
    workspace: Option<String>,
    selection: Selection,
}

pub(crate) enum Invocation {
    Help,
    Version,
    Run(Arguments),
}

impl Arguments {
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
        }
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
        }))
    }
}

#[cfg(unix)]
pub(crate) use unix::Target;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use unix::service;

#[cfg(unix)]
mod unix {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) mod service;
    use super::{Arguments, Mode, Selection, VERSION};
    use crate::wire;
    use serde_json::{Value, json};
    use std::{
        fmt::Write as _,
        fs::File,
        future::Future,
        io::{self, Read},
        net::IpAddr,
        os::unix::{fs::OpenOptionsExt, process::CommandExt},
        path::{Component, Path, PathBuf},
        pin::Pin,
        process::Stdio,
        time::Duration,
    };
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, BufReader},
        process::{Child, ChildStdin, Command},
        time::{sleep, timeout},
    };
    use url::{Host, Url};
    use ycoding_client::{Client, Endpoint, Error, Location, Scope};

    const CHANNEL: &str = match option_env!("YCODING_CHANNEL") {
        Some(channel) if !channel.is_empty() => channel,
        _ => "latest",
    };
    const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
    const START_TIMEOUT: Duration = Duration::from_secs(40);
    const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(8);

    pub(crate) enum Target {
        Explicit(Endpoint),
        Managed(Managed),
        Private(Box<Private>),
    }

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

    struct Bundle {
        runtime: PathBuf,
        frontend: PathBuf,
    }

    impl Bundle {
        fn resolve() -> io::Result<Self> {
            let frontend = std::env::current_exe()?.canonicalize()?;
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
            command.as_std_mut().process_group(0);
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
        pub(crate) fn frontend_package_cache(&self) -> Option<PathBuf> {
            if matches!(self, Self::Explicit(_)) {
                return None;
            }
            let base = PathBuf::from(
                std::env::var_os("XDG_CACHE_HOME")
                    .filter(|path| !path.is_empty())
                    .or_else(|| {
                        std::env::var_os("HOME")
                            .map(|home| PathBuf::from(home).join(".cache").into_os_string())
                    })?,
            );
            base.is_absolute().then(|| base.join("ycoding/packages"))
        }

        pub(crate) async fn prepare(
            options: Arguments,
            mut shutdown: Pin<&mut impl Future<Output = ()>>,
        ) -> io::Result<Option<(Self, Location, Selection)>> {
            tokio::select! {
                biased;
                _ = shutdown.as_mut() => return Ok(None),
                () = std::future::ready(()) => {},
            }
            let directory = match options.directory {
                Some(directory) => PathBuf::from(directory).canonicalize()?,
                None => std::env::current_dir()?.canonicalize()?,
            };
            if !directory.is_dir() {
                return Err(io::Error::other("the starting path is not a directory"));
            }
            let location = Location {
                directory: directory
                    .into_os_string()
                    .into_string()
                    .map_err(|_| io::Error::other("the starting directory is not valid UTF-8"))?,
                workspace_id: options.workspace,
            };
            let target = match options.mode {
                Mode::Explicit(url) => {
                    Self::Explicit(Endpoint::explicit(&url, explicit_password()).map_err(|_| {
                        io::Error::other("--server requires an HTTP(S) origin without credentials")
                    })?)
                }
                Mode::Managed => {
                    tokio::select! {
                        biased;
                        _ = shutdown.as_mut() => return Ok(None),
                        managed = Managed::resolve() => Self::Managed(managed?),
                    }
                }
                Mode::Private => {
                    let Some(private) = Private::start(&Bundle::resolve()?, shutdown).await? else {
                        return Ok(None);
                    };
                    Self::Private(Box::new(private))
                }
            };
            Ok(Some((target, location, options.selection)))
        }

        pub(crate) async fn connect(&mut self) -> io::Result<Client> {
            match self {
                Self::Explicit(endpoint) => connect(endpoint.clone()).await.map_err(client_error),
                Self::Managed(managed) => managed.connect().await,
                Self::Private(private) => {
                    if private.child.try_wait()?.is_some() {
                        return Err(io::Error::other("the owned private runtime exited"));
                    }
                    let client = connect(private.endpoint.clone())
                        .await
                        .map_err(client_error)?;
                    if client.pid() != private.pid
                        || client.version() != VERSION
                        || private.child.try_wait()?.is_some()
                    {
                        let _ = client.shutdown().await;
                        return Err(io::Error::other(
                            "private runtime health did not identify the owned child",
                        ));
                    }
                    Ok(client)
                }
            }
        }

        pub(crate) async fn connect_operator(&mut self) -> io::Result<Client> {
            match self {
                Self::Managed(managed) => match registration(&managed.registration).await? {
                    Some(current) => managed.authenticate(&current).await,
                    None => managed.connect().await,
                },
                _ => self.connect().await,
            }
        }

        pub(crate) async fn close(&mut self) -> io::Result<()> {
            if let Self::Private(private) = self {
                private.close().await?;
            }
            Ok(())
        }
    }

    impl Managed {
        async fn resolve() -> io::Result<Self> {
            let bundle = Bundle::resolve()?;
            let output = timeout(
                CONNECT_TIMEOUT,
                bundle
                    .command()
                    .arg("--paths")
                    .stdout(Stdio::piped())
                    .kill_on_drop(true)
                    .output(),
            )
            .await
            .map_err(|_| io::Error::other("the sibling runtime did not report its paths"))??;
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

        async fn connect(&mut self) -> io::Result<Client> {
            let initial = std::mem::take(&mut self.initial);
            let stale = match registration(&self.registration).await? {
                Some(current) => match self.authenticate(&current).await {
                    Ok(client) if current.version == VERSION => return Ok(client),
                    Ok(owner) if initial => {
                        if let Some(client) = self.replace(&current, owner).await? {
                            return Ok(client);
                        }
                        None
                    }
                    Ok(owner) => {
                        let _ = owner.shutdown().await;
                        return Err(io::Error::other(
                            "managed runtime version differs from this terminal",
                        ));
                    }
                    Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => Some(current),
                    Err(error) => return Err(error),
                },
                None => None,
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
            let mut child = self.bundle.serve("--service").spawn()?;
            timeout(START_TIMEOUT, async {
                loop {
                    let status = child.try_wait()?;
                    if let Some(current) = registration(&self.registration).await?
                        && Some(&current) != stale
                    {
                        if current.version != VERSION {
                            return Err(io::Error::other(
                                "managed runtime version differs from this terminal",
                            ));
                        }
                        return self.authenticate(&current).await;
                    }
                    if let Some(status) = status {
                        return Err(io::Error::other(format!(
                            "the managed runtime exited ({status}) before readiness; check the service port and runtime log"
                        )));
                    }
                    sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .map_err(|_| io::Error::other("the managed runtime did not report readiness"))?
        }

        async fn replace(&self, current: &Identity, owner: Client) -> io::Result<Option<Client>> {
            if registration(&self.registration).await?.as_ref() != Some(current) {
                let _ = owner.shutdown().await;
                return Err(io::Error::other(
                    "managed registration changed before replacement",
                ));
            }
            let stop = wire::read(
                &owner,
                "health.stop",
                Scope::Machine,
                json!({"payload": {"instanceID": current.epoch}}),
            )
            .await;
            let _ = owner.shutdown().await;
            let stop = stop.map_err(|_| {
                io::Error::other("managed shutdown was not confirmed; no replacement was started")
            })?;
            if stop["data"]["accepted"].as_bool() != Some(true) {
                return Err(io::Error::other(
                    "the runtime did not accept managed replacement",
                ));
            }
            timeout(SHUTDOWN_TIMEOUT, async {
                loop {
                    match registration(&self.registration).await? {
                        None => return Ok(None),
                        Some(next) if &next == current => sleep(Duration::from_millis(100)).await,
                        Some(next) if next.version == VERSION => {
                            return self.authenticate(&next).await.map(Some);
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

        async fn authenticate(&self, expected: &Identity) -> io::Result<Client> {
            let ready = async {
                loop {
                    if registration(&self.registration).await?.as_ref() != Some(expected) {
                        return Err(io::Error::other(
                            "managed registration changed while connecting",
                        ));
                    }
                    let endpoint = if expected.version == VERSION {
                        Endpoint::managed(&self.registration, VERSION)
                    } else {
                        Endpoint::registered(&self.registration)
                    }
                    .map_err(client_error)?;
                    match connect(endpoint).await {
                        Ok(client) => return Ok(client),
                        Err(error) if still_starting(&error) => {
                            sleep(Duration::from_millis(100)).await
                        }
                        Err(Error::Transport("health connection refused")) => {
                            return Err(io::Error::new(
                                io::ErrorKind::ConnectionRefused,
                                Error::Transport("health request").to_string(),
                            ));
                        }
                        Err(Error::EndpointStatus(500)) => {
                            return Err(io::Error::other(
                                "managed runtime startup failed; inspect the runtime log or use service stop",
                            ));
                        }
                        Err(error) => return Err(client_error(error)),
                    }
                }
            };
            let client = timeout(START_TIMEOUT, ready)
                .await
                .map_err(managed_readiness_timeout)??;
            if !expected.matches(&client)
                || registration(&self.registration).await?.as_ref() != Some(expected)
            {
                let _ = client.shutdown().await;
                return Err(io::Error::other(
                    "managed registration and authenticated health do not match",
                ));
            }
            Ok(client)
        }
    }

    impl Private {
        async fn start(
            bundle: &Bundle,
            shutdown: Pin<&mut impl Future<Output = ()>>,
        ) -> io::Result<Option<Self>> {
            let credential = random_hex()?;
            let mut child = bundle
                .serve("--stdio")
                .args(["--port", "0", "--hostname", "127.0.0.1"])
                .env("YCODING_PASSWORD", &credential)
                .env_remove("YCODING_SERVER_PASSWORD")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()?;
            let mut stdin = child.stdin.take();
            let mut stdout = child.stdout.take();
            let readiness = async {
                let pid = child
                    .id()
                    .ok_or_else(|| io::Error::other("the private runtime exited"))?;
                let mut reader = BufReader::new(
                    stdout
                        .as_mut()
                        .ok_or_else(|| io::Error::other("private readiness pipe is missing"))?
                        .take(4097),
                );
                let mut line = Vec::new();
                let received = timeout(START_TIMEOUT, reader.read_until(b'\n', &mut line)).await;
                let url = match received {
                    Ok(Ok(length))
                        if (1..=4096).contains(&length) && line.last() == Some(&b'\n') =>
                    {
                        private_url(&line)?
                    }
                    _ => {
                        return Err(io::Error::other(
                            "the private runtime did not provide readiness",
                        ));
                    }
                };
                let endpoint = Endpoint::private(&url, credential, pid, VERSION)
                    .map_err(|_| io::Error::other("invalid private runtime identity"))?;
                if stdin.is_none() {
                    return Err(io::Error::other("private ownership pipe is missing"));
                }
                Ok((pid, endpoint))
            };
            let result = tokio::select! {
                biased;
                _ = shutdown => Ok(None),
                result = readiness => result.map(Some),
            };
            match result {
                Ok(Some((pid, endpoint))) => Ok(Some(Self {
                    child,
                    stdin,
                    pid,
                    endpoint,
                })),
                result => {
                    close_child(&mut child, &mut stdin).await?;
                    result.map(|_| None)
                }
            }
        }

        async fn close(&mut self) -> io::Result<()> {
            close_child(&mut self.child, &mut self.stdin).await
        }
    }

    async fn close_child(child: &mut Child, stdin: &mut Option<ChildStdin>) -> io::Result<()> {
        drop(stdin.take());
        match timeout(SHUTDOWN_TIMEOUT, child.wait()).await {
            Ok(result) => result.map(|_| ()),
            Err(_) => child.kill().await,
        }
    }

    fn explicit_password() -> Option<String> {
        ["YCODING_PASSWORD", "YCODING_SERVER_PASSWORD"]
            .into_iter()
            .filter_map(|key| std::env::var(key).ok())
            .find(|value| !value.is_empty())
    }

    async fn connect(endpoint: Endpoint) -> Result<Client, Error> {
        timeout(CONNECT_TIMEOUT, Client::connect(endpoint))
            .await
            .map_err(|_| Error::Transport("connection timed out"))?
    }

    fn managed_readiness_timeout(_: tokio::time::error::Elapsed) -> io::Error {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "timed out waiting for managed runtime readiness",
        )
    }

    fn client_error(error: Error) -> io::Error {
        io::Error::other(error.to_string())
    }

    fn still_starting(error: &Error) -> bool {
        matches!(error, Error::EndpointStatus(503))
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
        let metadata = match tokio::fs::symlink_metadata(path).await {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if !metadata.is_file() {
            return Err(io::Error::other(
                "managed runtime registration is not a regular file",
            ));
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(path);
        let file = match file {
            Ok(file) if file.metadata()?.is_file() => tokio::fs::File::from_std(file),
            Ok(_) => {
                return Err(io::Error::other(
                    "managed runtime registration is not a regular file",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut data = Vec::new();
        file.take(65_537).read_to_end(&mut data).await?;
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

    pub(crate) fn random_hex() -> io::Result<String> {
        let mut bytes = [0u8; 32];
        File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        let mut output = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            let _ = write!(output, "{byte:02x}");
        }
        Ok(output)
    }

    #[cfg(test)]
    mod tests {
        use super::{
            Bundle, Managed, VERSION, private_url, random_hex, registration_path, still_starting,
        };
        use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};
        use ycoding_client::Error;

        #[tokio::test]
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

            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            for status in [401, 500] {
                let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                    .await
                    .unwrap();
                let origin = format!("http://{}", listener.local_addr().unwrap());
                fs::write(&registration, serde_json::json!({"id":"responding-fixture", "version":VERSION, "pid":101, "url":origin, "password":"synthetic"}).to_string()).unwrap();
                let peer = async {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut query = Vec::new();
                    while !query.ends_with(b"\r\n\r\n") {
                        query.push(socket.read_u8().await.unwrap());
                        assert!(query.len() < 4096);
                    }
                    assert!(query.starts_with(b"GET /api/health HTTP/1.1"));
                    socket.write_all(format!("HTTP/1.1 {status} Fixture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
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
                    tokio::time::timeout(std::time::Duration::from_secs(5), async {
                        tokio::join!(managed.connect(), peer)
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
    }
}

#[cfg(unix)]
pub(crate) use unix::random_hex;

#[cfg(test)]
mod tests {
    use super::{Arguments, Invocation, Mode, Selection};

    #[test]
    fn launch_options_preserve_values_and_reject_conflicts() {
        let parse = |args: &[&str]| Arguments::parse(args.iter().map(|arg| (*arg).into()));
        assert!(
            matches!(parse(&["--server=https://example.invalid", "--session=ses_child", "--workspace", "space", "./repo"]), Ok(Invocation::Run(Arguments { mode: Mode::Explicit(server), directory: Some(directory), workspace: Some(workspace), selection: Selection::Exact(session) })) if server == "https://example.invalid" && directory == "./repo" && workspace == "space" && session == "ses_child")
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
