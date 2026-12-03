use crate::{
    convert,
    dispatch::{Failure, Invocation},
    ids,
    locations::LocationServices,
};
use std::{collections::BTreeMap, sync::Arc};
use ycoding_core::{
    resources::mcp::client,
    tools::{
        context::policy::DirectLeaf,
        registry::{Entry, Failure as ToolFailure},
    },
    ycoding_schema::{
        JsonObject, JsonValue, ObjectEncoder, mcp::Status, parse_json, session,
        session_scope::Scope, stringify_json,
    },
};
use ycoding_protocol::v5;

struct Target {
    id: session::Id,
    directory: ycoding_core::ycoding_schema::LosslessString,
    project: ycoding_core::ycoding_schema::LosslessString,
}

impl Target {
    fn new(invocation: &Invocation, target: v5::NativeMcpTarget) -> Result<Self, Failure> {
        if invocation.remote {
            return Err(Failure::Forbidden(
                "Direct MCP requires a local client".into(),
            ));
        }
        Ok(Self {
            id: invocation.session(&target.session_id)?,
            directory: convert::domain(&target.expected_directory)?,
            project: convert::domain(&target.expected_project_id)?,
        })
    }

    fn current(&self, invocation: &Invocation) -> Result<session::Info, Failure> {
        let core = invocation.core()?;
        let info = core
            .sessions
            .get(&self.id)
            .map_err(|_| unavailable())?
            .ok_or_else(|| Failure::SessionNotFound(convert::readable(self.id.as_lossless())))?;
        if info.scope != Scope::Bound
            || info.location.workspace_id.is_some()
            || info.location.directory.as_lossless() != &self.directory
            || info.project_id.as_lossless() != &self.project
            || info.time.archived.is_some()
            || info.revert.is_some()
        {
            return Err(Failure::Invalid(
                "Session placement or lifecycle does not allow direct MCP".into(),
            ));
        }
        Ok(info)
    }

    fn input_session(&self, invocation: &Invocation) -> Result<session::Info, Failure> {
        let session = self.current(invocation)?;
        if session.parent_id.is_some() {
            return Err(Failure::Invalid(
                "Direct MCP input requires a root Session".into(),
            ));
        }
        Ok(session)
    }

    async fn location(&self, invocation: &Invocation) -> Result<Arc<LocationServices>, Failure> {
        self.current(invocation)?;
        let core = invocation.core()?;
        let locations = core.locations.clone();
        let id = self.id.clone();
        let (_, location) = tokio::task::spawn_blocking(move || locations.session(&id))
            .await
            .map_err(|_| unavailable())??;
        if location.info.directory.as_lossless() != &self.directory
            || location.info.workspace_id.is_some()
            || location.info.project.id.as_lossless() != &self.project
        {
            return Err(Failure::Invalid("Session Location changed".into()));
        }
        location
            .production
            .as_ref()
            .ok_or_else(unavailable)?
            .native_mcp_ready()
            .await?;
        Ok(location)
    }

    fn same_generation(&self, invocation: &Invocation, generation: u64) -> bool {
        invocation
            .core()
            .ok()
            .and_then(|core| core.locations.loaded_location(&self.directory, None).ok())
            .and_then(|location| {
                location
                    .production
                    .as_ref()
                    .map(|composed| composed.generation)
            })
            == Some(generation)
    }
}

pub async fn list(
    invocation: Invocation,
    request: v5::NativeMcpListRequest,
) -> Result<v5::NativeMcpListResult, Failure> {
    let server = request.server.as_ref().map(name).transpose()?;
    let limit = request.limit.unwrap_or(100);
    if limit == 0 || limit > 100 {
        return Err(Failure::Invalid(
            "MCP page limit must be between 1 and 100".into(),
        ));
    }
    let target = Target::new(&invocation, request.target)?;
    let cursor_prefix = format!(
        "{}:{}:",
        convert::readable(target.id.as_lossless()),
        server.as_deref().unwrap_or_default()
    );
    let after = request
        .cursor
        .as_ref()
        .map(convert::domain)
        .transpose()?
        .map(|raw| {
            raw.to_utf8()
                .ok()
                .and_then(|cursor| {
                    cursor
                        .strip_prefix(&cursor_prefix)
                        .filter(|tail| !tail.is_empty())
                        .map(str::to_owned)
                })
                .ok_or_else(|| Failure::Invalid("Invalid MCP page cursor".into()))
        })
        .transpose()?;
    let location = target.location(&invocation).await?;
    let composed = location.production.as_ref().ok_or_else(unavailable)?;
    let session = target.current(&invocation)?;
    let visible = composed
        .runner
        .native_mcp_tools(&session)
        .map_err(|_| unavailable())?;
    let mut servers = composed.mcp.servers().map_err(|_| unavailable())?;
    servers.sort_by(|a, b| a.name.cmp(&b.name));
    if after
        .as_ref()
        .is_some_and(|after| !servers.iter().any(|server| &server.name == after))
    {
        return Err(Failure::Invalid("Invalid MCP page cursor".into()));
    }
    let mut servers = servers
        .into_iter()
        .filter(|info| {
            composed
                .configuration
                .capabilities
                .mcp
                .allows(&info.name.as_str().into())
                && server.as_ref().is_none_or(|name| name == &info.name)
                && after.as_ref().is_none_or(|name| name < &info.name)
        })
        .peekable();
    let mut data = Vec::new();
    let mut end = None;
    for info in servers.by_ref().take(limit as usize) {
        let status = match &info.status {
            Status::Connected => "connected",
            Status::Pending => "starting",
            Status::Disabled => "disabled",
            Status::Failed(_) => "failed",
            Status::NeedsAuth | Status::NeedsClientRegistration(_) => "authenticationRequired",
        };
        let details = composed
            .mcp
            .native_server_status(&info)
            .await
            .map_err(|_| unavailable())?;
        let mut tools = JsonObject::new();
        for entry in visible.entries.values() {
            let Some(tool) = entry.tool.mcp().filter(|tool| tool.server() == info.name) else {
                continue;
            };
            let action = entry.tool.permission().ok_or_else(unavailable)?;
            let effect = location
                .permissions
                .evaluate_effective(
                    &target.id,
                    Some(&visible.agent),
                    &action.into(),
                    &"*".into(),
                )
                .map_err(|_| unavailable())?;
            if effect == ycoding_core::tools::policy::Effect::Deny {
                continue;
            }
            tools.insert(
                tool.name().into(),
                raw_json(&tool.mcp_definition().to_string())?,
            );
        }
        let (resources, templates) =
            if request.tools_only != Some(true) && info.status == Status::Connected {
                composed
                    .mcp
                    .native_server_resources(&info.name)
                    .await
                    .map_err(|_| unavailable())?
            } else {
                (vec![], vec![])
            };
        let resources = resources
            .into_iter()
            .map(|item| raw_json(&item.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        let templates = templates
            .into_iter()
            .map(|item| raw_json(&item.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        end = Some(format!("{cursor_prefix}{}", info.name));
        data.push(
            ObjectEncoder::new()
                .field("name", info.name.as_str())
                .field("environmentId", &JsonValue::Null)
                .field("pluginId", &JsonValue::Null)
                .field("httpOrigin", &nullable_text(details.http_origin.as_deref()))
                .field("serverInfo", &raw_json(&details.server_info.to_string())?)
                .field(
                    "serverCapabilities",
                    &raw_json(&details.capabilities.to_string())?,
                )
                .field(
                    "toolListMeta",
                    &raw_json(&details.tool_list_meta.to_string())?,
                )
                .field("tools", &tools)
                .field("toolsError", &nullable_text(details.tools_error))
                .field("resources", &resources)
                .field("resourceTemplates", &templates)
                .field("authStatus", details.auth)
                .field("runtimeStatus", status)
                .finish(),
        );
    }
    let current = target.current(&invocation)?;
    if current.agent != session.agent
        || current.permission_ceiling != session.permission_ceiling
        || !target.same_generation(&invocation, composed.generation)
    {
        return Err(Failure::Invalid("Session MCP catalog changed".into()));
    }
    let cursor = servers
        .peek()
        .and(end)
        .map(|cursor| JsonValue::String(cursor.into()))
        .unwrap_or(JsonValue::Null);
    Ok(v5::NativeMcpListResult {
        data: convert::json_to_value(
            &ObjectEncoder::new()
                .field("data", &data)
                .field("nextCursor", &cursor)
                .finish(),
        ),
    })
}

pub async fn call(
    invocation: Invocation,
    request: v5::NativeMcpCallRequest,
) -> Result<v5::NativeMcpCallResult, Failure> {
    let target = Target::new(&invocation, request.target)?;
    let server = name(&request.server)?;
    let tool = name(&request.tool)?;
    let arguments = convert::value_to_json(&request.arguments)?;
    let arguments = client::native_arguments(&stringify_json(&arguments))
        .ok_or_else(|| Failure::Invalid("Invalid MCP arguments".into()))?;
    let core = invocation.core()?;
    target.input_session(&invocation)?;
    let _transition = core
        .execution
        .transition(&target.id)
        .await
        .map_err(|_| unavailable())?;
    if core.execution.is_active(&target.id) {
        return Err(Failure::Invalid(
            "Session already has an active execution".into(),
        ));
    }
    let location = target.location(&invocation).await?;
    let composed = location.production.as_ref().ok_or_else(unavailable)?;
    let session = target.input_session(&invocation)?;
    let visible = composed
        .runner
        .native_mcp_tools(&session)
        .map_err(|_| unavailable())?;
    let entry = select(&visible.entries, &server, &tool)
        .ok_or_else(|| Failure::Invalid("MCP tool is not available to this Session".into()))?;
    let call = entry.tool.mcp().ok_or_else(unavailable)?;
    if !call.accepts_native(&arguments) {
        return Err(Failure::Invalid(
            "MCP arguments do not match the tool input schema".into(),
        ));
    }
    let context = DirectLeaf {
        session_id: target.id.clone(),
        agent: visible.agent.clone(),
        invocation_id: ids::prefixed("mcp_").map_err(|_| unavailable())?,
        cancellation: Default::default(),
    };
    let output = call
        .call_native(arguments, context, || {
            let Ok(current) = target.input_session(&invocation) else {
                return false;
            };
            if core.execution.is_active(&target.id)
                || current.agent != session.agent
                || current.permission_ceiling != session.permission_ceiling
                || !target.same_generation(&invocation, composed.generation)
            {
                return false;
            }
            let Ok(tools) = composed.runner.native_mcp_tools(&current) else {
                return false;
            };
            tools.agent == visible.agent
                && select(&tools.entries, &server, &tool)
                    .is_some_and(|current| Arc::ptr_eq(&entry.tool, &current.tool))
        })
        .await
        .map_err(|error| match error {
            ToolFailure::Cancelled => {
                Failure::Invalid("MCP invocation cancelled or its authority changed".into())
            }
            ToolFailure::Tool { .. } => {
                Failure::Invalid("MCP invocation failed or was declined".into())
            }
            ToolFailure::Defect(_) => unavailable(),
        })?;
    Ok(v5::NativeMcpCallResult {
        data: convert::json_to_value(&raw_json(&output.to_string())?),
    })
}

fn select<'a>(entries: &'a BTreeMap<String, Entry>, server: &str, tool: &str) -> Option<&'a Entry> {
    let mut candidates = entries.values().filter(|entry| {
        entry
            .tool
            .mcp()
            .is_some_and(|call| call.server() == server && call.name() == tool)
    });
    let call = candidates.next()?;
    candidates.next().is_none().then_some(call)
}

fn raw_json(raw: &str) -> Result<JsonValue, Failure> {
    parse_json(raw).map_err(|_| unavailable())
}

fn nullable_text(value: Option<&str>) -> JsonValue {
    value
        .map(|value| JsonValue::String(value.into()))
        .unwrap_or(JsonValue::Null)
}

fn name(raw: &v5::LosslessString) -> Result<String, Failure> {
    convert::domain(raw)?
        .to_utf8()
        .ok()
        .filter(|name| !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control))
        .ok_or_else(|| Failure::Invalid("Invalid MCP server or tool name".into()))
}

fn unavailable() -> Failure {
    Failure::Unavailable("Session MCP service is unavailable".into())
}
