use super::{
    control::Signal,
    core_adapter::{DirectMcpEndpoint, StdioContext},
    dot_events::{self, DotEventRouter},
    dot_projects::{self, DotProjects},
    error::{HandlerError, RpcError},
    handler::{BodyDeltaSink, Boxed, HttpBodyStream, HttpContext, HttpOutcome},
    types::{HttpBodyDelta, HttpHeader, HttpRequestParams, HttpResponse},
};
use crate::{
    Dispatcher, Environment, Locations,
    connector::mcp::{self, DirectFuture, DirectTools, direct_catalog, direct_outcome},
    convert,
};
use prost::Message;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use ycoding_core::{
    cca::executor::Executor,
    dots::native::direct::{Authority, Grant},
    session::store,
    tools::{
        code_mode::Cancellation,
        context::CurrentCheck,
        external::{self, SessionResolver},
        registry::Failure,
    },
    ycoding_ai::llm::{ToolDefinition, ToolOutput},
    ycoding_schema::{
        JsonObject, JsonValue, LosslessString, ObjectEncoder, session, stringify_json,
        tool_invocation,
    },
};
use ycoding_protocol::{OPERATIONS, v5};

static NEXT: AtomicU64 = AtomicU64::new(1);

pub struct Runtime {
    sessions: store::Service,
    dispatcher: Arc<Dispatcher>,
    environment: Arc<Environment>,
    service: external::Service,
    events: Option<super::native_events::Runtime>,
    dot_events: Option<DotEventRouter>,
    dot_projects: DotProjects,
}

impl Runtime {
    pub fn new(
        sessions: store::Service,
        locations: Locations,
        dispatcher: Arc<Dispatcher>,
        environment: Arc<Environment>,
    ) -> Self {
        Self {
            sessions: sessions.clone(),
            dispatcher: dispatcher.clone(),
            environment: environment.clone(),
            service: external::Service::new(
                sessions,
                Arc::new(mcp::DirectControls::new(dispatcher, environment)),
                Arc::new(Resolver { locations }),
            ),
            events: None,
            dot_events: None,
            dot_projects: DotProjects::new(),
        }
    }

    pub fn with_events(mut self, events: super::native_events::Runtime) -> Self {
        self.events = Some(events);
        self
    }

    pub fn with_dot_events(mut self, dot_events: DotEventRouter) -> Self {
        self.dot_events = Some(dot_events);
        self
    }

    #[cfg(test)]
    pub fn endpoint(&self, executor: Executor) -> Arc<dyn DirectMcpEndpoint> {
        self.endpoint_with_environment(executor, "local".into())
    }

    pub fn endpoint_with_environment(
        &self,
        executor: Executor,
        environment_id: String,
    ) -> Arc<dyn DirectMcpEndpoint> {
        let dot_events = self.dot_events.clone().or_else(|| {
            self.environment.services.core.as_ref().map(|core| {
                let router = DotEventRouter::local(core.events.clone(), self.sessions.clone())
                    .with_locations(core.locations.clone(), core.orchestration.clone());
                match core.coordination_runtime.clone() {
                    Some(runtime) => router.with_board_reader(dot_events::board_reader(runtime)),
                    None => router,
                }
            })
        });
        Arc::new(Endpoint {
            executor,
            sessions: self.sessions.clone(),
            dispatcher: self.dispatcher.clone(),
            environment: self.environment.clone(),
            environment_id,
            connection_id: format!(
                "dots-mcp-{}-{}",
                self.environment.services.identity.source_epoch,
                NEXT.fetch_add(1, Ordering::Relaxed)
            ),
            authority: async_lock::OnceCell::new(),
            service: self.service.clone(),
            events: self
                .events
                .as_ref()
                .map(super::native_events::Runtime::connection),
            dot_events,
            dot_projects: self.dot_projects.clone(),
            active: Arc::new(ActiveRequests::default()),
            next_read: AtomicU64::new(1),
        })
    }
}

struct Resolver {
    locations: Locations,
}

impl SessionResolver for Resolver {
    fn catalog<'a>(
        &'a self,
        target: &'a session::Id,
        current: CurrentCheck,
        cancellation: Cancellation,
    ) -> external::ExternalFuture<'a, external::CatalogScope> {
        Box::pin(async move {
            current().await?;
            if cancellation.is_cancelled() {
                return Err(Failure::Cancelled);
            }
            let (session, services) = self
                .locations
                .session_async(target)
                .await
                .map_err(|_| Failure::Defect("Session Location is unavailable".into()))?;
            let runner = services
                .production
                .as_ref()
                .map(|production| &production.runner)
                .or_else(|| {
                    services
                        .standalone
                        .as_ref()
                        .map(|standalone| &standalone.runner)
                })
                .ok_or_else(|| Failure::Defect("Session runner is unavailable".into()))?;
            runner
                .external_catalog(&session, current)
                .map_err(|_| Failure::Defect("Session tools are unavailable".into()))
        })
    }

    fn resolve<'a>(
        &'a self,
        target: &'a session::Id,
        source: tool_invocation::Source,
        current: CurrentCheck,
        cancellation: Cancellation,
    ) -> external::ExternalFuture<'a, external::Scope> {
        Box::pin(async move {
            current().await?;
            let (session, services) = self
                .locations
                .session_async(target)
                .await
                .map_err(|_| Failure::Defect("Session Location is unavailable".into()))?;
            let runner = services
                .production
                .as_ref()
                .map(|production| &production.runner)
                .or_else(|| {
                    services
                        .standalone
                        .as_ref()
                        .map(|standalone| &standalone.runner)
                })
                .ok_or_else(|| Failure::Defect("Session runner is unavailable".into()))?;
            runner
                .external_scope(&session, source, current, cancellation)
                .map_err(|_| Failure::Defect("Session tools are unavailable".into()))
        })
    }
}

struct Endpoint {
    executor: Executor,
    sessions: store::Service,
    dispatcher: Arc<Dispatcher>,
    environment: Arc<Environment>,
    environment_id: String,
    connection_id: String,
    authority: async_lock::OnceCell<Arc<Authority>>,
    service: external::Service,
    events: Option<super::native_events::Connection>,
    dot_events: Option<DotEventRouter>,
    dot_projects: DotProjects,
    active: Arc<ActiveRequests>,
    next_read: AtomicU64,
}

#[derive(Clone)]
struct Active {
    id: LosslessString,
    cancellation: Cancellation,
}

#[derive(Default)]
struct ActiveRequests(Mutex<BTreeMap<String, Active>>);

struct ActiveRequest {
    active: Arc<ActiveRequests>,
    wire_id: String,
    retirement: ycoding_core::exec::TaskHandle<()>,
}

impl ActiveRequests {
    fn begin(
        self: &Arc<Self>,
        wire_id: String,
        active: Active,
        mut retirement: ycoding_core::exec::TaskHandle<()>,
    ) -> Result<ActiveRequest, ()> {
        let mut requests = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if requests.contains_key(&wire_id) {
            retirement.abort();
            return Err(());
        }
        requests.insert(wire_id.clone(), active);
        drop(requests);
        Ok(ActiveRequest {
            active: self.clone(),
            wire_id,
            retirement,
        })
    }

    fn get(&self, wire_id: &str) -> Option<Active> {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(wire_id)
            .cloned()
    }

    fn cancel(&self, wire_id: &str) -> Option<Active> {
        let active = self.get(wire_id)?;
        active.cancellation.cancel();
        Some(active)
    }
}

impl Drop for ActiveRequest {
    fn drop(&mut self) {
        self.retirement.abort();
        self.active
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.wire_id);
    }
}

impl Endpoint {
    async fn authority(&self) -> Result<&Arc<Authority>, Failure> {
        self.authority
            .get_or_try_init(|| async {
                self.executor
                    .direct_authority(&self.connection_id)
                    .await
                    .map_err(|_| Failure::Cancelled)?
                    .ok_or(Failure::Cancelled)
            })
            .await
    }

    async fn grant(&self, target: Option<&session::Id>) -> Result<Grant, Failure> {
        self.authority()
            .await?
            .grant(target)
            .await
            .map_err(|_| Failure::Cancelled)
    }

    async fn grant_unresolved_root(&self, target: &session::Id) -> Result<Grant, Failure> {
        self.authority()
            .await?
            .grant_unresolved_root(target)
            .await
            .map_err(|_| Failure::Cancelled)
    }

    async fn invoke(
        &self,
        request_id: &JsonValue,
        name: &str,
        arguments: &JsonValue,
        context: &StdioContext,
    ) -> (JsonValue, bool) {
        let wire_id = active_wire_id(context, request_id);
        let target = field(arguments, "sessionID")
            .and_then(text)
            .and_then(|id| session::Id::new(id).ok());
        if let Some(target) = target.as_ref()
            && !mcp::direct_unresolved_root(name)
            && !mcp::DirectControls::is_mutating(name)
        {
            match self
                .authority()
                .await
                .and_then(|authority| authority.current())
            {
                Ok(()) => {}
                Err(error) => return failure(error),
            }
            if matches!(self.sessions.get_async(target).await, Ok(None)) {
                return session_not_found(target);
            }
        }
        let grant_target = if dot_events::matches_tool(name) || dot_projects::matches_tool(name) {
            None
        } else {
            target.as_ref()
        };
        let grant = match grant_target {
            Some(target) if mcp::direct_unresolved_root(name) => {
                self.grant_unresolved_root(target).await
            }
            other => self.grant(other).await,
        };
        let grant = match grant {
            Ok(grant) => grant,
            Err(error) => return failure(error),
        };
        let id = if matches!(name, "session_tool_call" | "task_delegate") {
            match field(arguments, "requestID").and_then(text) {
                Some(id) if !id.is_empty() => LosslessString::from(id),
                _ => return invalid("requestID must be nonempty text"),
            }
        } else {
            let fresh_read = format!(
                "{}-read-{}",
                self.connection_id,
                self.next_read.fetch_add(1, Ordering::Relaxed)
            );
            match mcp::direct_application_id(name, arguments, &fresh_read) {
                Ok(id) => id,
                Err(()) => return invalid("requestID must be nonempty text"),
            }
        };
        let cancellation = Cancellation::default();
        let link = grant.cancelled();
        let request = cancellation.clone();
        let retirement = ycoding_core::exec::spawn(async move {
            link.cancelled().await;
            request.cancel();
        });
        let Ok(_active) = self.active.begin(
            wire_id,
            Active {
                id: id.clone(),
                cancellation: cancellation.clone(),
            },
            retirement,
        ) else {
            return invalid("JSON-RPC request ID is already active");
        };
        if name == "task_delegate" {
            let Some(router) = &self.dot_events else {
                return invalid("Delegation requires a connected Dot");
            };
            let Ok(authority) = self.authority().await else {
                return failure(Failure::Cancelled);
            };
            let caller = dot_events::delegation::Caller {
                environment: &self.environment,
                environment_id: &self.environment_id,
                context,
                authority,
                grant,
                cancellation,
            };
            return direct_outcome(match router.delegate(arguments, caller).await {
                Ok(structured) => external::Outcome::Completed(ToolOutput {
                    structured,
                    content: Vec::new(),
                }),
                Err(error) => error,
            });
        }
        if dot_events::matches_tool(name) {
            let Some(router) = self.dot_events.as_ref() else {
                return failure(Failure::Cancelled);
            };
            let native_pair = match (&self.events, self.authority().await) {
                (Some(connection), Ok(authority)) => Some((connection, authority.as_ref())),
                _ => None,
            };
            if let Some(outcome) = router
                .call(name, arguments, context, native_pair, cancellation.clone())
                .await
            {
                return outcome;
            }
        }
        if dot_projects::matches_tool(name) {
            let external = crate::dispatch::ExternalAdmission::new(grant.admission().clone(), None);
            let lifecycle = grant.lifecycle().clone();
            if let Some(outcome) = self
                .dot_projects
                .call(
                    name,
                    arguments,
                    context,
                    &self.environment_id,
                    &self.dispatcher,
                    &self.environment,
                    self.dot_events.as_ref(),
                    Some(external),
                    Some(lifecycle),
                )
                .await
            {
                return outcome;
            }
        }
        self.invoke_granted(grant, id, name, arguments, target, cancellation)
            .await
    }

    async fn invoke_granted(
        &self,
        grant: Grant,
        id: LosslessString,
        name: &str,
        arguments: &JsonValue,
        target: Option<session::Id>,
        cancellation: Cancellation,
    ) -> (JsonValue, bool) {
        if name == "session_tools_list" {
            let Some(target) = target else {
                return invalid("sessionID must name a Session");
            };
            let base = match self
                .service
                .catalog(None, None, grant.current(), cancellation.clone())
                .await
            {
                Ok(catalog) => catalog,
                Err(_) => return invalid("Session tools are unavailable"),
            };
            let base = base
                .tools
                .into_iter()
                .map(|tool| tool.name)
                .collect::<BTreeSet<_>>();
            return match self
                .service
                .catalog(
                    Some(&target),
                    Some(grant.admission().clone()),
                    grant.current(),
                    cancellation,
                )
                .await
            {
                Ok(catalog) => direct_outcome(external::Outcome::Completed(ToolOutput {
                    structured: direct_catalog(
                        catalog
                            .tools
                            .into_iter()
                            .filter(|tool| !base.contains(&tool.name))
                            .collect(),
                    ),
                    content: Vec::new(),
                })),
                Err(_) => invalid("Session tools are unavailable"),
            };
        }
        let (tool, input) = if name == "session_tool_call" {
            let Some(name) = field(arguments, "name").and_then(text) else {
                return invalid("name must be nonempty text");
            };
            let Some(input) = field(arguments, "input") else {
                return invalid("input must be an object");
            };
            let Some(target) = target.as_ref() else {
                return invalid("sessionID must name a Session");
            };
            let base = match self
                .service
                .catalog(None, None, grant.current(), cancellation.clone())
                .await
            {
                Ok(catalog) => catalog
                    .tools
                    .into_iter()
                    .map(|tool| tool.name)
                    .collect::<BTreeSet<_>>(),
                Err(_) => return invalid("Session tools are unavailable"),
            };
            let available = match self
                .service
                .catalog(
                    Some(target),
                    Some(grant.admission().clone()),
                    grant.current(),
                    cancellation.clone(),
                )
                .await
            {
                Ok(catalog) => catalog
                    .tools
                    .into_iter()
                    .any(|tool| tool.name.as_str() == Some(name) && !base.contains(&tool.name)),
                Err(_) => return invalid("Session tools are unavailable"),
            };
            if !available {
                return invalid("name is not an available Session tool");
            }
            (LosslessString::from(name), input.clone())
        } else {
            (LosslessString::from(name), arguments.clone())
        };
        let principal = match grant.principal(&id) {
            Ok(principal) => principal,
            Err(_) => return invalid("request identity is invalid"),
        };
        match self
            .service
            .invoke(
                &principal,
                external::Request {
                    id,
                    target,
                    name: tool,
                    input,
                },
                grant.current(),
                cancellation,
            )
            .await
        {
            Ok(outcome) => direct_outcome(outcome),
            Err(ycoding_core::tools::external::Error::Request) => {
                invalid("Tool request identity or name is invalid")
            }
            Err(ycoding_core::tools::external::Error::Conflict) => direct_outcome(
                external::Outcome::Failed(ycoding_core::ycoding_schema::session_error::Error {
                    r#type: "tool.conflict".into(),
                    message: "Request identity conflicts with an existing invocation".into(),
                }),
            ),
            Err(error) => direct_outcome(external::Outcome::Failed(
                ycoding_core::ycoding_schema::session_error::Error {
                    r#type: "tool.unavailable".into(),
                    message: format!("Tool invocation failed: {error:?}").into(),
                },
            )),
        }
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if let Some(authority) = self.authority.get() {
            authority.retire();
        }
        for active in self
            .active
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
        {
            active.cancellation.cancel();
        }
    }
}

struct ScopedEndpoint<'a> {
    endpoint: &'a Endpoint,
    context: StdioContext,
    origin: Option<String>,
}

impl DirectTools for ScopedEndpoint<'_> {
    fn authorize(&self) -> DirectFuture<'_, bool> {
        Box::pin(async move {
            self.endpoint
                .authority()
                .await
                .and_then(|authority| authority.current())
                .is_ok()
        })
    }

    fn list(&self) -> DirectFuture<'_, Result<JsonValue, ()>> {
        Box::pin(async move {
            let grant = match self.endpoint.grant(None).await {
                Ok(grant) => grant,
                Err(_) => return Err(()),
            };
            let mut tools = match self
                .endpoint
                .service
                .catalog(None, None, grant.current(), grant.cancelled())
                .await
            {
                Ok(catalog) => catalog.tools,
                Err(_) => return Err(()),
            };
            let mut names = tools
                .iter()
                .map(|tool| tool.name.clone())
                .collect::<BTreeSet<_>>();
            let has_dot_delivery = self
                .endpoint
                .dot_events
                .as_ref()
                .is_some_and(DotEventRouter::has_dot_delivery);
            let mut extra = extra_definitions(has_dot_delivery);
            if has_dot_delivery && self.origin.is_some() {
                extra.push(dot_events::delegation::definition());
            }
            if extra.iter().any(|tool| !names.insert(tool.name.clone())) {
                return Err(());
            }
            tools.extend(extra);
            tools.sort_by(|left, right| left.name.cmp(&right.name));
            Ok(direct_catalog(tools))
        })
    }

    fn call<'a>(
        &'a self,
        request_id: &'a JsonValue,
        name: &'a str,
        arguments: &'a JsonValue,
    ) -> DirectFuture<'a, (JsonValue, bool)> {
        Box::pin(async move {
            if name == "task_delegate"
                && (self.origin.is_none() || self.context.thread_id != self.origin)
            {
                return invalid("Delegation requires the original executor thread");
            }
            self.endpoint
                .invoke(request_id, name, arguments, &self.context)
                .await
        })
    }

    fn cancel<'a>(&'a self, request_id: &'a JsonValue) -> DirectFuture<'a, ()> {
        Box::pin(async move {
            let wire_id = active_wire_id(&self.context, request_id);
            let Some(active) = self.endpoint.active.cancel(&wire_id) else {
                return;
            };
            let id = active.id;
            let Ok(grant) = self.endpoint.grant(None).await else {
                return;
            };
            let Ok(principal) = grant.principal(&id) else {
                return;
            };
            let _ = self
                .endpoint
                .service
                .cancel(&principal, &id, grant.current())
                .await;
        })
    }

    fn event_capability(&self) -> DirectFuture<'_, bool> {
        Box::pin(async move {
            let (Some(events), Ok(authority)) =
                (&self.endpoint.events, self.endpoint.authority().await)
            else {
                return false;
            };
            events.capability(authority).await
        })
    }

    fn event_list(
        &self,
    ) -> DirectFuture<
        '_,
        Result<
            ycoding_core::ycoding_schema::mcp_events::ListResult,
            ycoding_core::ycoding_schema::mcp_events::Failure,
        >,
    > {
        Box::pin(async move {
            let events = self
                .endpoint
                .events
                .as_ref()
                .ok_or_else(event_unavailable)?;
            let authority = self
                .endpoint
                .authority()
                .await
                .map_err(|_| event_unavailable())?;
            events.list(authority).await
        })
    }

    fn event_subscribe<'a>(
        &'a self,
        _: &'a JsonValue,
        input: ycoding_core::ycoding_schema::mcp_events::Subscribe,
    ) -> DirectFuture<
        'a,
        Result<
            ycoding_core::ycoding_schema::mcp_events::Subscription,
            ycoding_core::ycoding_schema::mcp_events::Failure,
        >,
    > {
        Box::pin(async move {
            let events = self
                .endpoint
                .events
                .as_ref()
                .ok_or_else(event_unavailable)?;
            let authority = self
                .endpoint
                .authority()
                .await
                .map_err(|_| event_unavailable())?;
            events.subscribe(authority, input).await
        })
    }

    fn event_unsubscribe<'a>(
        &'a self,
        _: &'a JsonValue,
        input: ycoding_core::ycoding_schema::mcp_events::Unsubscribe,
    ) -> DirectFuture<'a, Result<(), ycoding_core::ycoding_schema::mcp_events::Failure>> {
        Box::pin(async move {
            let events = self
                .endpoint
                .events
                .as_ref()
                .ok_or_else(event_unavailable)?;
            let authority = self
                .endpoint
                .authority()
                .await
                .map_err(|_| event_unavailable())?;
            events.unsubscribe(authority, input).await
        })
    }
}

pub(crate) struct LocalDirectTools {
    dispatcher: Arc<Dispatcher>,
    environment: Arc<Environment>,
    controls: mcp::DirectControls,
    dot_events: Option<DotEventRouter>,
    dot_projects: DotProjects,
    active: Arc<ActiveRequests>,
    next_read: AtomicU64,
}

impl LocalDirectTools {
    pub(crate) fn all_definitions() -> Vec<ToolDefinition> {
        Self::definitions_for(false)
    }

    fn definitions_for(has_dot_delivery: bool) -> Vec<ToolDefinition> {
        let mut tools = mcp::DirectControls::definitions();
        let mut names = tools
            .iter()
            .map(|tool| tool.name.clone())
            .collect::<BTreeSet<_>>();
        let extra = extra_definitions(has_dot_delivery);
        for tool in extra {
            if names.insert(tool.name.clone()) {
                tools.push(tool);
            }
        }
        tools.sort_by(|left, right| left.name.cmp(&right.name));
        tools
    }

    pub(crate) fn new(
        dispatcher: Arc<Dispatcher>,
        environment: Arc<Environment>,
        dot_events: Option<DotEventRouter>,
    ) -> Self {
        let controls = mcp::DirectControls::new(dispatcher.clone(), environment.clone());
        let dot_events = dot_events.or_else(|| {
            environment.services.core.as_ref().map(|core| {
                let router = DotEventRouter::local(core.events.clone(), core.sessions.clone())
                    .with_locations(core.locations.clone(), core.orchestration.clone());
                match core.coordination_runtime.clone() {
                    Some(runtime) => router.with_board_reader(dot_events::board_reader(runtime)),
                    None => router,
                }
            })
        });
        Self {
            dispatcher,
            environment,
            controls,
            dot_events,
            dot_projects: DotProjects::new(),
            active: Arc::new(ActiveRequests::default()),
            next_read: AtomicU64::new(1),
        }
    }

    fn environment_id(&self) -> String {
        let Some(core) = self.environment.services.core.as_ref() else {
            return "local".into();
        };
        let path = core.state.join(crate::dots::carrier::EXECUTOR_STATE_FILE);
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| ycoding_core::ycoding_schema::parse_json(&raw).ok())
            .and_then(|value| {
                field(&value, "executorID")
                    .and_then(text)
                    .map(str::to_owned)
            })
            .filter(|id| !id.trim().is_empty())
            .unwrap_or_else(|| "local".into())
    }

    async fn invoke_local_native(
        &self,
        request_id: &LosslessString,
        name: &str,
        arguments: &JsonValue,
    ) -> (JsonValue, bool) {
        let Some(sid) = field(arguments, "sessionID").and_then(text) else {
            return invalid("sessionID must name a Session");
        };
        let Ok(target) = session::Id::new(sid) else {
            return invalid("sessionID must name a Session");
        };
        let Some(op_name) = (match name {
            "session_rename" => Some("session.rename"),
            "session_archive" => Some("session.archive"),
            "session_unarchive" => Some("session.unarchive"),
            "session_remove" => Some("session.remove"),
            _ => None,
        }) else {
            return invalid("Unknown local native control");
        };
        let Some(descriptor) = OPERATIONS
            .iter()
            .find(|descriptor| descriptor.diagnostic_name == op_name)
        else {
            return failure(Failure::Defect("Operation is unavailable".into()));
        };
        let payload = match name {
            "session_rename" => {
                let Some(title) = field(arguments, "input")
                    .and_then(|input| field(input, "title"))
                    .and_then(text)
                else {
                    return invalid("input.title must be nonempty text");
                };
                v5::SessionRenameRequest {
                    params: v5::SessionRenameRequestParams {
                        session_id: convert::text(sid),
                    },
                    payload: v5::SessionRenameRequestPayload {
                        title: convert::text(title),
                    },
                }
                .encode_to_vec()
            }
            "session_archive" => v5::SessionArchiveRequest {
                params: v5::SessionArchiveRequestParams {
                    session_id: convert::text(sid),
                },
                payload: None,
            }
            .encode_to_vec(),
            "session_unarchive" => v5::SessionUnarchiveRequest {
                params: v5::SessionUnarchiveRequestParams {
                    session_id: convert::text(sid),
                },
            }
            .encode_to_vec(),
            "session_remove" => v5::SessionRemoveRequest {
                params: v5::SessionRemoveRequestParams {
                    command_id: None,
                    session_id: convert::text(sid),
                },
            }
            .encode_to_vec(),
            _ => return invalid("Unknown local native control"),
        };
        let req_id = request_id.as_str().unwrap_or("local-native").to_owned();
        let settled = self
            .dispatcher
            .invoke(
                self.environment.clone(),
                "local-direct-mcp".into(),
                v5::Request {
                    request_id: req_id,
                    operation_id: descriptor.operation_id,
                    scope: v5::Scope {
                        target: Some(v5::scope::Target::Session(
                            target.as_lossless().as_str().unwrap_or("").to_owned(),
                        )),
                    },
                    payload,
                },
            )
            .await;
        match settled {
            Some(crate::Settled::Result(result)) => match result.outcome {
                Some(v5::result::Outcome::Success(_)) => {
                    direct_outcome(external::Outcome::Completed(ToolOutput {
                        structured: ObjectEncoder::new().finish(),
                        content: Vec::new(),
                    }))
                }
                Some(v5::result::Outcome::Error(error)) => direct_outcome(
                    external::Outcome::Failed(ycoding_core::ycoding_schema::session_error::Error {
                        r#type: error.type_name.into(),
                        message: "Session lifecycle operation failed".into(),
                    }),
                ),
                _ => failure(Failure::Defect("Operation returned no result".into())),
            },
            Some(_) => direct_outcome(external::Outcome::Completed(ToolOutput {
                structured: ObjectEncoder::new().finish(),
                content: Vec::new(),
            })),
            None => failure(Failure::Defect("Operation is unavailable".into())),
        }
    }

    async fn invoke_local_session_tool(
        &self,
        id: &LosslessString,
        name: &str,
        arguments: &JsonValue,
        cancellation: Cancellation,
    ) -> (JsonValue, bool) {
        let Some(core) = self.environment.services.core.as_ref() else {
            return failure(Failure::Defect("Core is not ready".into()));
        };
        let Some(target) = field(arguments, "sessionID")
            .and_then(text)
            .and_then(|sid| session::Id::new(sid).ok())
        else {
            return invalid("sessionID must name a Session");
        };
        if matches!(core.sessions.get_async(&target).await, Ok(None)) {
            return session_not_found(&target);
        }
        let resolver = Resolver {
            locations: core.locations.clone(),
        };
        let always_current: CurrentCheck = Arc::new(|| Box::pin(async { Ok(()) }));
        let base = mcp::DirectControls::definitions()
            .into_iter()
            .map(|tool| tool.name)
            .collect::<BTreeSet<_>>();
        if name == "session_tools_list" {
            return match resolver
                .catalog(&target, always_current, cancellation)
                .await
            {
                Ok(scope) => {
                    let tools = scope
                        .materialization
                        .definitions
                        .into_iter()
                        .filter(|tool| !base.contains(&tool.name))
                        .collect();
                    direct_outcome(external::Outcome::Completed(ToolOutput {
                        structured: direct_catalog(tools),
                        content: Vec::new(),
                    }))
                }
                Err(_) => invalid("Session tools are unavailable"),
            };
        }
        let Some(tool_name) = field(arguments, "name").and_then(text) else {
            return invalid("name must be nonempty text");
        };
        let Some(input) = field(arguments, "input") else {
            return invalid("input must be an object");
        };
        let source = tool_invocation::Source::External(tool_invocation::ExternalSource {
            invocation_id: id.clone(),
        });
        let scope = match resolver
            .resolve(&target, source, always_current, cancellation.clone())
            .await
        {
            Ok(scope) => scope,
            Err(_) => return invalid("Session tools are unavailable"),
        };
        let available = scope
            .materialization
            .definitions
            .iter()
            .any(|tool| tool.name.as_str() == Some(tool_name) && !base.contains(&tool.name));
        if !available {
            return invalid("name is not an available Session tool");
        }
        match scope
            .materialization
            .invoke(tool_name, input.clone(), scope.context)
            .await
        {
            Ok(settlement) => {
                let outcome = settlement
                    .output
                    .map(external::Outcome::Completed)
                    .or_else(|| settlement.error.map(external::Outcome::Failed))
                    .unwrap_or_else(|| {
                        external::Outcome::Completed(
                            ToolOutput::from_result(&settlement.result).unwrap_or(ToolOutput {
                                structured: settlement.result.to_json(),
                                content: Vec::new(),
                            }),
                        )
                    });
                direct_outcome(outcome)
            }
            Err(error) => direct_outcome(external::Outcome::Failed(
                ycoding_core::ycoding_schema::session_error::Error {
                    r#type: "tool.failed".into(),
                    message: format!("{error:?}").into(),
                },
            )),
        }
    }
}

impl DirectTools for LocalDirectTools {
    fn authorize(&self) -> DirectFuture<'_, bool> {
        Box::pin(async { true })
    }

    fn list(&self) -> DirectFuture<'_, Result<JsonValue, ()>> {
        let has_dot_delivery = self
            .dot_events
            .as_ref()
            .is_some_and(DotEventRouter::has_dot_delivery);
        Box::pin(async move { Ok(direct_catalog(Self::definitions_for(has_dot_delivery))) })
    }

    fn call<'a>(
        &'a self,
        request_id: &'a JsonValue,
        name: &'a str,
        arguments: &'a JsonValue,
    ) -> DirectFuture<'a, (JsonValue, bool)> {
        Box::pin(async move {
            let wire_id = stringify_json(request_id);
            let fresh_read = format!(
                "local-mcp-read-{}",
                self.next_read.fetch_add(1, Ordering::Relaxed)
            );
            let id = match mcp::direct_application_id(name, arguments, &fresh_read) {
                Ok(id) => id,
                Err(()) => return invalid("requestID must be nonempty text"),
            };
            let cancellation = Cancellation::default();
            let retirement = ycoding_core::exec::spawn(std::future::pending());
            let Ok(_active) = self.active.begin(
                wire_id,
                Active {
                    id: id.clone(),
                    cancellation: cancellation.clone(),
                },
                retirement,
            ) else {
                return invalid("JSON-RPC request ID is already active");
            };
            let target = field(arguments, "sessionID")
                .and_then(text)
                .and_then(|sid| session::Id::new(sid).ok());
            if let Some(target) = target.as_ref()
                && !mcp::DirectControls::is_mutating(name)
                && let Some(core) = self.environment.services.core.as_ref()
                && matches!(core.sessions.get_async(target).await, Ok(None))
            {
                return session_not_found(target);
            }
            let context = StdioContext::default();
            if dot_events::matches_tool(name) {
                let Some(router) = self.dot_events.as_ref() else {
                    return failure(Failure::Defect("Event router is unavailable".into()));
                };
                if let Some(outcome) = router
                    .call(name, arguments, &context, None, cancellation.clone())
                    .await
                {
                    return outcome;
                }
            }
            if dot_projects::matches_tool(name) {
                let env_id = self.environment_id();
                if let Some(outcome) = self
                    .dot_projects
                    .call(
                        name,
                        arguments,
                        &context,
                        &env_id,
                        &self.dispatcher,
                        &self.environment,
                        self.dot_events.as_ref(),
                        None,
                        None,
                    )
                    .await
                {
                    return outcome;
                }
            }
            if matches!(name, "session_tools_list" | "session_tool_call") {
                return self
                    .invoke_local_session_tool(&id, name, arguments, cancellation)
                    .await;
            }
            if mcp::direct_unresolved_root(name) {
                return self.invoke_local_native(&id, name, arguments).await;
            }
            match self
                .controls
                .invoke_local(&id, name, arguments, cancellation)
                .await
            {
                Some(outcome) => direct_outcome(outcome),
                None => invalid(&format!("Unknown tool: {name}")),
            }
        })
    }

    fn cancel<'a>(&'a self, request_id: &'a JsonValue) -> DirectFuture<'a, ()> {
        Box::pin(async move {
            let wire_id = stringify_json(request_id);
            let _ = self.active.cancel(&wire_id);
        })
    }
}

struct BuiltinYcodingAppTool {
    definition: ToolDefinition,
    local_mcp: Arc<std::sync::OnceLock<Arc<LocalDirectTools>>>,
}

impl ycoding_core::tools::registry::Tool for BuiltinYcodingAppTool {
    fn definition(&self, name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.into(),
            ..self.definition.clone()
        }
    }

    fn permission(&self) -> Option<&str> {
        None
    }

    fn settle(
        &self,
        input: JsonValue,
        context: ycoding_core::tools::context::Context,
    ) -> ycoding_core::tools::registry::ToolFuture<'_> {
        let name = self.definition.name.as_str().unwrap_or("").to_owned();
        let local_mcp = self.local_mcp.clone();
        Box::pin(async move {
            let Some(local) = local_mcp.get().cloned() else {
                return Err(Failure::message(
                    "Local ycoding_app MCP tools are unavailable",
                ));
            };
            let wire_id = JsonValue::String(
                format!(
                    "builtin-ycoding-app-{}",
                    NEXT.fetch_add(1, Ordering::Relaxed)
                )
                .into(),
            );
            let mut arguments = input;
            if let JsonValue::Object(ref mut map) = arguments
                && map.get(&"requestID".into()).is_none()
                && mcp::DirectControls::is_mutating(&name)
            {
                let req_id = format!(
                    "ycoding-app-{}-{}",
                    context.session_id.as_lossless().as_str().unwrap_or("ses"),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                );
                map.insert("requestID".into(), JsonValue::String(req_id.into()));
            }
            let (result, _) = local.call(&wire_id, &name, &arguments).await;
            let is_error = field(&result, "isError") == Some(&JsonValue::Bool(true));
            if is_error {
                let message = field(&result, "content")
                    .and_then(|content| match content {
                        JsonValue::Array(items) => items.first(),
                        _ => None,
                    })
                    .and_then(|item| field(item, "text"))
                    .and_then(text)
                    .unwrap_or("ycoding_app tool failed");
                return Err(Failure::message(message));
            }
            let structured = field(&result, "structuredContent")
                .cloned()
                .unwrap_or(result);
            Ok(ToolOutput {
                structured,
                content: Vec::new(),
            })
        })
    }
}

pub(crate) fn register_builtin_ycoding_app(
    registry: &ycoding_core::tools::registry::Registry,
    local_mcp: Arc<std::sync::OnceLock<Arc<LocalDirectTools>>>,
) -> Result<
    ycoding_core::tools::registry::Registration,
    ycoding_core::tools::registry::RegistrationError,
> {
    let tools = LocalDirectTools::all_definitions()
        .into_iter()
        .filter(|definition| {
            !matches!(
                definition.name.as_str(),
                Some("session_tools_list" | "session_tool_call")
            )
        })
        .map(|definition| {
            let name = definition.name.as_str().unwrap_or("").to_owned();
            let tool: Arc<dyn ycoding_core::tools::registry::Tool> =
                Arc::new(BuiltinYcodingAppTool {
                    definition,
                    local_mcp: local_mcp.clone(),
                });
            (name, tool)
        })
        .collect::<Vec<_>>();
    registry.register_batch(vec![(
        tools,
        ycoding_core::tools::registry::Options {
            namespace: Some("ycoding_app".into()),
            codemode: true,
        },
    )])
}

fn event_unavailable() -> ycoding_core::ycoding_schema::mcp_events::Failure {
    ycoding_core::ycoding_schema::mcp_events::Failure {
        category: ycoding_core::ycoding_schema::mcp_events::FailureCategory::Unavailable,
        reason: ycoding_core::ycoding_schema::mcp_events::FailureReason::ServiceUnavailable,
    }
}

const DIRECT_HTTP_BODY_DELTA_BYTES: usize = 64 * 1024;

struct DirectHttpBodyStream {
    request_id: LosslessString,
    body: Mutex<Option<Vec<u8>>>,
    emit: BodyDeltaSink,
    signal: Signal,
    cancelled: AtomicBool,
}

impl DirectHttpBodyStream {
    fn new(request_id: LosslessString, body: Vec<u8>, emit: BodyDeltaSink, signal: Signal) -> Self {
        Self {
            request_id,
            body: Mutex::new(Some(body)),
            emit,
            signal,
            cancelled: AtomicBool::new(false),
        }
    }
}

impl HttpBodyStream for DirectHttpBodyStream {
    fn start(&self) -> Boxed<'_, Result<(), HandlerError>> {
        Box::pin(async move {
            let Some(body) = self
                .body
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take()
            else {
                return Ok(());
            };
            if body.is_empty() {
                if !self.cancelled.load(Ordering::Acquire) && !self.signal.is_aborted() {
                    let _ = self
                        .emit
                        .emit(&HttpBodyDelta {
                            request_id: self.request_id.clone(),
                            seq: 0,
                            delta: Vec::new(),
                            done: true,
                            error: None,
                        })
                        .await;
                }
                return Ok(());
            }
            let total_chunks = body.len().div_ceil(DIRECT_HTTP_BODY_DELTA_BYTES);
            for (index, slice) in body.chunks(DIRECT_HTTP_BODY_DELTA_BYTES).enumerate() {
                if self.cancelled.load(Ordering::Acquire) || self.signal.is_aborted() {
                    break;
                }
                let done = index + 1 == total_chunks;
                if self
                    .emit
                    .emit(&HttpBodyDelta {
                        request_id: self.request_id.clone(),
                        seq: index as u64,
                        delta: slice.to_vec(),
                        done,
                        error: None,
                    })
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Ok(())
        })
    }

    fn cancel(&self) -> Boxed<'_, Result<(), HandlerError>> {
        Box::pin(async move {
            self.cancelled.store(true, Ordering::Release);
            let _ = self
                .body
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take();
            Ok(())
        })
    }
}

fn direct_http_outcome(
    stream_response: bool,
    request_id: LosslessString,
    ctx: HttpContext,
    status: u16,
    headers: Vec<HttpHeader>,
    body: Vec<u8>,
) -> HttpOutcome {
    if stream_response {
        return HttpOutcome {
            response: HttpResponse {
                status,
                headers,
                body: Vec::new(),
            },
            stream: Some(Box::new(DirectHttpBodyStream::new(
                request_id, body, ctx.emit, ctx.signal,
            ))),
        };
    }
    HttpOutcome {
        response: HttpResponse {
            status,
            headers,
            body,
        },
        stream: None,
    }
}

fn active_wire_id(context: &StdioContext, request_id: &JsonValue) -> String {
    let scope = context
        .push
        .as_ref()
        .map(|push| push.connection_id.as_str())
        .unwrap_or("http");
    format!("{scope}:{}", stringify_json(request_id))
}

impl DirectMcpEndpoint for Endpoint {
    fn request<'a>(
        &'a self,
        params: HttpRequestParams,
        ctx: HttpContext,
    ) -> Boxed<'a, Result<HttpOutcome, HandlerError>> {
        Box::pin(async move {
            let stream_response = params.stream_response;
            let request_id = params.request_id;
            if params.method.as_str() == Some("DELETE") {
                if self
                    .authority()
                    .await
                    .and_then(|authority| authority.current())
                    .is_err()
                {
                    return Ok(direct_http_outcome(
                        stream_response,
                        request_id,
                        ctx,
                        503,
                        vec![HttpHeader {
                            name: "content-type".into(),
                            value: "application/json".into(),
                            value_env_var: None,
                        }],
                        br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32001,"message":"MCP is unavailable"}}"#.to_vec(),
                    ));
                }
                return Ok(direct_http_outcome(
                    stream_response,
                    request_id,
                    ctx,
                    204,
                    Vec::new(),
                    Vec::new(),
                ));
            }
            if params.method.as_str() != Some("POST") {
                return Ok(direct_http_outcome(
                    stream_response,
                    request_id,
                    ctx,
                    405,
                    vec![
                        HttpHeader {
                            name: "allow".into(),
                            value: "POST, DELETE".into(),
                            value_env_var: None,
                        },
                        HttpHeader {
                            name: "content-type".into(),
                            value: "application/json".into(),
                            value_env_var: None,
                        },
                    ],
                    br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Only POST and DELETE are supported"}}"#.to_vec(),
                ));
            }
            let body = String::from_utf8(params.body.unwrap_or_default()).map_err(|_| {
                HandlerError::Rpc(RpcError::invalid_params("MCP body is not UTF-8"))
            })?;
            let headers = params
                .headers
                .into_iter()
                .map(|header| {
                    Ok((
                        header.name.to_utf8().map_err(|_| {
                            HandlerError::Rpc(RpcError::invalid_params(
                                "MCP header name is not UTF-8",
                            ))
                        })?,
                        header.value,
                    ))
                })
                .collect::<Result<Vec<_>, HandlerError>>()?;
            let header_thread = headers
                .iter()
                .find(|(name, _)| {
                    name.eq_ignore_ascii_case("x-codex-thread-id")
                        || name.eq_ignore_ascii_case("x-dot-thread-id")
                })
                .and_then(|(_, value)| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            let scoped = ScopedEndpoint {
                endpoint: self,
                origin: None,
                context: StdioContext {
                    thread_id: header_thread.or_else(|| jsonrpc_meta_thread_id(&body)),
                    cwd: None,
                    push: None,
                },
            };
            let response = mcp::handle_direct(
                &scoped,
                mcp::Request {
                    body: body.into(),
                    headers,
                },
            )
            .await;
            Ok(direct_http_outcome(
                stream_response,
                request_id,
                ctx,
                response.status,
                vec![HttpHeader {
                    name: "content-type".into(),
                    value: response.content_type.into(),
                    value_env_var: None,
                }],
                response.body.into_bytes(),
            ))
        })
    }

    fn stdio_message<'a>(
        &'a self,
        line: String,
        mut context: StdioContext,
    ) -> Boxed<'a, Option<String>> {
        Box::pin(async move {
            let origin = context.thread_id.clone();
            if let Some(meta_thread) = jsonrpc_meta_thread_id(&line) {
                context.thread_id = Some(meta_thread);
            }
            let scoped = ScopedEndpoint {
                endpoint: self,
                origin,
                context,
            };
            mcp::handle_direct_stdio(&scoped, &line).await
        })
    }
}

fn extra_definitions(has_dot_delivery: bool) -> Vec<ToolDefinition> {
    let mut definitions = wrapper_definitions();
    definitions.extend(dot_events::definitions_for(has_dot_delivery));
    definitions.extend(dot_projects::definitions());
    definitions
}

fn wrapper_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "session_tools_list".into(),
            description: "List the model tools available to one Session.".into(),
            input_schema: record([("sessionID", text_schema())], ["sessionID"]),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
        ToolDefinition {
            name: "session_tool_call".into(),
            description: "Invoke one model tool in one Session.".into(),
            input_schema: record(
                [
                    ("sessionID", text_schema()),
                    ("requestID", text_schema()),
                    ("name", text_schema()),
                    ("input", object_schema()),
                ],
                ["sessionID", "requestID", "name", "input"],
            ),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
    ]
}

fn record<const N: usize, const R: usize>(
    properties: [(&str, JsonValue); N],
    required: [&str; R],
) -> JsonValue {
    let mut fields = JsonObject::new();
    for (name, schema) in properties {
        fields.insert(name.into(), schema);
    }
    ObjectEncoder::new()
        .field("type", "object")
        .field("properties", &fields)
        .field("required", &required.map(LosslessString::from).to_vec())
        .field("additionalProperties", &false)
        .finish()
}

fn text_schema() -> JsonValue {
    ObjectEncoder::new()
        .field("type", "string")
        .field("minLength", &1.0)
        .field("maxLength", &256.0)
        .finish()
}

fn object_schema() -> JsonValue {
    ObjectEncoder::new().field("type", "object").finish()
}

fn field<'a>(value: &'a JsonValue, name: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(object) => object.get(&name.into()),
        _ => None,
    }
}

fn text(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(value) => value.as_str(),
        _ => None,
    }
}

fn jsonrpc_meta_thread_id(raw: &str) -> Option<String> {
    let parsed = ycoding_core::ycoding_schema::parse_json(raw.trim()).ok()?;
    let meta = field(&parsed, "params").and_then(|params| field(params, "_meta"))?;
    field(meta, "threadId")
        .or_else(|| field(meta, "threadID"))
        .or_else(|| field(meta, "thread_id"))
        .and_then(text)
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.len() <= 256)
        .map(str::to_owned)
}

fn invalid(message: &str) -> (JsonValue, bool) {
    direct_outcome(external::Outcome::Failed(
        ycoding_core::ycoding_schema::session_error::Error {
            r#type: "tool.invalid_arguments".into(),
            message: message.into(),
        },
    ))
}

fn session_not_found(target: &session::Id) -> (JsonValue, bool) {
    direct_outcome(external::Outcome::Failed(
        ycoding_core::ycoding_schema::session_error::Error {
            r#type: "tool.session_not_found".into(),
            message: format!(
                "Session {} does not exist",
                target.as_lossless().as_str().unwrap_or("")
            )
            .into(),
        },
    ))
}

fn failure(error: Failure) -> (JsonValue, bool) {
    direct_outcome(external::Outcome::Failed(
        ycoding_core::ycoding_schema::session_error::Error {
            r#type: "tool.unavailable".into(),
            message: format!("{error:?}").into(),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active(id: &str) -> Active {
        Active {
            id: id.into(),
            cancellation: Cancellation::default(),
        }
    }

    fn retirement() -> ycoding_core::exec::TaskHandle<()> {
        ycoding_core::exec::spawn(std::future::pending())
    }

    #[compio::test]
    async fn a_call_for_a_session_with_an_unloaded_location_leaves_its_core_free() {
        let production = crate::production::tests::fixture("{}", "{}");
        let locations = production.locations();
        let target = session::Id::new("ses_one").unwrap();
        let info = production.sessions().get(&target).unwrap().unwrap();
        let (release, held) = locations.hold_boot(&info);
        let resolver = Resolver {
            locations: locations.clone(),
        };
        let current: CurrentCheck = Arc::new(|| Box::pin(async { Ok(()) }));
        let call = ycoding_core::exec::spawn_local(async move {
            resolver
                .catalog(&target, current, Cancellation::default())
                .await
                .is_ok()
        });
        ycoding_core::exec::sleep(std::time::Duration::from_millis(50)).await;
        let _ = release.send(());
        assert!(
            held.join().unwrap(),
            "the core ran nothing else while the Location boot was held"
        );
        call.await.unwrap();
    }

    #[compio::test]
    async fn unknown_wire_cancellation_has_no_active_application() {
        let requests = Arc::new(ActiveRequests::default());
        assert!(requests.cancel("wire-missing").is_none());
    }

    #[compio::test]
    async fn dropped_request_releases_its_wire_id_for_reuse() {
        let requests = Arc::new(ActiveRequests::default());
        let request = requests
            .begin("wire-one".into(), active("application-one"), retirement())
            .unwrap();
        assert!(requests.get("wire-one").is_some());
        drop(request);
        assert!(requests.get("wire-one").is_none());
        requests
            .begin("wire-one".into(), active("application-two"), retirement())
            .unwrap();
    }

    #[compio::test]
    async fn application_ids_are_not_wire_cancellation_keys() {
        let requests = Arc::new(ActiveRequests::default());
        let _request = requests
            .begin("wire-one".into(), active("application-one"), retirement())
            .unwrap();
        assert!(requests.cancel("application-one").is_none());
        assert!(requests.cancel("wire-two").is_none());
        assert!(
            !requests
                .get("wire-one")
                .unwrap()
                .cancellation
                .is_cancelled()
        );
        assert_eq!(
            requests.get("wire-one").unwrap().id,
            LosslessString::from("application-one")
        );
    }

    mod contract_tests {
        use super::*;
        use crate::{
            dots::carrier::{
                executor_rpc::{
                    control::Abort,
                    core_adapter::{CoreHandler, DIRECT_MCP_URL, lenient_base64},
                    handler::{
                        BodyDeltaSink, Caller, ExecutorHandler, HandlerContext, HttpContext,
                        HttpOutcome, InitializeContext, Notifier,
                    },
                    scope_services::RuntimeScopeServices,
                    types::{
                        ExecParams, HttpHeader, HttpRedirectPolicy, HttpRequestParams,
                        InitializeParams, ReadParams, TerminateParams, WriteParams, WriteStatus,
                    },
                },
                test_support::HostFixture,
                wire::encode_base64,
            },
            production::tests::fixture as production_fixture,
        };
        use std::{
            path::PathBuf,
            sync::atomic::{AtomicUsize, Ordering},
        };
        use ycoding_core::{
            cca::executor::{
                Executor, ExecutorOptions, PrepareExecutorInput, ScopeProvider, prepare_executor,
            },
            dots::native::executor_scope::executor_scopes,
            session::execution,
            ycoding_schema::{DomainDecode, JsonValue, ObjectEncoder, parse_json, question},
            ycoding_store::{
                KeyPart,
                session::{Sequence, SequenceTable},
                tuple_key,
            },
        };

        const MCP_PROTOCOL: &str = "2026-07-28";

        struct TempDir(PathBuf);

        impl TempDir {
            fn new() -> Self {
                static NEXT: AtomicUsize = AtomicUsize::new(0);
                let path = std::env::temp_dir().join(format!(
                    "ycoding-direct-mcp-contract-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                std::fs::create_dir(&path).unwrap();
                std::fs::create_dir(path.join("home")).unwrap();
                std::fs::create_dir(path.join("data")).unwrap();
                Self(std::fs::canonicalize(path).unwrap())
            }
        }

        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        struct IdleLocations;
        struct IdleRunner;

        impl execution::Locations for IdleLocations {
            fn get(
                &self,
                _: &session::Info,
            ) -> Result<Arc<dyn execution::Runner>, ycoding_core::session::run_coordinator::Error>
            {
                Ok(Arc::new(IdleRunner))
            }
        }

        impl execution::Runner for IdleRunner {
            fn drain(
                &self,
                _: ycoding_core::session::run_coordinator::DrainRequest,
            ) -> ycoding_core::session::run_coordinator::RunFuture {
                Box::pin(async { Ok(()) })
            }
        }

        struct Harness {
            endpoint: Arc<dyn DirectMcpEndpoint>,
            router: Option<DotEventRouter>,
            orchestration: ycoding_core::session::orchestration::Service,
            host: HostFixture,
            locations: Locations,
            held: Arc<crate::LocationServices>,
            client: ycoding_core::ycoding_store::Client,
            _directory: TempDir,
            data: PathBuf,
            project: PathBuf,
            handler: CoreHandler,
            ordinary_handler: CoreHandler,
            _production: crate::production::tests::Fixture,
        }

        impl Harness {
            async fn new() -> Self {
                Self::with_delivery(None).await
            }

            async fn with_delivery(messenger: Option<Arc<dyn dot_events::DotMessenger>>) -> Self {
                let directory = TempDir::new();
                let production = production_fixture(
                    r#"{"permissions":[{"action":"webfetch","resource":"*","effect":"deny"}]}"#,
                    "{}",
                );
                let sessions = production.sessions();
                let client = production.client();
                let execution = match execution::Execution::global() {
                    Some(execution) => execution,
                    None => match execution::Execution::install(
                        store::Service::new(client.clone()),
                        Arc::new(IdleLocations),
                        ycoding_core::job::Jobs::new(),
                        None,
                    ) {
                        Ok(execution) => execution,
                        Err(_) => execution::Execution::global().unwrap(),
                    },
                };
                production.install_orchestration(execution);
                let locations = production.locations();
                let (root, held) = production.root_location(&locations);
                let project =
                    PathBuf::from(root.location.directory.as_lossless().as_str().unwrap());
                let home = project.parent().unwrap().to_path_buf();
                let data = directory.0.join("data");
                let ca = directory.0.join("proxy-ca");
                let startup = BTreeMap::from([("SHELL".into(), "/bin/sh".into())]);
                let prepared = Arc::new(
                    prepare_executor(PrepareExecutorInput {
                        home_directory: &home,
                        data_directory: &data,
                        network_proxy_ca_directory: &ca,
                        startup_environment: &startup,
                    })
                    .unwrap(),
                );
                let mut roots = ycoding_core::resources::config::Roots::development(
                    &directory.0.join("direct-runtime"),
                )
                .unwrap();
                roots.initialize().unwrap();
                roots.home = home.clone();
                roots.os_home = home.clone();
                let configuration = crate::Configuration {
                    agents: held.agents.snapshot(),
                    publisher: Arc::new(|_| Ok(())),
                    helpers: None,
                    guardrails: ycoding_core::process::guardrails::Settings {
                        workdir: home.to_string_lossy().as_ref().into(),
                        custom: Arc::new(Vec::new),
                        enabled: true,
                        limits: Default::default(),
                    },
                    snapshots: crate::SnapshotSettings {
                        git: Arc::new(ycoding_core::platform::git::Service::new(1024)),
                        data: directory.0.join("snapshots"),
                        enabled: false,
                    },
                };
                let clock: Arc<dyn ycoding_core::session::runner::Clock> =
                    Arc::new(ycoding_core::session::runner::WallClock);
                std::fs::create_dir_all(directory.0.join("state")).unwrap();
                let mut core = crate::Core::new(
                    client.clone(),
                    execution,
                    configuration,
                    ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
                    directory.0.join("state"),
                );
                core.locations = locations.clone();
                core.configuration = Some(production.configuration_reader(locations.clone()));
                core.roots = Some(roots);
                let dispatcher = Arc::new(crate::standard().unwrap());
                let environment = Arc::new(crate::Environment {
                    services: crate::Services {
                        identity: crate::services::Identity {
                            version: "direct-mcp-contract".into(),
                            pid: std::process::id() as u64,
                            source_epoch: "direct-mcp-contract".into(),
                        },
                        auth: crate::LocalAuth::disabled(),
                        cors: Vec::new(),
                        budgets: Default::default(),
                        core: Some(core),
                    },
                    urls: Vec::new(),
                    subscriptions: Default::default(),
                    uploads: Default::default(),
                });
                let host = HostFixture::with_location(&locations, root.id, held.clone()).await;
                let mut runtime = Runtime::new(
                    sessions.clone(),
                    locations.clone(),
                    dispatcher,
                    environment.clone(),
                );
                if let Some(messenger) = messenger {
                    let core = environment.services.core.as_ref().unwrap();
                    runtime = runtime.with_dot_events(
                        DotEventRouter::with_messenger(
                            core.events.clone(),
                            sessions.clone(),
                            Some(messenger),
                            Some(host.host.clone()),
                        )
                        .with_locations(locations.clone(), core.orchestration.clone()),
                    );
                }
                let services = Arc::new(RuntimeScopeServices::new(
                    locations.clone(),
                    sessions.clone(),
                    Arc::new(ycoding_core::platform::git::Service::new(1024)),
                    None,
                ));
                let provider: Arc<dyn ScopeProvider> = executor_scopes(
                    host.host.clone(),
                    host.host.configuration().unwrap(),
                    services,
                    None,
                    "direct-mcp-env".into(),
                    home.to_string_lossy().into_owned(),
                    data.clone(),
                )
                .unwrap();
                let make_options = || ExecutorOptions {
                    scope_provider: provider.clone(),
                    answer_process: None,
                    base_env: Default::default(),
                    session_id: None,
                    process_timeout_ms: None,
                    max_buffered_bytes_per_process: None,
                    max_live_processes: None,
                    network_proxy_ca_directory: Some(ca.clone()),
                    network_proxy_upstream_trust: None,
                    network_policy: None,
                    environment: prepared.environment_overrides(),
                    home_directory: home.clone(),
                    data_directory: data.clone(),
                    codex_home_env: None,
                    system_config_path: None,
                    system_requirements_path: None,
                    managed_config_path: None,
                };
                let native_executor = Executor::new_prepared(make_options(), &prepared).unwrap();
                let endpoint = runtime.endpoint(native_executor.clone());
                let handler = CoreHandler::new(native_executor, Some(endpoint.clone()));
                let ordinary_executor = Executor::new_prepared(make_options(), &prepared).unwrap();
                let ordinary_handler = CoreHandler::new(ordinary_executor, None);
                Self {
                    endpoint,
                    router: runtime.dot_events.clone(),
                    orchestration: environment
                        .services
                        .core
                        .as_ref()
                        .unwrap()
                        .orchestration
                        .clone(),
                    host,
                    locations,
                    held,
                    client,
                    _directory: directory,
                    data,
                    project,
                    handler,
                    ordinary_handler,
                    _production: production,
                }
            }

            async fn post(
                &self,
                handler: &CoreHandler,
                method: &str,
                name: Option<&str>,
                body: JsonValue,
            ) -> Result<HttpOutcome, HandlerError> {
                let connection = handler.open_rpc_connection().unwrap().unwrap();
                let mut headers = vec![
                    HttpHeader {
                        name: "content-type".into(),
                        value: "application/json".into(),
                        value_env_var: None,
                    },
                    HttpHeader {
                        name: "mcp-protocol-version".into(),
                        value: MCP_PROTOCOL.into(),
                        value_env_var: None,
                    },
                    HttpHeader {
                        name: "mcp-method".into(),
                        value: method.into(),
                        value_env_var: None,
                    },
                ];
                if let Some(name) = name {
                    headers.push(HttpHeader {
                        name: "mcp-name".into(),
                        value: name.into(),
                        value_env_var: None,
                    });
                }
                let abort = Abort::new();
                let emit =
                    BodyDeltaSink::new(Notifier::new(Arc::new(|_, _| Box::pin(async { Ok(()) }))));
                connection
                    .http_request(
                        HttpRequestParams {
                            url: DIRECT_MCP_URL.into(),
                            method: "POST".into(),
                            headers,
                            body: Some(stringify_json(&body).into_bytes()),
                            timeout_ms: None,
                            redirect_policy: HttpRedirectPolicy::Stop,
                            request_id: "direct-mcp-http".into(),
                            stream_response: false,
                        },
                        HttpContext {
                            signal: abort.signal(),
                            session_id: String::new(),
                            emit,
                        },
                    )
                    .await
            }

            async fn call_raw(
                &self,
                id: u32,
                name: &str,
                arguments: JsonValue,
            ) -> (u16, JsonValue) {
                let body = ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("id", &f64::from(id))
                    .field("method", "tools/call")
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("name", name)
                            .field("arguments", &arguments)
                            .field("_meta", &mcp_meta())
                            .finish(),
                    )
                    .finish();
                let outcome = self
                    .post(&self.handler, "tools/call", Some(name), body)
                    .await
                    .unwrap();
                let parsed =
                    parse_json(&String::from_utf8(outcome.response.body).unwrap()).unwrap();
                (outcome.response.status, parsed)
            }

            async fn call_ok(&self, id: u32, name: &str, arguments: JsonValue) -> JsonValue {
                let (status, parsed) = self.call_raw(id, name, arguments).await;
                assert_eq!(status, 200, "{name}: {}", stringify_json(&parsed));
                let result = field(&parsed, "result")
                    .unwrap_or_else(|| panic!("{name} failed: {}", stringify_json(&parsed)));
                assert_ne!(
                    field(result, "isError"),
                    Some(&JsonValue::Bool(true)),
                    "{name} returned tool error: {}",
                    stringify_json(result)
                );
                field(result, "structuredContent")
                    .cloned()
                    .unwrap_or_else(|| panic!("{name} missing structuredContent"))
            }

            async fn call_err(&self, id: u32, name: &str, arguments: JsonValue) -> JsonValue {
                let (status, parsed) = self.call_raw(id, name, arguments).await;
                if status == 503 {
                    return parsed;
                }
                assert_eq!(status, 200, "{name}: {}", stringify_json(&parsed));
                let result = field(&parsed, "result").unwrap_or_else(|| {
                    panic!("{name} expected result: {}", stringify_json(&parsed))
                });
                assert_eq!(
                    field(result, "isError"),
                    Some(&JsonValue::Bool(true)),
                    "{name} unexpectedly succeeded: {}",
                    stringify_json(result)
                );
                result.clone()
            }

            async fn close(self) {
                let _ = self.handler.close().await;
                let _ = self.ordinary_handler.close().await;
                self.locations.close().unwrap();
            }
        }

        fn mcp_meta() -> JsonValue {
            ObjectEncoder::new()
                .field("io.modelcontextprotocol/protocolVersion", MCP_PROTOCOL)
                .field(
                    "io.modelcontextprotocol/clientCapabilities",
                    &ObjectEncoder::new().finish(),
                )
                .field(
                    "io.modelcontextprotocol/clientInfo",
                    &ObjectEncoder::new()
                        .field("name", "direct-mcp-contract")
                        .field("version", "1")
                        .finish(),
                )
                .finish()
        }

        fn at<'a>(value: &'a JsonValue, path: &[&str]) -> Option<&'a JsonValue> {
            path.iter().try_fold(value, |value, key| field(value, key))
        }

        fn run_in_subprocess(env_var: &str) -> bool {
            if std::env::var_os(env_var).is_some() {
                return false;
            }
            let thread = std::thread::current();
            let name = thread
                .name()
                .unwrap()
                .trim_start_matches("ycoding_runtime::");
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--nocapture"])
                .env(env_var, "1")
                .output()
                .unwrap();
            assert!(
                result.status.success()
                    && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                "{}\n{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            true
        }

        #[compio::test]
        async fn task_delegate_binds_the_caller_and_admits_once() {
            if run_in_subprocess("YCODING_DELEGATION_TEST_PROCESS") {
                return;
            }
            struct Messenger(async_channel::Sender<JsonValue>);
            impl dot_events::DotMessenger for Messenger {
                fn call<'a>(
                    &'a self,
                    op: ycoding_core::dots::conversation::Operation,
                    input: JsonValue,
                ) -> dot_events::MessengerFuture<'a, Result<JsonValue, dot_events::MessengerError>>
                {
                    Box::pin(async move {
                        if matches!(op, ycoding_core::dots::conversation::Operation::Send) {
                            self.0.try_send(input).unwrap();
                            return Ok(parse_json(r#"{"admission":"started"}"#).unwrap());
                        }
                        if matches!(op, ycoding_core::dots::conversation::Operation::Verify) {
                            assert_eq!(
                                at(&input, &["params", "threadID"]).and_then(text),
                                Some("thr_unreachable")
                            );
                            return Err("Thread not found".into());
                        }
                        assert!(matches!(
                            op,
                            ycoding_core::dots::conversation::Operation::Threads
                        ));
                        Ok(parse_json(r#"{"rootThreadID":"thr_origin","threads":[]}"#).unwrap())
                    })
                }
            }
            let (send, received) = async_channel::bounded(2);
            let messenger = Arc::new(Messenger(send));
            let harness = Harness::with_delivery(Some(messenger.clone())).await;
            let origin = Some("thr_origin");
            for thread in [origin, None] {
                let listed = harness
                    .endpoint
                    .stdio_message(
                        r#"{"jsonrpc":"2.0","id":0,"method":"tools/list","params":{}}"#.into(),
                        StdioContext {
                            thread_id: thread.map(str::to_owned),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
                let listed = parse_json(&listed).unwrap();
                let Some(JsonValue::Array(tools)) = at(&listed, &["result", "tools"]) else {
                    panic!("missing tool list")
                };
                assert_eq!(
                    tools
                        .iter()
                        .any(|t| field(t, "name").and_then(text) == Some("task_delegate")),
                    thread.is_some()
                );
            }
            let call = |id: u32, thread: Option<&str>, prompt: &str| {
                let args = ObjectEncoder::new()
                    .field("requestID", if id == 5 { "second" } else { "delegate-1" })
                    .field("directory", harness.project.to_str().unwrap())
                    .field("title", "Task one")
                    .field("prompt", prompt)
                    .finish();
                let wire = ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("id", &f64::from(id))
                    .field("method", "tools/call")
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("name", "task_delegate")
                            .field("arguments", &args)
                            .finish(),
                    )
                    .finish();
                harness.endpoint.stdio_message(
                    stringify_json(&wire),
                    StdioContext {
                        thread_id: thread.map(str::to_owned),
                        ..Default::default()
                    },
                )
            };
            let (first, second) =
                futures_util::join!(call(1, origin, "test"), call(2, origin, "test"));
            let first = parse_json(&first.unwrap()).unwrap();
            let receipt = at(&first, &["result", "structuredContent"]).unwrap_or(&first);
            assert_eq!(
                field(receipt, "status").and_then(text),
                Some("admitted"),
                "{}",
                stringify_json(&first)
            );
            let second = parse_json(&second.unwrap()).unwrap();
            assert_eq!(at(&second, &["result", "structuredContent"]), Some(receipt));
            for reply in [
                call(3, Some("thr_origin"), "changed").await,
                call(4, None, "test").await,
                call(6, Some("thr_unreachable"), "test").await,
            ] {
                assert_eq!(
                    at(
                        &parse_json(&reply.unwrap()).unwrap(),
                        &["result", "isError"]
                    ),
                    Some(&JsonValue::Bool(true))
                );
            }
            let session_id = field(receipt, "sessionID").and_then(text).unwrap();
            let sessions = store::Service::new(harness.client.clone());
            let input_id = field(receipt, "inputID").unwrap();
            assert!(
                sessions
                    .admission(
                        &session::Id::new(session_id).unwrap(),
                        &ycoding_core::ycoding_schema::session_message::Id::decode(input_id)
                            .unwrap(),
                        "user"
                    )
                    .unwrap()
                    .is_some()
            );
            let live = parse_json(&call(5, origin, "independent").await.unwrap()).unwrap();
            let live = at(&live, &["result", "structuredContent"]).unwrap();
            let live_id = field(live, "sessionID").and_then(text).unwrap();
            assert_ne!(live_id, session_id);
            sessions
                .publish(ycoding_core::ycoding_store::session::NewEvent {
                    id: "evt_live_complete".into(),
                    aggregate_id: live_id.into(),
                    created: crate::ids::now_millis(),
                    type_: "session.work.completed.1".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", live_id)
                        .field("inputID", field(live, "inputID").unwrap())
                        .field("assistantMessageID", "msg_result")
                        .finish(),
                })
                .await
                .unwrap();
            let completed =
                ycoding_core::exec::timeout(std::time::Duration::from_secs(6), received.recv())
                    .await
                    .unwrap()
                    .unwrap();
            let body = at(&completed, &["payload", "text"]).and_then(text).unwrap();
            assert!(
                body.contains("verified complete") && body.contains(live_id),
                "{body}"
            );
            assert_eq!(
                at(&completed, &["params", "threadID"]).and_then(text),
                origin
            );
            harness.router.as_ref().unwrap().shutdown().await;
            sessions
                .publish(ycoding_core::ycoding_store::session::NewEvent {
                    id: "evt_offline_failure".into(),
                    aggregate_id: session_id.into(),
                    created: crate::ids::now_millis(),
                    type_: "session.execution.failed.1".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", session_id)
                        .field(
                            "error",
                            &parse_json(r#"{"type":"provider.timeout","message":"Timeout"}"#)
                                .unwrap(),
                        )
                        .finish(),
                })
                .await
                .unwrap();
            let restarted = DotEventRouter::with_messenger(
                ycoding_core::event_feed::Feed::attach(&harness.client),
                sessions,
                Some(messenger),
                Some(harness.host.host.clone()),
            )
            .with_locations(harness.locations.clone(), harness.orchestration.clone());
            restarted
                .recover_delegations("other-computer")
                .await
                .unwrap();
            assert!(received.is_empty());
            restarted.recover_delegations("local").await.unwrap();
            let wake =
                ycoding_core::exec::timeout(std::time::Duration::from_secs(5), received.recv())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(
                at(&wake, &["params", "threadID"]).and_then(text),
                Some("thr_origin")
            );
            assert!(
                at(&wake, &["payload", "text"])
                    .and_then(text)
                    .unwrap()
                    .contains(session_id)
            );
            restarted.shutdown().await;
            harness.close().await;
        }

        #[compio::test]
        async fn direct_mcp_supports_full_dot_session_lifecycle_and_enforces_security_gates() {
            if run_in_subprocess("YCODING_DIRECT_MCP_LIFECYCLE_TEST_PROCESS") {
                return;
            }
            let harness = Harness::new().await;
            let directory = harness.project.to_string_lossy().into_owned();

            let discover = harness
                .post(
                    &harness.handler,
                    "server/discover",
                    None,
                    ObjectEncoder::new()
                        .field("jsonrpc", "2.0")
                        .field("id", &1.0)
                        .field("method", "server/discover")
                        .field(
                            "params",
                            &ObjectEncoder::new().field("_meta", &mcp_meta()).finish(),
                        )
                        .finish(),
                )
                .await
                .unwrap();
            assert_eq!(discover.response.status, 200);
            let discover = parse_json(&String::from_utf8(discover.response.body).unwrap()).unwrap();
            assert_eq!(
                at(&discover, &["result", "supportedVersions"]),
                Some(&JsonValue::Array(vec![JsonValue::String(
                    MCP_PROTOCOL.into()
                )]))
            );

            let listed = harness
                .post(
                    &harness.handler,
                    "tools/list",
                    None,
                    ObjectEncoder::new()
                        .field("jsonrpc", "2.0")
                        .field("id", &2.0)
                        .field("method", "tools/list")
                        .field(
                            "params",
                            &ObjectEncoder::new().field("_meta", &mcp_meta()).finish(),
                        )
                        .finish(),
                )
                .await
                .unwrap();
            assert_eq!(listed.response.status, 200);
            let listed = parse_json(&String::from_utf8(listed.response.body).unwrap()).unwrap();
            let Some(JsonValue::Array(tools)) = at(&listed, &["result", "tools"]) else {
                panic!("missing tools list")
            };
            let tool_names = tools
                .iter()
                .filter_map(|tool| field(tool, "name").and_then(text))
                .collect::<BTreeSet<_>>();
            for expected in [
                "session_create",
                "session_prompt",
                "session_wait",
                "session_family_activity",
                "session_outstanding",
                "session_messages",
                "session_snapshot",
                "session_message",
                "session_context",
                "session_file_change_list",
                "session_captured_inputs",
                "project_list",
                "project_inventory",
                "decision_list",
                "session_question_list",
                "session_question_reply",
                "session_question_reject",
                "session_permission_reject",
                "session_guardrail_request_cancel",
                "session_guardrail_request_retry",
                "session_fork",
                "session_move",
                "session_pending_remove",
                "session_todo_update",
                "session_revert_stage",
                "session_revert_clear",
                "session_revert_commit",
                "session_subagent_launch",
                "session_subagent_message",
                "session_subagent_resume",
                "session_subagent_switch_model",
                "session_tools_list",
                "session_tool_call",
            ] {
                assert!(tool_names.contains(expected), "missing tool {expected}");
            }

            let created_id = "ses_direct_lifecycle_1";
            let created = harness
                .call_ok(
                    3,
                    "session_create",
                    ObjectEncoder::new()
                        .field("requestID", "req-create-1")
                        .field(
                            "input",
                            &ObjectEncoder::new()
                                .field("id", created_id)
                                .field("directory", directory.as_str())
                                .field("agent", "god")
                                .field("title", "Direct MCP Lifecycle")
                                .finish(),
                        )
                        .finish(),
                )
                .await;
            assert_eq!(
                at(&created, &["data", "id"]).and_then(text),
                Some(created_id)
            );

            let prompt_id = "msg_direct_lifecycle_1";
            let prompted = harness
                .call_ok(
                    4,
                    "session_prompt",
                    ObjectEncoder::new()
                        .field("sessionID", created_id)
                        .field("requestID", "req-prompt-1")
                        .field(
                            "input",
                            &ObjectEncoder::new()
                                .field(
                                    "payload",
                                    &ObjectEncoder::new()
                                        .field("id", prompt_id)
                                        .field("text", "Hello from Dot")
                                        .finish(),
                                )
                                .finish(),
                        )
                        .finish(),
                )
                .await;
            assert_eq!(
                at(&prompted, &["data", "id"]).and_then(text),
                Some(prompt_id)
            );

            harness
                .call_ok(
                    5,
                    "session_wait",
                    ObjectEncoder::new().field("sessionID", created_id).finish(),
                )
                .await;

            let activity = harness
                .call_ok(
                    6,
                    "session_family_activity",
                    ObjectEncoder::new()
                        .field("sessionID", created_id)
                        .field(
                            "input",
                            &ObjectEncoder::new()
                                .field(
                                    "payload",
                                    &ObjectEncoder::new()
                                        .field("sessionIDs", &JsonValue::Array(Vec::new()))
                                        .finish(),
                                )
                                .finish(),
                        )
                        .finish(),
                )
                .await;
            assert!(at(&activity, &["data"]).is_some());

            let outstanding = harness
                .call_ok(7, "session_outstanding", ObjectEncoder::new().finish())
                .await;
            assert!(at(&outstanding, &["data"]).is_some());

            let messages = harness
                .call_ok(
                    8,
                    "session_messages",
                    ObjectEncoder::new().field("sessionID", created_id).finish(),
                )
                .await;
            assert!(at(&messages, &["data", "data"]).is_some());

            let snapshot = harness
                .call_ok(
                    9,
                    "session_snapshot",
                    ObjectEncoder::new().field("sessionID", created_id).finish(),
                )
                .await;
            assert_eq!(
                at(&snapshot, &["data", "session", "id"]).and_then(text),
                Some(created_id)
            );

            let context = harness
                .call_ok(
                    28,
                    "session_context",
                    ObjectEncoder::new().field("sessionID", created_id).finish(),
                )
                .await;
            assert!(at(&context, &["data"]).is_some());

            let file_changes = harness
                .call_ok(
                    29,
                    "session_file_change_list",
                    ObjectEncoder::new().field("sessionID", created_id).finish(),
                )
                .await;
            assert!(at(&file_changes, &["data"]).is_some());

            let captured = harness
                .call_ok(
                    30,
                    "session_captured_inputs",
                    ObjectEncoder::new().field("sessionID", created_id).finish(),
                )
                .await;
            assert!(at(&captured, &["data", "data"]).is_some());

            let todos = harness
                .call_ok(
                    31,
                    "session_todo_update",
                    ObjectEncoder::new()
                        .field("sessionID", created_id)
                        .field("requestID", "req-todo-update-1")
                        .field(
                            "input",
                            &ObjectEncoder::new()
                                .field(
                                    "payload",
                                    &ObjectEncoder::new()
                                        .field(
                                            "todos",
                                            &JsonValue::Array(vec![
                                                ObjectEncoder::new()
                                                    .field("content", "Verify Direct MCP")
                                                    .field("status", "in_progress")
                                                    .field("priority", "high")
                                                    .finish(),
                                            ]),
                                        )
                                        .finish(),
                                )
                                .finish(),
                        )
                        .finish(),
                )
                .await;
            assert!(
                matches!(at(&todos, &["data"]), Some(JsonValue::Array(items)) if items.len() == 1)
            );

            harness
                .call_ok(
                    32,
                    "session_pending_remove",
                    ObjectEncoder::new()
                        .field("sessionID", created_id)
                        .field("requestID", "req-pending-remove-1")
                        .field(
                            "input",
                            &ObjectEncoder::new()
                                .field(
                                    "params",
                                    &ObjectEncoder::new().field("messageID", prompt_id).finish(),
                                )
                                .finish(),
                        )
                        .finish(),
                )
                .await;

            let missing_read = harness
                .call_err(
                    33,
                    "session_get",
                    ObjectEncoder::new()
                        .field("sessionID", "ses_does_not_exist_1")
                        .finish(),
                )
                .await;
            assert_eq!(
                at(&missing_read, &["structuredContent", "error", "code"]).and_then(text),
                Some("tool.session_not_found"),
                "nonexistent session read should return tool.session_not_found: {}",
                stringify_json(&missing_read)
            );

            let missing_tools = harness
                .call_err(
                    34,
                    "session_tools_list",
                    ObjectEncoder::new()
                        .field("sessionID", "ses_does_not_exist_1")
                        .finish(),
                )
                .await;
            assert_eq!(
                at(&missing_tools, &["structuredContent", "error", "code"]).and_then(text),
                Some("tool.session_not_found"),
                "nonexistent session_tools_list should return tool.session_not_found: {}",
                stringify_json(&missing_tools)
            );

            let pending_message = harness
                .call_err(
                    10,
                    "session_message",
                    ObjectEncoder::new()
                        .field("sessionID", created_id)
                        .field(
                            "input",
                            &ObjectEncoder::new()
                                .field(
                                    "params",
                                    &ObjectEncoder::new()
                                        .field("messageID", "msg_missing_1")
                                        .finish(),
                                )
                                .finish(),
                        )
                        .finish(),
                )
                .await;
            assert_eq!(
                at(&pending_message, &["structuredContent", "error", "code"]).and_then(text),
                Some("ycoding.v5.MessageNotFoundError")
            );

            let projects = harness
                .call_ok(11, "project_list", ObjectEncoder::new().finish())
                .await;
            assert!(matches!(projects, JsonValue::Array(_)));

            let inventory = harness
                .call_ok(12, "project_inventory", ObjectEncoder::new().finish())
                .await;
            assert!(at(&inventory, &["data", "data"]).is_some());

            let question_id = "que_direct_test_1";
            let _waiter = harness
                .held
                .questions
                .ask(
                    question::Request::decode(
                        &parse_json(&format!(
                            r#"{{"id":"{question_id}","sessionID":"{created_id}","questions":[{{"header":"Choice","question":"Proceed?","options":[{{"label":"Yes","description":"Continue"}}]}}]}}"#
                        ))
                        .unwrap(),
                    )
                    .unwrap(),
                )
                .unwrap();

            let decisions = harness
                .call_ok(13, "decision_list", ObjectEncoder::new().finish())
                .await;
            let Some(JsonValue::Array(decision_items)) = at(&decisions, &["data"]) else {
                panic!("missing decision_list data")
            };
            assert!(decision_items.iter().any(|item| {
                field(item, "id").and_then(text) == Some(question_id)
                    && field(item, "sessionID").and_then(text) == Some(created_id)
            }));

            let questions = harness
                .call_ok(
                    14,
                    "session_question_list",
                    ObjectEncoder::new().field("sessionID", created_id).finish(),
                )
                .await;
            let Some(JsonValue::Array(question_items)) = at(&questions, &["data"]) else {
                panic!("missing session_question_list data")
            };
            assert!(
                question_items
                    .iter()
                    .any(|item| field(item, "id").and_then(text) == Some(question_id))
            );

            harness
                .call_ok(
                    15,
                    "session_question_reply",
                    ObjectEncoder::new()
                        .field("sessionID", created_id)
                        .field("requestID", "req-question-reply-1")
                        .field(
                            "input",
                            &ObjectEncoder::new()
                                .field(
                                    "params",
                                    &ObjectEncoder::new()
                                        .field("requestID", question_id)
                                        .finish(),
                                )
                                .field(
                                    "payload",
                                    &ObjectEncoder::new()
                                        .field(
                                            "answers",
                                            &JsonValue::Array(vec![JsonValue::Array(vec![
                                                JsonValue::String("Yes".into()),
                                            ])]),
                                        )
                                        .finish(),
                                )
                                .finish(),
                        )
                        .finish(),
                )
                .await;

            let forked = harness
                .call_ok(
                    16,
                    "session_fork",
                    ObjectEncoder::new()
                        .field("sessionID", created_id)
                        .field("requestID", "req-fork-1")
                        .finish(),
                )
                .await;
            let forked_id = at(&forked, &["data", "id"])
                .and_then(text)
                .expect("forked session ID");
            assert!(forked_id.starts_with("ses"));
            assert_ne!(forked_id, created_id);

            let session_tools = harness
                .call_ok(
                    17,
                    "session_tools_list",
                    ObjectEncoder::new().field("sessionID", created_id).finish(),
                )
                .await;
            let JsonValue::Array(session_tools) = session_tools else {
                panic!("session_tools_list was not an array")
            };
            let session_tool_names = session_tools
                .iter()
                .filter_map(|tool| field(tool, "name").and_then(text))
                .collect::<BTreeSet<_>>();
            for expected in [
                "shell",
                "read",
                "write",
                "edit",
                "patch",
                "glob",
                "grep",
                "lsp",
                "memory",
                "worktree",
                "websearch",
                "interaction",
                "todowrite",
                "subagent",
                "subagent_control",
                "execute",
            ] {
                assert!(
                    session_tool_names.contains(expected),
                    "session_tools_list missing built-in tool `{expected}`: {session_tool_names:?}"
                );
            }
            for excluded in ["browser", "computer", "webfetch"] {
                assert!(
                    !session_tool_names.contains(excluded),
                    "unavailable or denied tool `{excluded}` must stay omitted from session_tools_list"
                );
            }

            let tool_call = harness
                .call_ok(
                    18,
                    "session_tool_call",
                    ObjectEncoder::new()
                        .field("sessionID", created_id)
                        .field("requestID", "req-subagent-list-1")
                        .field("name", "subagent_control")
                        .field(
                            "input",
                            &ObjectEncoder::new().field("action", "list").finish(),
                        )
                        .finish(),
                )
                .await;
            assert_eq!(field(&tool_call, "action").and_then(text), Some("list"));

            harness
                .call_err(
                    19,
                    "session_tool_call",
                    ObjectEncoder::new()
                        .field("sessionID", created_id)
                        .field("requestID", "req-denied-webfetch")
                        .field("name", "webfetch")
                        .field(
                            "input",
                            &ObjectEncoder::new()
                                .field("url", "https://example.invalid")
                                .finish(),
                        )
                        .finish(),
                )
                .await;

            let ordinary_error = harness
                .post(
                    &harness.ordinary_handler,
                    "tools/list",
                    None,
                    ObjectEncoder::new()
                        .field("jsonrpc", "2.0")
                        .field("id", &20.0)
                        .field("method", "tools/list")
                        .field(
                            "params",
                            &ObjectEncoder::new().field("_meta", &mcp_meta()).finish(),
                        )
                        .finish(),
                )
                .await
                .err()
                .expect("ordinary executor must be rejected");
            assert!(matches!(
                ordinary_error,
                HandlerError::Rpc(RpcError { code: -32001, .. })
            ));

            harness
                .call_ok(
                    21,
                    "session_archive",
                    ObjectEncoder::new()
                        .field("sessionID", forked_id)
                        .field("requestID", "req-archive-fork")
                        .finish(),
                )
                .await;
            harness
                .call_err(
                    22,
                    "session_prompt",
                    ObjectEncoder::new()
                        .field("sessionID", forked_id)
                        .field("requestID", "req-archived-prompt")
                        .field(
                            "input",
                            &ObjectEncoder::new()
                                .field(
                                    "payload",
                                    &ObjectEncoder::new()
                                        .field("id", "msg_archived_1")
                                        .field("text", "Should fail")
                                        .finish(),
                                )
                                .finish(),
                        )
                        .finish(),
                )
                .await;
            harness
                .call_err(
                    23,
                    "session_fork",
                    ObjectEncoder::new()
                        .field("sessionID", forked_id)
                        .field("requestID", "req-archived-fork")
                        .finish(),
                )
                .await;

            let foreign_id = "ses_direct_foreign_1";
            harness
                .call_ok(
                    24,
                    "session_create",
                    ObjectEncoder::new()
                        .field("requestID", "req-create-foreign")
                        .field(
                            "input",
                            &ObjectEncoder::new()
                                .field("id", foreign_id)
                                .field("directory", directory.as_str())
                                .field("agent", "god")
                                .field("title", "Foreign Owned")
                                .finish(),
                        )
                        .finish(),
                )
                .await;
            harness
                .client
                .submit(move |tx| {
                    let key = tuple_key(&[KeyPart::String(&LosslessString::from(foreign_id))]);
                    let mut sequence = tx.get::<SequenceTable>(&key)?.unwrap_or(Sequence {
                        aggregate_id: foreign_id.into(),
                        seq: 0,
                        owner_id: None,
                    });
                    sequence.owner_id = Some("foreign-owner".into());
                    tx.put::<SequenceTable>(&sequence)
                })
                .unwrap()
                .await
                .unwrap();
            harness
                .call_err(
                    25,
                    "session_wait",
                    ObjectEncoder::new().field("sessionID", foreign_id).finish(),
                )
                .await;
            harness
                .call_err(
                    26,
                    "session_fork",
                    ObjectEncoder::new()
                        .field("sessionID", foreign_id)
                        .field("requestID", "req-foreign-fork")
                        .finish(),
                )
                .await;

            verify_stdio_ycoding_app_mcp(&harness).await;

            let (revoked_status, _) = harness
                .call_raw(27, "project_list", ObjectEncoder::new().finish())
                .await;
            assert_eq!(revoked_status, 503);

            harness.close().await;
        }

        async fn verify_stdio_ycoding_app_mcp(harness: &Harness) {
            let launcher = harness
                .data
                .join("dots")
                .join("plugins")
                .join("ycoding-app-tools")
                .join("ycoding-dots-mcp");
            let abort = Abort::new();
            let notifications = Arc::new(Mutex::new(Vec::<(String, JsonValue)>::new()));
            let sink = notifications.clone();
            let init = harness
                .handler
                .initialize(
                    InitializeParams {
                        client_name: "dot-host".into(),
                    },
                    InitializeContext {
                        signal: abort.signal(),
                        notifier: Notifier::new(Arc::new(move |method, params| {
                            sink.lock().unwrap().push((method, params));
                            Box::pin(async { Ok(()) })
                        })),
                        caller: Caller::new(Arc::new(|_, _, _| {
                            Box::pin(async {
                                Err(crate::dots::carrier::executor_rpc::error::CallError::Closed)
                            })
                        })),
                    },
                )
                .await
                .unwrap();
            let ctx = || HandlerContext {
                signal: abort.signal(),
                session_id: init.session_id.clone(),
            };

            let ordinary_ctx = HandlerContext {
                signal: abort.signal(),
                session_id: String::new(),
            };
            let ordinary = harness
                .ordinary_handler
                .start_process(
                    ExecParams {
                        process_id: "proc-ordinary".into(),
                        argv: vec![
                            launcher.to_string_lossy().into_owned().into(),
                            "--stdio".into(),
                        ],
                        cwd: harness.data.to_string_lossy().into_owned().into(),
                        env: vec![],
                        tty: false,
                        pipe_stdin: true,
                        arg0: None,
                        metadata: None,
                        env_policy: None,
                        shell_snapshot: None,
                        sandbox: None,
                        enforce_managed_network: None,
                        managed_network: None,
                        network_proxy: None,
                    },
                    ordinary_ctx,
                )
                .await;
            assert!(
                ordinary.is_err(),
                "ordinary executor without Direct MCP must not start synthetic stdio MCP"
            );

            let started = harness
                .handler
                .start_process(
                    ExecParams {
                        process_id: "proc-mcp-1".into(),
                        argv: vec![
                            launcher.to_string_lossy().into_owned().into(),
                            "--stdio".into(),
                        ],
                        cwd: harness.project.to_string_lossy().into_owned().into(),
                        env: vec![],
                        tty: false,
                        pipe_stdin: true,
                        arg0: None,
                        metadata: Some(crate::dots::carrier::executor_rpc::types::ExecMetadata {
                            thread_id: Some("thr_stdio_capture_1".into()),
                            tool_call_id: Some("call_stdio_1".into()),
                        }),
                        env_policy: None,
                        shell_snapshot: None,
                        sandbox: None,
                        enforce_managed_network: None,
                        managed_network: None,
                        network_proxy: None,
                    },
                    ctx(),
                )
                .await
                .expect("native executor must intercept synthetic stdio MCP");
            assert_eq!(started.process_id, LosslessString::from("proc-mcp-1"));

            let mut after_seq = 0u64;
            let mut write_seq = 0u64;
            let mut send_line = |message: JsonValue| {
                write_seq += 1;
                let line = format!("{}\n", stringify_json(&message));
                let write_id = format!("w-{write_seq}");
                let handler = &harness.handler;
                let context = ctx();
                async move {
                    let result = handler
                        .write_process(
                            WriteParams {
                                process_id: "proc-mcp-1".into(),
                                chunk: encode_base64(line.as_bytes()),
                                write_id: write_id.into(),
                            },
                            context,
                        )
                        .await
                        .unwrap();
                    assert_eq!(result.status, WriteStatus::Accepted);
                }
            };

            let read_response = |after_seq: &mut u64| {
                let handler = &harness.handler;
                let context = ctx();
                let current_seq = *after_seq;
                async move {
                    let read = handler
                        .read_process(
                            ReadParams {
                                process_id: "proc-mcp-1".into(),
                                after_seq: Some(current_seq),
                                max_bytes: Some(2 * 1024 * 1024),
                                wait_ms: Some(5_000),
                            },
                            context,
                        )
                        .await
                        .unwrap();
                    let mut text = String::new();
                    for chunk in &read.chunks {
                        text.push_str(&String::from_utf8(lenient_base64(&chunk.chunk)).unwrap());
                    }
                    let line = text
                        .lines()
                        .next()
                        .expect("stdio MCP response line")
                        .to_owned();
                    (read.next_seq, parse_json(&line).unwrap())
                }
            };

            send_line(
                ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("id", &1.0)
                    .field("method", "initialize")
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("protocolVersion", "2025-11-25")
                            .field("capabilities", &ObjectEncoder::new().finish())
                            .field(
                                "clientInfo",
                                &ObjectEncoder::new()
                                    .field("name", "codex")
                                    .field("version", "0.1.0")
                                    .finish(),
                            )
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            let (next_seq, initialized) = read_response(&mut after_seq).await;
            after_seq = next_seq;
            assert_eq!(
                at(&initialized, &["result", "protocolVersion"]).and_then(text),
                Some("2025-11-25")
            );
            assert_eq!(
                at(&initialized, &["result", "serverInfo", "name"]).and_then(text),
                Some("ycoding_app")
            );
            assert!(
                notifications
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(method, _)| method == "process/output"),
                "stdio MCP must emit process/output notifications"
            );

            send_line(
                ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("method", "notifications/initialized")
                    .finish(),
            )
            .await;

            send_line(
                ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("id", &2.0)
                    .field("method", "tools/list")
                    .field("params", &ObjectEncoder::new().finish())
                    .finish(),
            )
            .await;
            let (next_seq, listed) = read_response(&mut after_seq).await;
            after_seq = next_seq;
            let Some(JsonValue::Array(tools)) = at(&listed, &["result", "tools"]) else {
                panic!("missing tools array in stdio tools/list")
            };
            let tool_names = tools
                .iter()
                .filter_map(|tool| field(tool, "name").and_then(text))
                .collect::<BTreeSet<_>>();
            for expected in [
                "health_get",
                "server_get",
                "location_get",
                "agent_list",
                "model_list",
                "skill_list",
                "command_list",
                "mcp_list",
                "fs_list",
                "fs_read",
                "vcs_status",
                "shell_list",
                "pty_list",
                "browser_status",
                "isolated_browser_status",
                "coordination_list",
                "autonomy_defaults_get",
                "project_list",
                "project_inventory",
                "workspace_list",
                "session_create",
                "session_prompt",
                "session_wait",
                "session_get",
                "session_list",
                "session_messages",
                "session_snapshot",
                "session_family_activity",
                "session_diagnostics",
                "session_usage",
                "session_rename",
                "session_archive",
                "session_unarchive",
                "session_fork",
                "session_remove",
                "session_tools_list",
                "session_tool_call",
                "decision_list",
            ] {
                assert!(
                    tool_names.contains(expected),
                    "missing stdio tool {expected}"
                );
            }
            for excluded in [
                "health_stop",
                "dots_allow",
                "dots_set",
                "dots_attach",
                "dots_detach",
                "dots_remove",
                "remote_get",
                "remote_set",
                "pty_connect_token",
            ] {
                assert!(
                    !tool_names.contains(excluded),
                    "restricted tool {excluded} must stay excluded"
                );
            }

            let created_id = "ses_stdio_ycoding_1";
            let directory = harness.project.to_string_lossy().into_owned();
            send_line(
                ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("id", &3.0)
                    .field("method", "tools/call")
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("name", "session_create")
                            .field(
                                "arguments",
                                &ObjectEncoder::new()
                                    .field("requestID", "req-stdio-create-1")
                                    .field(
                                        "input",
                                        &ObjectEncoder::new()
                                            .field("id", created_id)
                                            .field("directory", directory.as_str())
                                            .field("title", "YCoding Dot Thread")
                                            .finish(),
                                    )
                                    .finish(),
                            )
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            let (next_seq, created) = read_response(&mut after_seq).await;
            after_seq = next_seq;
            assert_ne!(
                at(&created, &["result", "isError"]),
                Some(&JsonValue::Bool(true)),
                "session_create failed: {}",
                stringify_json(&created)
            );
            assert_eq!(
                at(&created, &["result", "structuredContent", "data", "id"]).and_then(text),
                Some(created_id)
            );

            let stored = store::Service::new(harness.client.clone())
                .get(&session::Id::new(created_id).unwrap())
                .unwrap()
                .expect("session_create must persist a YCoding Session");
            assert_eq!(stored.origin, Some(session::Origin::DotsExecutor));
            let visible = store::Service::new(harness.client.clone())
                .list(&ycoding_core::session::list::Query {
                    background: ycoding_core::session::list::Background::Exclude,
                    ..Default::default()
                })
                .unwrap();
            assert!(
                visible
                    .iter()
                    .any(|item| item.id.as_lossless().as_str() == Some(created_id)),
                "Dot-created YCoding Session must be visible in normal session pickers"
            );

            send_line(
                ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("id", &4.0)
                    .field("method", "tools/call")
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("name", "session_prompt")
                            .field(
                                "arguments",
                                &ObjectEncoder::new()
                                    .field("sessionID", created_id)
                                    .field("requestID", "req-stdio-prompt-1")
                                    .field(
                                        "input",
                                        &ObjectEncoder::new()
                                            .field(
                                                "payload",
                                                &ObjectEncoder::new()
                                                    .field("id", "msg_stdio_1")
                                                    .field("text", "Hello from Dot")
                                                    .finish(),
                                            )
                                            .finish(),
                                    )
                                    .finish(),
                            )
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            let (next_seq, prompted) = read_response(&mut after_seq).await;
            after_seq = next_seq;
            assert_ne!(
                at(&prompted, &["result", "isError"]),
                Some(&JsonValue::Bool(true)),
                "session_prompt failed: {}",
                stringify_json(&prompted)
            );

            send_line(
                ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("id", &5.0)
                    .field("method", "tools/call")
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("name", "session_get")
                            .field(
                                "arguments",
                                &ObjectEncoder::new().field("sessionID", created_id).finish(),
                            )
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            let (next_seq, read_back) = read_response(&mut after_seq).await;
            after_seq = next_seq;
            assert_eq!(
                at(
                    &read_back,
                    &["result", "structuredContent", "data", "title"]
                )
                .and_then(text),
                Some("YCoding Dot Thread")
            );

            send_line(
                ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("id", &51.0)
                    .field("method", "tools/call")
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("name", "location_get")
                            .field(
                                "arguments",
                                &ObjectEncoder::new()
                                    .field("directory", directory.as_str())
                                    .finish(),
                            )
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            let (next_seq, location) = read_response(&mut after_seq).await;
            after_seq = next_seq;
            assert_ne!(
                at(&location, &["result", "isError"]),
                Some(&JsonValue::Bool(true)),
                "Location-scoped CLI tool location_get failed: {}",
                stringify_json(&location)
            );

            send_line(
                ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("id", &52.0)
                    .field("method", "tools/call")
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("name", "health_get")
                            .field("arguments", &ObjectEncoder::new().finish())
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            let (next_seq, health) = read_response(&mut after_seq).await;
            after_seq = next_seq;
            assert_ne!(
                at(&health, &["result", "isError"]),
                Some(&JsonValue::Bool(true)),
                "Machine-scoped CLI tool health_get failed: {}",
                stringify_json(&health)
            );

            send_line(
                ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("id", &53.0)
                    .field("method", "tools/call")
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("name", "events_list")
                            .field("arguments", &ObjectEncoder::new().finish())
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            let (next_seq, events_listed) = read_response(&mut after_seq).await;
            after_seq = next_seq;
            assert_eq!(
                at(
                    &events_listed,
                    &["result", "structuredContent", "currentThreadID"]
                )
                .and_then(text),
                Some("thr_stdio_capture_1"),
                "stdio MCP must capture calling thread_id from process/start metadata: {}",
                stringify_json(&events_listed)
            );

            verify_stdio_relative_launcher_and_request_id_isolation(harness, &ctx).await;
            verify_direct_mcp_http_stream_response(harness).await;

            harness.host.access.set(false, 1).await.unwrap();
            send_line(
                ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("id", &6.0)
                    .field("method", "tools/call")
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("name", "project_list")
                            .field("arguments", &ObjectEncoder::new().finish())
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            let (next_seq, revoked) = read_response(&mut after_seq).await;
            let _ = next_seq;
            assert!(
                at(&revoked, &["error"]).is_some()
                    || at(&revoked, &["result", "isError"]) == Some(&JsonValue::Bool(true)),
                "revoked Dots access must fail closed over stdio MCP"
            );

            let terminated = harness
                .handler
                .terminate_process(
                    TerminateParams {
                        process_id: "proc-mcp-1".into(),
                    },
                    ctx(),
                )
                .await
                .unwrap();
            assert!(!terminated.running);
        }

        #[compio::test]
        async fn builtin_ycoding_app_registration_exposes_codemode_tools_without_external_recursion()
         {
            use ycoding_core::tools::registry::Registry;
            let dir =
                std::env::temp_dir().join(format!("ycoding-builtin-app-{}", std::process::id()));
            let _ = std::fs::create_dir_all(&dir);
            let roots = ycoding_core::resources::config::Roots::development(&dir).unwrap();
            let resources = Arc::new(ycoding_core::resources::tool_output_store::Store::new(
                &roots,
            ));
            let collator: Arc<ycoding_core::tools::code_mode::Collation> =
                Arc::new(|left, right| left.cmp(right));
            let registry = Registry::new(
                resources,
                None,
                ycoding_core::resources::image::Limits::default(),
                collator,
            );
            let local_mcp: Arc<std::sync::OnceLock<Arc<LocalDirectTools>>> = Arc::default();
            let _registration = register_builtin_ycoding_app(&registry, local_mcp).unwrap();
            let available = registry.available(&[]);
            assert!(available.contains("ycoding_app_events_list"));
            assert!(available.contains("ycoding_app_session_autonomy_set"));
            let autonomy = LocalDirectTools::all_definitions()
                .into_iter()
                .find(|tool| tool.name.as_str() == Some("session_autonomy_set"))
                .unwrap();
            let description = autonomy.description.as_str().unwrap();
            for setting in [
                "manual",
                "approve_for_me",
                "auto",
                "defer",
                "execution",
                "sandboxed",
                "full_access",
            ] {
                assert!(description.contains(setting), "{setting}");
            }
            assert!(!description.contains("sleep"));
            assert!(available.contains("ycoding_app_session_list"));
            assert!(available.contains("ycoding_app_project_promote_master"));
            assert!(available.contains("ycoding_app_dot_session_ensure"));
            assert!(!available.contains("ycoding_app_session_tools_list"));
            assert!(!available.contains("ycoding_app_session_tool_call"));
            let normal = registry.materialize(&[]);
            assert!(
                normal
                    .definitions
                    .iter()
                    .any(|def| def.name.as_str() == Some("execute")),
                "codemode ycoding_app tools must materialize execute in normal Sessions"
            );
            let external = registry.materialize_external(&[]);
            assert!(
                !external
                    .definitions
                    .iter()
                    .any(|def| def.name.as_str() == Some("execute")
                        || def
                            .name
                            .as_str()
                            .is_some_and(|n| n.starts_with("ycoding_app_"))),
                "external session_tools_list must not recursively expose ycoding_app"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[compio::test]
        async fn local_direct_tools_list_gates_events_wait_on_dot_delivery() {
            struct DummyMessenger;
            impl dot_events::DotMessenger for DummyMessenger {
                fn call<'a>(
                    &'a self,
                    _: ycoding_core::dots::conversation::Operation,
                    _: JsonValue,
                ) -> dot_events::MessengerFuture<'a, Result<JsonValue, dot_events::MessengerError>>
                {
                    Box::pin(async { Ok(ObjectEncoder::new().finish()) })
                }
            }
            let production = production_fixture("{}", "{}");
            let client = production.client();
            let sessions = production.sessions();
            let feed = ycoding_core::event_feed::Feed::attach(&client);
            let host = HostFixture::new().await;
            let router = DotEventRouter::with_messenger(
                feed,
                sessions,
                Some(Arc::new(DummyMessenger)),
                Some(host.host.clone()),
            );
            let dispatcher = Arc::new(crate::Dispatcher::new(Vec::new()));
            let environment = Arc::new(crate::Environment {
                services: crate::Services {
                    identity: crate::services::Identity {
                        version: "test".into(),
                        pid: 1,
                        source_epoch: "epoch".into(),
                    },
                    auth: crate::LocalAuth::disabled(),
                    cors: Vec::new(),
                    budgets: Default::default(),
                    core: None,
                },
                urls: Vec::new(),
                subscriptions: Default::default(),
                uploads: Default::default(),
            });
            let local = LocalDirectTools::new(dispatcher, environment, Some(router.clone()));
            let listed_enabled = local.list().await.unwrap();
            let JsonValue::Array(tools_enabled) = listed_enabled else {
                panic!("expected tool catalog array");
            };
            assert!(
                !tools_enabled
                    .iter()
                    .any(|tool| field(tool, "name").and_then(text) == Some("events_wait")),
                "events_wait must be hidden when Dot delivery is active"
            );

            let rev = host.access.get().unwrap().revision;
            host.access.set(false, rev).await.unwrap();
            let listed_disabled = local.list().await.unwrap();
            let JsonValue::Array(tools_disabled) = listed_disabled else {
                panic!("expected tool catalog array");
            };
            assert!(
                tools_disabled
                    .iter()
                    .any(|tool| field(tool, "name").and_then(text) == Some("events_wait")),
                "events_wait must be exposed when Dot delivery is inactive"
            );
            router.shutdown().await;
        }

        #[compio::test]
        async fn stdio_mcp_pushes_notifications_directly_through_established_process_stdout() {
            if run_in_subprocess("YCODING_DIRECT_MCP_STDIO_PUSH_TEST_PROCESS") {
                return;
            }
            let harness = Harness::new().await;
            let launcher = harness
                .data
                .join("dots")
                .join("plugins")
                .join("ycoding-app-tools")
                .join("ycoding-dots-mcp");
            let abort = Abort::new();
            let notifications = Arc::new(Mutex::new(Vec::<(String, JsonValue)>::new()));
            let sink = notifications.clone();
            let init = harness
                .handler
                .initialize(
                    InitializeParams {
                        client_name: "dot-host".into(),
                    },
                    InitializeContext {
                        signal: abort.signal(),
                        notifier: Notifier::new(Arc::new(move |method, params| {
                            sink.lock().unwrap().push((method, params));
                            Box::pin(async { Ok(()) })
                        })),
                        caller: Caller::new(Arc::new(|_, _, _| {
                            Box::pin(async {
                                Err(crate::dots::carrier::executor_rpc::error::CallError::Closed)
                            })
                        })),
                    },
                )
                .await
                .unwrap();
            let ctx = || HandlerContext {
                signal: abort.signal(),
                session_id: init.session_id.clone(),
            };
            let _ = harness
                .handler
                .start_process(
                    ExecParams {
                        process_id: "proc-mcp-push".into(),
                        argv: vec![
                            launcher.to_string_lossy().into_owned().into(),
                            "--stdio".into(),
                        ],
                        cwd: harness.project.to_string_lossy().into_owned().into(),
                        env: vec![],
                        tty: false,
                        pipe_stdin: true,
                        arg0: None,
                        metadata: Some(crate::dots::carrier::executor_rpc::types::ExecMetadata {
                            thread_id: Some("thr_sub_stdio_push".into()),
                            tool_call_id: Some("call_stdio_push".into()),
                        }),
                        env_policy: None,
                        shell_snapshot: None,
                        sandbox: None,
                        enforce_managed_network: None,
                        managed_network: None,
                        network_proxy: None,
                    },
                    ctx(),
                )
                .await
                .unwrap();

            let mut after_seq = 0u64;
            let mut write_seq = 0u64;
            let mut send_line = |message: JsonValue| {
                write_seq += 1;
                let line = format!("{}\n", stringify_json(&message));
                let write_id = format!("w-push-{write_seq}");
                let handler = &harness.handler;
                let context = ctx();
                async move {
                    let result = handler
                        .write_process(
                            WriteParams {
                                process_id: "proc-mcp-push".into(),
                                chunk: encode_base64(line.as_bytes()),
                                write_id: write_id.into(),
                            },
                            context,
                        )
                        .await
                        .unwrap();
                    assert_eq!(result.status, WriteStatus::Accepted);
                }
            };
            let read_line = |after_seq: &mut u64| {
                let handler = &harness.handler;
                let context = ctx();
                let current_seq = *after_seq;
                async move {
                    let read = handler
                        .read_process(
                            ReadParams {
                                process_id: "proc-mcp-push".into(),
                                after_seq: Some(current_seq),
                                max_bytes: Some(2 * 1024 * 1024),
                                wait_ms: Some(3_000),
                            },
                            context,
                        )
                        .await
                        .unwrap();
                    let mut text = String::new();
                    for chunk in &read.chunks {
                        text.push_str(&String::from_utf8(lenient_base64(&chunk.chunk)).unwrap());
                    }
                    let line = text
                        .lines()
                        .next()
                        .expect("stdio MCP output line")
                        .to_owned();
                    (read.next_seq, parse_json(&line).unwrap())
                }
            };

            send_line(
                ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("id", &1.0)
                    .field("method", "initialize")
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("protocolVersion", "2025-11-25")
                            .field("capabilities", &ObjectEncoder::new().finish())
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            let (next_seq, initialized) = read_line(&mut after_seq).await;
            after_seq = next_seq;
            assert!(
                at(&initialized, &["result", "capabilities", "logging"]).is_some(),
                "stdio MCP initialize must advertise logging capability for pushed MCP notifications: {initialized:?}"
            );

            send_line(
                ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("id", &2.0)
                    .field("method", "tools/call")
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("name", "events_subscribe")
                            .field(
                                "arguments",
                                &ObjectEncoder::new()
                                    .field("requestID", "req-mcp-push-1")
                                    .field("sessionID", &harness.host.root)
                                    .field(
                                        "delivery",
                                        &ObjectEncoder::new().field("mode", "mcp").finish(),
                                    )
                                    .finish(),
                            )
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            let (next_seq, subscribed) = read_line(&mut after_seq).await;
            after_seq = next_seq;
            assert_ne!(
                at(&subscribed, &["result", "isError"]),
                Some(&JsonValue::Bool(true)),
                "events_subscribe with delivery.mode=mcp must succeed over established stdio MCP: {subscribed:?}"
            );
            assert_eq!(
                at(
                    &subscribed,
                    &["result", "structuredContent", "deliveryMode"]
                )
                .and_then(text),
                Some("mcp")
            );

            let sessions = store::Service::new(harness.client.clone());
            sessions
                .publish(ycoding_core::ycoding_store::session::NewEvent {
                    id: "evt_stdio_push_done".into(),
                    aggregate_id: harness.host.root.as_lossless().clone(),
                    created: crate::ids::now_millis(),
                    type_: "session.work.completed.1".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", &harness.host.root)
                        .field("inputID", "msg_stdio_in_1")
                        .field("assistantMessageID", "msg_stdio_out_1")
                        .finish(),
                })
                .await
                .unwrap();

            let (next_seq, pushed) = read_line(&mut after_seq).await;
            after_seq = next_seq;
            assert_eq!(
                field(&pushed, "method").and_then(text),
                Some("notifications/message")
            );
            assert_eq!(
                at(&pushed, &["params", "logger"]).and_then(text),
                Some("ycoding.events")
            );
            assert_eq!(
                at(&pushed, &["params", "data", "event", "name"]).and_then(text),
                Some("session.completed")
            );

            send_line(
                ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("id", &3.0)
                    .field("method", "tools/call")
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("name", "events_subscriptions")
                            .field("arguments", &ObjectEncoder::new().finish())
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            let (next_seq, listed) = read_line(&mut after_seq).await;
            after_seq = next_seq;
            let entry = at(&listed, &["result", "structuredContent", "subscriptions"])
                .and_then(|value| match value {
                    JsonValue::Array(items) => items.first(),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing subscription: {listed:?}"));
            let count = |key: &str| field(entry, key).cloned();
            assert_eq!(count("transportSentCount"), Some(JsonValue::Number(1.0)));
            assert_eq!(count("hostReceivedCount"), Some(JsonValue::Number(0.0)));
            assert_eq!(count("recipientWakeCount"), Some(JsonValue::Number(0.0)));
            assert_eq!(
                at(entry, &["wake", "support"]).and_then(text),
                Some("unsupported")
            );

            send_line(
                ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("id", &4.0)
                    .field("method", "tools/call")
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("name", "events_subscribe")
                            .field(
                                "arguments",
                                &ObjectEncoder::new()
                                    .field("requestID", "req-mcp-push-require-wake")
                                    .field("sessionID", &harness.host.root)
                                    .field("requireWake", &true)
                                    .field(
                                        "delivery",
                                        &ObjectEncoder::new().field("mode", "mcp").finish(),
                                    )
                                    .finish(),
                            )
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            let (_, refused) = read_line(&mut after_seq).await;
            assert_eq!(
                at(&refused, &["result", "isError"]),
                Some(&JsonValue::Bool(true)),
                "requireWake must refuse an MCP-only receiver: {refused:?}"
            );
            assert!(
                stringify_json(&refused).contains("wake.unsupported"),
                "refusal must name wake.unsupported: {refused:?}"
            );

            let _ = harness
                .handler
                .terminate_process(
                    TerminateParams {
                        process_id: "proc-mcp-push".into(),
                    },
                    ctx(),
                )
                .await
                .unwrap();
            harness.close().await;
        }

        struct NoopScopeProvider;

        impl ScopeProvider for NoopScopeProvider {
            fn scope_for(
                &self,
                _: Option<ycoding_core::cca::error::Attribution>,
                _: ycoding_core::cca::error::ScopeContext,
            ) -> ycoding_core::cca::error::BoxFuture<
                '_,
                Result<
                    Arc<dyn ycoding_core::cca::executor::ExecutorScope>,
                    ycoding_core::cca::error::ExecutorError,
                >,
            > {
                Box::pin(async {
                    Err(ycoding_core::cca::error::ExecutorError::new(
                        -32603,
                        "unused in synthetic stdio test",
                    ))
                })
            }
        }

        fn lightweight_executor(root: &TempDir) -> (PathBuf, Executor) {
            let home = root.0.join("home");
            let data = root.0.join("data");
            let ca = root.0.join("proxy-ca");
            let startup = BTreeMap::from([("SHELL".into(), "/bin/sh".into())]);
            let prepared = Arc::new(
                prepare_executor(PrepareExecutorInput {
                    home_directory: &home,
                    data_directory: &data,
                    network_proxy_ca_directory: &ca,
                    startup_environment: &startup,
                })
                .unwrap(),
            );
            let executor = Executor::new_prepared(
                ExecutorOptions {
                    scope_provider: Arc::new(NoopScopeProvider),
                    answer_process: None,
                    base_env: Default::default(),
                    session_id: None,
                    process_timeout_ms: None,
                    max_buffered_bytes_per_process: None,
                    max_live_processes: None,
                    network_proxy_ca_directory: Some(ca),
                    network_proxy_upstream_trust: None,
                    network_policy: None,
                    environment: prepared.environment_overrides(),
                    home_directory: home,
                    data_directory: data.clone(),
                    codex_home_env: None,
                    system_config_path: None,
                    system_requirements_path: None,
                    managed_config_path: None,
                },
                &prepared,
            )
            .unwrap();
            (data, executor)
        }

        #[compio::test]
        async fn stdio_mcp_delivers_multi_chunk_and_concurrent_output_strictly_in_seq_order() {
            struct LargeReplyEndpoint {
                reply_bytes: usize,
                push_slot:
                    Arc<Mutex<Option<crate::dots::carrier::executor_rpc::core_adapter::StdioPush>>>,
            }

            impl DirectMcpEndpoint for LargeReplyEndpoint {
                fn request<'a>(
                    &'a self,
                    _: HttpRequestParams,
                    _: HttpContext,
                ) -> Boxed<'a, Result<HttpOutcome, HandlerError>> {
                    Box::pin(async { Err(HandlerError::Internal) })
                }

                fn stdio_message<'a>(
                    &'a self,
                    line: String,
                    context: StdioContext,
                ) -> Boxed<'a, Option<String>> {
                    let reply_bytes = self.reply_bytes;
                    let push_slot = self.push_slot.clone();
                    Box::pin(async move {
                        if let Some(push) = context.push {
                            *push_slot.lock().unwrap() = Some(push);
                        }
                        let parsed = parse_json(&line).ok()?;
                        let id = field(&parsed, "id")?.clone();
                        let payload = "x".repeat(reply_bytes);
                        let reply = ObjectEncoder::new()
                            .field("jsonrpc", "2.0")
                            .field("id", &id)
                            .field(
                                "result",
                                &ObjectEncoder::new()
                                    .field("payload", payload.as_str())
                                    .finish(),
                            )
                            .finish();
                        Some(stringify_json(&reply))
                    })
                }
            }

            let root = TempDir::new();
            let (data, executor) = lightweight_executor(&root);
            let launcher = data
                .join("dots")
                .join("plugins")
                .join("ycoding-app-tools")
                .join("ycoding-dots-mcp");
            let push_slot = Arc::new(Mutex::new(None));
            let endpoint: Arc<dyn DirectMcpEndpoint> = Arc::new(LargeReplyEndpoint {
                reply_bytes: 220 * 1024,
                push_slot: push_slot.clone(),
            });
            let handler = CoreHandler::new(executor, Some(endpoint));
            let abort = Abort::new();
            let active_notifies = Arc::new(AtomicUsize::new(0));
            let max_concurrent_notifies = Arc::new(AtomicUsize::new(0));
            let delivered = Arc::new(Mutex::new(Vec::<(String, JsonValue)>::new()));
            let delivered_sink = delivered.clone();
            let active_sink = active_notifies.clone();
            let max_sink = max_concurrent_notifies.clone();
            let init = handler
                .initialize(
                    InitializeParams {
                        client_name: "dot-host".into(),
                    },
                    InitializeContext {
                        signal: abort.signal(),
                        notifier: Notifier::new(Arc::new(move |method, params| {
                            let delivered_sink = delivered_sink.clone();
                            let active_sink = active_sink.clone();
                            let max_sink = max_sink.clone();
                            Box::pin(async move {
                                let in_flight = active_sink.fetch_add(1, Ordering::SeqCst) + 1;
                                max_sink.fetch_max(in_flight, Ordering::SeqCst);
                                let seq = field(&params, "seq").and_then(|value| match value {
                                    JsonValue::Number(n) => Some(*n as u64),
                                    _ => None,
                                });
                                if seq == Some(1) || method == "process/exited" {
                                    ycoding_core::exec::sleep(std::time::Duration::from_millis(25))
                                        .await;
                                } else {
                                    ycoding_core::exec::yield_now().await;
                                }
                                delivered_sink.lock().unwrap().push((method, params));
                                active_sink.fetch_sub(1, Ordering::SeqCst);
                                Ok(())
                            })
                        })),
                        caller: Caller::new(Arc::new(|_, _, _| {
                            Box::pin(async {
                                Err(crate::dots::carrier::executor_rpc::error::CallError::Closed)
                            })
                        })),
                    },
                )
                .await
                .unwrap();
            let ctx = || HandlerContext {
                signal: abort.signal(),
                session_id: init.session_id.clone(),
            };
            handler
                .start_process(
                    ExecParams {
                        process_id: "proc-order".into(),
                        argv: vec![
                            launcher.to_string_lossy().into_owned().into(),
                            "--stdio".into(),
                        ],
                        cwd: root.0.join("home").to_string_lossy().into_owned().into(),
                        env: vec![],
                        tty: false,
                        pipe_stdin: true,
                        arg0: None,
                        metadata: None,
                        env_policy: None,
                        shell_snapshot: None,
                        sandbox: None,
                        enforce_managed_network: None,
                        managed_network: None,
                        network_proxy: None,
                    },
                    ctx(),
                )
                .await
                .unwrap();

            let req = format!(
                "{}\n",
                stringify_json(
                    &ObjectEncoder::new()
                        .field("jsonrpc", "2.0")
                        .field("id", &1.0)
                        .field("method", "tools/call")
                        .finish()
                )
            );
            handler
                .write_process(
                    WriteParams {
                        process_id: "proc-order".into(),
                        chunk: encode_base64(req.as_bytes()),
                        write_id: "w-1".into(),
                    },
                    ctx(),
                )
                .await
                .unwrap();

            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                if push_slot.lock().unwrap().is_some()
                    && delivered
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|(m, _)| m == "process/output")
                        .count()
                        >= 4
                {
                    break;
                }
                ycoding_core::exec::sleep(std::time::Duration::from_millis(10)).await;
            }
            let push = push_slot
                .lock()
                .unwrap()
                .clone()
                .expect("push sink must be registered");
            let pushed_note = stringify_json(
                &ObjectEncoder::new()
                    .field("jsonrpc", "2.0")
                    .field("method", "notifications/message")
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("level", "notice")
                            .field("data", "ping")
                            .finish(),
                    )
                    .finish(),
            );
            assert!(push.send(&pushed_note));
            handler
                .terminate_process(
                    TerminateParams {
                        process_id: "proc-order".into(),
                    },
                    ctx(),
                )
                .await
                .unwrap();

            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                if delivered
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(m, _)| m == "process/closed")
                {
                    break;
                }
                ycoding_core::exec::sleep(std::time::Duration::from_millis(10)).await;
            }

            let events = delivered.lock().unwrap().clone();
            assert_eq!(
                max_concurrent_notifies.load(Ordering::SeqCst),
                1,
                "stdio MCP notifications must be serialized through a single ordered pipeline"
            );
            let seqs = events
                .iter()
                .map(|(_, params)| match field(params, "seq") {
                    Some(JsonValue::Number(n)) => *n as u64,
                    other => panic!("missing seq in {other:?}"),
                })
                .collect::<Vec<_>>();
            let expected_seqs = (1..=seqs.len() as u64).collect::<Vec<_>>();
            assert_eq!(
                seqs, expected_seqs,
                "process notifications arrived out of seq order: {seqs:?}"
            );
            let methods = events.iter().map(|(m, _)| m.as_str()).collect::<Vec<_>>();
            assert_eq!(
                methods.get(methods.len().saturating_sub(2)..),
                Some(&["process/exited", "process/closed"][..]),
                "process/exited must precede process/closed after all output: {methods:?}"
            );
            for (_, params) in &events {
                assert!(
                    field(params, "sessionId").is_none(),
                    "process notifications must match canonical CCA payload without sessionId"
                );
            }
            let mut stdout = Vec::new();
            for (method, params) in &events {
                if method == "process/output" {
                    let chunk = field(params, "chunk").and_then(text).unwrap();
                    stdout.extend_from_slice(&lenient_base64(chunk));
                }
            }
            let stdout = String::from_utf8(stdout).expect("reassembled stdout must be UTF-8");
            let lines = stdout.lines().collect::<Vec<_>>();
            assert_eq!(
                lines.len(),
                2,
                "expected large reply line + notification line"
            );
            let first =
                parse_json(lines[0]).expect("reassembled multi-chunk JSON-RPC line must parse");
            assert_eq!(
                at(&first, &["result", "payload"])
                    .and_then(text)
                    .map(str::len),
                Some(220 * 1024)
            );
            let second =
                parse_json(lines[1]).expect("pushed notification JSON-RPC line must parse");
            assert_eq!(
                field(&second, "method").and_then(text),
                Some("notifications/message")
            );
            let _ = handler.close().await;
        }

        async fn verify_stdio_relative_launcher_and_request_id_isolation(
            harness: &Harness,
            ctx: &impl Fn() -> HandlerContext,
        ) {
            let plugin_dir = harness
                .data
                .join("dots")
                .join("plugins")
                .join("ycoding-app-tools");
            std::fs::create_dir_all(&plugin_dir).unwrap();
            let launcher = plugin_dir.join("ycoding-dots-mcp");
            std::fs::write(&launcher, "#!/bin/sh\nexit 64\n").unwrap();
            let cwd_uri = url::Url::from_directory_path(&plugin_dir)
                .unwrap()
                .to_string();

            let started = harness
                .handler
                .start_process(
                    ExecParams {
                        process_id: "proc-rel-1".into(),
                        argv: vec!["./ycoding-dots-mcp".into(), "--stdio".into()],
                        cwd: cwd_uri.clone().into(),
                        env: vec![],
                        tty: false,
                        pipe_stdin: true,
                        arg0: None,
                        metadata: None,
                        env_policy: None,
                        shell_snapshot: None,
                        sandbox: None,
                        enforce_managed_network: None,
                        managed_network: None,
                        network_proxy: None,
                    },
                    ctx(),
                )
                .await
                .expect("relative ./ycoding-dots-mcp with plugin cwd must match stdio launcher");
            assert_eq!(started.process_id, LosslessString::from("proc-rel-1"));

            let _ = harness
                .handler
                .start_process(
                    ExecParams {
                        process_id: "proc-rel-2".into(),
                        argv: vec!["ycoding-dots-mcp".into(), "--stdio".into()],
                        cwd: cwd_uri.into(),
                        env: vec![],
                        tty: false,
                        pipe_stdin: true,
                        arg0: None,
                        metadata: None,
                        env_policy: None,
                        shell_snapshot: None,
                        sandbox: None,
                        enforce_managed_network: None,
                        managed_network: None,
                        network_proxy: None,
                    },
                    ctx(),
                )
                .await
                .expect("bare ycoding-dots-mcp with plugin cwd must match stdio launcher");

            let slow_call = format!(
                "{}\n",
                stringify_json(
                    &ObjectEncoder::new()
                        .field("jsonrpc", "2.0")
                        .field("id", &1.0)
                        .field("method", "tools/call")
                        .field(
                            "params",
                            &ObjectEncoder::new()
                                .field("name", "events_wait")
                                .field(
                                    "arguments",
                                    &ObjectEncoder::new().field("timeoutMs", &1000.0).finish(),
                                )
                                .finish(),
                        )
                        .finish()
                )
            );
            for proc_id in ["proc-rel-1", "proc-rel-2"] {
                harness
                    .handler
                    .write_process(
                        WriteParams {
                            process_id: proc_id.into(),
                            chunk: encode_base64(slow_call.as_bytes()),
                            write_id: format!("w-{proc_id}").into(),
                        },
                        ctx(),
                    )
                    .await
                    .unwrap();
            }

            for proc_id in ["proc-rel-1", "proc-rel-2"] {
                let read = harness
                    .handler
                    .read_process(
                        ReadParams {
                            process_id: proc_id.into(),
                            after_seq: Some(0),
                            max_bytes: Some(2 * 1024 * 1024),
                            wait_ms: Some(5_000),
                        },
                        ctx(),
                    )
                    .await
                    .unwrap();
                let mut text_out = String::new();
                for chunk in &read.chunks {
                    text_out.push_str(&String::from_utf8(lenient_base64(&chunk.chunk)).unwrap());
                }
                let parsed = parse_json(text_out.lines().next().expect("reply line")).unwrap();
                assert_ne!(
                    at(&parsed, &["result", "isError"]),
                    Some(&JsonValue::Bool(true)),
                    "concurrent same-id calls on distinct stdio processes must not collide ({proc_id}): {parsed:?}"
                );
            }

            for proc_id in ["proc-rel-1", "proc-rel-2"] {
                let _ = harness
                    .handler
                    .terminate_process(
                        TerminateParams {
                            process_id: proc_id.into(),
                        },
                        ctx(),
                    )
                    .await;
            }
        }

        async fn verify_direct_mcp_http_stream_response(harness: &Harness) {
            let connection = harness.handler.open_rpc_connection().unwrap().unwrap();
            let deltas = Arc::new(Mutex::new(Vec::<(String, JsonValue)>::new()));
            let sink = deltas.clone();
            let emit = BodyDeltaSink::new(Notifier::new(Arc::new(move |method, params| {
                sink.lock().unwrap().push((method, params));
                Box::pin(async { Ok(()) })
            })));
            let abort = Abort::new();
            let body = ObjectEncoder::new()
                .field("jsonrpc", "2.0")
                .field("id", &1.0)
                .field("method", "tools/list")
                .field(
                    "params",
                    &ObjectEncoder::new().field("_meta", &mcp_meta()).finish(),
                )
                .finish();
            let outcome = connection
                .http_request(
                    HttpRequestParams {
                        url: DIRECT_MCP_URL.into(),
                        method: "POST".into(),
                        headers: vec![
                            HttpHeader {
                                name: "content-type".into(),
                                value: "application/json".into(),
                                value_env_var: None,
                            },
                            HttpHeader {
                                name: "mcp-protocol-version".into(),
                                value: MCP_PROTOCOL.into(),
                                value_env_var: None,
                            },
                            HttpHeader {
                                name: "mcp-method".into(),
                                value: "tools/list".into(),
                                value_env_var: None,
                            },
                        ],
                        body: Some(stringify_json(&body).into_bytes()),
                        timeout_ms: None,
                        redirect_policy: HttpRedirectPolicy::Stop,
                        request_id: "direct-stream-1".into(),
                        stream_response: true,
                    },
                    HttpContext {
                        signal: abort.signal(),
                        session_id: String::new(),
                        emit,
                    },
                )
                .await
                .unwrap();
            assert_eq!(outcome.response.status, 200);
            assert!(
                outcome.response.body.is_empty(),
                "streamResponse=true must return empty inline body"
            );
            let stream = outcome
                .stream
                .expect("streamResponse=true must return an HttpBodyStream");
            stream.start().await.unwrap();

            let captured = deltas.lock().unwrap().clone();
            assert!(
                captured.len() >= 2,
                "tools/list body should stream across multiple deltas: {}",
                captured.len()
            );
            let mut assembled = Vec::new();
            for (index, (method, params)) in captured.iter().enumerate() {
                assert_eq!(method, "http/request/bodyDelta");
                assert_eq!(
                    field(params, "requestId").and_then(text),
                    Some("direct-stream-1")
                );
                assert_eq!(field(params, "seq"), Some(&JsonValue::Number(index as f64)));
                let done = field(params, "done") == Some(&JsonValue::Bool(true));
                assert_eq!(done, index + 1 == captured.len());
                let chunk = field(params, "deltaBase64").and_then(text).unwrap();
                assembled.extend_from_slice(&lenient_base64(chunk));
            }
            let parsed = parse_json(&String::from_utf8(assembled).unwrap()).unwrap();
            assert!(
                matches!(at(&parsed, &["result", "tools"]), Some(JsonValue::Array(tools)) if !tools.is_empty()),
                "reassembled streamed HTTP response must contain tools list"
            );

            let env_config = harness
                .handler
                .read_environment_config(
                    crate::dots::carrier::executor_rpc::types::EnvironmentConfigReadParams {
                        cwd: url::Url::from_directory_path(&harness.project)
                            .unwrap()
                            .to_string()
                            .into(),
                        config_paths: vec![vec!["mcp_servers".into()], vec!["plugins".into()]],
                        requirements_paths: Vec::new(),
                    },
                    HandlerContext {
                        signal: abort.signal(),
                        session_id: String::new(),
                    },
                )
                .await
                .unwrap();
            let Some(JsonValue::Array(layers)) = at(&env_config, &["config", "layers"]) else {
                panic!("missing config layers");
            };
            assert!(
                !layers.iter().any(|layer| {
                    field(layer, "source").and_then(text) == Some("ycoding://dots/mcp")
                }),
                "the reserved HTTP transport must not create a second hosted MCP registration"
            );

            let deleted = connection
                .http_request(
                    HttpRequestParams {
                        url: DIRECT_MCP_URL.into(),
                        method: "DELETE".into(),
                        headers: Vec::new(),
                        body: None,
                        timeout_ms: None,
                        redirect_policy: HttpRedirectPolicy::Stop,
                        request_id: "direct-delete-1".into(),
                        stream_response: false,
                    },
                    HttpContext {
                        signal: abort.signal(),
                        session_id: String::new(),
                        emit: BodyDeltaSink::new(Notifier::new(Arc::new(|_, _| {
                            Box::pin(async { Ok(()) })
                        }))),
                    },
                )
                .await
                .unwrap();
            assert_eq!(deleted.response.status, 204);
        }

        #[compio::test]
        async fn direct_mcp_http_body_stream_emits_ordered_deltas_and_empty_done() {
            let deltas = Arc::new(Mutex::new(Vec::<(String, JsonValue)>::new()));
            let sink = deltas.clone();
            let emit = BodyDeltaSink::new(Notifier::new(Arc::new(move |method, params| {
                sink.lock().unwrap().push((method, params));
                Box::pin(async { Ok(()) })
            })));
            let abort = Abort::new();
            let payload = vec![b'a'; 140 * 1024];
            let outcome = direct_http_outcome(
                true,
                "req-stream-multi".into(),
                HttpContext {
                    signal: abort.signal(),
                    session_id: String::new(),
                    emit: emit.clone(),
                },
                200,
                vec![],
                payload.clone(),
            );
            assert!(outcome.response.body.is_empty());
            outcome.stream.unwrap().start().await.unwrap();
            let multi = deltas.lock().unwrap().drain(..).collect::<Vec<_>>();
            assert_eq!(multi.len(), 3);
            let mut reassembled = Vec::new();
            for (idx, (method, params)) in multi.iter().enumerate() {
                assert_eq!(method, "http/request/bodyDelta");
                assert_eq!(field(params, "seq"), Some(&JsonValue::Number(idx as f64)));
                assert_eq!(
                    field(params, "done") == Some(&JsonValue::Bool(true)),
                    idx == 2
                );
                reassembled.extend_from_slice(&lenient_base64(
                    field(params, "deltaBase64").and_then(text).unwrap(),
                ));
            }
            assert_eq!(reassembled, payload);

            let empty = direct_http_outcome(
                true,
                "req-stream-empty".into(),
                HttpContext {
                    signal: abort.signal(),
                    session_id: String::new(),
                    emit,
                },
                202,
                vec![],
                Vec::new(),
            );
            empty.stream.unwrap().start().await.unwrap();
            let done_only = deltas.lock().unwrap().clone();
            assert_eq!(done_only.len(), 1);
            assert_eq!(field(&done_only[0].1, "done"), Some(&JsonValue::Bool(true)));
            assert_eq!(
                field(&done_only[0].1, "deltaBase64").and_then(text),
                Some("")
            );
        }
    }
}
