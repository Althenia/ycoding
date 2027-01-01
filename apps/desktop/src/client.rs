use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::FutureExt as _;
use maitake_sync::Mutex;
use see::sync as watch;
use serde::Deserialize;
use url::{Host, Url};
use ycoding_client::{
    Client as SharedClient, Endpoint as SharedEndpoint, Error as SharedError, Location, Scope,
    Subscription,
};
use ycoding_protocol::{
    OPERATIONS, decode_lossless,
    domain_json::{self, Domain},
    limits, v5,
};

use crate::resources::VerifiedRuntime;

const PATHS_BYTES: u64 = 65_536;
const MANAGED_POLL: Duration = Duration::from_millis(100);
const MANAGED_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const INITIAL_RESUBSCRIBE_BACKOFF: Duration = Duration::from_millis(100);
const MAX_RESUBSCRIBE_BACKOFF: Duration = Duration::from_secs(5);
const READ_UNAVAILABLE: &str = "The backend is temporarily unable to complete this read.";
pub type ClientFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

fn resubscribe_backoff(attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(6);
    let millis = INITIAL_RESUBSCRIBE_BACKOFF
        .as_millis()
        .saturating_mul(1u128 << shift);
    Duration::from_millis(millis.min(MAX_RESUBSCRIBE_BACKOFF.as_millis()) as u64)
}

#[derive(Clone, Debug)]
pub struct Cancellation(watch::Sender<bool>);

impl PartialEq for Cancellation {
    fn eq(&self, other: &Self) -> bool {
        self.0.same_channel(&other.0)
    }
}

impl Default for Cancellation {
    fn default() -> Self {
        Self(watch::Sender::new(false))
    }
}

impl Cancellation {
    pub fn cancel(&self) {
        let _ = self.0.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }

    pub async fn cancelled(&self) {
        let mut receiver = self.0.subscribe();
        let _ = receiver.wait_for(|cancelled| *cancelled).await;
    }
}

pub enum Endpoint {
    Explicit {
        origin: Url,
        password: Option<String>,
    },
    Private {
        origin: Url,
        password: String,
        pid: u32,
        version: String,
    },
    Managed {
        registration: PathBuf,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Health {
    pub version: String,
    pub pid: u32,
    pub source_epoch: String,
}

pub struct Acquisition {
    pub health: Health,
    pub client: Arc<dyn Client>,
}

pub struct ManagedRegistration {
    pub path: PathBuf,
    pub present: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ClientError {
    #[error("Backend authentication failed. Check the server credentials.")]
    Authentication,
    #[error("Could not reach the backend. Check that it is running.")]
    Unavailable,
    #[error("{0}")]
    ReadUnavailable(&'static str),
    #[error("Could not reach the backend: {0}. Check that it is running.")]
    Refused(&'static str),
    #[error("The backend returned HTTP {0}.")]
    EndpointStatus(u16),
    #[error("Backend transport failed: {0}.")]
    Transport(&'static str),
    #[error("The backend event stream was interrupted.")]
    StreamInterrupted,
    #[error("The backend refused the index event subscription.")]
    IndexRefused,
    #[error(
        "The local managed backend did not become ready. Check the local configuration and data store before retrying in Settings."
    )]
    ManagedStartup,
    #[error("The backend did not return a valid native v5 response.")]
    Protocol,
    #[error("The backend connection was cancelled.")]
    Cancelled,
    #[error("Could not confirm that the native backend connection closed.")]
    Close,
    #[error("The registered managed service is incompatible. It was left running.")]
    Incompatible,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientEvent {
    Connected {
        connection_epoch: String,
        source_epoch: String,
    },
    Event(String),
    Resync,
    IndexResync,
    SessionResync(String),
    SessionEnded(String),
}

#[derive(Debug, PartialEq, Eq)]
pub struct AttachmentAsset {
    pub mime: String,
    pub bytes: Vec<u8>,
}

pub trait Client: Send + Sync {
    fn has_matching_contract(&self) -> bool {
        false
    }

    fn origin(&self) -> Option<&Url> {
        None
    }

    fn project_source(&self) -> Option<(&Url, &str)> {
        None
    }

    fn snapshot_head_source(&self) -> Option<(&Url, &str)> {
        None
    }

    fn snapshot_source(&self) -> Option<(&Url, &str)> {
        self.snapshot_head_source()
    }

    #[cfg(target_os = "macos")]
    fn start_voice(
        &self,
        _session: &str,
        _selection: &crate::voice::Selection,
    ) -> Result<Box<dyn crate::voice::Conversation>, String> {
        Err("Voice is unavailable for this connection.".into())
    }

    #[cfg(target_os = "macos")]
    fn live_cloud(
        &self,
        _session: &str,
        _selection: &crate::voice::Selection,
    ) -> Option<ycoding_client::voice_device::LiveCloud> {
        None
    }

    #[cfg(target_os = "macos")]
    fn preview_voice(
        &self,
        _session: &str,
        _selection: &crate::voice::Selection,
    ) -> Result<ycoding_client::voice_device::Audition, String> {
        Err("Voice is unavailable for this connection.".into())
    }

    #[cfg(target_os = "macos")]
    fn preview_voice_sessionless(
        &self,
        _selection: &crate::voice::Selection,
    ) -> Result<ycoding_client::voice_device::Audition, String> {
        Err("Voice is unavailable for this connection.".into())
    }

    fn read_attachment<'a>(
        &'a self,
        session: &'a str,
        digest: &'a str,
        cancellation: Cancellation,
    ) -> ClientFuture<'a, Result<AttachmentAsset, ClientError>>;
    fn request(
        &self,
        request: v5::Request,
        cancellation: Cancellation,
    ) -> ClientFuture<'_, Result<v5::Result, ClientError>>;

    fn transcript_events<'a>(
        &'a self,
        _: &'a str,
        _: Cancellation,
    ) -> ClientFuture<'a, Result<Vec<serde_json::Value>, ClientError>> {
        Box::pin(async { Err(ClientError::Unavailable) })
    }

    /// The rows at the end of the log, shown while the whole history is still being read.
    fn transcript_newest<'a>(
        &'a self,
        _: &'a str,
        _: Cancellation,
    ) -> ClientFuture<'a, Result<Vec<serde_json::Value>, ClientError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn transcript_since<'a>(
        &'a self,
        _: &'a str,
        _: u64,
        _: Cancellation,
    ) -> ClientFuture<'a, Result<Vec<serde_json::Value>, ClientError>> {
        Box::pin(async { Err(ClientError::Unavailable) })
    }

    fn next_event(
        &self,
        cancellation: Cancellation,
    ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>>;

    fn set_live_sessions(&self, _sessions: Vec<String>) {}

    fn session_coverage(&self, _id: &str) -> Option<u64> {
        Some(0)
    }

    fn close(&self) -> ClientFuture<'_, Result<(), ClientError>>;
}

pub trait ClientFactory: Send + Sync {
    fn acquire<'a>(
        &'a self,
        endpoint: &'a Endpoint,
        cancellation: Cancellation,
    ) -> ClientFuture<'a, Result<Acquisition, ClientError>>;

    fn discover_managed<'a>(
        &'a self,
        runtime: &'a VerifiedRuntime,
        cancellation: Cancellation,
    ) -> ClientFuture<'a, Result<ManagedRegistration, ClientError>>;

    fn ensure_managed<'a>(
        &'a self,
        runtime: &'a VerifiedRuntime,
        registration: &'a Path,
        cancellation: Cancellation,
    ) -> ClientFuture<'a, Result<(), ClientError>>;
}

#[derive(Default)]
pub struct NativeClientFactory;

impl NativeClientFactory {
    pub fn new() -> Self {
        Self
    }
}

impl ClientFactory for NativeClientFactory {
    fn acquire<'a>(
        &'a self,
        endpoint: &'a Endpoint,
        cancellation: Cancellation,
    ) -> ClientFuture<'a, Result<Acquisition, ClientError>> {
        Box::pin(async move {
            let target = match endpoint {
                Endpoint::Explicit { origin, password } => {
                    SharedEndpoint::explicit(origin.as_str(), password.clone())
                        .map_err(|_| ClientError::Protocol)?
                }
                Endpoint::Private {
                    origin,
                    password,
                    pid,
                    version,
                } => SharedEndpoint::private(origin.as_str(), password.clone(), *pid, version)
                    .map_err(|_| ClientError::Protocol)?,
                Endpoint::Managed { registration } => {
                    let registration = registration.clone();
                    crate::runtime::spawn_blocking(move || {
                        SharedEndpoint::registered(&registration)
                    })
                    .await
                    .map_err(|_| ClientError::Unavailable)?
                    .map_err(managed_registration_error)?
                }
            };
            let client = loop {
                if cancellation.is_cancelled() {
                    return Err(ClientError::Cancelled);
                }
                let connect_target = target.clone();
                let dial = cancellation.clone();
                let connecting = async move {
                    SharedClient::connect_with_dial_cancel(connect_target, dial.cancelled()).await
                };
                #[cfg(test)]
                let connecting = native_events::gate_registration_check(connecting);
                let result = compio::runtime::spawn(connecting)
                    .await
                    .map_err(|_| ClientError::Close)?;
                match result {
                    Ok(client) if cancellation.is_cancelled() => {
                        client.shutdown().await.map_err(|_| ClientError::Close)?;
                        return Err(ClientError::Cancelled);
                    }
                    Ok(client) => break client,
                    Err(SharedError::Unsent) if cancellation.is_cancelled() => {
                        return Err(ClientError::Cancelled);
                    }
                    Err(SharedError::EndpointStatus(503))
                        if matches!(endpoint, Endpoint::Managed { .. }) =>
                    {
                        wait_for_managed_start(&cancellation).await?;
                    }
                    Err(SharedError::EndpointStatus(500))
                        if matches!(endpoint, Endpoint::Managed { .. }) =>
                    {
                        return Err(ClientError::ManagedStartup);
                    }
                    Err(error) => return Err(connect_error(error)),
                }
            };
            let health = Health {
                version: client.version().to_owned(),
                pid: client.pid(),
                source_epoch: client.source_epoch().to_owned(),
            };
            Ok(Acquisition {
                health,
                client: Arc::new(NativeClient::new(client, cancellation)),
            })
        })
    }

    fn discover_managed<'a>(
        &'a self,
        runtime: &'a VerifiedRuntime,
        cancellation: Cancellation,
    ) -> ClientFuture<'a, Result<ManagedRegistration, ClientError>> {
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(ClientError::Cancelled);
            }
            let mut probe = runtime.command();
            let bytes = compio::runtime::spawn(async move {
                use compio::{buf::BufResult, io::AsyncReadExt as _};
                let mut child = probe
                    .arg("--paths")
                    .stdout(Stdio::piped())
                    .unwrap()
                    .spawn()
                    .map_err(|_| ClientError::Unavailable)?;
                let mut guard = crate::runtime::KillOnDrop::new(child.id());
                let stdout = child.stdout.take().ok_or(ClientError::Unavailable)?;
                let BufResult(res, bytes) =
                    stdout.take(PATHS_BYTES + 1).read_to_end(Vec::new()).await;
                res.map_err(|_| ClientError::Unavailable)?;
                let status = child.wait().await;
                guard.disarm();
                if bytes.len() as u64 > PATHS_BYTES || !status.is_ok_and(|status| status.success())
                {
                    return Err(ClientError::Unavailable);
                }
                Ok(bytes)
            })
            .await
            .map_err(|_| ClientError::Unavailable)??;
            let path = registration_path(&bytes)?;
            let present = registration_present(&path).await?;
            Ok(ManagedRegistration { path, present })
        })
    }

    fn ensure_managed<'a>(
        &'a self,
        runtime: &'a VerifiedRuntime,
        registration: &'a Path,
        cancellation: Cancellation,
    ) -> ClientFuture<'a, Result<(), ClientError>> {
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(ClientError::Cancelled);
            }
            let stale = registration_snapshot(registration).await?;
            if let Some(bytes) = &stale {
                let path = registration.to_owned();
                crate::runtime::spawn_blocking(move || SharedEndpoint::registered(&path))
                    .await
                    .map_err(|_| ClientError::Unavailable)?
                    .map_err(managed_registration_error)?;
                let address = registration_address(bytes)?;
                let mut cancelled = std::pin::pin!(cancellation.cancelled().fuse());
                let mut probe = std::pin::pin!(
                    crate::runtime::timeout(
                        MANAGED_PROBE_TIMEOUT,
                        compio::runtime::spawn(async move {
                            compio::net::TcpStream::connect(address).await
                        }),
                    )
                    .fuse()
                );
                futures_util::select_biased! {
                    _ = cancelled => return Err(ClientError::Cancelled),
                    result = probe => match result {
                        Ok(Ok(Ok(_))) => return Ok(()),
                        Ok(Ok(Err(error))) if error.kind() == ErrorKind::ConnectionRefused => {}
                        Ok(Ok(Err(_))) | Ok(Err(_)) | Err(_) => return Err(ClientError::Unavailable),
                    }
                }
            }
            let current = registration_snapshot(registration).await?;
            if current != stale {
                if current.is_some() {
                    return Ok(());
                }
                return Err(ClientError::Unavailable);
            }
            if cancellation.is_cancelled() {
                return Err(ClientError::Cancelled);
            }
            let mut command = runtime.std_command();
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt as _;
                command.process_group(0);
            }
            let mut child = command
                .args(["serve", "--service"])
                .stdout(Stdio::null())
                .spawn()
                .map_err(|_| ClientError::Unavailable)?;
            loop {
                let status = child.try_wait().map_err(|_| ClientError::Unavailable)?;
                let current = registration_snapshot(registration).await?;
                if let Some(bytes) = &current
                    && Some(bytes) != stale.as_ref()
                {
                    return Ok(());
                }
                if let Some(status) = status {
                    if status.success() && current.is_some() {
                        return Ok(());
                    }
                    return Err(if status.success() {
                        ClientError::Unavailable
                    } else {
                        ClientError::ManagedStartup
                    });
                }
                wait_for_managed_start(&cancellation).await?;
            }
        })
    }
}

fn managed_registration_error(error: SharedError) -> ClientError {
    match error {
        SharedError::RegistrationIo(ErrorKind::NotFound) => ClientError::Unavailable,
        _ => ClientError::Incompatible,
    }
}

fn registration_address(bytes: &[u8]) -> Result<SocketAddr, ClientError> {
    #[derive(Deserialize)]
    struct RegisteredOrigin {
        url: String,
    }
    let record: RegisteredOrigin =
        serde_json::from_slice(bytes).map_err(|_| ClientError::Incompatible)?;
    let origin = Url::parse(&record.url).map_err(|_| ClientError::Incompatible)?;
    let ip = match origin.host() {
        Some(Host::Ipv4(ip)) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        Some(Host::Ipv6(ip)) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        Some(Host::Ipv4(ip)) if ip.is_loopback() => IpAddr::V4(ip),
        Some(Host::Ipv6(ip)) if ip.is_loopback() => IpAddr::V6(ip),
        _ => return Err(ClientError::Incompatible),
    };
    let port = origin
        .port_or_known_default()
        .filter(|port| *port != 0 && origin.scheme() == "http")
        .ok_or(ClientError::Incompatible)?;
    Ok(SocketAddr::new(ip, port))
}

async fn registration_snapshot(path: &Path) -> Result<Option<Vec<u8>>, ClientError> {
    if !registration_present(path).await? {
        return Ok(None);
    }
    let path = path.to_path_buf();
    compio::runtime::spawn(async move {
        use compio::{buf::BufResult, io::AsyncReadExt as _};
        let mut options = compio::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
        let file = match options.open(&path).await {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(ClientError::Incompatible),
        };
        if !file
            .metadata()
            .await
            .is_ok_and(|metadata| metadata.is_file())
        {
            return Err(ClientError::Incompatible);
        }
        let BufResult(res, bytes) = std::io::Cursor::new(file)
            .take(PATHS_BYTES + 1)
            .read_to_end(Vec::new())
            .await;
        res.map_err(|_| ClientError::Incompatible)?;
        if bytes.len() as u64 > PATHS_BYTES {
            return Err(ClientError::Incompatible);
        }
        Ok(Some(bytes))
    })
    .await
    .map_err(|_| ClientError::Incompatible)?
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuntimePaths {
    state: PathBuf,
    service_filename: PathBuf,
}

fn registration_path(bytes: &[u8]) -> Result<PathBuf, ClientError> {
    let paths: RuntimePaths = serde_json::from_slice(bytes).map_err(|_| ClientError::Protocol)?;
    let mut filename = paths.service_filename.components();
    let Some(Component::Normal(name)) = filename.next() else {
        return Err(ClientError::Protocol);
    };
    if !paths.state.is_absolute()
        || filename.next().is_some()
        || paths.service_filename.as_os_str() != name
    {
        return Err(ClientError::Protocol);
    }
    Ok(paths.state.join(name))
}

async fn registration_present(path: &Path) -> Result<bool, ClientError> {
    let path = path.to_path_buf();
    compio::runtime::spawn(async move {
        match compio::fs::symlink_metadata(&path).await {
            Ok(metadata) if metadata.is_file() => Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            _ => Err(ClientError::Incompatible),
        }
    })
    .await
    .map_err(|_| ClientError::Incompatible)?
}

async fn wait_for_managed_start(cancellation: &Cancellation) -> Result<(), ClientError> {
    let mut cancelled = std::pin::pin!(cancellation.cancelled().fuse());
    let mut delay = std::pin::pin!(crate::runtime::sleep(MANAGED_POLL).fuse());
    futures_util::select_biased! {
        _ = cancelled => Err(ClientError::Cancelled),
        _ = delay => Ok(()),
    }
}

fn connect_error(error: SharedError) -> ClientError {
    match error {
        SharedError::Authentication => ClientError::Authentication,
        SharedError::EndpointStatus(code) => ClientError::EndpointStatus(code),
        SharedError::Transport(reason @ "health connection refused") => {
            ClientError::Refused(reason)
        }
        SharedError::RegistrationIo(ErrorKind::NotFound)
        | SharedError::Unsent
        | SharedError::Unknown => ClientError::Unavailable,
        SharedError::Transport(reason) => ClientError::Transport(reason),
        SharedError::StreamInterrupted => ClientError::StreamInterrupted,
        SharedError::InvalidEndpoint
        | SharedError::InvalidHealth
        | SharedError::Redirect
        | SharedError::Protocol(_)
        | SharedError::UnknownOperation(_)
        | SharedError::WrongMethod { .. }
        | SharedError::Domain(_)
        | SharedError::RequestRejected(_)
        | SharedError::Server { .. }
        | SharedError::ResyncRequired(_) => ClientError::Protocol,
        SharedError::IdentityMismatch
        | SharedError::InvalidRegistration
        | SharedError::RegistrationIo(_) => ClientError::Incompatible,
    }
}

enum IndexState {
    Live {
        stream: Box<Subscription>,
        consecutive_resyncs: u32,
    },
    Backoff {
        until: Instant,
        attempt: u32,
    },
}

enum SessionState {
    Live {
        stream: Box<Subscription>,
        consecutive_resyncs: u32,
    },
    Backoff {
        until: Instant,
        attempt: u32,
    },
}

struct ActiveEvents {
    index: IndexState,
    sessions: BTreeMap<String, SessionState>,
    stopped: BTreeSet<String>,
    desired: watch::Receiver<BTreeSet<String>>,
    identity: ClientEvent,
    pending: VecDeque<ClientEvent>,
    poll_cursor: usize,
}

enum Events {
    New,
    Active(Box<ActiveEvents>),
    Ended,
}

enum IndexPoll {
    Item(Result<Option<Domain>, SharedError>),
    RetryDue,
}

enum SessionPoll {
    Item(Result<Option<Domain>, SharedError>),
    RetryDue,
}

type SessionFuture<'a> = Pin<Box<dyn Future<Output = SessionPoll> + Send + 'a>>;

struct NativeClient {
    client: SharedClient,
    lifetime: Cancellation,
    desired_sessions: watch::Sender<BTreeSet<String>>,
    coverage: std::sync::Mutex<SessionCoverage>,
    events: Mutex<Events>,
}

#[derive(Default)]
struct SessionCoverage {
    serial: u64,
    sessions: BTreeMap<String, Option<u64>>,
}

impl NativeClient {
    fn new(client: SharedClient, lifetime: Cancellation) -> Self {
        let (desired_sessions, _) = watch::channel(BTreeSet::new());
        Self {
            client,
            lifetime,
            desired_sessions,
            coverage: std::sync::Mutex::default(),
            events: Mutex::new(Events::New),
        }
    }

    fn mark_coverage(&self, id: &str, covered: bool) -> bool {
        let mut coverage = self
            .coverage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(current) = coverage.sessions.get(id) else {
            return false;
        };
        if current.is_some() == covered {
            return false;
        }
        coverage.serial = coverage.serial.wrapping_add(1);
        let serial = coverage.serial;
        coverage
            .sessions
            .insert(id.to_owned(), covered.then_some(serial));
        true
    }

    async fn read_event(&self) -> Result<Option<ClientEvent>, ClientError> {
        enum ActiveOutcome {
            Event(Result<Option<ClientEvent>, ClientError>),
            End(Result<Option<ClientEvent>, ClientError>),
        }

        let mut events = self.events.lock().await;
        let outcome = match &mut *events {
            Events::New => {
                *events = Events::Ended;
                let Some((index, identity)) = self.subscribe_index(ClientError::Protocol).await?
                else {
                    return Ok(None);
                };
                let mut desired = self.desired_sessions.subscribe();
                let mut sessions = BTreeMap::new();
                let mut stopped = BTreeSet::new();
                let mut pending = VecDeque::new();
                if self.client.supports_tracks() {
                    let wanted = desired.borrow_and_update().clone();
                    self.reconcile_sessions(&wanted, &mut sessions, &mut stopped, &mut pending)
                        .await?;
                }
                *events = Events::Active(Box::new(ActiveEvents {
                    index: IndexState::Live {
                        stream: Box::new(index),
                        consecutive_resyncs: 0,
                    },
                    sessions,
                    stopped,
                    desired,
                    identity: identity.clone(),
                    pending,
                    poll_cursor: 0,
                }));
                return Ok(Some(identity));
            }
            Events::Active(active) => {
                let ActiveEvents {
                    index,
                    sessions,
                    stopped,
                    desired,
                    identity,
                    pending,
                    poll_cursor,
                } = &mut **active;
                let tracks = self.client.supports_tracks();
                loop {
                    if let Some(event) = pending.pop_front() {
                        break ActiveOutcome::Event(Ok(Some(event)));
                    }
                    if tracks && desired.has_changed().unwrap_or(false) {
                        let wanted = desired.borrow_and_update().clone();
                        if let Err(error) = self
                            .reconcile_sessions(&wanted, sessions, stopped, pending)
                            .await
                        {
                            break ActiveOutcome::End(Err(error));
                        }
                        if let Some(event) = pending.pop_front() {
                            break ActiveOutcome::Event(Ok(Some(event)));
                        }
                    }
                    enum Ready {
                        Desired(Result<(), see::error::RecvError>),
                        Index(IndexPoll),
                        Session(String, SessionPoll),
                    }
                    let start = *poll_cursor;
                    let next = {
                        let mut desired_fut = std::pin::pin!(
                            async {
                                if tracks {
                                    desired.changed().await
                                } else {
                                    std::future::pending().await
                                }
                            }
                            .fuse()
                        );
                        let mut index_fut = std::pin::pin!(next_index_event(index).fuse());
                        let mut session_fut =
                            std::pin::pin!(next_session_event(sessions, start).fuse());
                        futures_util::select_biased! {
                            changed = desired_fut => Ready::Desired(changed),
                            item = index_fut => Ready::Index(item),
                            (session_id, item) = session_fut => {
                                *poll_cursor = poll_cursor.wrapping_add(1);
                                Ready::Session(session_id, item)
                            }
                        }
                    };
                    match next {
                        Ready::Desired(Ok(())) => {
                            let wanted = desired.borrow_and_update().clone();
                            if let Err(error) = self
                                .reconcile_sessions(&wanted, sessions, stopped, pending)
                                .await
                            {
                                break ActiveOutcome::End(Err(error));
                            }
                        }
                        Ready::Desired(Err(_)) => break ActiveOutcome::End(Ok(None)),
                        Ready::Index(IndexPoll::Item(Ok(Some(event)))) => {
                            if let IndexState::Live {
                                consecutive_resyncs,
                                ..
                            } = index
                            {
                                *consecutive_resyncs = 0;
                            }
                            let event = match ycoding_client::to_json(event) {
                                Ok(event) => event,
                                Err(_) => break ActiveOutcome::Event(Err(ClientError::Protocol)),
                            };
                            if tracks && let Some(restored) = restored_session(&event) {
                                let wanted = desired.borrow_and_update().clone();
                                if wanted.contains(restored) {
                                    sessions.remove(restored);
                                    stopped.remove(restored);
                                    self.mark_coverage(restored, false);
                                }
                                if let Err(error) = self
                                    .reconcile_sessions(&wanted, sessions, stopped, pending)
                                    .await
                                {
                                    break ActiveOutcome::End(Err(error));
                                }
                            }
                            break ActiveOutcome::Event(Ok(Some(ClientEvent::Event(
                                ycoding_schema::stringify_json(&event),
                            ))));
                        }
                        Ready::Index(IndexPoll::Item(Ok(None))) => {
                            break ActiveOutcome::End(Ok(None));
                        }
                        Ready::Index(IndexPoll::Item(item)) if is_track_resync(&item) => {
                            let consecutive = match index {
                                IndexState::Live {
                                    consecutive_resyncs,
                                    ..
                                } => *consecutive_resyncs,
                                IndexState::Backoff { attempt, .. } => *attempt,
                            };
                            let next_attempt = consecutive.saturating_add(1);
                            if consecutive == 0 {
                                let established = identity.clone();
                                match self.subscribe_index(ClientError::Unavailable).await {
                                    Ok(Some((stream, new_identity))) => {
                                        if !tracks && new_identity != established {
                                            break ActiveOutcome::End(Err(
                                                ClientError::Unavailable,
                                            ));
                                        }
                                        *index = IndexState::Live {
                                            stream: Box::new(stream),
                                            consecutive_resyncs: next_attempt,
                                        };
                                        *identity = new_identity;
                                        if tracks {
                                            stopped.clear();
                                            let wanted = desired.borrow_and_update().clone();
                                            if let Err(error) = self
                                                .reconcile_sessions(
                                                    &wanted, sessions, stopped, pending,
                                                )
                                                .await
                                            {
                                                break ActiveOutcome::End(Err(error));
                                            }
                                        }
                                        break ActiveOutcome::Event(Ok(Some(if tracks {
                                            ClientEvent::IndexResync
                                        } else {
                                            ClientEvent::Resync
                                        })));
                                    }
                                    Ok(None) => break ActiveOutcome::End(Ok(None)),
                                    Err(ClientError::StreamInterrupted) => {
                                        *index = IndexState::Backoff {
                                            until: Instant::now()
                                                + resubscribe_backoff(next_attempt),
                                            attempt: next_attempt,
                                        };
                                    }
                                    Err(error) => break ActiveOutcome::End(Err(error)),
                                }
                            } else {
                                *index = IndexState::Backoff {
                                    until: Instant::now() + resubscribe_backoff(consecutive),
                                    attempt: next_attempt,
                                };
                            }
                        }
                        Ready::Index(IndexPoll::RetryDue) => {
                            let attempt = match index {
                                IndexState::Backoff { attempt, .. } => *attempt,
                                IndexState::Live { .. } => 1,
                            };
                            let established = identity.clone();
                            match self.subscribe_index(ClientError::Unavailable).await {
                                Ok(Some((stream, new_identity))) => {
                                    if !tracks && new_identity != established {
                                        break ActiveOutcome::End(Err(ClientError::Unavailable));
                                    }
                                    *index = IndexState::Live {
                                        stream: Box::new(stream),
                                        consecutive_resyncs: attempt,
                                    };
                                    *identity = new_identity;
                                    if tracks {
                                        stopped.clear();
                                        let wanted = desired.borrow_and_update().clone();
                                        if let Err(error) = self
                                            .reconcile_sessions(&wanted, sessions, stopped, pending)
                                            .await
                                        {
                                            break ActiveOutcome::End(Err(error));
                                        }
                                    }
                                    break ActiveOutcome::Event(Ok(Some(if tracks {
                                        ClientEvent::IndexResync
                                    } else {
                                        ClientEvent::Resync
                                    })));
                                }
                                Ok(None) => break ActiveOutcome::End(Ok(None)),
                                Err(ClientError::StreamInterrupted) => {
                                    *index = IndexState::Backoff {
                                        until: Instant::now() + resubscribe_backoff(attempt),
                                        attempt: attempt.saturating_add(1),
                                    };
                                }
                                Err(error) => break ActiveOutcome::End(Err(error)),
                            }
                        }
                        Ready::Index(IndexPoll::Item(Err(error))) if error.track_terminal() => {
                            break ActiveOutcome::End(Err(ClientError::IndexRefused));
                        }
                        Ready::Index(IndexPoll::Item(_)) => {
                            break ActiveOutcome::End(Err(ClientError::Unavailable));
                        }
                        Ready::Session(session_id, SessionPoll::Item(Ok(Some(event)))) => {
                            if let Some(SessionState::Live {
                                consecutive_resyncs,
                                ..
                            }) = sessions.get_mut(&session_id)
                            {
                                *consecutive_resyncs = 0;
                            }
                            break ActiveOutcome::Event(
                                ycoding_client::to_json(event)
                                    .map(|event| {
                                        Some(ClientEvent::Event(ycoding_schema::stringify_json(
                                            &event,
                                        )))
                                    })
                                    .map_err(|_| ClientError::Protocol),
                            );
                        }
                        Ready::Session(session_id, SessionPoll::Item(item))
                            if is_track_terminal(&item) =>
                        {
                            self.mark_coverage(&session_id, false);
                            sessions.remove(&session_id);
                            stopped.insert(session_id.clone());
                            break ActiveOutcome::Event(Ok(Some(ClientEvent::SessionEnded(
                                session_id,
                            ))));
                        }
                        Ready::Session(session_id, SessionPoll::Item(item))
                            if is_track_resync(&item) =>
                        {
                            self.mark_coverage(&session_id, false);
                            let consecutive = match sessions.remove(&session_id) {
                                Some(SessionState::Live {
                                    consecutive_resyncs,
                                    ..
                                }) => consecutive_resyncs,
                                Some(SessionState::Backoff { attempt, .. }) => attempt,
                                None => 0,
                            };
                            if desired.borrow().contains(&session_id) {
                                let next_attempt = consecutive.saturating_add(1);
                                if consecutive == 0 {
                                    match self.client.subscribe_session(session_id.clone()).await {
                                        Ok(stream) => {
                                            self.mark_coverage(&session_id, true);
                                            sessions.insert(
                                                session_id.clone(),
                                                SessionState::Live {
                                                    stream: Box::new(stream),
                                                    consecutive_resyncs: next_attempt,
                                                },
                                            );
                                            break ActiveOutcome::Event(Ok(Some(
                                                ClientEvent::SessionResync(session_id),
                                            )));
                                        }
                                        Err(error) if error.track_terminal() => {
                                            stopped.insert(session_id.clone());
                                            break ActiveOutcome::Event(Ok(Some(
                                                ClientEvent::SessionEnded(session_id),
                                            )));
                                        }
                                        Err(error) if session_subscribe_retryable(&error) => {
                                            sessions.insert(
                                                session_id.clone(),
                                                SessionState::Backoff {
                                                    until: Instant::now()
                                                        + resubscribe_backoff(next_attempt),
                                                    attempt: next_attempt,
                                                },
                                            );
                                        }
                                        Err(_) => {
                                            break ActiveOutcome::End(Err(
                                                ClientError::Unavailable,
                                            ));
                                        }
                                    }
                                } else {
                                    sessions.insert(
                                        session_id,
                                        SessionState::Backoff {
                                            until: Instant::now()
                                                + resubscribe_backoff(consecutive),
                                            attempt: next_attempt,
                                        },
                                    );
                                }
                            }
                        }
                        Ready::Session(session_id, SessionPoll::RetryDue) => {
                            let attempt = match sessions.remove(&session_id) {
                                Some(SessionState::Backoff { attempt, .. }) => attempt,
                                _ => 1,
                            };
                            if desired.borrow().contains(&session_id) {
                                match self.client.subscribe_session(session_id.clone()).await {
                                    Ok(stream) => {
                                        self.mark_coverage(&session_id, true);
                                        sessions.insert(
                                            session_id.clone(),
                                            SessionState::Live {
                                                stream: Box::new(stream),
                                                consecutive_resyncs: attempt,
                                            },
                                        );
                                        break ActiveOutcome::Event(Ok(Some(
                                            ClientEvent::SessionResync(session_id),
                                        )));
                                    }
                                    Err(error) if error.track_terminal() => {
                                        stopped.insert(session_id.clone());
                                        break ActiveOutcome::Event(Ok(Some(
                                            ClientEvent::SessionEnded(session_id),
                                        )));
                                    }
                                    Err(error) if session_subscribe_retryable(&error) => {
                                        let next_attempt = attempt.saturating_add(1);
                                        sessions.insert(
                                            session_id,
                                            SessionState::Backoff {
                                                until: Instant::now()
                                                    + resubscribe_backoff(next_attempt),
                                                attempt: next_attempt,
                                            },
                                        );
                                    }
                                    Err(_) => {
                                        break ActiveOutcome::End(Err(ClientError::Unavailable));
                                    }
                                }
                            }
                        }
                        Ready::Session(_, SessionPoll::Item(_)) => {
                            break ActiveOutcome::End(Err(ClientError::Unavailable));
                        }
                    }
                }
            }
            Events::Ended => return Ok(None),
        };
        match outcome {
            ActiveOutcome::Event(result) => result,
            ActiveOutcome::End(result) => {
                self.coverage
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .sessions
                    .clear();
                *events = Events::Ended;
                result
            }
        }
    }

    async fn subscribe_index(
        &self,
        failure: ClientError,
    ) -> Result<Option<(Subscription, ClientEvent)>, ClientError> {
        let mut stream = self
            .client
            .subscribe_index()
            .await
            .map_err(|error| index_error(&error, failure))?;
        if self.client.supports_tracks() {
            return Ok(Some((
                stream,
                ClientEvent::Connected {
                    connection_epoch: "tracks".into(),
                    source_epoch: self.client.source_epoch().to_owned(),
                },
            )));
        }
        let Some(first) = stream
            .next()
            .await
            .map_err(|error| index_error(&error, failure))?
        else {
            return Ok(None);
        };
        Ok(Some((stream, connected(&first)?)))
    }

    async fn reconcile_sessions(
        &self,
        wanted: &BTreeSet<String>,
        sessions: &mut BTreeMap<String, SessionState>,
        stopped: &mut BTreeSet<String>,
        pending: &mut VecDeque<ClientEvent>,
    ) -> Result<(), ClientError> {
        sessions.retain(|id, _| wanted.contains(id));
        stopped.retain(|id| wanted.contains(id));
        for id in wanted {
            if matches!(sessions.get(id), Some(SessionState::Live { .. }))
                && self.mark_coverage(id, true)
            {
                pending.push_back(ClientEvent::SessionResync(id.clone()));
            }
            if sessions.contains_key(id) || stopped.contains(id) {
                continue;
            }
            match self.client.subscribe_session(id.clone()).await {
                Ok(stream) => {
                    if self.mark_coverage(id, true) {
                        pending.push_back(ClientEvent::SessionResync(id.clone()));
                    }
                    sessions.insert(
                        id.clone(),
                        SessionState::Live {
                            stream: Box::new(stream),
                            consecutive_resyncs: 0,
                        },
                    );
                }
                Err(error) if error.track_terminal() => {
                    stopped.insert(id.clone());
                    pending.push_back(ClientEvent::SessionEnded(id.clone()));
                }
                Err(error) if session_subscribe_retryable(&error) => {
                    sessions.insert(
                        id.clone(),
                        SessionState::Backoff {
                            until: Instant::now() + resubscribe_backoff(1),
                            attempt: 1,
                        },
                    );
                }
                Err(_) => return Err(ClientError::Unavailable),
            }
        }
        Ok(())
    }
}

fn restored_session(event: &ycoding_schema::JsonValue) -> Option<&str> {
    let ycoding_schema::JsonValue::Object(fields) = event else {
        return None;
    };
    let text = |name: &str| match fields.get(&ycoding_schema::LosslessString::from(name)) {
        Some(ycoding_schema::JsonValue::String(value)) => value.as_str(),
        _ => None,
    };
    (text("event_type") == Some("session.unarchived.2"))
        .then(|| text("session_id"))
        .flatten()
}

fn index_error(error: &SharedError, fallback: ClientError) -> ClientError {
    if error.track_terminal() {
        ClientError::IndexRefused
    } else if session_subscribe_retryable(error) {
        ClientError::StreamInterrupted
    } else if matches!(
        error,
        SharedError::Unsent | SharedError::StreamInterrupted | SharedError::Unknown
    ) {
        ClientError::Unavailable
    } else {
        fallback
    }
}

async fn next_index_event(index: &mut IndexState) -> IndexPoll {
    match index {
        IndexState::Live { stream, .. } => IndexPoll::Item(stream.next().await),
        IndexState::Backoff { until, .. } => {
            let remaining = until.saturating_duration_since(Instant::now());
            if !remaining.is_zero() {
                crate::runtime::sleep(remaining).await;
            }
            IndexPoll::RetryDue
        }
    }
}

/// A failure confined to one Session track. The track resubscribes with backoff and
/// the shared event stream, its index track and sibling Session tracks keep running.
fn session_subscribe_retryable(error: &SharedError) -> bool {
    match error {
        SharedError::ResyncRequired(_) => !error.source_changed() && !error.track_terminal(),
        SharedError::RequestRejected(ycoding_protocol::connection::ProtocolError::Limit) => true,
        SharedError::Transport(reason) => {
            matches!(
                *reason,
                "MoQ track subscribe timed out" | "MoQ track subscribe failed"
            )
        }
        _ => false,
    }
}

fn is_track_terminal(result: &Result<Option<Domain>, SharedError>) -> bool {
    match result {
        Ok(None) => true,
        Err(error) => error.track_terminal(),
        _ => false,
    }
}

fn is_track_resync(result: &Result<Option<Domain>, SharedError>) -> bool {
    match result {
        Err(error @ SharedError::ResyncRequired(_)) => {
            !error.source_changed() && !error.track_terminal()
        }
        _ => false,
    }
}

async fn next_session_event(
    sessions: &mut BTreeMap<String, SessionState>,
    start: usize,
) -> (String, SessionPoll) {
    if sessions.is_empty() {
        return std::future::pending().await;
    }
    let mut futures: Vec<(String, SessionFuture<'_>)> = sessions
        .iter_mut()
        .map(|(id, state)| {
            let future: SessionFuture<'_> = match state {
                SessionState::Live { stream, .. } => {
                    Box::pin(async move { SessionPoll::Item(stream.next().await) })
                }
                SessionState::Backoff { until, .. } => {
                    let until = *until;
                    Box::pin(async move {
                        let remaining = until.saturating_duration_since(Instant::now());
                        if !remaining.is_zero() {
                            crate::runtime::sleep(remaining).await;
                        }
                        SessionPoll::RetryDue
                    })
                }
            };
            (id.clone(), future)
        })
        .collect();
    let len = futures.len();
    let offset = start % len;
    std::future::poll_fn(move |cx| {
        for step in 0..len {
            let idx = (offset + step) % len;
            let (id, future) = &mut futures[idx];
            if let std::task::Poll::Ready(result) = future.as_mut().poll(cx) {
                return std::task::Poll::Ready((id.clone(), result));
            }
        }
        std::task::Poll::Pending
    })
    .await
}

fn history_rows(history: ycoding_client::recall::History) -> Vec<serde_json::Value> {
    let mut rows = history.rows;
    if history.incomplete {
        rows.push(serde_json::json!({"type":"session.recall.gap"}));
    }
    if history.older_left_out {
        rows.push(serde_json::json!({"type":"session.recall.older_left_out"}));
    }
    if !history.incomplete
        && let Some(seq) = history.watermark
    {
        rows.push(serde_json::json!({"type":"session.recall.read_through","seq":seq}));
    }
    rows
}

impl Client for NativeClient {
    fn has_matching_contract(&self) -> bool {
        self.client.has_matching_contract()
    }

    fn origin(&self) -> Option<&Url> {
        Some(self.client.origin())
    }

    fn project_source(&self) -> Option<(&Url, &str)> {
        Some((self.client.origin(), self.client.source_epoch()))
    }

    fn snapshot_head_source(&self) -> Option<(&Url, &str)> {
        self.snapshot_source()
            .filter(|_| self.has_matching_contract())
    }

    fn snapshot_source(&self) -> Option<(&Url, &str)> {
        Some((self.client.origin(), self.client.source_epoch()))
    }

    #[cfg(target_os = "macos")]
    fn live_cloud(
        &self,
        session: &str,
        selection: &crate::voice::Selection,
    ) -> Option<ycoding_client::voice_device::LiveCloud> {
        Some(ycoding_client::voice_device::LiveCloud {
            client: self.client.clone(),
            session_id: session.to_owned(),
            provider: selection.provider,
            options: selection.options(),
        })
    }

    #[cfg(target_os = "macos")]
    fn start_voice(
        &self,
        session: &str,
        selection: &crate::voice::Selection,
    ) -> Result<Box<dyn crate::voice::Conversation>, String> {
        let conversation = ycoding_client::voice_device::Conversation::start(
            &self.client,
            session,
            selection.provider,
            selection.options(),
        )?;
        Ok(Box::new(conversation))
    }

    #[cfg(target_os = "macos")]
    fn preview_voice(
        &self,
        session: &str,
        selection: &crate::voice::Selection,
    ) -> Result<ycoding_client::voice_device::Audition, String> {
        ycoding_client::voice_device::Audition::start(
            &self.client,
            session,
            selection.provider,
            selection.options(),
        )
    }

    #[cfg(target_os = "macos")]
    fn preview_voice_sessionless(
        &self,
        selection: &crate::voice::Selection,
    ) -> Result<ycoding_client::voice_device::Audition, String> {
        ycoding_client::voice_device::Audition::start_sessionless(
            &self.client,
            selection.provider,
            selection.options(),
        )
    }

    fn transcript_newest<'a>(
        &'a self,
        session: &'a str,
        cancellation: Cancellation,
    ) -> ClientFuture<'a, Result<Vec<serde_json::Value>, ClientError>> {
        Box::pin(async move {
            let mut cancelled = std::pin::pin!(cancellation.cancelled().fuse());
            let mut lifetime = std::pin::pin!(self.lifetime.cancelled().fuse());
            let mut output = std::pin::pin!(
                async {
                    ycoding_client::recall::read_newest(&self.client, session, true)
                        .await
                        .map_err(|_| ClientError::Protocol)
                }
                .fuse()
            );
            futures_util::select_biased! {
                _ = cancelled => Err(ClientError::Cancelled),
                _ = lifetime => Err(ClientError::Cancelled),
                output = output => output,
            }
        })
    }

    fn transcript_since<'a>(
        &'a self,
        session: &'a str,
        after: u64,
        cancellation: Cancellation,
    ) -> ClientFuture<'a, Result<Vec<serde_json::Value>, ClientError>> {
        Box::pin(async move {
            let mut cancelled = std::pin::pin!(cancellation.cancelled().fuse());
            let mut lifetime = std::pin::pin!(self.lifetime.cancelled().fuse());
            let mut output = std::pin::pin!(
                async {
                    ycoding_client::recall::read_since(&self.client, session, true, after)
                        .await
                        .map(history_rows)
                        .map_err(|_| ClientError::Protocol)
                }
                .fuse()
            );
            futures_util::select_biased! {
                _ = cancelled => Err(ClientError::Cancelled),
                _ = lifetime => Err(ClientError::Cancelled),
                output = output => output,
            }
        })
    }

    fn transcript_events<'a>(
        &'a self,
        session: &'a str,
        cancellation: Cancellation,
    ) -> ClientFuture<'a, Result<Vec<serde_json::Value>, ClientError>> {
        Box::pin(async move {
            let mut cancelled = std::pin::pin!(cancellation.cancelled().fuse());
            let mut lifetime = std::pin::pin!(self.lifetime.cancelled().fuse());
            let mut output = std::pin::pin!(
                async {
                    ycoding_client::recall::read_history(&self.client, session, true)
                        .await
                        .map(history_rows)
                        .map_err(|_| ClientError::Protocol)
                }
                .fuse()
            );
            futures_util::select_biased! {
                _ = cancelled => Err(ClientError::Cancelled),
                _ = lifetime => Err(ClientError::Cancelled),
                output = output => output,
            }
        })
    }

    fn read_attachment<'a>(
        &'a self,
        session: &'a str,
        digest: &'a str,
        cancellation: Cancellation,
    ) -> ClientFuture<'a, Result<AttachmentAsset, ClientError>> {
        Box::pin(async move {
            let payload = Domain::Object(vec![(
                "params".encode_utf16().collect(),
                Domain::Object(vec![
                    (
                        "sessionID".encode_utf16().collect(),
                        Domain::Text(session.encode_utf16().collect()),
                    ),
                    (
                        "digest".encode_utf16().collect(),
                        Domain::Text(digest.encode_utf16().collect()),
                    ),
                ]),
            )]);
            let output = {
                let mut cancelled = std::pin::pin!(cancellation.cancelled().fuse());
                let mut lifetime = std::pin::pin!(self.lifetime.cancelled().fuse());
                let mut call = std::pin::pin!(
                    self.client
                        .call(
                            "session.attachment.read",
                            Scope::Session(session.into()),
                            payload
                        )
                        .fuse()
                );
                futures_util::select_biased! {
                    _ = cancelled => return Err(ClientError::Cancelled),
                    _ = lifetime => return Err(ClientError::Cancelled),
                    output = call => output.map_err(|_| ClientError::Protocol)?,
                }
            };
            attachment_response(output, digest)
        })
    }

    fn request(
        &self,
        request: v5::Request,
        cancellation: Cancellation,
    ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
        Box::pin(async move {
            let operation = OPERATIONS
                .iter()
                .find(|entry| entry.operation_id == request.operation_id)
                .ok_or(ClientError::Protocol)?;
            let body = domain_json::decode(&operation.request_type, &request.payload)
                .map_err(|_| ClientError::Protocol)?;
            let scope = request_scope(request.scope.target.ok_or(ClientError::Protocol)?, &body)?;
            let output = {
                let mut cancelled = std::pin::pin!(cancellation.cancelled().fuse());
                let mut lifetime = std::pin::pin!(self.lifetime.cancelled().fuse());
                let mut call = std::pin::pin!(
                    self.client
                        .call(&operation.diagnostic_name, scope, body)
                        .fuse()
                );
                futures_util::select_biased! {
                    _ = cancelled => return Err(ClientError::Cancelled),
                    _ = lifetime => return Err(ClientError::Cancelled),
                    output = call => output,
                }
            };
            let outcome = workspace_outcome(operation, output)?;
            Ok(v5::Result {
                request_id: request.request_id,
                operation_id: operation.operation_id,
                settlement: operation.settlement,
                outcome: Some(outcome),
            })
        })
    }

    fn next_event(
        &self,
        cancellation: Cancellation,
    ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
        Box::pin(async move {
            let mut cancelled = std::pin::pin!(cancellation.cancelled().fuse());
            let mut lifetime = std::pin::pin!(self.lifetime.cancelled().fuse());
            let mut event = std::pin::pin!(self.read_event().fuse());
            futures_util::select_biased! {
                _ = cancelled => Err(ClientError::Cancelled),
                _ = lifetime => Err(ClientError::Cancelled),
                event = event => event,
            }
        })
    }

    fn set_live_sessions(&self, sessions: Vec<String>) {
        let desired: BTreeSet<String> = sessions.into_iter().filter(|id| !id.is_empty()).collect();
        {
            let mut coverage = self
                .coverage
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            coverage.sessions.retain(|id, _| desired.contains(id));
            for id in &desired {
                coverage.sessions.entry(id.clone()).or_insert(None);
            }
        }
        let _ = self.desired_sessions.send_if_modified(|current| {
            if *current == desired {
                false
            } else {
                *current = desired;
                true
            }
        });
    }

    fn session_coverage(&self, id: &str) -> Option<u64> {
        if !self.client.supports_tracks() {
            return Some(0);
        }
        self.coverage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sessions
            .get(id)
            .copied()
            .flatten()
    }

    fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
        Box::pin(async {
            let result = self.client.shutdown().await.map_err(|_| ClientError::Close);
            *self.events.lock().await = Events::Ended;
            result
        })
    }
}

pub(crate) fn transcript_event_kind(kind: &str) -> bool {
    if kind == "session.recall.recorded.2" {
        return true;
    }
    let kind = kind.strip_suffix(".1").unwrap_or(kind);
    matches!(kind, "session.cue.detected" | "session.recall.recorded")
        || ycoding_client::lifecycle::is_event(kind)
}

pub(crate) const DOTS_ALLOW_ERROR: &str = "ycoding.v5.InvalidRequestError";
pub(crate) const DOTS_ALLOW_ERROR_BYTES: usize = 1024;

fn workspace_outcome(
    operation: &v5::OperationDescriptor,
    output: Result<Domain, SharedError>,
) -> Result<v5::result::Outcome, ClientError> {
    match output {
        Ok(output) => {
            let payload = domain_json::encode(
                &operation.result_type,
                &output,
                limits::BULK_MESSAGE_BYTES as usize,
            )
            .map_err(|_| ClientError::Protocol)?;
            Ok(v5::result::Outcome::Success(v5::TypedPayload {
                type_name: operation.result_type.clone(),
                payload,
            }))
        }
        Err(SharedError::Server { type_name, payload })
            if operation.diagnostic_name == "session.snapshot"
                || (operation.diagnostic_name == "session.get"
                    && type_name == "ycoding.v5.SessionNotFoundError")
                || operation.diagnostic_name.starts_with("meeting.")
                || operation.diagnostic_name == "session.switchAgent"
                || operation.diagnostic_name.starts_with("session.artifact.") =>
        {
            let payload =
                domain_json::encode(&type_name, &payload, limits::BULK_MESSAGE_BYTES as usize)
                    .map_err(|_| ClientError::Protocol)?;
            Ok(v5::result::Outcome::Error(v5::TypedPayload {
                type_name,
                payload,
            }))
        }
        Err(SharedError::Server { type_name, payload })
            if operation.diagnostic_name == "dots.allow" && type_name == DOTS_ALLOW_ERROR =>
        {
            let payload = domain_json::encode(&type_name, &payload, DOTS_ALLOW_ERROR_BYTES)
                .map_err(|_| ClientError::Protocol)?;
            Ok(v5::result::Outcome::Error(v5::TypedPayload {
                type_name,
                payload,
            }))
        }
        Err(error)
            if operation.mutation == v5::MutationClass::Read as i32
                && error.service_unavailable() =>
        {
            let reason = match (operation.diagnostic_name.as_str(), error) {
                ("session.usage" | "session.taskCosts", SharedError::Server { payload, .. }) => {
                    public_usage_unavailable_reason(&payload).unwrap_or(READ_UNAVAILABLE)
                }
                _ => READ_UNAVAILABLE,
            };
            Err(ClientError::ReadUnavailable(reason))
        }
        Err(SharedError::Server { type_name, payload })
            if operation.mutation == v5::MutationClass::Mutation as i32
                && (!["dots.", "integration.", "mcp."]
                    .iter()
                    .any(|family| operation.diagnostic_name.starts_with(family))
                    || operation.diagnostic_name == "dots.thread.respond"
                        && type_name == "ycoding.v5.ConflictError") =>
        {
            let payload =
                domain_json::encode(&type_name, &payload, limits::BULK_MESSAGE_BYTES as usize)
                    .map_err(|_| ClientError::Protocol)?;
            Ok(v5::result::Outcome::Error(v5::TypedPayload {
                type_name,
                payload,
            }))
        }
        Err(_) => Err(ClientError::Protocol),
    }
}

const USAGE_LAG: &str = "The usage consumer is still catching up with the change log.";
pub(crate) const USAGE_PREPARING: [&str; 6] = [
    USAGE_LAG,
    "Usage history is still being added to the change log.",
    "Usage cells for older records are still being built.",
    "This Usage report is queued for preparation.",
    "Usage has not been published yet.",
    "Usage preparation failed and is retrying.",
];

fn public_usage_unavailable_reason(payload: &Domain) -> Option<&'static str> {
    let Domain::Text(units) = field(payload, "message")? else {
        return None;
    };
    if units.len() > 128 {
        return None;
    }
    let message = String::from_utf16(units).ok()?;
    if message
        .strip_prefix("Usage consumer is ")
        .and_then(|rest| rest.strip_suffix(" changes behind the change log"))
        .is_some_and(|count| !count.is_empty() && count.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Some(USAGE_LAG);
    }
    USAGE_PREPARING
        .into_iter()
        .chain([
            "Usage store is unavailable.",
            "Usage read worker unavailable.",
            "Session store unavailable.",
            "Storage budget exceeded.",
        ])
        .find(|public| public.strip_suffix('.') == Some(message.as_str()))
}

fn attachment_response(
    value: Domain,
    expected_digest: &str,
) -> Result<AttachmentAsset, ClientError> {
    let metadata = field(
        field(&value, "metadata").ok_or(ClientError::Protocol)?,
        "data",
    )
    .ok_or(ClientError::Protocol)?;
    let mime = text(field(metadata, "mime").ok_or(ClientError::Protocol)?)?;
    let Domain::Number(length) = field(metadata, "bytes").ok_or(ClientError::Protocol)? else {
        return Err(ClientError::Protocol);
    };
    let Domain::Bytes(bytes) = field(&value, "bytes").ok_or(ClientError::Protocol)? else {
        return Err(ClientError::Protocol);
    };
    if !length.is_finite() || *length != bytes.len() as f64 {
        return Err(ClientError::Protocol);
    }
    let digest: String = ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if digest != expected_digest {
        return Err(ClientError::Protocol);
    }
    Ok(AttachmentAsset {
        mime,
        bytes: bytes.clone(),
    })
}

fn field<'a>(value: &'a Domain, name: &str) -> Option<&'a Domain> {
    let Domain::Object(fields) = value else {
        return None;
    };
    fields
        .iter()
        .find(|(key, _)| key.iter().copied().eq(name.encode_utf16()))
        .map(|(_, value)| value)
}

fn text(value: &Domain) -> Result<String, ClientError> {
    let Domain::Text(units) = value else {
        return Err(ClientError::Protocol);
    };
    String::from_utf16(units).map_err(|_| ClientError::Protocol)
}

fn connected(event: &Domain) -> Result<ClientEvent, ClientError> {
    if !field(event, "type")
        .and_then(|value| text(value).ok())
        .is_some_and(|kind| kind == "server.connected")
        || !matches!(field(event, "data"), Some(Domain::Object(fields)) if fields.is_empty())
    {
        return Err(ClientError::Protocol);
    }
    Ok(ClientEvent::Connected {
        connection_epoch: text(field(event, "id").ok_or(ClientError::Protocol)?)?,
        source_epoch: text(field(event, "sourceEpoch").ok_or(ClientError::Protocol)?)?,
    })
}

fn request_scope(scope: v5::scope::Target, request: &Domain) -> Result<Scope, ClientError> {
    let lossless = |value: &v5::LosslessString| {
        let units = decode_lossless(value, limits::BULK_MESSAGE_BYTES as usize)
            .map_err(|_| ClientError::Protocol)?;
        String::from_utf16(&units).map_err(|_| ClientError::Protocol)
    };
    Ok(match scope {
        v5::scope::Target::Global(_) => Scope::Global,
        v5::scope::Target::Machine(_) => Scope::Machine,
        v5::scope::Target::Location(directory) => {
            let workspace_id = [("query", "workspace"), ("payload", "workspaceID")]
                .into_iter()
                .find_map(|(container, selector)| {
                    field(request, container)
                        .and_then(|value| field(value, "location"))
                        .and_then(|value| field(value, selector))
                })
                .map(text)
                .transpose()?;
            Scope::Location(Location {
                directory: lossless(&directory)?,
                workspace_id,
            })
        }
        v5::scope::Target::Session(session) => Scope::Session(session),
        v5::scope::Target::Form(session) => Scope::Form(session),
        v5::scope::Target::Workspace(workspace) => Scope::Workspace(workspace),
        v5::scope::Target::GlobalForm(location) => Scope::GlobalForm(Location {
            directory: lossless(&location.directory)?,
            workspace_id: location.workspace_id.as_ref().map(lossless).transpose()?,
        }),
    })
}

#[cfg(test)]
#[path = "../tests/native_events_support/mod.rs"]
mod native_events;

#[cfg(test)]
mod tests {
    #[test]
    fn snapshot_refusal_keeps_the_runtime_reason() {
        let operation = OPERATIONS
            .iter()
            .find(|op| op.diagnostic_name == "session.snapshot")
            .unwrap();
        let message = "The runtime could not complete the read in time";
        let payload = Domain::Object(
            [
                ("_tag", "InvalidRequestError"),
                ("kind", "unavailable"),
                ("message", message),
            ]
            .into_iter()
            .map(|(k, v)| {
                (
                    k.encode_utf16().collect(),
                    Domain::Text(v.encode_utf16().collect()),
                )
            })
            .collect(),
        );
        let outcome = workspace_outcome(
            operation,
            Err(SharedError::Server {
                type_name: "ycoding.v5.InvalidRequestError".into(),
                payload,
            }),
        );
        let v5::result::Outcome::Error(error) = outcome.unwrap() else {
            panic!("expected a refusal")
        };
        assert!(
            crate::workspace::snapshot_error(error)
                .to_string()
                .contains(message)
        );
    }

    #[test]
    fn a_session_read_reports_backend_unavailability_without_a_protocol_failure() {
        let descriptor = OPERATIONS
            .iter()
            .find(|op| op.diagnostic_name == "session.get")
            .unwrap();
        let outcome = |kind: &str| {
            workspace_outcome(
                descriptor,
                Err(SharedError::Server {
                    type_name: "ycoding.v5.InvalidRequestError".into(),
                    payload: Domain::Object(vec![(
                        "kind".encode_utf16().collect(),
                        Domain::Text(kind.encode_utf16().collect()),
                    )]),
                }),
            )
        };
        assert!(matches!(
            outcome("unavailable"),
            Err(ClientError::ReadUnavailable(READ_UNAVAILABLE))
        ));
        assert!(matches!(outcome("invalid"), Err(ClientError::Protocol)));
    }

    #[test]
    fn context_usage_reads_keep_distinct_public_causes_without_echoing_backend_text() {
        let refusal = |name, error_type, kind, message: &str| {
            let operation = OPERATIONS
                .iter()
                .find(|op| op.diagnostic_name == name)
                .unwrap();
            workspace_outcome(
                operation,
                Err(SharedError::Server {
                    type_name: format!("ycoding.v5.{error_type}"),
                    payload: Domain::Object(
                        [("_tag", error_type), ("kind", kind), ("message", message)]
                            .into_iter()
                            .filter(|(key, _)| {
                                *key != "kind" || error_type == "InvalidRequestError"
                            })
                            .map(|(key, value)| {
                                (
                                    key.encode_utf16().collect(),
                                    Domain::Text(value.encode_utf16().collect()),
                                )
                            })
                            .collect(),
                    ),
                }),
            )
            .unwrap_err()
            .to_string()
        };
        assert_eq!(
            refusal(
                "session.usage",
                "InvalidRequestError",
                "unavailable",
                "Usage cells for older records are still being built",
            ),
            "Usage cells for older records are still being built."
        );
        assert_eq!(
            refusal(
                "session.taskCosts",
                "ServiceUnavailableError",
                "",
                "Usage has not been published yet",
            ),
            "Usage has not been published yet."
        );
        assert_eq!(
            refusal(
                "session.taskCosts",
                "ServiceUnavailableError",
                "",
                "Usage consumer is 25 changes behind the change log",
            ),
            "The usage consumer is still catching up with the change log."
        );
        for message in [
            "private backend detail",
            "Usage has not been published yet: private backend detail",
            "Usage consumer is private backend detail changes behind the change log",
        ] {
            assert_eq!(
                refusal("session.taskCosts", "ServiceUnavailableError", "", message),
                "The backend is temporarily unable to complete this read."
            );
        }
    }

    #[test]
    fn attachment_response_preserves_bytes_and_checks_metadata() {
        use super::*;
        let response = |size, bytes| {
            Domain::Object(vec![
                (
                    "metadata".encode_utf16().collect(),
                    Domain::Object(vec![(
                        "data".encode_utf16().collect(),
                        Domain::Object(vec![
                            (
                                "mime".encode_utf16().collect(),
                                Domain::Text("application/octet-stream".encode_utf16().collect()),
                            ),
                            ("bytes".encode_utf16().collect(), Domain::Number(size)),
                        ]),
                    )]),
                ),
                ("bytes".encode_utf16().collect(), Domain::Bytes(bytes)),
            ])
        };
        let digest = "f742b965f156c10374bc23aea96e3a8aff8facd6fc079defeaa30219ad86f211";
        let asset = attachment_response(response(3.0, vec![0, 255, 128]), digest).unwrap();
        assert_eq!(asset.mime, "application/octet-stream");
        assert_eq!(asset.bytes, vec![0, 255, 128]);
        assert_eq!(
            attachment_response(response(4.0, vec![0, 255, 128]), digest),
            Err(ClientError::Protocol)
        );
        assert_eq!(
            attachment_response(response(3.0, vec![0, 255, 129]), digest),
            Err(ClientError::Protocol)
        );
        assert_eq!(
            attachment_response(Domain::Null, digest),
            Err(ClientError::Protocol)
        );
    }
    use super::*;

    #[compio::test]
    async fn a_refused_change_reaches_the_app_in_the_runtimes_words_once() {
        const FULL: &str =
            "Not sent: less than 256 MB free on this disk. Free some space, then send again.";
        const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
        const MESSAGE: &str = "msg_12345678-1234-4abc-8def-123456789abc";
        struct Runtime;
        impl Client for Runtime {
            fn read_attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<AttachmentAsset, ClientError>> {
                panic!("unexpected attachment read")
            }

            fn next_event(
                &self,
                _: Cancellation,
            ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
                Box::pin(async { Ok(None) })
            }

            fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }

            fn request(
                &self,
                request: v5::Request,
                _: Cancellation,
            ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
                Box::pin(async move {
                    let operation = OPERATIONS
                        .iter()
                        .find(|op| op.operation_id == request.operation_id)
                        .unwrap();
                    let payload = Domain::Object(
                        [
                            ("_tag", "InvalidRequestError"),
                            ("message", FULL),
                            ("kind", "disk-full"),
                        ]
                        .map(|(key, value)| {
                            (
                                key.encode_utf16().collect(),
                                Domain::Text(value.encode_utf16().collect()),
                            )
                        })
                        .into(),
                    );
                    let outcome = workspace_outcome(
                        operation,
                        Err(SharedError::Server {
                            type_name: "ycoding.v5.InvalidRequestError".into(),
                            payload,
                        }),
                    )?;
                    Ok(v5::Result {
                        request_id: request.request_id,
                        operation_id: operation.operation_id,
                        settlement: operation.settlement,
                        outcome: Some(outcome),
                    })
                })
            }
        }
        let workspace = crate::workspace::Workspace::default();
        workspace.connect(1, Arc::new(Runtime)).unwrap();
        let lease = workspace.lease(Some(1), true).unwrap();
        let scope = || crate::workspace::session_scope(SESSION);
        let params = serde_json::json!({"sessionID":SESSION});
        let refused = workspace
            .mutate(
                &lease,
                "session.prompt",
                scope(),
                serde_json::json!({"params":params,"payload":{"id":MESSAGE,"text":"hi"}}),
            )
            .await
            .unwrap_err();
        assert!(matches!(
            refused,
            crate::workspace::WorkspaceError::Refused(_)
        ));
        assert_eq!(refused.to_string(), FULL);
        for name in ["session.get", "integration.connect.key", "mcp.add"] {
            let operation = OPERATIONS
                .iter()
                .find(|op| op.diagnostic_name == name)
                .unwrap();
            assert!(
                matches!(
                    workspace_outcome(
                        operation,
                        Err(SharedError::Server {
                            type_name: "ycoding.v5.InvalidRequestError".into(),
                            payload: Domain::Object(Vec::new()),
                        }),
                    ),
                    Err(ClientError::Protocol)
                ),
                "{name}"
            );
        }
        let read = workspace
            .read(
                &workspace.lease(Some(1), false).unwrap(),
                "session.get",
                scope(),
                serde_json::json!({"params":params}),
            )
            .await
            .unwrap_err();
        assert_eq!(
            read.to_string(),
            "The runtime sent no result for this request. Check its state before trying again."
        );
    }

    #[test]
    fn dots_allow_adapter_preserves_only_a_bounded_typed_server_failure() {
        let descriptor = |name| {
            OPERATIONS
                .iter()
                .find(|op| op.diagnostic_name == name)
                .unwrap()
        };
        let domain = |message: &str| {
            Domain::Object(
                [
                    ("_tag", "InvalidRequestError"),
                    ("message", message),
                    ("kind", "unavailable"),
                ]
                .map(|(key, value)| {
                    (
                        key.encode_utf16().collect(),
                        Domain::Text(value.encode_utf16().collect()),
                    )
                })
                .into(),
            )
        };
        let error = |message| {
            Err(SharedError::Server {
                type_name: DOTS_ALLOW_ERROR.into(),
                payload: domain(message),
            })
        };
        let allow = descriptor("dots.allow");
        let Ok(v5::result::Outcome::Error(error_payload)) =
            workspace_outcome(allow, error("fixture readiness"))
        else {
            panic!("typed Dots error was dropped by the native adapter");
        };
        assert_eq!(error_payload.type_name, DOTS_ALLOW_ERROR);
        assert_eq!(
            domain_json::decode(&error_payload.type_name, &error_payload.payload).unwrap(),
            domain("fixture readiness")
        );
        let oversized_message = "x".repeat(DOTS_ALLOW_ERROR_BYTES);
        assert!(matches!(
            workspace_outcome(allow, error(&oversized_message)),
            Err(ClientError::Protocol)
        ));
        assert!(matches!(
            workspace_outcome(allow, Err(SharedError::Unknown)),
            Err(ClientError::Protocol)
        ));
        assert!(matches!(
            workspace_outcome(descriptor("dots.set"), error("fixture readiness")),
            Err(ClientError::Protocol)
        ));
    }

    #[cfg(unix)]
    #[compio::test]
    async fn managed_launcher_starts_on_cold_absence_and_stale_refusal_only() {
        use ring::rand::{SecureRandom, SystemRandom};
        use std::{
            fs,
            net::{Ipv4Addr, TcpListener},
            os::unix::fs::PermissionsExt,
        };

        let mut nonce = [0; 16];
        SystemRandom::new().fill(&mut nonce).unwrap();
        let root = std::env::temp_dir().join(format!(
            "ycoding-desktop-launch-{:032x}",
            u128::from_ne_bytes(nonce)
        ));
        fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                fs::remove_dir_all(&self.0).unwrap();
            }
        }
        let _cleanup = Cleanup(root.clone());
        let registration = root.join("service.json");
        let script = root.join("ycoding-runtime");
        let marker = root.join("started");
        fs::write(&script, "#!/bin/sh\n[ \"$1:$2\" = 'serve:--service' ] || exit 2\n: > \"${0%/*}/started\"\nprintf '{}' > \"${0%/*}/replacement\"\nmv \"${0%/*}/replacement\" \"${0%/*}/service.json\"\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let runtime = VerifiedRuntime::fixture_at(script, "1.0.0", "synthetic");
        let factory = NativeClientFactory::new();
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let origin = format!("http://{}", socket.local_addr().unwrap());
        drop(socket);
        for stale_version in [None, Some("1.0.0"), Some("0.9.0")] {
            if let Some(version) = stale_version {
                fs::write(&registration, serde_json::json!({"id":"stale-fixture", "version":version, "pid":101, "url":origin, "password":"synthetic"}).to_string()).unwrap();
            }
            assert_eq!(
                factory
                    .ensure_managed(&runtime, &registration, Cancellation::default())
                    .await,
                Ok(())
            );
            assert!(
                marker.is_file(),
                "service did not start for {stale_version:?}"
            );
            fs::remove_file(&marker).unwrap();
            fs::remove_file(&registration).unwrap();
        }
        let endpoint = Endpoint::Managed {
            registration: registration.clone(),
        };

        use compio::{
            buf::BufResult,
            io::{AsyncRead as _, AsyncWriteExt as _},
        };
        let mismatched = compio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let mismatched_addr = mismatched.local_addr().unwrap();
        let mismatched_reply = compio::runtime::spawn(async move {
            let (mut stream, _) = mismatched.accept().await.unwrap();
            let BufResult(res, _) = stream.read(Vec::with_capacity(1024)).await;
            assert!(res.unwrap() > 0);
            let body = r#"{"healthy":true,"version":"0.9.0","pid":999,"sourceEpoch":"live-fixture","moq":{"port":4433,"certificateSha256":["00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff"]}}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let BufResult(res, _) = stream.write_all(response.into_bytes()).await;
            res.unwrap();
            let _ = mismatched.accept().await;
        });
        let live = serde_json::json!({
            "id": "live-fixture",
            "version": "0.9.0",
            "pid": 101,
            "url": format!("http://{mismatched_addr}"),
            "password": "synthetic"
        })
        .to_string();
        fs::write(&registration, &live).unwrap();
        assert!(matches!(
            factory.acquire(&endpoint, Cancellation::default()).await,
            Err(ClientError::Incompatible)
        ));
        assert_eq!(
            factory
                .ensure_managed(&runtime, &registration, Cancellation::default())
                .await,
            Ok(())
        );
        mismatched_reply.await.unwrap();
        assert_eq!(fs::read_to_string(&registration).unwrap(), live);
        assert!(!marker.exists());

        let failed = compio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = failed.local_addr().unwrap();
        let reply = compio::runtime::spawn(async move {
            let (mut stream, _) = failed.accept().await.unwrap();
            let BufResult(res, _) = stream.read(Vec::with_capacity(1024)).await;
            assert!(res.unwrap() > 0);
            let BufResult(res, _) = stream
                .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            res.unwrap();
        });
        fs::write(&registration, serde_json::json!({"id":"failed-fixture", "version":"0.9.0", "pid":101, "url":format!("http://{address}"), "password":"synthetic"}).to_string()).unwrap();
        let result = factory.acquire(&endpoint, Cancellation::default()).await;
        assert!(matches!(result, Err(ClientError::ManagedStartup)));
        reply.await.unwrap();

        let malformed = serde_json::json!({"url":origin,"password":"synthetic"}).to_string();
        fs::write(&registration, &malformed).unwrap();
        assert_eq!(
            factory
                .ensure_managed(&runtime, &registration, Cancellation::default())
                .await,
            Err(ClientError::Incompatible)
        );
        assert_eq!(fs::read_to_string(registration).unwrap(), malformed);
        assert!(!marker.exists());
    }

    #[test]
    fn lifecycle_adapter_preserves_location_workspace_and_requires_the_negotiated_ack() {
        let domain = |input| ycoding_client::from_json(ycoding_schema::parse_json(input).unwrap());
        for (name, location) in [
            (
                "model.list",
                r#"{"query":{"location":{"directory":"/repo","workspace":"work"}}}"#,
            ),
            (
                "session.create",
                r#"{"payload":{"location":{"directory":"/repo","workspaceID":"work"}}}"#,
            ),
        ] {
            let operation = OPERATIONS
                .iter()
                .find(|operation| operation.diagnostic_name == name)
                .unwrap();
            let payload =
                domain_json::encode(&operation.request_type, &domain(location), 4096).unwrap();
            let body = domain_json::decode(&operation.request_type, &payload).unwrap();
            let target = v5::scope::Target::Location(ycoding_protocol::encode_lossless(
                &"/repo".encode_utf16().collect::<Vec<_>>(),
            ));
            assert_eq!(
                request_scope(target, &body),
                Ok(Scope::Location(Location {
                    directory: "/repo".into(),
                    workspace_id: Some("work".into()),
                }))
            );
        }
        assert_eq!(
            connected(&domain(
                r#"{"type":"server.connected","id":"connection","sourceEpoch":"source","data":{}}"#
            )),
            Ok(ClientEvent::Connected {
                connection_epoch: "connection".into(),
                source_epoch: "source".into(),
            })
        );
        for wrong in [
            r#"{"type":"session.created","id":"connection","sourceEpoch":"source","data":{}}"#,
            r#"{"type":"server.connected","sourceEpoch":"source","data":{}}"#,
        ] {
            assert_eq!(connected(&domain(wrong)), Err(ClientError::Protocol));
        }
    }

    #[test]
    fn lifecycle_managed_paths_and_connect_error_classification() {
        assert_eq!(
            registration_path(
                br#"{"state":"/state","serviceFilename":"service.json","namespace":"local"}"#
            ),
            Ok(PathBuf::from("/state/service.json"))
        );
        for invalid in [
            br#"{"state":"state","serviceFilename":"service.json"}"#.as_slice(),
            br#"{"state":"/state","serviceFilename":"../service.json"}"#,
            br#"{"state":"/state","serviceFilename":"/service.json"}"#,
        ] {
            assert_eq!(registration_path(invalid), Err(ClientError::Protocol));
        }
        assert_eq!(
            connect_error(SharedError::Authentication),
            ClientError::Authentication
        );
        assert_eq!(
            connect_error(SharedError::EndpointStatus(503)),
            ClientError::EndpointStatus(503)
        );
        assert_eq!(
            connect_error(SharedError::StreamInterrupted),
            ClientError::StreamInterrupted
        );
        for reason in [
            "health request timed out",
            "service response interrupted",
            "MoQ session closed (1012 epoch/restart)",
            "MoQ send",
            "protocol owner closed during handshake",
            "MoQ session closed before Ready",
        ] {
            assert_eq!(
                connect_error(SharedError::Transport(reason)),
                ClientError::Transport(reason)
            );
        }
        assert_eq!(
            connect_error(SharedError::Transport("health connection refused")),
            ClientError::Refused("health connection refused")
        );
        assert_eq!(
            ClientError::Refused("health connection refused").to_string(),
            "Could not reach the backend: health connection refused. Check that it is running."
        );
        for unavailable in [
            SharedError::RegistrationIo(ErrorKind::NotFound),
            SharedError::Unsent,
            SharedError::Unknown,
        ] {
            assert_eq!(connect_error(unavailable), ClientError::Unavailable);
        }
        assert_eq!(resubscribe_backoff(1), Duration::from_millis(100));
        assert_eq!(resubscribe_backoff(2), Duration::from_millis(200));
        assert_eq!(resubscribe_backoff(3), Duration::from_millis(400));
        assert_eq!(resubscribe_backoff(6), Duration::from_millis(3200));
        assert_eq!(resubscribe_backoff(7), Duration::from_secs(5));
        assert_eq!(resubscribe_backoff(20), Duration::from_secs(5));
        for protocol in [
            SharedError::InvalidEndpoint,
            SharedError::InvalidHealth,
            SharedError::Redirect,
            SharedError::Protocol(ycoding_protocol::connection::ProtocolError::Malformed),
        ] {
            assert_eq!(connect_error(protocol), ClientError::Protocol);
        }
        for incompatible in [
            SharedError::IdentityMismatch,
            SharedError::InvalidRegistration,
            SharedError::RegistrationIo(ErrorKind::PermissionDenied),
        ] {
            assert_eq!(connect_error(incompatible), ClientError::Incompatible);
        }
    }

    #[cfg(unix)]
    #[compio::test]
    async fn ensure_managed_accepts_zero_exit_when_live_registration_exists() {
        use ring::rand::{SecureRandom, SystemRandom};
        use std::{
            fs,
            net::{Ipv4Addr, TcpListener},
            os::unix::fs::PermissionsExt,
        };

        let mut nonce = [0; 16];
        SystemRandom::new().fill(&mut nonce).unwrap();
        let root = std::env::temp_dir().join(format!(
            "ycoding-desktop-contender-{:032x}",
            u128::from_ne_bytes(nonce)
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
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let origin = format!("http://{}", socket.local_addr().unwrap());
        drop(socket);
        let record = serde_json::json!({
            "id": "incumbent-fixture",
            "version": "1.0.0",
            "pid": 101,
            "url": origin,
            "password": "synthetic"
        })
        .to_string();
        let factory = NativeClientFactory::new();

        let keep_script = root.join("ycoding-runtime-keep");
        fs::write(&keep_script, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&keep_script, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(&registration, &record).unwrap();
        let runtime = VerifiedRuntime::fixture_at(keep_script, "1.0.0", "synthetic");
        assert_eq!(
            factory
                .ensure_managed(&runtime, &registration, Cancellation::default())
                .await,
            Ok(())
        );

        let clear_script = root.join("ycoding-runtime-clear");
        fs::write(
            &clear_script,
            "#!/bin/sh\nrm -f \"${0%/*}/service.json\"\nexit 0\n",
        )
        .unwrap();
        fs::set_permissions(&clear_script, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(&registration, &record).unwrap();
        let runtime = VerifiedRuntime::fixture_at(clear_script, "1.0.0", "synthetic");
        assert_eq!(
            factory
                .ensure_managed(&runtime, &registration, Cancellation::default())
                .await,
            Err(ClientError::Unavailable)
        );

        let fail_script = root.join("ycoding-runtime-fail");
        fs::write(&fail_script, "#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&fail_script, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(&registration, &record).unwrap();
        let runtime = VerifiedRuntime::fixture_at(fail_script, "1.0.0", "synthetic");
        assert_eq!(
            factory
                .ensure_managed(&runtime, &registration, Cancellation::default())
                .await,
            Err(ClientError::ManagedStartup)
        );
    }

    #[compio::test]
    async fn acquire_cancels_promptly_while_peer_stalls() {
        use compio::{buf::BufResult, io::AsyncRead as _};
        let listener = compio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let (accepted_tx, accepted_rx) = futures_channel::oneshot::channel();
        let (release_tx, release_rx) = futures_channel::oneshot::channel::<()>();
        let server = compio::runtime::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = accepted_tx.send(());
            let BufResult(_, _) = stream.read(Vec::with_capacity(256)).await;
            let _ = release_rx.await;
        });
        let factory = NativeClientFactory::new();
        let cancellation = Cancellation::default();
        let endpoint = Endpoint::Explicit {
            origin: Url::parse(&format!("http://{address}/")).unwrap(),
            password: None,
        };
        let cancel_trigger = cancellation.clone();
        let trigger = compio::runtime::spawn(async move {
            accepted_rx.await.unwrap();
            cancel_trigger.cancel();
        });
        let result = crate::runtime::timeout(
            Duration::from_secs(1),
            factory.acquire(&endpoint, cancellation),
        )
        .await;
        let _ = release_tx.send(());
        trigger.await.unwrap();
        server.await.unwrap();
        assert!(matches!(result, Ok(Err(ClientError::Cancelled))));
    }

    #[test]
    fn only_track_local_subscribe_failures_retry_a_single_session_track() {
        let overbound = Err(SharedError::ResyncRequired("event exceeds transfer bound"));
        assert!(is_track_resync(&overbound));
        assert!(!is_track_terminal(&overbound));
        for retryable in [
            SharedError::ResyncRequired("event buffer is full"),
            SharedError::RequestRejected(ycoding_protocol::connection::ProtocolError::Limit),
            SharedError::Transport("MoQ track subscribe timed out"),
            SharedError::Transport("MoQ track subscribe failed"),
        ] {
            assert!(session_subscribe_retryable(&retryable), "{retryable:?}");
        }
        for connection_wide in [
            SharedError::ResyncRequired("event source changed"),
            SharedError::ResyncRequired("track unauthorized"),
            SharedError::Unsent,
            SharedError::StreamInterrupted,
            SharedError::Transport("MoQ send"),
            SharedError::Protocol(ycoding_protocol::connection::ProtocolError::Malformed),
        ] {
            assert!(
                !session_subscribe_retryable(&connection_wide),
                "{connection_wide:?}"
            );
        }
    }

    #[compio::test]
    async fn lifecycle_client_cancellation_wakes_current_subscribers_and_is_sticky() {
        let original = Cancellation::default();
        let other_observer = original.clone();
        let mut current = std::pin::pin!(original.cancelled().fuse());
        let mut ready = std::pin::pin!(std::future::ready(()).fuse());
        futures_util::select_biased! {
            _ = current => panic!("cancelled before cancellation was issued"),
            _ = ready => {},
        }
        other_observer.cancel();
        let mut ready = std::pin::pin!(std::future::ready(()).fuse());
        futures_util::select_biased! {
            _ = current => {},
            _ = ready => panic!("existing waiter missed cancellation"),
        }
        assert!(original.is_cancelled());
        let mut later = std::pin::pin!(original.cancelled().fuse());
        let mut ready = std::pin::pin!(std::future::ready(()).fuse());
        futures_util::select_biased! {
            _ = later => {},
            _ = ready => panic!("later waiter missed cancellation"),
        }
    }

    #[test]
    fn artifact_viewer_client_forwards_typed_server_errors_for_all_artifact_operations() {
        let error_payload = Domain::Object(vec![
            (
                "code".encode_utf16().collect(),
                Domain::Text("forbidden".encode_utf16().collect()),
            ),
            (
                "message".encode_utf16().collect(),
                Domain::Text("Artifact path is not allowed".encode_utf16().collect()),
            ),
        ]);
        for name in [
            "session.artifact.resolve",
            "session.artifact.list",
            "session.artifact.read",
        ] {
            let descriptor = OPERATIONS
                .iter()
                .find(|entry| entry.diagnostic_name == name)
                .unwrap();
            let outcome = workspace_outcome(
                descriptor,
                Err(SharedError::Server {
                    type_name: "ycoding.v5.Connector_Error".into(),
                    payload: error_payload.clone(),
                }),
            )
            .unwrap();
            match outcome {
                v5::result::Outcome::Error(typed) => {
                    assert_eq!(typed.type_name, "ycoding.v5.Connector_Error");
                    let decoded = domain_json::decode(&typed.type_name, &typed.payload).unwrap();
                    let err = crate::artifact::classify_server_error(&typed.type_name, &decoded);
                    assert_eq!(err.kind, crate::artifact::ArtifactErrorKind::Denied);
                }
                other => panic!("expected typed error for {name}, got {other:?}"),
            }
        }
    }
}

#[cfg(test)]
mod history_rows_tests {
    #[test]
    fn a_partial_and_cut_history_carries_both_markers_after_its_rows() {
        let rows = |incomplete, older_left_out| {
            super::history_rows(ycoding_client::recall::History {
                rows: vec![serde_json::json!({"type":"row"})],
                older_left_out,
                incomplete,
                watermark: Some(9),
            })
            .iter()
            .map(|row| row["type"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
        };
        assert_eq!(rows(false, false), ["row", "session.recall.read_through"]);
        assert_eq!(
            rows(true, true),
            ["row", "session.recall.gap", "session.recall.older_left_out"]
        );
    }
}
