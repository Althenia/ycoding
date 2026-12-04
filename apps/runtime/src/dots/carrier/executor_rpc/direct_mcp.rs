use super::{
    core_adapter::DirectMcpEndpoint,
    error::{HandlerError, RpcError},
    handler::{Boxed, HttpContext, HttpOutcome},
    types::{HttpHeader, HttpRequestParams, HttpResponse},
};
use crate::{
    Dispatcher, Environment, Locations,
    connector::mcp::{self, DirectFuture, DirectTools, direct_catalog, direct_outcome},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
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

static NEXT: AtomicU64 = AtomicU64::new(1);

pub struct Runtime {
    service: external::Service,
    events: Option<super::native_events::Runtime>,
}

impl Runtime {
    pub fn new(
        sessions: store::Service,
        locations: Locations,
        dispatcher: Arc<Dispatcher>,
        environment: Arc<Environment>,
    ) -> Self {
        Self {
            service: external::Service::new(
                sessions,
                Arc::new(mcp::DirectControls::new(dispatcher, environment)),
                Arc::new(Resolver { locations }),
            ),
            events: None,
        }
    }

    pub fn with_events(mut self, events: super::native_events::Runtime) -> Self {
        self.events = Some(events);
        self
    }

    pub fn endpoint(&self, executor: Executor) -> Arc<dyn DirectMcpEndpoint> {
        Arc::new(Endpoint {
            executor,
            connection_id: format!("dots-mcp-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
            authority: tokio::sync::OnceCell::new(),
            service: self.service.clone(),
            events: self
                .events
                .as_ref()
                .map(super::native_events::Runtime::connection),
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
                .session(target)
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
                .session(target)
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
    connection_id: String,
    authority: tokio::sync::OnceCell<Arc<Authority>>,
    service: external::Service,
    events: Option<super::native_events::Connection>,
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
    retirement: tokio::task::JoinHandle<()>,
}

impl ActiveRequests {
    fn begin(
        self: &Arc<Self>,
        wire_id: String,
        active: Active,
        retirement: tokio::task::JoinHandle<()>,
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
    ) -> (JsonValue, bool) {
        let wire_id = stringify_json(request_id);
        let target = field(arguments, "sessionID")
            .and_then(text)
            .and_then(|id| session::Id::new(id).ok());
        let grant = match target.as_ref() {
            Some(target) if mcp::direct_unresolved_root(name) => {
                self.grant_unresolved_root(target).await
            }
            _ => self.grant(target.as_ref()).await,
        };
        let grant = match grant {
            Ok(grant) => grant,
            Err(error) => return failure(error),
        };
        let id = if name == "session_tool_call" {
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
        let retirement = tokio::spawn(async move {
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
            Err(_) => invalid("Tool invocation failed"),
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

impl DirectTools for Endpoint {
    fn authorize(&self) -> DirectFuture<'_, bool> {
        Box::pin(async move {
            self.authority()
                .await
                .and_then(|authority| authority.current())
                .is_ok()
        })
    }

    fn list(&self) -> DirectFuture<'_, Result<JsonValue, ()>> {
        Box::pin(async move {
            let grant = match self.grant(None).await {
                Ok(grant) => grant,
                Err(_) => return Err(()),
            };
            let mut tools = match self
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
            let wrappers = wrapper_definitions();
            if wrappers.iter().any(|tool| !names.insert(tool.name.clone())) {
                return Err(());
            }
            tools.extend(wrappers);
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
        Box::pin(async move { self.invoke(request_id, name, arguments).await })
    }

    fn cancel<'a>(&'a self, request_id: &'a JsonValue) -> DirectFuture<'a, ()> {
        Box::pin(async move {
            let wire_id = stringify_json(request_id);
            let Some(active) = self.active.cancel(&wire_id) else {
                return;
            };
            let id = active.id;
            let Ok(grant) = self.grant(None).await else {
                return;
            };
            let Ok(principal) = grant.principal(&id) else {
                return;
            };
            let _ = self.service.cancel(&principal, &id, grant.current()).await;
        })
    }

    fn event_capability(&self) -> DirectFuture<'_, bool> {
        Box::pin(async move {
            let (Some(events), Ok(authority)) = (&self.events, self.authority().await) else {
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
            let events = self.events.as_ref().ok_or_else(event_unavailable)?;
            let authority = self.authority().await.map_err(|_| event_unavailable())?;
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
            let events = self.events.as_ref().ok_or_else(event_unavailable)?;
            let authority = self.authority().await.map_err(|_| event_unavailable())?;
            events.subscribe(authority, input).await
        })
    }

    fn event_unsubscribe<'a>(
        &'a self,
        _: &'a JsonValue,
        input: ycoding_core::ycoding_schema::mcp_events::Unsubscribe,
    ) -> DirectFuture<'a, Result<(), ycoding_core::ycoding_schema::mcp_events::Failure>> {
        Box::pin(async move {
            let events = self.events.as_ref().ok_or_else(event_unavailable)?;
            let authority = self.authority().await.map_err(|_| event_unavailable())?;
            events.unsubscribe(authority, input).await
        })
    }
}

fn event_unavailable() -> ycoding_core::ycoding_schema::mcp_events::Failure {
    ycoding_core::ycoding_schema::mcp_events::Failure {
        category: ycoding_core::ycoding_schema::mcp_events::FailureCategory::Unavailable,
        reason: ycoding_core::ycoding_schema::mcp_events::FailureReason::ServiceUnavailable,
    }
}

impl DirectMcpEndpoint for Endpoint {
    fn request<'a>(
        &'a self,
        params: HttpRequestParams,
        _: HttpContext,
    ) -> Boxed<'a, Result<HttpOutcome, HandlerError>> {
        Box::pin(async move {
            if params.method.as_str() != Some("POST") {
                return Ok(HttpOutcome {
                    response: HttpResponse {
                        status: 405,
                        headers: vec![HttpHeader {
                            name: "content-type".into(),
                            value: "application/json".into(),
                            value_env_var: None,
                        }],
                        body: br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Only POST is supported"}}"#.to_vec(),
                    },
                    stream: None,
                });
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
            let response = mcp::handle_direct(
                self,
                mcp::Request {
                    body: body.into(),
                    headers,
                },
            )
            .await;
            Ok(HttpOutcome {
                response: HttpResponse {
                    status: response.status,
                    headers: vec![HttpHeader {
                        name: "content-type".into(),
                        value: response.content_type.into(),
                        value_env_var: None,
                    }],
                    body: response.body.into_bytes(),
                },
                stream: None,
            })
        })
    }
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

fn invalid(message: &str) -> (JsonValue, bool) {
    direct_outcome(external::Outcome::Failed(
        ycoding_core::ycoding_schema::session_error::Error {
            r#type: "tool.invalid_arguments".into(),
            message: message.into(),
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

    fn retirement() -> tokio::task::JoinHandle<()> {
        tokio::spawn(std::future::pending())
    }

    #[tokio::test]
    async fn unknown_wire_cancellation_has_no_active_application() {
        let requests = Arc::new(ActiveRequests::default());
        assert!(requests.cancel("wire-missing").is_none());
    }

    #[tokio::test]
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

    #[tokio::test]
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
}
