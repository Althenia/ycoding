use super::{
    app::{self, AppCall, AppView, Key, Ticket},
    client::{
        Connection, ElicitationHandler, Error, Hooks, Notification, ResourceGeneration, ToolResult,
    },
    configuration::{self, Definitions},
    instructions,
};
use crate::resources::switches::Switches;
use crate::{
    exec::JoinSet,
    resources::{auth::integration, config::Entry},
    tools::context::Context,
};
use async_broadcast as broadcast;
use futures_util::{FutureExt, StreamExt, TryStreamExt, stream};
use maitake_sync::Semaphore;
use see::sync as watch;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use ycoding_schema::{
    DomainDecode, DomainEncode, LosslessString, connection,
    mcp::{ResourceCatalog, ServerConfig, Status},
    mcp_skill, session, session_message,
};

#[derive(Clone, Debug)]
pub struct ServerInfo {
    pub name: String,
    pub status: Status,
    pub integration_id: Option<LosslessString>,
    pub connection: Option<connection::Info>,
}

pub struct NativeServerStatus {
    pub auth: &'static str,
    pub http_origin: Option<String>,
    pub server_info: Value,
    pub capabilities: Value,
    pub tool_list_meta: Value,
    pub tools_error: Option<&'static str>,
}
#[derive(Clone, Debug)]
pub struct Tool {
    pub server: String,
    pub codemode: Option<bool>,
    pub definition: Value,
}
#[derive(Clone, Debug)]
pub enum Event {
    StatusChanged(String),
    ToolsChanged(String),
    ResourcesChanged(String),
    PromptsChanged(String),
    Log { server: String, params: Value },
}
#[derive(Clone)]
struct View {
    status: Status,
    tools: Vec<Tool>,
    prompts: Vec<Value>,
    instructions: Option<String>,
    tool_list_meta: Option<Value>,
    tools_discovery_failed: bool,
}
struct State {
    config: ServerConfig,
    client: Option<Arc<Connection>>,
    removed: bool,
    held: bool,
    registration: Option<integration::Registration>,
}
#[derive(Clone, Default)]
struct Authentication {
    integration_id: Option<LosslessString>,
}
pub(super) struct Slot {
    state: maitake_sync::Mutex<State>,
    view: watch::Sender<View>,
    ready: watch::Sender<bool>,
    authentication: watch::Sender<Authentication>,
}
struct Inner {
    event_source: crate::event_feed::EventSource,
    definitions: Definitions,
    slots: Mutex<BTreeMap<String, Arc<Slot>>>,
    directory: PathBuf,
    version: String,
    environment: BTreeMap<String, String>,
    hooks: Hooks,
    events: broadcast::Sender<Event>,
    _events_inactive: broadcast::InactiveReceiver<Event>,
    tasks: Mutex<JoinSet<()>>,
    closed: AtomicBool,
    apps: Mutex<app::Registry>,
    app_reads: Semaphore,
    switches: Arc<Switches>,
}
#[derive(Clone)]
pub struct Service(Arc<Inner>);

impl Service {
    pub fn bind_events(
        &self,
        feed: crate::event_feed::Feed,
        location: Option<ycoding_schema::location::Ref>,
    ) -> Result<(), String> {
        self.0.event_source.bind(feed, location)
    }
    pub fn new(
        entries: &[Entry],
        directory: PathBuf,
        version: String,
        environment: BTreeMap<String, String>,
        hooks: Hooks,
    ) -> Result<Self, Error> {
        Self::with_switches(
            entries,
            directory,
            version,
            environment,
            hooks,
            Arc::default(),
        )
    }
    pub fn with_switches(
        entries: &[Entry],
        directory: PathBuf,
        version: String,
        environment: BTreeMap<String, String>,
        hooks: Hooks,
        switches: Arc<Switches>,
    ) -> Result<Self, Error> {
        let definitions = configuration::from_entries(entries)
            .map_err(|_| Error::Connect("Invalid MCP configuration".into()))?;
        let (mut events, events_rx) = broadcast::broadcast(256);
        events.set_overflow(true);
        let events_inactive = events_rx.deactivate();
        let mut slots = BTreeMap::new();
        for (name, config) in &definitions.servers {
            let name = name
                .to_utf8()
                .map_err(|_| Error::Connect("Invalid MCP server name".into()))?;
            let (authentication, registration) =
                if definitions.capabilities.mcp.allows(&name.as_str().into()) {
                    registration(&name, config, &hooks)?
                } else {
                    (Authentication::default(), None)
                };
            slots.insert(name, slot(config.clone(), authentication, registration));
        }
        let mut hooks = hooks;
        if hooks.elicitation.is_none() {
            hooks.elicitation = Some(Arc::new(|_, _, _| {
                Box::pin(async { Ok(serde_json::json!({"action":"decline"})) })
            }));
        }
        let service = Self(Arc::new(Inner {
            event_source: hooks.event_source.clone(),
            definitions,
            slots: Mutex::new(slots),
            directory,
            version,
            environment,
            hooks,
            events,
            _events_inactive: events_inactive,
            tasks: Mutex::new(JoinSet::new()),
            closed: AtomicBool::new(false),
            apps: Mutex::default(),
            app_reads: Semaphore::new(8),
            switches,
        }));
        if let Some(registry) = &service.0.hooks.integrations {
            let mut events = registry.subscribe();
            let owner = Arc::downgrade(&service.0);
            service.0.spawn(async move {
                loop {
                    let event = match events.recv().await {
                        Ok(integration::Event::ConnectionUpdated(id)) => Some(id),
                        Ok(integration::Event::Updated) => continue,
                        Err(broadcast::RecvError::Closed) => return,
                        Err(broadcast::RecvError::Overflowed(_)) => None,
                    };
                    let Some(inner) = owner.upgrade() else {
                        return;
                    };
                    let Ok(slots) = inner.slots.lock().map(|slots| {
                        slots
                            .iter()
                            .filter_map(|(name, slot)| {
                                let id = slot.authentication.borrow().integration_id.clone()?;
                                (event.as_ref().is_none_or(|event| event == &id)).then_some((
                                    name.clone(),
                                    slot.clone(),
                                    id,
                                ))
                            })
                            .collect::<Vec<_>>()
                    }) else {
                        return;
                    };
                    for (name, slot, id) in slots {
                        let owner = Arc::downgrade(&inner);
                        if inner
                            .spawn(async move {
                                let Some(inner) = owner.upgrade() else {
                                    return;
                                };
                                let mut state = slot.state.lock().await;
                                if state.removed
                                    || slot.authentication.borrow().integration_id.as_ref()
                                        != Some(&id)
                                    || slot.view.borrow().status == Status::Disabled
                                {
                                    return;
                                }
                                if let Err(error) = stop(&inner, &name, &slot, &mut state).await {
                                    let _ = slot.view.send_replace(empty_view(Status::Failed(
                                        error.to_string().into(),
                                    )));
                                    inner.publish(Event::StatusChanged(name));
                                    return;
                                }
                                start(&inner, &name, &slot, &mut state).await;
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            })?;
        }
        for (name, slot) in service.slots()? {
            if slot.view.borrow().status != Status::Disabled {
                let inner = Arc::downgrade(&service.0);
                service.0.spawn(async move {
                    if let Some(inner) = inner.upgrade() {
                        let mut state = slot.state.lock().await;
                        start(&inner, &name, &slot, &mut state).await;
                    }
                })?;
            }
        }
        Ok(service)
    }
    fn slots(&self) -> Result<Vec<(String, Arc<Slot>)>, Error> {
        Ok(self
            .0
            .slots
            .lock()
            .map_err(|_| Error::Closed)?
            .iter()
            .map(|(name, slot)| (name.clone(), slot.clone()))
            .collect())
    }
    fn require(&self, name: &str) -> Result<Arc<Slot>, Error> {
        if self.0.closed.load(Ordering::Acquire) {
            return Err(Error::Closed);
        }
        self.0
            .slots
            .lock()
            .map_err(|_| Error::Closed)?
            .get(name)
            .cloned()
            .ok_or_else(|| Error::NotFound(name.into()))
    }
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.0.events.new_receiver()
    }
    pub fn servers(&self) -> Result<Vec<ServerInfo>, Error> {
        let mut servers = self
            .slots()?
            .into_iter()
            .map(|(name, slot)| {
                let integration_id = slot.authentication.borrow().integration_id.clone();
                let connection = match (&integration_id, &self.0.hooks.integrations) {
                    (Some(id), Some(registry)) => {
                        registry.active(id).map_err(|_| Error::Storage)?
                    }
                    _ => None,
                };
                Ok(ServerInfo {
                    name,
                    status: slot.view.borrow().status.clone(),
                    integration_id,
                    connection,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        servers.sort_by(|a, b| compare(&a.name, &b.name));
        Ok(servers)
    }
    pub async fn runs_command(&self, name: &str) -> Result<bool, Error> {
        let slot = self
            .0
            .slots
            .lock()
            .map_err(|_| Error::Closed)?
            .get(name)
            .cloned();
        let Some(slot) = slot else {
            return Ok(false);
        };
        let state = slot.state.lock().await;
        Ok(!state.removed && matches!(state.config, ServerConfig::Local(_)))
    }
    pub async fn apply_switches(&self) -> Result<(), Error> {
        for (name, slot) in self.slots()? {
            let mut state = slot.state.lock().await;
            if state.removed || disabled(&state.config) {
                continue;
            }
            if !self.0.switches.mcp_servers() {
                stop(&self.0, &name, &slot, &mut state).await?;
                let _ = slot.view.send_replace(empty_view(Status::Disabled));
                let _ = slot.ready.send_replace(true);
                self.0.publish(Event::StatusChanged(name));
            } else if !state.held && state.client.is_none() {
                start(&self.0, &name, &slot, &mut state).await;
            }
        }
        Ok(())
    }
    pub async fn add(&self, name: &str, config: ServerConfig) -> Result<(), Error> {
        if self.0.closed.load(Ordering::Acquire) {
            return Err(Error::Closed);
        }
        let config = self.0.definitions.resolve_server(&name.into(), config);
        let slot = {
            let mut slots = self.0.slots.lock().map_err(|_| Error::Closed)?;
            if !slots.contains_key(name) {
                slots.insert(
                    name.into(),
                    slot(config.clone(), Authentication::default(), None),
                );
            }
            slots.get(name).expect("inserted MCP slot").clone()
        };
        let mut state = slot.state.lock().await;
        stop(&self.0, name, &slot, &mut state).await?;
        if let Some(registration) = state.registration.take() {
            registration.dispose().map_err(|_| Error::Storage)?;
        }
        state.config = config;
        state.removed = false;
        state.held = false;
        let _ = slot.ready.send_replace(false);
        let registered = if self.0.definitions.capabilities.mcp.allows(&name.into()) {
            registration(name, &state.config, &self.0.hooks)
        } else {
            Ok((Authentication::default(), None))
        };
        match registered {
            Ok((authentication, registration)) => {
                let _ = slot.authentication.send_replace(authentication);
                state.registration = registration;
            }
            Err(error) => {
                let _ = slot.authentication.send_replace(Authentication::default());
                let _ = slot
                    .view
                    .send_replace(empty_view(Status::Failed(error.to_string().into())));
                let _ = slot.ready.send_replace(true);
                self.0.publish(Event::StatusChanged(name.into()));
                return Err(error);
            }
        }
        if disabled(&state.config) {
            let _ = slot.view.send_replace(empty_view(Status::Disabled));
            let _ = slot.ready.send_replace(true);
            self.0.publish(Event::StatusChanged(name.into()));
            return Ok(());
        }
        start(&self.0, name, &slot, &mut state).await;
        Ok(())
    }
    pub async fn connect(&self, name: &str) -> Result<(), Error> {
        let slot = self.require(name)?;
        let mut state = slot.state.lock().await;
        if state.removed {
            return Err(Error::NotFound(name.into()));
        }
        state.held = false;
        stop(&self.0, name, &slot, &mut state).await?;
        start(&self.0, name, &slot, &mut state).await;
        Ok(())
    }
    pub async fn disconnect(&self, name: &str) -> Result<(), Error> {
        let slot = self.require(name)?;
        let mut state = slot.state.lock().await;
        if state.removed {
            return Err(Error::NotFound(name.into()));
        }
        state.held = true;
        stop(&self.0, name, &slot, &mut state).await?;
        let _ = slot.view.send_replace(empty_view(Status::Disabled));
        self.0.publish(Event::StatusChanged(name.into()));
        let _ = slot.ready.send_replace(true);
        Ok(())
    }
    pub async fn remove(&self, name: &str) -> Result<(), Error> {
        let slot = self.require(name)?;
        let mut state = slot.state.lock().await;
        if state.removed {
            return Err(Error::NotFound(name.into()));
        }
        stop(&self.0, name, &slot, &mut state).await?;
        state.removed = true;
        if let Some(registration) = state.registration.take() {
            registration.dispose().map_err(|_| Error::Storage)?;
        }
        let _ = slot.authentication.send_replace(Authentication::default());
        let _ = slot.ready.send_replace(true);
        self.0.slots.lock().map_err(|_| Error::Closed)?.remove(name);
        self.0.publish(Event::StatusChanged(name.into()));
        Ok(())
    }
    pub async fn tools(&self) -> Result<Vec<Tool>, Error> {
        let slots = self.slots()?;
        for (_, slot) in &slots {
            ready(slot).await?;
        }
        let mut tools = slots
            .iter()
            .flat_map(|(_, slot)| slot.view.borrow().tools.clone())
            .collect::<Vec<_>>();
        tools.sort_by(|a, b| {
            a.server.cmp(&b.server).then_with(|| {
                a.definition["name"]
                    .as_str()
                    .cmp(&b.definition["name"].as_str())
            })
        });
        Ok(tools)
    }
    pub fn prompts(&self) -> Vec<Value> {
        self.slots()
            .map(|slots| {
                slots
                    .iter()
                    .flat_map(|(_, slot)| slot.view.borrow().prompts.clone())
                    .collect()
            })
            .unwrap_or_default()
    }
    pub async fn instructions(&self) -> Result<Vec<instructions::Summary>, Error> {
        let slots = self.slots()?;
        for (_, slot) in &slots {
            ready(slot).await?;
        }
        Ok(slots
            .iter()
            .filter_map(|(name, slot)| {
                slot.view
                    .borrow()
                    .instructions
                    .as_ref()
                    .map(|instructions| instructions::Summary {
                        server: name.clone().into(),
                        instructions: instructions.clone().into(),
                    })
            })
            .collect())
    }
    pub(crate) async fn local_connection(
        &self,
        name: &str,
        directory: &std::path::Path,
        config: &ycoding_schema::mcp::LocalConfig,
    ) -> Result<Arc<Connection>, Error> {
        if self.0.directory != directory
            || config.cwd.is_some()
            || config.disabled == Some(true)
            || self.0.closed.load(Ordering::Acquire)
        {
            return Err(Error::Closed);
        }
        let slot = self.require(name)?;
        ready(&slot).await?;
        let state = slot.state.lock().await;
        if state.removed
            || state.held
            || !matches!(&state.config,ServerConfig::Local(current) if current == config)
            || !matches!(&slot.view.borrow().status, Status::Connected)
        {
            return Err(Error::Closed);
        }
        state
            .client
            .as_ref()
            .filter(|c| !c.is_closed())
            .cloned()
            .ok_or(Error::Closed)
    }

    async fn client(&self, name: &str) -> Result<Option<Arc<Connection>>, Error> {
        let slot = self.require(name)?;
        ready(&slot).await?;
        let state = slot.state.lock().await;
        if state.removed {
            return Err(Error::NotFound(name.into()));
        }
        Ok(state.client.clone())
    }
    async fn client_or_reconnect(&self, name: &str) -> Result<Option<Arc<Connection>>, Error> {
        let slot = self.require(name)?;
        ready(&slot).await?;
        let mut state = slot.state.lock().await;
        if state.removed {
            return Err(Error::NotFound(name.into()));
        }
        if slot.view.borrow().status == Status::NeedsAuth
            || state
                .client
                .as_ref()
                .is_some_and(|client| client.credential_revoked.is_cancelled())
        {
            return Err(Error::NeedsAuth(name.into()));
        }
        if let Some(client) = &state.client
            && !client.is_closed()
        {
            return Ok(Some(client.clone()));
        }
        let closed_connection = state
            .client
            .as_ref()
            .is_some_and(|client| client.is_closed())
            || matches!(
                &slot.view.borrow().status,
                Status::Failed(reason) if reason.as_str() == Some("Connection closed")
            );
        if !closed_connection
            || disabled(&state.config)
            || !self.0.definitions.capabilities.mcp.allows(&name.into())
        {
            return Ok(state.client.clone());
        }
        stop(&self.0, name, &slot, &mut state).await?;
        start(&self.0, name, &slot, &mut state).await;
        Ok(state.client.clone())
    }
    pub async fn call_tool(
        &self,
        server: &str,
        name: &str,
        args: Value,
        signal: Option<watch::Receiver<bool>>,
    ) -> Result<ToolResult, Error> {
        self.call_tool_asking(server, name, args, signal, None)
            .await
    }
    async fn call_tool_asking(
        &self,
        server: &str,
        name: &str,
        args: Value,
        signal: Option<watch::Receiver<bool>>,
        asker: Option<&ElicitationHandler>,
    ) -> Result<ToolResult, Error> {
        if signal.as_ref().is_some_and(|signal| *signal.borrow()) {
            return Err(Error::Cancelled);
        }
        self.client_or_reconnect(server)
            .await?
            .ok_or_else(|| Error::Connect("MCP server is not connected".into()))?
            .call_tool_asking(name, args, signal, asker)
            .await
    }
    pub(crate) async fn call_registered_tool(
        &self,
        server: &str,
        name: &str,
        definition: &Value,
        arguments: Value,
        asker: Option<ElicitationHandler>,
        current: impl FnOnce(&Arc<Connection>) -> bool,
    ) -> Result<Value, Error> {
        let slot = self.require(server)?;
        let connection = {
            let state = slot.state.lock().await;
            let view = slot.view.borrow();
            let mut matches = view
                .tools
                .iter()
                .filter(|tool| tool.definition["name"] == name);
            if state.removed
                || !matches
                    .next()
                    .is_some_and(|tool| tool.definition == *definition)
                || matches.next().is_some()
            {
                return Err(Error::NotFound(name.into()));
            }
            state.client.clone().ok_or(Error::Closed)?
        };
        if !current(&connection) {
            return Err(Error::Cancelled);
        }
        let result = connection
            .call_tool_response(name, arguments, None, asker.as_ref())
            .await?;
        super::client::tool_result(&result)?;
        if result
            .get("isError")
            .is_some_and(|value| !value.is_null() && !value.is_boolean())
        {
            return Err(Error::InvalidResult("isError"));
        }
        Ok(Value::Object(
            ["content", "isError", "structuredContent", "_meta"]
                .into_iter()
                .filter_map(|key| {
                    Some((
                        key.to_owned(),
                        result.get(key).filter(|value| !value.is_null())?.clone(),
                    ))
                })
                .collect(),
        ))
    }

    pub async fn native_server_resources(
        &self,
        name: &str,
    ) -> Result<(Vec<Value>, Vec<Value>), Error> {
        let Some(connection) = self.client(name).await? else {
            return Ok((vec![], vec![]));
        };
        connection.native_resources().await
    }

    pub async fn native_server_status(
        &self,
        server: &ServerInfo,
    ) -> Result<NativeServerStatus, Error> {
        use ycoding_schema::connection::{CredentialKind, CredentialStatus};
        let slot = self.require(&server.name)?;
        let state = slot.state.lock().await;
        let view = slot.view.borrow();
        if state.removed || view.status != server.status {
            return Err(Error::NotFound(server.name.clone()));
        }
        let live = state.client.as_ref().filter(|client| !client.is_closed());
        let (auth, http_origin) = match &state.config {
            ServerConfig::Local(_) => ("unsupported", None),
            ServerConfig::Remote(config) => {
                let origin = config
                    .url
                    .to_utf8()
                    .ok()
                    .and_then(|url| url::Url::parse(&url).ok())
                    .filter(|url| matches!(url.scheme(), "http" | "https"))
                    .map(|url| url.origin().ascii_serialization());
                let explicit_auth = config.headers.as_ref().and_then(|headers| {
                    headers.iter().find_map(|(name, value)| {
                        if !name
                            .to_utf8()
                            .is_ok_and(|name| name.eq_ignore_ascii_case("authorization"))
                        {
                            return None;
                        }
                        let ycoding_schema::JsonValue::String(value) = value else {
                            return None;
                        };
                        value.to_utf8().ok().map(|header| {
                            header.split_once(' ').is_some_and(|(scheme, credential)| {
                                scheme.eq_ignore_ascii_case("bearer")
                                    && !credential.trim().is_empty()
                            })
                        })
                    })
                });
                let auth = match (&view.status, &server.connection, explicit_auth) {
                    (Status::NeedsAuth | Status::NeedsClientRegistration(_), _, _) => "notLoggedIn",
                    (_, Some(connection::Info::Credential(credential)), _)
                        if live.is_some()
                            && credential.status == Some(CredentialStatus::Connected)
                            && credential.kind == Some(CredentialKind::Oauth) =>
                    {
                        "oAuth"
                    }
                    (_, _, Some(true)) if live.is_some() => "bearerToken",
                    (_, _, None)
                        if matches!(&config.oauth, Some(ycoding_schema::mcp::OAuth::Disabled)) =>
                    {
                        "unsupported"
                    }
                    _ => "unknown",
                };
                (auth, origin)
            }
        };
        Ok(NativeServerStatus {
            auth,
            http_origin,
            server_info: live
                .map(|client| client.server_info())
                .transpose()?
                .flatten()
                .unwrap_or(Value::Null),
            capabilities: live
                .map(|client| client.server_capabilities().clone())
                .unwrap_or(Value::Null),
            tool_list_meta: view.tool_list_meta.clone().unwrap_or(Value::Null),
            tools_error: view
                .tools_discovery_failed
                .then_some("MCP tool discovery failed"),
        })
    }
    pub(crate) fn begin_app_call(&self, context: &Context) -> Option<Ticket> {
        if self.0.closed.load(Ordering::Acquire) {
            return None;
        }
        let source = context.assistant()?;
        if context.invocation_id() != &source.call_id {
            return None;
        }
        let key = Key::new(&context.session_id, &source.message_id, &source.call_id)?;
        self.0.apps.lock().ok()?.begin(key)
    }
    pub(crate) async fn call_tool_for_app(
        &self,
        server: &str,
        name: &str,
        args: Value,
        observe_app: bool,
        asker: Option<ElicitationHandler>,
    ) -> Result<(ToolResult, Option<AppCall>), Error> {
        if !observe_app {
            return self
                .call_tool_asking(server, name, args, None, asker.as_ref())
                .await
                .map(|result| (result, None));
        }
        let connection = self
            .client_or_reconnect(server)
            .await?
            .ok_or_else(|| Error::Connect("MCP server is not connected".into()))?;
        let slot = self.require(server)?;
        let uri = {
            let state = slot.state.lock().await;
            if state.removed {
                return Err(Error::NotFound(server.into()));
            }
            if connection.app_available() && name.len() <= 256 {
                let view = slot.view.borrow();
                let mut matches = view
                    .tools
                    .iter()
                    .filter(|tool| tool.definition["name"].as_str() == Some(name));
                matches
                    .next()
                    .filter(|_| matches.next().is_none())
                    .and_then(|tool| app::declared_uri(&tool.definition))
                    .map(str::to_owned)
            } else {
                None
            }
        };
        let input = uri.as_ref().and_then(|_| app::input(&args));
        let raw = connection
            .call_tool_response(name, args, None, asker.as_ref())
            .await?;
        let result = super::client::tool_result(&raw)?;
        let app = uri.zip(input).and_then(|(uri, input)| {
            if result.is_error || !connection.complete_app_response(&raw) {
                return None;
            }
            Some(AppCall {
                slot: Arc::downgrade(&slot),
                connection: Arc::downgrade(&connection),
                uri,
                tool: name.into(),
                input,
                output: app::output(&raw)?,
            })
        });
        Ok((result, app))
    }
    pub(crate) async fn publish_app_call(&self, context: &Context, ticket: Ticket, app: AppCall) {
        let (Some(slot), Some(connection)) = (app.slot.upgrade(), app.connection.upgrade()) else {
            return;
        };
        let state = slot.state.lock().await;
        if let Ok(mut apps) = self.0.apps.lock()
            && !context.cancellation.is_cancelled()
            && self.0.active_app_origin(&state, &connection)
        {
            apps.publish(ticket, app);
        }
    }
    pub async fn app_view(
        &self,
        session: &session::Id,
        message: &session_message::Id,
        call: &LosslessString,
    ) -> Result<Option<AppView>, Error> {
        let Some(key) = Key::new(session, message, call) else {
            return Ok(None);
        };
        let Some(app) = self.0.apps.lock().map_err(|_| Error::Closed)?.get(&key) else {
            return Ok(None);
        };
        let (Some(slot), Some(connection)) = (app.slot.upgrade(), app.connection.upgrade()) else {
            return Ok(None);
        };
        let Ok(_permit) = self.0.app_reads.try_acquire(1) else {
            return Ok(None);
        };
        let current = |state: &State| -> Result<bool, Error> {
            Ok(self.0.active_app_origin(state, &connection)
                && self
                    .0
                    .apps
                    .lock()
                    .map_err(|_| Error::Closed)?
                    .get(&key)
                    .is_some_and(|latest| Arc::ptr_eq(&app, &latest)))
        };
        {
            let state = slot.state.lock().await;
            if !current(&state)? {
                return Ok(None);
            }
        }
        let Some(resource) = connection.read_app_resource(&app.uri).await else {
            return Ok(None);
        };
        let state = slot.state.lock().await;
        if !current(&state)? {
            return Ok(None);
        }
        Ok(Some(AppView {
            resource_uri: app.uri.clone(),
            html: resource.html,
            tool: app.tool.clone(),
            input: app.input.clone(),
            output: app.output.clone(),
            csp: resource.csp,
            permissions: resource.permissions,
            prefers_border: resource.prefers_border,
        }))
    }
    pub async fn app_call_tool(
        &self,
        session: &session::Id,
        message: &session_message::Id,
        call: &LosslessString,
        tool: &str,
        args: &ycoding_schema::JsonValue,
    ) -> Result<Option<Value>, Error> {
        if tool.is_empty() || tool.len() > 256 || tool.chars().any(char::is_control) {
            return Ok(None);
        }
        let args: Value = match args {
            ycoding_schema::JsonValue::Null => Value::Object(serde_json::Map::new()),
            ycoding_schema::JsonValue::Object(_) => {
                let text = ycoding_schema::stringify_json(args);
                match serde_json::from_str(&text) {
                    Ok(value @ Value::Object(_)) => value,
                    _ => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        let Some(key) = Key::new(session, message, call) else {
            return Ok(None);
        };
        let Some(app) = self.0.apps.lock().map_err(|_| Error::Closed)?.get(&key) else {
            return Ok(None);
        };
        let (Some(slot), Some(connection)) = (app.slot.upgrade(), app.connection.upgrade()) else {
            return Ok(None);
        };
        let Ok(_permit) = self.0.app_reads.try_acquire(1) else {
            return Ok(None);
        };
        let current = |state: &State| -> Result<bool, Error> {
            Ok(self.0.active_app_origin(state, &connection)
                && self
                    .0
                    .apps
                    .lock()
                    .map_err(|_| Error::Closed)?
                    .get(&key)
                    .is_some_and(|latest| Arc::ptr_eq(&app, &latest)))
        };
        {
            let state = slot.state.lock().await;
            if !current(&state)? {
                return Ok(None);
            }
            let view = slot.view.borrow();
            let mut matches = view
                .tools
                .iter()
                .filter(|item| item.definition["name"].as_str() == Some(tool));
            let Some(found) = matches.next().filter(|_| matches.next().is_none()) else {
                return Ok(None);
            };
            if !app::app_callable(&found.definition) {
                return Ok(None);
            }
        }
        let raw = connection
            .call_tool_response(tool, args, None, None)
            .await?;
        let state = slot.state.lock().await;
        if !current(&state)? {
            return Ok(None);
        }
        Ok(app::output_for_app(&raw))
    }
    pub async fn app_read_resource(
        &self,
        session: &session::Id,
        message: &session_message::Id,
        call: &LosslessString,
        uri: &str,
    ) -> Result<Option<Value>, Error> {
        if uri.is_empty() || uri.len() > 2048 || uri.chars().any(char::is_control) {
            return Ok(None);
        }
        let Some(key) = Key::new(session, message, call) else {
            return Ok(None);
        };
        let Some(app) = self.0.apps.lock().map_err(|_| Error::Closed)?.get(&key) else {
            return Ok(None);
        };
        let (Some(slot), Some(connection)) = (app.slot.upgrade(), app.connection.upgrade()) else {
            return Ok(None);
        };
        let Ok(_permit) = self.0.app_reads.try_acquire(1) else {
            return Ok(None);
        };
        let current = |state: &State| -> Result<bool, Error> {
            Ok(self.0.active_app_origin(state, &connection)
                && self
                    .0
                    .apps
                    .lock()
                    .map_err(|_| Error::Closed)?
                    .get(&key)
                    .is_some_and(|latest| Arc::ptr_eq(&app, &latest)))
        };
        {
            let state = slot.state.lock().await;
            if !current(&state)? {
                return Ok(None);
            }
        }
        let raw = connection.read_resource(uri, None).await?;
        let state = slot.state.lock().await;
        if !current(&state)? {
            return Ok(None);
        }
        Ok(raw.and_then(|value| app::resource_for_app(&value)))
    }
    pub async fn prompt(
        &self,
        server: &str,
        name: &str,
        args: Value,
        signal: Option<watch::Receiver<bool>>,
    ) -> Result<Option<Value>, Error> {
        let Some(client) = self.client(server).await? else {
            return Ok(None);
        };
        match client.prompt(name, args, signal).await {
            Ok(value) => Ok(Some(value)),
            Err(Error::Cancelled) => Err(Error::Cancelled),
            Err(_) => Ok(None),
        }
    }
    pub async fn read_resource(
        &self,
        server: &str,
        uri: &str,
        signal: Option<watch::Receiver<bool>>,
    ) -> Result<Option<Value>, Error> {
        let Some(client) = self.client(server).await? else {
            return Ok(None);
        };
        match client.read_resource(uri, signal).await {
            Ok(value) => Ok(value.map(|mut value| {
                value["server"] = Value::String(server.into());
                value["uri"] = Value::String(uri.into());
                value
            })),
            Err(Error::Cancelled) => Err(Error::Cancelled),
            Err(_) => Ok(None),
        }
    }
    pub async fn resource_catalog(&self) -> Result<Value, Error> {
        let catalog = self.resource_catalog_typed().await?;
        serde_json::from_str(&ycoding_schema::stringify_json(&catalog.encode()))
            .map_err(|_| Error::InvalidResult("resource catalog"))
    }
    pub async fn resource_catalog_typed(&self) -> Result<ResourceCatalog, Error> {
        let mut slots = self.slots()?;
        slots.sort_by(|a, b| compare(&a.0, &b.0));
        let reads = stream::iter(slots)
            .map(|(name, slot)| async move {
                let Some(client) = self.client(&name).await? else {
                    return Ok::<_, Error>(None);
                };
                let generation = client.resource_generation();
                let (catalog, failure) =
                    server_catalog(&client, &name, generation.as_deref()).await;
                Ok(Some((slot, client, generation, catalog, failure)))
            })
            .buffered(8)
            .try_collect::<Vec<_>>()
            .await?;
        let mut resources = Vec::new();
        let mut templates = Vec::new();
        let mut failure = None;
        for (slot, client, generation, catalog, error) in reads.into_iter().flatten() {
            let state = slot.state.lock().await;
            if self.0.closed.load(Ordering::Acquire)
                || state.removed
                || client.is_closed()
                || !state
                    .client
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &client))
            {
                return Err(Error::Closed);
            }
            drop(state);
            if generation.as_ref().map(Arc::as_ptr)
                != client.resource_generation().as_ref().map(Arc::as_ptr)
            {
                return Err(Error::InvalidResult("resource catalog changed"));
            }
            resources.extend(catalog.resources);
            templates.extend(catalog.templates);
            failure = failure.or(error);
        }
        if resources.is_empty()
            && templates.is_empty()
            && let Some(error) = failure
        {
            return Err(error);
        }
        Ok(ResourceCatalog {
            resources,
            templates,
        })
    }
    pub async fn skill_catalog(&self) -> Result<Vec<mcp_skill::Entry>, Error> {
        let mut tasks = JoinSet::new();
        for (name, _) in self.slots()? {
            let service = self.clone();
            tasks.spawn(async move {
                let Some(client) = service.client(&name).await? else {
                    return Ok::<_, Error>(Vec::new());
                };
                Ok(client.skill_entries().await.unwrap_or_default())
            });
        }
        let mut entries = Vec::new();
        while let Some(result) = tasks.join_next().await {
            entries.extend(result.map_err(|_| Error::Closed)??);
        }
        entries.sort_by(|a, b| a.server.cmp(&b.server).then_with(|| a.uri.cmp(&b.uri)));
        Ok(entries)
    }
    pub async fn get_skill(&self, server: &str, uri: &str) -> Result<mcp_skill::Entry, Error> {
        let client = self
            .client(server)
            .await?
            .ok_or(Error::Skill(mcp_skill::Reason::ExtensionUnsupported))?;
        client.skill_entry(uri).await.map_err(|error| match error {
            Error::Skill(_) => error,
            Error::Rpc { code: -32602, .. } => Error::Skill(mcp_skill::Reason::NotFound),
            Error::Rpc { code: -32601, .. } => {
                Error::Skill(mcp_skill::Reason::ExtensionUnsupported)
            }
            _ => Error::Skill(mcp_skill::Reason::DecodeError),
        })
    }
    pub async fn read_skill_resource(
        &self,
        server: &str,
        entry: &mcp_skill::Entry,
        uri: &str,
    ) -> Result<mcp_skill::File, Error> {
        self.client(server)
            .await?
            .ok_or(Error::Skill(mcp_skill::Reason::ExtensionUnsupported))?
            .read_skill_resource(entry, uri)
            .await
    }
    pub async fn shutdown(&self) -> Result<(), Error> {
        self.0.closed.store(true, Ordering::Release);
        for (name, slot) in self.slots()? {
            let mut state = slot.state.lock().await;
            stop(&self.0, &name, &slot, &mut state).await?;
            if let Some(registration) = state.registration.take() {
                registration.dispose().map_err(|_| Error::Storage)?;
            }
            let _ = slot.ready.send_replace(true);
        }
        let mut tasks = std::mem::take(&mut *self.0.tasks.lock().map_err(|_| Error::Closed)?);
        tasks.abort_all();
        while let Some(result) = tasks.join_next().await {
            if let Err(error) = result
                && !error.is_cancelled()
            {
                return Err(Error::Closed);
            }
        }
        Ok(())
    }
}

impl Inner {
    fn active_app_origin(&self, state: &State, connection: &Arc<Connection>) -> bool {
        !self.closed.load(Ordering::Acquire)
            && !state.removed
            && state
                .client
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, connection))
            && connection.app_available()
    }
    fn detach_apps(&self, connection: &Arc<Connection>) {
        if let Ok(mut apps) = self.apps.lock() {
            apps.detach(connection);
        }
    }
    fn publish(&self, event: Event) {
        let data = match &event {
            Event::StatusChanged(server) => Some(crate::event_feed::Data::McpStatusChanged(
                Box::new(ycoding_schema::mcp_event::ServerData {
                    server: server.as_str().into(),
                }),
            )),
            Event::ResourcesChanged(server) => Some(crate::event_feed::Data::McpResourcesChanged(
                Box::new(ycoding_schema::mcp_event::ServerData {
                    server: server.as_str().into(),
                }),
            )),
            Event::PromptsChanged(_) => Some(crate::event_feed::Data::CommandUpdated(Box::new(
                ycoding_schema::command::Empty,
            ))),
            Event::ToolsChanged(_) | Event::Log { .. } => None,
        };
        if let Some(data) = data
            && self.event_source.emit(data).is_err()
        {
            eprintln!("MCP event publication failed");
        }
        let _ = self.events.try_broadcast(event);
    }
    fn spawn(&self, future: impl Future<Output = ()> + Send + 'static) -> Result<(), Error> {
        let mut tasks = self.tasks.lock().map_err(|_| Error::Closed)?;
        while let Some(result) = tasks.try_join_next() {
            result.map_err(|_| Error::Closed)?;
        }
        tasks.spawn(future);
        Ok(())
    }
}

fn slot(
    config: ServerConfig,
    authentication: Authentication,
    registration: Option<integration::Registration>,
) -> Arc<Slot> {
    let disabled = disabled(&config);
    let (view, _) = watch::channel(empty_view(if disabled {
        Status::Disabled
    } else {
        Status::Pending
    }));
    let (ready, _) = watch::channel(disabled);
    Arc::new(Slot {
        state: maitake_sync::Mutex::new(State {
            config,
            client: None,
            removed: false,
            held: false,
            registration,
        }),
        view,
        ready,
        authentication: watch::channel(authentication).0,
    })
}

fn registration(
    name: &str,
    config: &ServerConfig,
    hooks: &Hooks,
) -> Result<(Authentication, Option<integration::Registration>), Error> {
    let (ServerConfig::Remote(config), Some(registry)) = (config, &hooks.integrations) else {
        return Ok((Authentication::default(), None));
    };
    if matches!(config.oauth, Some(ycoding_schema::mcp::OAuth::Disabled)) {
        return Ok((Authentication::default(), None));
    }
    let id = super::oauth::integration_id(name, &config.url).map_err(|_| Error::Storage)?;
    let name = name.to_string();
    let config = config.clone();
    let credentials = hooks.credentials.clone();
    let integration_id = id.clone();
    let registration = registry.transform(move |draft| {
        draft.update(integration_id.clone(), |reference| reference.name = name.clone().into());
        let name = name.clone();
        let config = config.clone();
        let credentials = credentials.clone();
        draft.oauth(integration::OAuthImplementation {
            integration: integration_id.clone(),
            method: ycoding_schema::integration::OAuthMethod {
                id: ycoding_schema::integration_id::IntegrationMethodId::new(integration_id.clone()).expect("MCP integration ID"),
                label: name.clone().into(),
                prompts: None,
                remote: None,
            },
            authorize: Arc::new(move |_, profile| {
                let name = name.clone();
                let config = config.clone();
                let credentials = credentials.clone();
                Box::pin(async move {
                    let attempt = super::oauth::authorize_profile(&name, &config, credentials, profile.label)
                        .await.map_err(|_| crate::resources::credential::Error::Rejected)?;
                    Ok(integration::Authorization::automatic(
                        attempt.url().into(),
                        format!("Authorize {name} in your browser. This window will close automatically."),
                        Box::pin(async move { attempt.finish().await.map_err(|_| crate::resources::credential::Error::Rejected) }),
                        None, None,
                    ))
                })
            }),
            refresh: None,
            revoke: None,
            label: None,
        });
    }).map_err(|_| Error::Storage)?;
    Ok((
        Authentication {
            integration_id: Some(id),
        },
        Some(registration),
    ))
}
fn empty_view(status: Status) -> View {
    View {
        status,
        tools: Vec::new(),
        prompts: Vec::new(),
        instructions: None,
        tool_list_meta: None,
        tools_discovery_failed: false,
    }
}
fn disabled(config: &ServerConfig) -> bool {
    match config {
        ServerConfig::Local(config) => config.disabled == Some(true),
        ServerConfig::Remote(config) => config.disabled == Some(true),
    }
}
async fn ready(slot: &Slot) -> Result<(), Error> {
    let mut receiver = slot.ready.subscribe();
    loop {
        if *receiver.borrow_and_update() {
            return Ok(());
        }
        if receiver.changed().await.is_err() {
            return if *receiver.borrow_and_update() {
                Ok(())
            } else {
                Err(Error::Closed)
            };
        }
    }
}

struct Startup<'a> {
    inner: &'a Inner,
    name: &'a str,
    slot: &'a Slot,
    finished: bool,
}

impl Drop for Startup<'_> {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let _ = self
            .slot
            .view
            .send_replace(empty_view(Status::Failed("Connection interrupted".into())));
        let _ = self.slot.ready.send_replace(true);
        self.inner.publish(Event::StatusChanged(self.name.into()));
    }
}

async fn start(inner: &Arc<Inner>, name: &str, slot: &Arc<Slot>, state: &mut State) {
    if inner.closed.load(Ordering::Acquire) {
        let _ = slot.ready.send_replace(true);
        return;
    }
    if !inner.switches.mcp_servers() || !inner.definitions.capabilities.mcp.allows(&name.into()) {
        let _ = slot.view.send_replace(empty_view(Status::Disabled));
        let _ = slot.ready.send_replace(true);
        inner.publish(Event::StatusChanged(name.into()));
        return;
    }
    let _ = slot.ready.send_replace(false);
    let _ = slot.view.send_replace(empty_view(Status::Pending));
    inner.publish(Event::StatusChanged(name.into()));
    let mut startup = Startup {
        inner,
        name,
        slot,
        finished: false,
    };
    let mut tools_discovery_failed = false;
    let result = async {
        let connection = Connection::connect(
            name,
            &state.config,
            &inner.directory,
            &inner.version,
            &inner.environment,
            inner.hooks.clone(),
        )
        .await?;
        let tools = match connection.tool_catalog().await {
            Ok(tools) => tools,
            Err(error) => {
                tools_discovery_failed = true;
                connection.close().await?;
                return Err(error);
            }
        };
        Ok::<_, Error>((Arc::new(connection), tools))
    }
    .await;
    match result {
        Ok((connection, tools)) => {
            let codemode = match &state.config {
                ServerConfig::Local(config) => config.codemode,
                ServerConfig::Remote(config) => config.codemode,
            };
            let _ = slot.view.send_replace(View {
                status: Status::Connected,
                tools: tools
                    .items
                    .into_iter()
                    .map(|definition| Tool {
                        server: name.into(),
                        codemode,
                        definition,
                    })
                    .collect(),
                prompts: Vec::new(),
                instructions: connection.instructions.clone(),
                tool_list_meta: tools.first_page_meta,
                tools_discovery_failed: false,
            });
            state.client = Some(connection.clone());
            let mut notifications = connection.subscribe();
            let owner = Arc::downgrade(inner);
            let target = Arc::downgrade(slot);
            let name = name.to_string();
            inner.publish(Event::ToolsChanged(name.clone()));
            inner.publish(Event::ResourcesChanged(name.clone()));
            inner.publish(Event::StatusChanged(name.clone()));
            let started = inner.spawn(async move {
                let prompts = connection.prompts().await.unwrap_or_default();
                if let (Some(inner), Some(slot)) = (owner.upgrade(), target.upgrade()) {
                    let state = slot.state.lock().await;
                    if state
                        .client
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &connection))
                    {
                        slot.view.send_modify(|view| {
                            view.prompts = prompts
                                .into_iter()
                                .map(|mut value| {
                                    value["server"] = Value::String(name.clone());
                                    value
                                })
                                .collect()
                        });
                        inner.publish(Event::PromptsChanged(name.clone()));
                    }
                }
                loop {
                    let notification = futures_util::select_biased! {
                        () = connection.credential_revoked.cancelled().fuse() => None,
                        result = notifications.recv().fuse() => match result {
                            Ok(notification) if notification.method == "connection/closed" => None,
                            Ok(notification) => Some(notification),
                            Err(broadcast::RecvError::Overflowed(_)) => Some(Notification {
                                method: "catalog/resync".into(),
                                params: Value::Null,
                            }),
                            Err(_) => return,
                        },
                    };
                    let (Some(inner), Some(slot)) = (owner.upgrade(), target.upgrade()) else {
                        return;
                    };
                    let mut state = slot.state.lock().await;
                    if !state
                        .client
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &connection))
                    {
                        return;
                    }
                    let Some(notification) = notification else {
                        let revoked = connection.credential_revoked.is_cancelled();
                        let status = if revoked {
                            Status::NeedsAuth
                        } else {
                            Status::Failed("Connection closed".into())
                        };
                        state.client = None;
                        inner.detach_apps(&connection);
                        let _ = slot.view.send_replace(empty_view(status));
                        inner.publish(Event::ToolsChanged(name.clone()));
                        inner.publish(Event::ResourcesChanged(name.clone()));
                        inner.publish(Event::PromptsChanged(name.clone()));
                        inner.publish(Event::StatusChanged(name.clone()));
                        drop(state);
                        if revoked && connection.close().await.is_err() {
                            tracing::warn!(server = %name, "MCP revoked connection cleanup failed");
                        }
                        return;
                    };
                    match notification.method.as_str() {
                        "notifications/tools/list_changed" | "catalog/resync"
                            if connection.list_changed("tools")
                                || notification.method == "catalog/resync" =>
                        {
                            if let Ok(tools) = connection.tool_catalog().await {
                                slot.view.send_modify(|view| {
                                    view.tool_list_meta = tools.first_page_meta;
                                    view.tools = tools
                                        .items
                                        .into_iter()
                                        .map(|definition| Tool {
                                            server: name.clone(),
                                            codemode,
                                            definition,
                                        })
                                        .collect()
                                });
                                inner.publish(Event::ToolsChanged(name.clone()));
                            }
                        }
                        "notifications/prompts/list_changed"
                            if connection.list_changed("prompts") =>
                        {
                            let prompts = connection.prompts().await.unwrap_or_default();
                            slot.view.send_modify(|view| {
                                view.prompts = prompts
                                    .into_iter()
                                    .map(|mut value| {
                                        value["server"] = Value::String(name.clone());
                                        value
                                    })
                                    .collect()
                            });
                            inner.publish(Event::PromptsChanged(name.clone()));
                        }
                        "notifications/resources/list_changed"
                            if connection.list_changed("resources") =>
                        {
                            inner.publish(Event::ResourcesChanged(name.clone()))
                        }
                        "notifications/message" => inner.publish(Event::Log {
                            server: name.clone(),
                            params: notification.params,
                        }),
                        _ => (),
                    }
                }
            });
            if started.is_err() {
                state.client = None;
                let _ = slot.view.send_replace(empty_view(Status::Failed(
                    "MCP task ownership failed".into(),
                )));
            }
        }
        Err(error) => {
            let mut view = empty_view(if matches!(error, Error::NeedsAuth(_)) {
                Status::NeedsAuth
            } else {
                Status::Failed(error.to_string().into())
            });
            view.tools_discovery_failed = tools_discovery_failed;
            let _ = slot.view.send_replace(view);
            inner.publish(Event::StatusChanged(name.into()));
        }
    }
    startup.finished = true;
    let _ = slot.ready.send_replace(true);
}

async fn stop(inner: &Inner, name: &str, slot: &Slot, state: &mut State) -> Result<(), Error> {
    let Some(connection) = state.client.take() else {
        return Ok(());
    };
    inner.detach_apps(&connection);
    let _ = slot.view.send_replace(empty_view(Status::Pending));
    connection.close().await?;
    inner.publish(Event::ToolsChanged(name.into()));
    inner.publish(Event::ResourcesChanged(name.into()));
    inner.publish(Event::PromptsChanged(name.into()));
    Ok(())
}
async fn server_catalog(
    client: &Connection,
    name: &str,
    generation: Option<&ResourceGeneration>,
) -> (ResourceCatalog, Option<Error>) {
    let cache = match generation {
        Some(generation) => {
            let guard = generation.lock().await;
            if let Some(catalog) = guard.as_ref() {
                return (catalog.clone(), None);
            }
            Some(guard)
        }
        None => None,
    };
    let (listed, templated) = futures_util::join!(client.resources(), client.resource_templates());
    let mut failure = None;
    let mut bytes = 0;
    let catalog = ResourceCatalog {
        resources: catalog_section(listed, name, "uri", &mut failure, &mut bytes),
        templates: catalog_section(templated, name, "uriTemplate", &mut failure, &mut bytes),
    };
    if let Some(mut guard) = cache
        && failure.is_none()
        && catalog.resources.len() + catalog.templates.len() <= 1024
        && bytes <= 1024 * 1024
    {
        *guard = Some(catalog.clone());
    }
    (catalog, failure)
}

fn catalog_section<T: DomainDecode>(
    rows: Result<Vec<Value>, Error>,
    name: &str,
    uri: &'static str,
    failure: &mut Option<Error>,
    bytes: &mut usize,
) -> Vec<T> {
    let result = rows.and_then(|mut items| {
        items.sort_by(|a, b| catalog_compare(a, b, uri));
        for item in &mut items {
            item["server"] = Value::String(name.to_owned());
        }
        let encoded = Value::Array(items).to_string();
        *bytes += encoded.len();
        let value = ycoding_schema::parse_json(&encoded)
            .map_err(|_| Error::InvalidResult("resource catalog"))?;
        Vec::<T>::decode(&value).map_err(|_| Error::InvalidResult("resource catalog"))
    });
    match result {
        Ok(rows) => rows,
        Err(error) => {
            let reason = match &error {
                Error::Timeout => "timeout",
                Error::Rpc { .. } => "rpc",
                Error::InvalidResult(_) => "invalid_result",
                Error::Closed => "closed",
                _ => "unavailable",
            };
            tracing::warn!(
                section = uri,
                reason,
                "MCP resource catalog section unavailable"
            );
            failure.get_or_insert(error);
            Vec::new()
        }
    }
}

fn catalog_compare(first: &Value, second: &Value, uri: &str) -> std::cmp::Ordering {
    ["name", uri]
        .into_iter()
        .map(|key| {
            compare(
                first[key].as_str().unwrap_or_default(),
                second[key].as_str().unwrap_or_default(),
            )
        })
        .find(|order| !order.is_eq())
        .unwrap_or(std::cmp::Ordering::Equal)
}
fn compare(first: &str, second: &str) -> std::cmp::Ordering {
    crate::platform::filesystem::collation::compare(
        &first.encode_utf16().collect::<Vec<_>>(),
        &second.encode_utf16().collect::<Vec<_>>(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        exec::{TaskHandle, spawn_local, timeout},
        resources::mcp::client::Content,
    };
    use async_lock::Barrier;
    use compio::{
        BufResult,
        io::{AsyncRead, AsyncWriteExt},
        net::TcpListener,
    };
    use serde_json::json;
    use std::{sync::atomic::AtomicUsize, time::Duration};
    use ycoding_schema::{DomainDecode, parse_json};

    struct MockMcpHttpServer {
        url: String,
        init_count: Arc<AtomicUsize>,
        task: TaskHandle<()>,
    }

    impl MockMcpHttpServer {
        async fn spawn(
            name: &'static str,
            resource_barrier: Option<Arc<Barrier>>,
            skill_barrier: Option<Arc<Barrier>>,
        ) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/mcp", listener.local_addr().unwrap());
            let init_count = Arc::new(AtomicUsize::new(0));
            let inits = Arc::clone(&init_count);
            let task = spawn_local(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        break;
                    };
                    let inits = Arc::clone(&inits);
                    let resource_barrier = resource_barrier.clone();
                    let skill_barrier = skill_barrier.clone();
                    spawn_local(async move {
                        let mut request = Vec::new();
                        let mut buffer = Vec::with_capacity(2048);
                        let headers_end = loop {
                            buffer.clear();
                            let BufResult(res, returned) = stream.read(buffer).await;
                            buffer = returned;
                            let Ok(length) = res else {
                                return;
                            };
                            if length == 0 {
                                return;
                            }
                            request.extend_from_slice(&buffer[..length]);
                            if let Some(offset) =
                                request.windows(4).position(|window| window == b"\r\n\r\n")
                            {
                                break offset + 4;
                            }
                        };
                        let headers = String::from_utf8(request[..headers_end].to_vec()).unwrap();
                        let method = headers.split_whitespace().next().unwrap_or("");
                        let length = headers
                            .lines()
                            .find_map(|line| {
                                line.split_once(':')
                                    .filter(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                                    .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        while request.len() < headers_end + length {
                            buffer.clear();
                            let BufResult(res, returned) = stream.read(buffer).await;
                            buffer = returned;
                            let Ok(n) = res else {
                                return;
                            };
                            if n == 0 {
                                return;
                            }
                            request.extend_from_slice(&buffer[..n]);
                        }
                        let body = if length == 0 {
                            Value::Null
                        } else {
                            serde_json::from_slice(&request[headers_end..headers_end + length])
                                .unwrap_or(Value::Null)
                        };
                        let (status, payload) = if method != "POST" {
                            (405, String::new())
                        } else if body.get("id").is_none() {
                            (202, String::new())
                        } else {
                            let rpc_method = body["method"].as_str().unwrap_or("");
                            let result = match rpc_method {
                                "initialize" => {
                                    inits.fetch_add(1, Ordering::SeqCst);
                                    Ok(json!({
                                        "protocolVersion": "2025-11-25",
                                        "serverInfo": {"name": name, "version": "1"},
                                        "capabilities": {
                                            "tools": {},
                                            "resources": {},
                                            "extensions": {
                                                "io.modelcontextprotocol/skills": {"directoryRead": true}
                                            }
                                        }
                                    }))
                                }
                                "tools/list" => Ok(json!({
                                    "tools": [{
                                        "name": "ping",
                                        "inputSchema": {"type": "object"}
                                    }]
                                })),
                                "tools/call" => Ok(json!({
                                    "content": [{"type": "text", "text": format!("pong-{name}")}]
                                })),
                                "resources/list" => {
                                    if let Some(barrier) = resource_barrier {
                                        barrier.wait().await;
                                    }
                                    Ok(json!({
                                        "resources": [{"name": name, "uri": format!("test://{name}")}]
                                    }))
                                }
                                "resources/templates/list" => Ok(json!({"resourceTemplates": []})),
                                "skills/list" => {
                                    if let Some(barrier) = skill_barrier {
                                        barrier.wait().await;
                                    }
                                    Ok(json!({
                                        "resultType": "complete",
                                        "ttlMs": 0,
                                        "cacheScope": "server",
                                        "skills": []
                                    }))
                                }
                                _ => Err(-32601),
                            };
                            let response = match result {
                                Ok(result) => json!({
                                    "jsonrpc": "2.0",
                                    "id": body["id"],
                                    "result": result
                                }),
                                Err(code) => json!({
                                    "jsonrpc": "2.0",
                                    "id": body["id"],
                                    "error": {"code": code, "message": "Method not found"}
                                }),
                            };
                            (200, response.to_string())
                        };
                        let response = format!(
                            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                            payload.len()
                        );
                        let _ = stream.write_all(response.into_bytes()).await;
                    })
                    .detach();
                }
            });
            Self {
                url,
                init_count,
                task,
            }
        }

        fn config(&self) -> ServerConfig {
            ServerConfig::decode(
                &parse_json(
                    &json!({"type": "remote", "url": self.url, "oauth": false}).to_string(),
                )
                .unwrap(),
            )
            .unwrap()
        }
    }

    impl Drop for MockMcpHttpServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    #[compio::test]
    async fn pinned_local_calls_never_follow_a_replacement_or_another_directory() {
        let directory = std::env::temp_dir().join(format!("ycoding-pin-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let table = directory.join("fixture.json");
        let log = directory.join("methods.jsonl");
        let tool = json!({"name":"status","inputSchema":{"type":"object"}});
        std::fs::write(&table, json!({"log":log,"capabilities":{"tools":{}},"responses":{"tools/list":{"":{"tools":[tool]}}}}).to_string()).unwrap();
        let server = ServerConfig::decode(&parse_json(&json!({"type":"local","command":["python3",concat!(env!("CARGO_MANIFEST_DIR"),"/tests/mcp_table.py"),table]}).to_string()).unwrap()).unwrap();
        let service = Service::new(
            &[],
            directory.clone(),
            "1".into(),
            BTreeMap::new(),
            Hooks::default(),
        )
        .unwrap();
        service.add("minutes", server.clone()).await.unwrap();
        let ServerConfig::Local(config) = service.0.definitions.resolve(server) else {
            unreachable!()
        };
        let pin = service
            .local_connection("minutes", &directory, &config)
            .await
            .unwrap();
        assert!(
            service
                .local_connection("minutes", &directory.join("other"), &config)
                .await
                .is_err()
        );
        let mut different = config.clone();
        different.command.push("different".into());
        assert!(
            service
                .local_connection("minutes", &directory, &different)
                .await
                .is_err()
        );
        service.connect("minutes").await.unwrap();
        assert!(!Arc::ptr_eq(
            &pin,
            &service
                .local_connection("minutes", &directory, &config)
                .await
                .unwrap()
        ));
        let next = service.tools().await.unwrap();
        assert_eq!(next.len(), 1);
        let result = service
            .call_registered_tool(
                "minutes",
                "status",
                &next[0].definition,
                json!({}),
                None,
                |client| Arc::ptr_eq(client, &pin),
            )
            .await;
        assert!(matches!(result, Err(Error::Cancelled)));
        assert!(!std::fs::read_to_string(log).unwrap().contains("tools/call"));
        service.disconnect("minutes").await.unwrap();
        assert!(
            service
                .local_connection("minutes", &directory, &config)
                .await
                .is_err()
        );
        service.shutdown().await.unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[compio::test]
    async fn catalogs_fetch_connected_servers_concurrently() {
        let resource_barrier = Arc::new(Barrier::new(2));
        let skill_barrier = Arc::new(Barrier::new(2));
        let first = MockMcpHttpServer::spawn(
            "alpha",
            Some(Arc::clone(&resource_barrier)),
            Some(Arc::clone(&skill_barrier)),
        )
        .await;
        let second =
            MockMcpHttpServer::spawn("beta", Some(resource_barrier), Some(skill_barrier)).await;
        let service = Service::new(
            &[],
            std::env::temp_dir(),
            "1".into(),
            BTreeMap::new(),
            Hooks::default(),
        )
        .unwrap();
        service.add("alpha", first.config()).await.unwrap();
        service.add("beta", second.config()).await.unwrap();

        let resources = timeout(Duration::from_secs(5), service.resource_catalog())
            .await
            .expect("resource_catalog must run concurrently across servers")
            .unwrap();
        assert_eq!(resources["resources"].as_array().unwrap().len(), 2);

        let skills = timeout(Duration::from_secs(5), service.skill_catalog())
            .await
            .expect("skill_catalog must run concurrently across servers")
            .unwrap();
        assert!(skills.is_empty());

        service.shutdown().await.unwrap();
    }

    #[compio::test]
    async fn call_tool_lazy_reconnects_after_connection_closed() {
        let server = MockMcpHttpServer::spawn("reconn", None, None).await;
        let service = Service::new(
            &[],
            std::env::temp_dir(),
            "1".into(),
            BTreeMap::new(),
            Hooks::default(),
        )
        .unwrap();
        service.add("reconn", server.config()).await.unwrap();
        assert_eq!(server.init_count.load(Ordering::SeqCst), 1);

        let slot = service.require("reconn").unwrap();
        {
            let mut state = slot.state.lock().await;
            if let Some(client) = state.client.take() {
                client.close().await.unwrap();
            }
            let _ = slot
                .view
                .send_replace(empty_view(Status::Failed("Connection closed".into())));
        }
        assert_eq!(
            service.servers().unwrap()[0].status,
            Status::Failed("Connection closed".into())
        );

        let result = service
            .call_tool("reconn", "ping", json!({}), None)
            .await
            .unwrap();
        assert_eq!(result.content, vec![Content::Text("pong-reconn".into())]);
        assert_eq!(server.init_count.load(Ordering::SeqCst), 2);
        assert_eq!(service.servers().unwrap()[0].status, Status::Connected);

        {
            let mut state = slot.state.lock().await;
            if let Some(client) = state.client.take() {
                client.close().await.unwrap();
            }
            let _ = slot
                .view
                .send_replace(empty_view(Status::Failed("Other failure".into())));
        }
        assert!(
            service
                .call_tool("reconn", "ping", json!({}), None)
                .await
                .is_err()
        );
        assert_eq!(server.init_count.load(Ordering::SeqCst), 2);

        service.shutdown().await.unwrap();
    }
}
