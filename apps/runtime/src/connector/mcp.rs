mod call;
mod catalog;
mod direct;
pub(crate) mod json;
mod resources;
mod wire;

use super::Peer;
use crate::{Dispatcher, Environment};
use std::{future::Future, path::PathBuf, pin::Pin, sync::Arc};
use ycoding_core::ycoding_schema::{JsonValue, LosslessString};

pub use catalog::{Tool, tools};
pub(crate) use direct::{
    Controls as DirectControls, application_id as direct_application_id, catalog as direct_catalog,
    outcome as direct_outcome, unresolved_root as direct_unresolved_root,
};
pub use resources::{Access, Lease, Server};

pub const VERSION: &str = "2026-07-28";
pub const REQUEST_BYTES: usize = 128 * 1024;
pub const RESULT_BYTES: usize = 2 * 1024 * 1024;
pub const NESTING_DEPTH: usize = 256;

pub struct Context {
    pub environment: Arc<Environment>,
    pub dispatcher: Arc<Dispatcher>,
    pub peer: Peer,
    pub connection_id: String,
    pub home: PathBuf,
    pub access: Access,
    pub trusted_context: Option<ycoding_core::ycoding_schema::mcp_events::RequestContext>,
}

pub struct Request {
    pub body: LosslessString,
    pub headers: Vec<(String, LosslessString)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
    pub unknown: bool,
}

pub type DirectFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait DirectTools: Send + Sync {
    fn authorize(&self) -> DirectFuture<'_, bool>;
    fn list(&self) -> DirectFuture<'_, Result<JsonValue, ()>>;
    fn call<'a>(
        &'a self,
        request_id: &'a JsonValue,
        name: &'a str,
        arguments: &'a JsonValue,
    ) -> DirectFuture<'a, (JsonValue, bool)>;
    fn cancel<'a>(&'a self, request_id: &'a JsonValue) -> DirectFuture<'a, ()>;
    fn event_capability(&self) -> DirectFuture<'_, bool> {
        Box::pin(async { false })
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
        Box::pin(async { Err(event_unavailable()) })
    }
    fn event_subscribe<'a>(
        &'a self,
        request_id: &'a JsonValue,
        input: ycoding_core::ycoding_schema::mcp_events::Subscribe,
    ) -> DirectFuture<
        'a,
        Result<
            ycoding_core::ycoding_schema::mcp_events::Subscription,
            ycoding_core::ycoding_schema::mcp_events::Failure,
        >,
    > {
        let _ = (request_id, input);
        Box::pin(async { Err(event_unavailable()) })
    }
    fn event_unsubscribe<'a>(
        &'a self,
        request_id: &'a JsonValue,
        input: ycoding_core::ycoding_schema::mcp_events::Unsubscribe,
    ) -> DirectFuture<'a, Result<(), ycoding_core::ycoding_schema::mcp_events::Failure>> {
        let _ = (request_id, input);
        Box::pin(async { Err(event_unavailable()) })
    }
}

fn event_unavailable() -> ycoding_core::ycoding_schema::mcp_events::Failure {
    ycoding_core::ycoding_schema::mcp_events::Failure {
        category: ycoding_core::ycoding_schema::mcp_events::FailureCategory::Unavailable,
        reason: ycoding_core::ycoding_schema::mcp_events::FailureReason::ServiceUnavailable,
    }
}

pub async fn handle(cx: &Context, request: Request) -> Response {
    if !cx.access.active() || !cx.access.bound_to(&cx.connection_id) {
        return unavailable();
    }
    let response = wire::handle(cx, request).await;
    if !cx.access.active() {
        return unavailable();
    }
    if !cx.peer.authorized() {
        let error = json::parse(&response.body).ok().is_some_and(|value| {
            json::get(&value, "result").and_then(|result| json::get(result, "isError"))
                == Some(&JsonValue::Bool(true))
        });
        if !error {
            return unavailable();
        }
    }
    response
}

pub async fn handle_direct(tools: &dyn DirectTools, request: Request) -> Response {
    if !tools.authorize().await {
        return unavailable();
    }
    let response = wire::handle_direct(tools, request).await;
    if !tools.authorize().await {
        return unavailable();
    }
    response
}

pub async fn handle_direct_stdio(tools: &dyn DirectTools, line: &str) -> Option<String> {
    wire::handle_direct_stdio(tools, line).await
}

impl Context {
    fn authorized(&self) -> bool {
        self.peer.authorized() && self.access.authorized(&self.connection_id, &self.peer)
    }
}

fn unavailable() -> Response {
    Response {
        status: 503,
        content_type: "application/json",
        body:
            r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32001,"message":"MCP is unavailable"}}"#
                .into(),
        unknown: false,
    }
}

pub(crate) fn stable_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn arguments_of(value: Option<&JsonValue>) -> JsonValue {
    value
        .cloned()
        .unwrap_or_else(|| JsonValue::Object(Default::default()))
}
