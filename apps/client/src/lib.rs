pub mod account;
pub mod atelier;
pub mod draft_editor;
mod driver;
pub mod editor;
pub mod editor_socket;
mod endpoint;
pub mod executor;
pub mod history;
pub mod interaction;
pub mod invitation;
pub mod lifecycle;
pub mod live_deltas;
pub mod meeting;
pub mod monitoring;
pub mod project;
pub mod quota;
pub mod recall;
pub mod terminal;
pub mod transcript;
pub mod usage;
pub mod voice;
pub mod voice_device;
mod wire;
pub mod wording;

use futures_channel::oneshot;
use futures_util::{FutureExt, pin_mut, select_biased};
use maitake_sync::WaitQueue;
use std::{collections::VecDeque, fmt, io, sync::Arc};
use wire::Request;
use ycoding_protocol::connection::ProtocolError;
use ycoding_schema::{JsonObject, LosslessString};

pub use endpoint::Endpoint;
pub use ycoding_protocol::domain_json::Domain;
pub use ycoding_schema::JsonValue;
pub use ycoding_schema::JsonValue as Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub directory: String,
    pub workspace_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    Global,
    Location(Location),
    Session(String),
    Form(String),
    GlobalForm(Location),
    Workspace(String),
    Machine,
}

#[derive(thiserror::Error)]
pub enum Error {
    #[error("Expected an HTTP(S) origin with no credentials, path, query, or fragment")]
    InvalidEndpoint,
    #[error("Could not read the managed registration: {0}")]
    RegistrationIo(io::ErrorKind),
    #[error("Invalid managed registration")]
    InvalidRegistration,
    #[error("The authenticated runtime does not match the selected instance")]
    IdentityMismatch,
    #[error("The runtime refused authentication")]
    Authentication,
    #[error("The runtime returned a redirect; no request was sent to the new target")]
    Redirect,
    #[error("The runtime returned HTTP {0}")]
    EndpointStatus(u16),
    #[error("Invalid runtime health response")]
    InvalidHealth,
    #[error("Native transport failed: {0}")]
    Transport(&'static str),
    #[error("No local v5 operation named {0}")]
    UnknownOperation(String),
    #[error("Use {method} for {operation}")]
    WrongMethod {
        method: &'static str,
        operation: String,
    },
    #[error("Invalid domain value: {0}")]
    Domain(&'static str),
    #[error("Native wire rejected the request before send: {0:?}")]
    RequestRejected(ProtocolError),
    #[error("Native wire failed: {0:?}")]
    Protocol(ProtocolError),
    #[error("The request was not sent")]
    Unsent,
    #[error("The request was sent but no settlement was received")]
    Unknown,
    #[error("{}", format_server_error(type_name, payload))]
    Server { type_name: String, payload: Domain },
    #[error("The event stream requires reconciliation: {0}")]
    ResyncRequired(&'static str),
    #[error("The connection ended before the event stream completed")]
    StreamInterrupted,
}

pub const UNCONFIRMED_RETIREMENT: &str = "protocol owner stopped without a retirement receipt";
const SOURCE_CHANGED: &str = "event source changed";
pub(crate) const TRACK_UNAUTHORIZED: &str = "track unauthorized";
pub(crate) const TRACK_DOES_NOT_EXIST: &str = "track does not exist";
pub(crate) const TRACK_NOT_SUPPORTED: &str = "track not supported";
pub(crate) const TRACK_REJECTED: &str = "track rejected";

impl Error {
    pub fn source_changed(&self) -> bool {
        matches!(self, Self::ResyncRequired(reason) if *reason == SOURCE_CHANGED)
    }

    pub fn service_unavailable(&self) -> bool {
        matches!(self, Self::Server { type_name, payload } if unavailable(type_name, payload))
    }

    pub fn track_terminal(&self) -> bool {
        matches!(
            self,
            Self::ResyncRequired(reason)
                if matches!(
                    *reason,
                    TRACK_UNAUTHORIZED
                        | TRACK_DOES_NOT_EXIST
                        | TRACK_NOT_SUPPORTED
                        | TRACK_REJECTED
                )
        ) || matches!(self, Self::Server { type_name, .. }
            if !self.service_unavailable() &&
            matches!(type_name.as_str(), "ycoding.v5.UnauthorizedError"
                | "ycoding.v5.SessionNotFoundError" | "ycoding.v5.InvalidRequestError"))
    }
}

fn unavailable(type_name: &str, payload: &Domain) -> bool {
    type_name == "ycoding.v5.ServiceUnavailableError"
        || (type_name == "ycoding.v5.InvalidRequestError"
            && matches!(wire::field(payload, "kind"), Some(Domain::Text(units)) if units.iter().copied().eq("unavailable".encode_utf16())))
}

fn format_server_error(type_name: &str, payload: &Domain) -> String {
    let message = wire::field(payload, "message")
        .and_then(|value| match value {
            Domain::Text(units) => String::from_utf16(units).ok(),
            _ => None,
        })
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    if unavailable(type_name, payload) {
        return message.unwrap_or_else(|| "The runtime service is temporarily unavailable".into());
    }
    match message {
        Some(message) => format!("The runtime rejected the operation with {type_name}: {message}"),
        None => format!("The runtime rejected the operation with {type_name}"),
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Server { type_name, .. } => f
                .debug_struct("Server")
                .field("type_name", type_name)
                .finish_non_exhaustive(),
            _ => fmt::Display::fmt(self, f),
        }
    }
}

#[derive(Clone)]
pub struct Client {
    owner: driver::Owner,
    origin: url::Url,
    password: Option<Arc<str>>,
    source_epoch: Arc<str>,
    version: Arc<str>,
    pid: u32,
}

impl Client {
    pub async fn connect(endpoint: Endpoint) -> Result<Self, Error> {
        Self::connect_with_dial_cancel(endpoint, std::future::pending()).await
    }

    pub async fn connect_with_dial_cancel(
        endpoint: Endpoint,
        cancelled: impl Future<Output = ()>,
    ) -> Result<Self, Error> {
        Box::pin(async move {
            let (health, carrier) = select_biased! {
                _ = cancelled.fuse() => return Err(Error::Unsent),
                result = endpoint.open().fuse() => result?,
            };
            let mut client = Self::from_carrier(
                carrier,
                endpoint.origin.clone(),
                health.source_epoch,
                health.version,
                health.pid,
            )
            .await?;
            if let Err(error) = endpoint.verify_registration().await {
                client.shutdown().await?;
                return Err(error);
            }
            client.password = endpoint.password.as_deref().map(Arc::from);
            Ok(client)
        })
        .await
    }

    async fn from_carrier(
        carrier: ycoding_moq::Carrier,
        origin: url::Url,
        source_epoch: String,
        version: String,
        pid: u32,
    ) -> Result<Self, Error> {
        let source_epoch = Arc::<str>::from(source_epoch);
        let owner = driver::open(carrier, source_epoch.clone()).await?;
        Ok(Self {
            owner,
            origin,
            password: None,
            source_epoch,
            version: version.into(),
            pid,
        })
    }

    /// Validated HTTP origin of the connected runtime, without authentication data.
    pub fn origin(&self) -> &url::Url {
        &self.origin
    }

    pub fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }

    pub fn source_epoch(&self) -> &str {
        &self.source_epoch
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn has_matching_contract(&self) -> bool {
        self.owner.has_matching_contract()
    }

    pub fn supports_tracks(&self) -> bool {
        self.owner.supports_tracks()
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub async fn shutdown(&self) -> Result<(), Error> {
        self.owner.shutdown().await
    }

    pub async fn close(&self, reason: &str) -> Result<(), Error> {
        self.owner.close(reason).await
    }

    pub async fn call(
        &self,
        operation: &str,
        scope: Scope,
        mut request: Domain,
    ) -> Result<Domain, Error> {
        if matches!(operation, "meeting.start" | "meeting.control")
            && !self.has_matching_contract()
            && (wire::field(&request, "capture_source").is_some()
                || wire::field(&request, "include_mic").is_some()
                || wire::field(&request, "action") == Some(&wire::text("capture")))
        {
            return Err(Error::Domain(
                "Meeting audio sharing requires a matching runtime; update both before sharing",
            ));
        }
        if operation == "session.pending.edit" && !self.has_matching_contract() {
            return Err(Error::UnknownOperation(operation.into()));
        }
        if operation == "session.permission.list"
            && !self.has_matching_contract()
            && let Domain::Object(fields) = &mut request
        {
            fields.retain(|(name, _)| !name.iter().copied().eq("query".encode_utf16()));
        }
        if operation == "session.pending.list"
            && let Domain::Object(fields) = &mut request
        {
            fields.retain(|(name, _)| {
                !name
                    .iter()
                    .copied()
                    .eq("includeEditRevision".encode_utf16())
            });
            if self.has_matching_contract() {
                fields.push((
                    "includeEditRevision".encode_utf16().collect(),
                    Domain::Bool(true),
                ));
            }
        }
        peer_additions(operation, &mut request, self.has_matching_contract());
        let request = Request::new(operation, scope, request, false)?;
        let (reply, answer) = oneshot::channel();
        self.owner
            .submit(request, driver::Reply::Call(reply), answer)
            .await
    }

    pub async fn subscribe(
        &self,
        operation: &str,
        scope: Scope,
        request: Domain,
    ) -> Result<Subscription, Error> {
        let request = Request::new(operation, scope, request, true)?;
        let cursor = request.stream.as_ref().and_then(wire::StreamPlan::cursor);
        let (ready, accepted) = oneshot::channel();
        let (end, terminal) = oneshot::channel();
        let (batches, receive) =
            async_channel::bounded(ycoding_protocol::limits::EVENT_BATCH_COUNT as usize);
        let connected = self
            .owner
            .submit(
                request,
                driver::Reply::Stream {
                    ready,
                    end,
                    batches,
                },
                accepted,
            )
            .await?;
        Ok(Subscription {
            owner: Some(self.owner.clone()),
            receive,
            deltas: None,
            terminal: Some(terminal),
            connected,
            batch: None,
            cursor,
            wake: self.owner.wake(),
            finished: false,
        })
    }

    pub async fn subscribe_index(&self) -> Result<Subscription, Error> {
        if self.supports_tracks() {
            let track = self
                .owner
                .subscribe_track("index".into(), driver::TrackKind::Index)
                .await?;
            return Ok(Subscription {
                owner: Some(self.owner.clone()),
                receive: track.receive,
                deltas: track.deltas,
                terminal: Some(track.terminal),
                connected: None,
                batch: None,
                cursor: None,
                wake: self.owner.wake(),
                finished: false,
            });
        }
        self.subscribe(
            "event.subscribe",
            Scope::Global,
            wire::object([("scope", wire::object([("global", wire::object([]))]))]),
        )
        .await
    }

    pub async fn subscribe_session(
        &self,
        session_id: impl Into<String>,
    ) -> Result<Subscription, Error> {
        let session_id = session_id.into();
        if session_id.is_empty() {
            return Err(Error::Domain("invalid event subscription Session"));
        }
        if self.supports_tracks() {
            let track = self
                .owner
                .subscribe_track(
                    format!("session/{session_id}/live"),
                    driver::TrackKind::Session(session_id),
                )
                .await?;
            return Ok(Subscription {
                owner: Some(self.owner.clone()),
                receive: track.receive,
                deltas: track.deltas,
                terminal: Some(track.terminal),
                connected: None,
                batch: None,
                cursor: None,
                wake: self.owner.wake(),
                finished: false,
            });
        }
        self.subscribe(
            "event.subscribe",
            Scope::Global,
            wire::object([(
                "scope",
                wire::object([("session", wire::text(&session_id))]),
            )]),
        )
        .await
    }

    pub async fn subscribe_session_log(
        &self,
        session_id: impl Into<String>,
    ) -> Result<Subscription, Error> {
        let session_id = session_id.into();
        if session_id.is_empty() {
            return Err(Error::Domain("invalid Session log Session"));
        }
        if self.supports_tracks() {
            let sub_id = self.owner.next_log_id();
            let track = self
                .owner
                .subscribe_track(
                    format!("session/{session_id}/log/{sub_id}"),
                    driver::TrackKind::Log(wire::StreamPlan::Log {
                        session: session_id,
                        after: None,
                        follow: false,
                    }),
                )
                .await?;
            return Ok(Subscription {
                owner: Some(self.owner.clone()),
                receive: track.receive,
                deltas: track.deltas,
                terminal: Some(track.terminal),
                connected: None,
                batch: None,
                cursor: None,
                wake: self.owner.wake(),
                finished: false,
            });
        }
        self.subscribe(
            "session.log",
            Scope::Session(session_id.clone()),
            wire::object([
                (
                    "params",
                    wire::object([("sessionID", wire::text(&session_id))]),
                ),
                ("query", wire::object([("follow", Domain::Bool(false))])),
            ]),
        )
        .await
    }
}

pub struct Subscription {
    owner: Option<driver::Owner>,
    receive: async_channel::Receiver<driver::Batch>,
    deltas: Option<async_channel::Receiver<driver::Batch>>,
    terminal: Option<oneshot::Receiver<Result<(), Error>>>,
    connected: Option<Domain>,
    batch: Option<driver::Batch>,
    cursor: Option<u64>,
    wake: Arc<WaitQueue>,
    finished: bool,
}

impl Subscription {
    pub fn cursor(&self) -> Option<u64> {
        self.cursor
    }

    pub async fn next(&mut self) -> Result<Option<Domain>, Error> {
        enum Next {
            Terminal(Result<Result<(), Error>, oneshot::Canceled>),
            Durable(Option<driver::Batch>),
            Delta(Option<driver::Batch>),
        }
        if self.finished {
            return Ok(None);
        }
        loop {
            if self.owner.as_ref().is_some_and(driver::Owner::stopping) {
                self.end(Err(Error::StreamInterrupted))?;
            }
            if let Some(connected) = self.connected.take() {
                return Ok(Some(connected));
            }
            if let Some(terminal) = &mut self.terminal {
                match terminal.try_recv() {
                    Ok(Some(result)) => self.end(result)?,
                    Err(oneshot::Canceled) => self.end(Err(Error::StreamInterrupted))?,
                    Ok(None) => {}
                }
            }
            if let Some(batch) = &mut self.batch
                && let Some((event, cursor)) = batch.events.pop_front()
            {
                if let Some(cursor) = cursor {
                    self.cursor = Some(cursor);
                }
                if batch.events.is_empty() {
                    self.batch = None;
                }
                return Ok(Some(event));
            }
            self.batch = None;
            let next = {
                let terminal = async {
                    match self.terminal.as_mut() {
                        Some(terminal) => terminal.await,
                        None => std::future::pending().await,
                    }
                }
                .fuse();
                let durable = self.receive.recv().fuse();
                let delta = async {
                    match self.deltas.as_ref() {
                        Some(deltas) => deltas.recv().await.ok(),
                        None => std::future::pending().await,
                    }
                }
                .fuse();
                pin_mut!(terminal, durable, delta);
                select_biased! {
                    result = terminal => Next::Terminal(result),
                    batch = durable => Next::Durable(batch.ok()),
                    batch = delta => Next::Delta(batch),
                }
            };
            match next {
                Next::Terminal(result) => {
                    self.end(result.unwrap_or(Err(Error::StreamInterrupted)))?;
                }
                Next::Durable(Some(batch)) | Next::Delta(Some(batch)) => {
                    self.batch = Some(batch);
                }
                Next::Delta(None) => {
                    self.deltas = None;
                }
                Next::Durable(None) => {
                    if let Some(terminal) = &mut self.terminal {
                        let result = terminal.await.unwrap_or(Err(Error::StreamInterrupted));
                        self.end(result)?;
                    }
                    self.deltas = None;
                    self.finished = true;
                    self.owner = None;
                    return Ok(None);
                }
            }
        }
    }

    fn end(&mut self, result: Result<(), Error>) -> Result<(), Error> {
        self.terminal = None;
        if result.is_err() {
            self.receive.close();
            while self.receive.try_recv().is_ok() {}
            if let Some(deltas) = &self.deltas {
                deltas.close();
                while deltas.try_recv().is_ok() {}
            }
            self.deltas = None;
            self.connected = None;
            self.batch = None;
            self.finished = true;
            self.owner = None;
        }
        result
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.receive.close();
        if let Some(deltas) = &self.deltas {
            deltas.close();
        }
        self.wake.wake();
    }
}

pub fn from_json(value: Value) -> Domain {
    fn convert(value: &Value) -> Domain {
        match value {
            Value::Null => Domain::Null,
            Value::Bool(value) => Domain::Bool(*value),
            Value::Number(value) => Domain::Number(*value),
            Value::String(value) => Domain::Text(value.code_units().collect()),
            Value::Array(values) => Domain::List(values.iter().map(convert).collect()),
            Value::Object(object) => Domain::Object(
                object
                    .iter()
                    .map(|(key, value)| (key.code_units().collect(), convert(value)))
                    .collect(),
            ),
        }
    }
    convert(&value)
}

pub fn to_json(value: Domain) -> Result<Value, Error> {
    Ok(match value {
        Domain::Null => Value::Null,
        Domain::Bool(value) => Value::Bool(value),
        Domain::Number(value) if value.is_finite() => Value::Number(value),
        Domain::Number(_) => {
            return Err(Error::Domain(
                "non-finite number has no JSON representation",
            ));
        }
        Domain::Text(units) => Value::String(LosslessString::from_utf16(units)),
        Domain::Bytes(_) => return Err(Error::Domain("bytes have no JSON representation")),
        Domain::List(values) => {
            Value::Array(values.into_iter().map(to_json).collect::<Result<_, _>>()?)
        }
        Domain::Object(values) => {
            let mut object = JsonObject::new();
            for (key, value) in values {
                if object
                    .insert(LosslessString::from_utf16(key), to_json(value)?)
                    .is_some()
                {
                    return Err(Error::Domain("duplicate JSON object key"));
                }
            }
            Value::Object(object)
        }
    })
}

type Events = VecDeque<(Domain, Option<u64>)>;

fn peer_additions(operation: &str, request: &mut Domain, matching_contract: bool) {
    if matches!(
        operation,
        "model.list"
            | "session.team.shell.list"
            | "incident.recent"
            | "usage.report"
            | "session.usageReport"
    ) && let Domain::Object(fields) = request
    {
        fields.retain(|(name, _)| !name.iter().copied().eq("additions".encode_utf16()));
        if matching_contract {
            fields.push(("additions".encode_utf16().collect(), Domain::Bool(true)));
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod connect_tests {
    use super::*;
    use compio::io::{AsyncRead, AsyncWriteExt};
    use prost::Message as _;
    use std::collections::BTreeSet;
    use std::net::Ipv4Addr;
    use std::time::Duration;
    use ycoding_moq::{Incoming, Listener};
    use ycoding_protocol::{
        OPERATIONS,
        connection::{Budgets, Config, Connection},
        decode_strict, limits, v5,
    };

    #[compio::test]
    async fn connect_shuts_down_driver_when_final_registration_verification_fails() {
        let dir = tempfile::tempdir().unwrap();
        let registration = dir.path().join("service.json");
        let http = compio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let http_addr = http.local_addr().unwrap();
        let mut moq = Listener::bind(Ipv4Addr::LOCALHOST.into()).unwrap();
        let moq_port = moq.port();
        let cert = moq.certificate_sha256()[0].clone();
        let version = "1.0.0";
        let pid = 4242u32;
        let source = "source-initial";

        let write_reg = |id: &str| {
            std::fs::write(
                &registration,
                serde_json::json!({
                    "id": id,
                    "version": version,
                    "pid": pid,
                    "url": format!("http://{http_addr}"),
                    "password": "synthetic-password"
                })
                .to_string(),
            )
            .unwrap();
        };
        write_reg(source);

        let health_body = serde_json::json!({
            "healthy": true,
            "version": version,
            "pid": pid,
            "sourceEpoch": source,
            "moq": {
                "port": moq_port,
                "certificateSha256": [cert]
            }
        })
        .to_string();
        let http_task = compio::runtime::spawn(async move {
            let (mut stream, _) = http.accept().await.unwrap();
            let _ = stream.read(Vec::with_capacity(1024)).await.0.unwrap();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                health_body.len(),
                health_body
            );
            stream.write_all(response.into_bytes()).await.0.unwrap();
        });

        let reg_for_peer = registration.clone();
        let moq_task = async move {
            let request = moq.accept().await.unwrap();
            let mut socket = request.accept(limits::CLIENT_FRAME_BYTES).await.unwrap();
            let Incoming::Frame(bytes) =
                compio::time::timeout(Duration::from_secs(5), socket.recv())
                    .await
                    .unwrap()
            else {
                panic!("expected Hello frame");
            };
            let mut connection = Connection::new(
                Config {
                    local_role: v5::PeerRole::Server,
                    peer_role: v5::PeerRole::LocalClient,
                    source_epoch: source.into(),
                    connection_epoch: "conn-epoch".into(),
                    budgets: Budgets::default(),
                    authorized_sessions: BTreeSet::new(),
                    authorized_workspaces: BTreeSet::new(),
                    reservation: None,
                    event_types: BTreeSet::new(),
                    tracks: socket.mapping() == ycoding_moq::Mapping::Tracks,
                },
                OPERATIONS.clone(),
                0,
            )
            .unwrap();
            let token = connection.admit_incoming(bytes.len() as u64).unwrap();
            let frame = decode_strict::<v5::Frame>(&bytes).unwrap();
            let _ = connection.accept_incoming(&token, frame, 0).unwrap();

            std::fs::write(
                &reg_for_peer,
                serde_json::json!({
                    "id": "source-replaced",
                    "version": version,
                    "pid": pid,
                    "url": format!("http://{http_addr}"),
                    "password": "synthetic-password"
                })
                .to_string(),
            )
            .unwrap();

            while let Some(prepared) = connection.prepare_handoff(0) {
                let encoded = prepared.frame().encode_to_vec();
                let _ = connection
                    .handoff(prepared, encoded.len() as u64, 0)
                    .unwrap();
                assert!(socket.send(encoded));
            }
            drop(connection);

            loop {
                match compio::time::timeout(Duration::from_secs(2), socket.recv())
                    .await
                    .expect("expected normal close from client shutdown")
                {
                    Incoming::Frame(_) => {}
                    closed => return closed,
                }
            }
        };

        let endpoint = Endpoint::managed(&registration, version).unwrap();
        let (result, closed) = futures_util::join!(Client::connect(endpoint), moq_task);
        assert!(matches!(result, Err(Error::IdentityMismatch)));
        http_task.await.unwrap();
        assert!(
            matches!(closed, Incoming::Closed { ref reason, .. } if reason.is_empty()),
            "expected graceful shutdown close, got {closed:?}"
        );
    }
}
