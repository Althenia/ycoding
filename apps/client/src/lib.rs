pub mod draft_editor;
mod driver;
#[cfg(unix)]
pub mod editor;
#[cfg(unix)]
pub mod editor_socket;
mod endpoint;
pub mod executor;
pub mod lifecycle;
pub mod recall;
pub mod terminal;
mod wire;

use std::{collections::VecDeque, fmt, io, sync::Arc};
use tokio::sync::{Notify, mpsc, oneshot};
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
    #[error("The runtime rejected the operation with {type_name}")]
    Server { type_name: String, payload: Domain },
    #[error("The event stream requires reconciliation: {0}")]
    ResyncRequired(&'static str),
    #[error("The connection ended before the event stream completed")]
    StreamInterrupted,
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
        let (health, carrier) = endpoint.open().await?;
        let mut client = Self::from_carrier(
            carrier,
            endpoint.origin.clone(),
            health.source_epoch,
            health.version,
            health.pid,
        )
        .await?;
        endpoint.verify_registration().await?;
        client.password = endpoint.password.as_deref().map(Arc::from);
        Ok(client)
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

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub async fn shutdown(&self) -> Result<(), Error> {
        self.owner.shutdown().await
    }

    pub async fn call(
        &self,
        operation: &str,
        scope: Scope,
        request: Domain,
    ) -> Result<Domain, Error> {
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
            mpsc::channel(ycoding_protocol::limits::EVENT_BATCH_COUNT as usize);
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
            terminal: Some(terminal),
            connected,
            batch: None,
            cursor,
            wake: self.owner.wake.clone(),
            finished: false,
        })
    }
}

pub struct Subscription {
    owner: Option<driver::Owner>,
    receive: mpsc::Receiver<driver::Batch>,
    terminal: Option<oneshot::Receiver<Result<(), Error>>>,
    connected: Option<Domain>,
    batch: Option<driver::Batch>,
    cursor: Option<u64>,
    wake: Arc<Notify>,
    finished: bool,
}

impl Subscription {
    pub fn cursor(&self) -> Option<u64> {
        self.cursor
    }

    pub async fn next(&mut self) -> Result<Option<Domain>, Error> {
        if self.finished {
            return Ok(None);
        }
        if let Some(connected) = self.connected.take()
            && self.owner.as_ref().is_some_and(|owner| !owner.stopping())
        {
            return Ok(Some(connected));
        }
        loop {
            if let Some(terminal) = &mut self.terminal {
                match terminal.try_recv() {
                    Ok(result) => self.end(result)?,
                    Err(oneshot::error::TryRecvError::Closed) => {
                        self.end(Err(Error::StreamInterrupted))?
                    }
                    Err(oneshot::error::TryRecvError::Empty) => {}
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
            let batch = if let Some(terminal) = &mut self.terminal {
                tokio::select! {
                    biased;
                    result = terminal => {
                        self.end(result.unwrap_or(Err(Error::StreamInterrupted)))?;
                        continue;
                    }
                    batch = self.receive.recv() => batch,
                }
            } else {
                self.receive.recv().await
            };
            match batch {
                Some(batch) => self.batch = Some(batch),
                None => {
                    if let Some(terminal) = &mut self.terminal {
                        let result = terminal.await.unwrap_or(Err(Error::StreamInterrupted));
                        self.end(result)?;
                    }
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
        self.wake.notify_one();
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

#[cfg(test)]
mod tests;
