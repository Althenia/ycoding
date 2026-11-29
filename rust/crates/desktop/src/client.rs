use std::future::Future;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use tokio::io::AsyncReadExt;
use tokio::sync::{Mutex, watch};
use url::Url;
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
pub type ClientFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Clone)]
pub struct Cancellation(watch::Sender<bool>);

impl Default for Cancellation {
    fn default() -> Self {
        Self(watch::Sender::new(false))
    }
}

impl Cancellation {
    pub fn cancel(&self) {
        self.0.send_replace(true);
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
        version: String,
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
    #[error("The backend did not return a valid native v5 response.")]
    Protocol,
    #[error("The backend connection was cancelled.")]
    Cancelled,
    #[error("Could not confirm that the native backend connection closed.")]
    Close,
    #[error("The registered managed service is incompatible. It was left running.")]
    Incompatible,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ClientEvent {
    Connected {
        connection_epoch: String,
        source_epoch: String,
    },
    Event(String),
    Resync,
}

pub trait Client: Send + Sync {
    fn request(
        &self,
        request: v5::Request,
        cancellation: Cancellation,
    ) -> ClientFuture<'_, Result<v5::Result, ClientError>>;

    fn next_event(
        &self,
        cancellation: Cancellation,
    ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>>;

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
                Endpoint::Managed {
                    registration,
                    version,
                } => {
                    let registration = registration.clone();
                    let version = version.clone();
                    tokio::task::spawn_blocking(move || {
                        SharedEndpoint::managed(&registration, &version)
                    })
                    .await
                    .map_err(|_| ClientError::Unavailable)?
                    .map_err(|_| ClientError::Incompatible)?
                }
            };
            let client = loop {
                if cancellation.is_cancelled() {
                    return Err(ClientError::Cancelled);
                }
                match SharedClient::connect(target.clone()).await {
                    Ok(client) => break client,
                    Err(SharedError::EndpointStatus(503))
                        if matches!(endpoint, Endpoint::Managed { .. }) =>
                    {
                        wait_for_managed_start(&cancellation).await?;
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
                client: Arc::new(NativeClient {
                    client,
                    lifetime: cancellation,
                    events: Mutex::new(Events::New),
                }),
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
            let mut child = probe
                .arg("--paths")
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .map_err(|_| ClientError::Unavailable)?;
            let stdout = child.stdout.take().ok_or(ClientError::Unavailable)?;
            let mut bytes = Vec::new();
            stdout
                .take(PATHS_BYTES + 1)
                .read_to_end(&mut bytes)
                .await
                .map_err(|_| ClientError::Unavailable)?;
            if bytes.len() as u64 > PATHS_BYTES
                || !child.wait().await.is_ok_and(|status| status.success())
            {
                return Err(ClientError::Unavailable);
            }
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
            if registration_present(registration).await? {
                return Ok(());
            }
            if cancellation.is_cancelled() {
                return Err(ClientError::Cancelled);
            }
            let mut command = runtime.command();
            let mut child = command
                .args(["serve", "--service"])
                .stdout(Stdio::null())
                .kill_on_drop(false)
                .spawn()
                .map_err(|_| ClientError::Unavailable)?;
            loop {
                let status = child.try_wait().map_err(|_| ClientError::Unavailable)?;
                if status.is_some_and(|status| !status.success()) {
                    return Err(ClientError::Unavailable);
                }
                if registration_present(registration).await? {
                    return Ok(());
                }
                if status.is_some() {
                    return Err(ClientError::Unavailable);
                }
                wait_for_managed_start(&cancellation).await?;
            }
        })
    }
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
    match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) if metadata.is_file() => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        _ => Err(ClientError::Incompatible),
    }
}

async fn wait_for_managed_start(cancellation: &Cancellation) -> Result<(), ClientError> {
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(ClientError::Cancelled),
        _ = tokio::time::sleep(MANAGED_POLL) => Ok(()),
    }
}

fn connect_error(error: SharedError) -> ClientError {
    match error {
        SharedError::Authentication => ClientError::Authentication,
        SharedError::EndpointStatus(_)
        | SharedError::Transport(
            "health client"
            | "health request"
            | "health response"
            | "WebSocket handshake timeout"
            | "WebSocket handshake"
            | "no Tokio runtime"
            | "could not start the protocol owner",
        ) => ClientError::Unavailable,
        SharedError::InvalidEndpoint | SharedError::InvalidHealth | SharedError::Redirect => {
            ClientError::Protocol
        }
        _ => ClientError::Close,
    }
}

enum Events {
    New,
    Active(Subscription),
    Ended,
}

struct NativeClient {
    client: SharedClient,
    lifetime: Cancellation,
    events: Mutex<Events>,
}

impl NativeClient {
    async fn read_event(&self) -> Result<Option<ClientEvent>, ClientError> {
        let mut events = self.events.lock().await;
        match &mut *events {
            Events::New => {
                *events = Events::Ended;
                let payload = Domain::Object(vec![(
                    "scope".encode_utf16().collect(),
                    Domain::Object(vec![(
                        "global".encode_utf16().collect(),
                        Domain::Object(vec![]),
                    )]),
                )]);
                let mut subscription = self
                    .client
                    .subscribe("event.subscribe", Scope::Global, payload)
                    .await
                    .map_err(|_| ClientError::Protocol)?;
                let Some(first) = subscription
                    .next()
                    .await
                    .map_err(|_| ClientError::Protocol)?
                else {
                    return Ok(None);
                };
                let event = connected(&first)?;
                *events = Events::Active(subscription);
                Ok(Some(event))
            }
            Events::Active(subscription) => match subscription.next().await {
                Ok(Some(event)) => ycoding_client::to_json(event)
                    .map(|event| Some(ClientEvent::Event(ycoding_schema::stringify_json(&event))))
                    .map_err(|_| ClientError::Protocol),
                Ok(None) => Ok(None),
                Err(SharedError::ResyncRequired(_)) => {
                    *events = Events::Ended;
                    Ok(Some(ClientEvent::Resync))
                }
                Err(_) => Err(ClientError::Unavailable),
            },
            Events::Ended => Ok(None),
        }
    }
}

impl Client for NativeClient {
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
            let output = tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err(ClientError::Cancelled),
                _ = self.lifetime.cancelled() => return Err(ClientError::Cancelled),
                output = self.client.call(&operation.diagnostic_name, scope, body) => output.map_err(|_| ClientError::Protocol)?,
            };
            let payload = domain_json::encode(
                &operation.result_type,
                &output,
                limits::BULK_MESSAGE_BYTES as usize,
            )
            .map_err(|_| ClientError::Protocol)?;
            Ok(v5::Result {
                request_id: request.request_id,
                operation_id: operation.operation_id,
                settlement: operation.settlement,
                outcome: Some(v5::result::Outcome::Success(v5::TypedPayload {
                    type_name: operation.result_type.clone(),
                    payload,
                })),
            })
        })
    }

    fn next_event(
        &self,
        cancellation: Cancellation,
    ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
        Box::pin(async move {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => Err(ClientError::Cancelled),
                _ = self.lifetime.cancelled() => Err(ClientError::Cancelled),
                event = self.read_event() => event,
            }
        })
    }

    fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
        Box::pin(async {
            let result = self.client.shutdown().await.map_err(|_| ClientError::Close);
            *self.events.lock().await = Events::Ended;
            result
        })
    }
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
mod tests {
    use super::*;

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
    fn lifecycle_managed_paths_and_unconfirmed_connect_failure_fail_closed() {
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
            connect_error(SharedError::Transport("health request")),
            ClientError::Unavailable
        );
        assert_eq!(
            connect_error(SharedError::IdentityMismatch),
            ClientError::Close
        );
        assert_eq!(
            connect_error(SharedError::RegistrationIo(ErrorKind::NotFound)),
            ClientError::Close
        );
    }

    #[tokio::test]
    async fn lifecycle_client_cancellation_wakes_current_subscribers_and_is_sticky() {
        let original = Cancellation::default();
        let other_observer = original.clone();
        let current = original.cancelled();
        tokio::pin!(current);
        tokio::select! {
            biased;
            _ = &mut current => panic!("cancelled before cancellation was issued"),
            _ = std::future::ready(()) => {},
        }
        other_observer.cancel();
        tokio::select! {
            biased;
            _ = &mut current => {},
            _ = std::future::ready(()) => panic!("existing waiter missed cancellation"),
        }
        assert!(original.is_cancelled());
        tokio::select! {
            biased;
            _ = original.cancelled() => {},
            _ = std::future::ready(()) => panic!("later waiter missed cancellation"),
        }
    }
}
