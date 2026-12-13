use crate::{
    convert,
    dispatch::{Dispatcher, Failure, Invocation, RegistrationError},
    mcp_convert,
};
use std::sync::Arc;
use ycoding_core::resources::mcp::{Service, client::Error};
use ycoding_core::ycoding_schema::{LosslessString, parse_json, session_message};
use ycoding_protocol::v5;

mod native;

pub fn register(dispatcher: &mut Dispatcher) -> Result<(), RegistrationError> {
    dispatcher.handle("mcp.add", add)?;
    dispatcher.handle("mcp.configure", crate::config_ops::configure_mcp)?;
    dispatcher.handle("mcp.connect", connect)?;
    dispatcher.handle("mcp.disconnect", disconnect)?;
    dispatcher.handle("mcp.list", list)?;
    dispatcher.handle("mcp.remove", remove)?;
    dispatcher.handle("mcp.resource.catalog", resource_catalog)?;
    dispatcher.handle("mcp.app.view", app_view)?;
    dispatcher.handle("mcp.app.call", app_call)?;
    dispatcher.handle("mcp.app.resource", app_resource)?;
    dispatcher.handle("native.mcp.list", native::list)?;
    dispatcher.handle("native.mcp.call", native::call)?;
    Ok(())
}

async fn resolve_app_service(
    invocation: &Invocation,
    session_id: &v5::LosslessString,
    message_id: &v5::LosslessString,
    call_id: &v5::LosslessString,
) -> Result<
    Option<(
        ycoding_core::ycoding_schema::session::Id,
        session_message::Id,
        LosslessString,
        Arc<Service>,
    )>,
    Failure,
> {
    let id = invocation.session(session_id)?;
    let message = convert::identifier::<session_message::Id>(message_id)?;
    let call = convert::domain(call_id)?;
    if call
        .to_utf8()
        .is_ok_and(|text| text.chars().any(char::is_control))
    {
        return Err(Failure::Invalid("Invalid MCP tool call identity".into()));
    }
    let core = invocation.core()?;
    let session = core
        .sessions
        .get_async(&id)
        .await
        .map_err(|_| Failure::Unavailable("Session store is unavailable".into()))?
        .ok_or_else(|| Failure::SessionNotFound(convert::readable(id.as_lossless())))?;
    if session.time.archived.is_some() {
        return Ok(None);
    }
    let location = if invocation.remote {
        crate::remote_derived::target::verify_async(core, &id)
            .await?
            .1
    } else {
        core.locations
            .location_async(
                session.location.directory.as_lossless(),
                session
                    .location
                    .workspace_id
                    .as_ref()
                    .map(|workspace| workspace.as_lossless()),
            )
            .await?
    };
    let sessions = core.sessions.clone();
    let lookup = message.clone();
    let stored = ycoding_core::exec::spawn_blocking(move || sessions.message(&lookup))
        .await
        .map_err(|_| Failure::Unavailable("Session store is unavailable".into()))?
        .map_err(|_| Failure::Unavailable("Session store is unavailable".into()))?;
    let Some((owner, session_message::Info::Assistant(assistant))) = stored else {
        return Ok(None);
    };
    if owner != id {
        return Ok(None);
    }
    let mut matches = assistant.content.iter().filter_map(|part| match part {
        session_message::AssistantContent::Tool(tool) if tool.id == call => Some(tool),
        _ => None,
    });
    if !matches
        .next()
        .is_some_and(|tool| matches!(tool.state, session_message::ToolState::Completed(_)))
        || matches.next().is_some()
    {
        return Ok(None);
    }
    let resolver = core
        .mcp
        .as_ref()
        .ok_or_else(|| Failure::Unavailable("Location MCP resolver is not composed".into()))?;
    let service = resolver(&location.info)
        .map_err(|_| Failure::Unavailable("Location MCP manager unavailable".into()))?;
    Ok(Some((id, message, call, service)))
}

fn json_to_v5(value: impl std::fmt::Display) -> Result<v5::Value, Failure> {
    parse_json(&value.to_string())
        .map(|value| convert::json_to_value(&value))
        .map_err(|_| Failure::Unavailable("Invalid MCP App data".into()))
}

pub async fn app_view(
    invocation: Invocation,
    request: v5::McpAppViewRequest,
) -> Result<v5::McpAppViewResult, Failure> {
    let Some((id, message, call, service)) = resolve_app_service(
        &invocation,
        &request.params.session_id,
        &request.query.message_id,
        &request.query.call_id,
    )
    .await?
    else {
        return Ok(v5::McpAppViewResult { data: None });
    };
    let app = service
        .app_view(&id, &message, &call)
        .await
        .map_err(|_| Failure::Unavailable("MCP App is unavailable".into()))?;
    let data = if let Some(app) = app {
        Some(v5::McpAppView {
            resource_uri: convert::text(&app.resource_uri),
            html: convert::text(&app.html),
            tool: convert::text(&app.tool),
            input: json_to_v5(&app.input)?,
            output: json_to_v5(&app.output)?,
            csp: app.csp.map(|csp| v5::McpAppCsp {
                connect_domains: csp
                    .connect_domains
                    .iter()
                    .map(|d| convert::text(d))
                    .collect(),
                resource_domains: csp
                    .resource_domains
                    .iter()
                    .map(|d| convert::text(d))
                    .collect(),
                frame_domains: csp.frame_domains.iter().map(|d| convert::text(d)).collect(),
                base_uri_domains: csp
                    .base_uri_domains
                    .iter()
                    .map(|d| convert::text(d))
                    .collect(),
            }),
            permissions: app.permissions.map(|permissions| v5::McpAppPermissions {
                camera: permissions.camera.then_some(true),
                microphone: permissions.microphone.then_some(true),
                geolocation: permissions.geolocation.then_some(true),
                clipboard_write: permissions.clipboard_write.then_some(true),
            }),
            prefers_border: app.prefers_border,
        })
    } else {
        None
    };
    Ok(v5::McpAppViewResult { data })
}

pub async fn app_call(
    invocation: Invocation,
    request: v5::McpAppCallRequest,
) -> Result<v5::McpAppCallResult, Failure> {
    let tool = convert::domain(&request.payload.tool)?
        .to_utf8()
        .map_err(|_| Failure::Invalid("Invalid MCP tool name".into()))?;
    if tool.is_empty() || tool.len() > 256 || tool.chars().any(char::is_control) {
        return Err(Failure::Invalid("Invalid MCP tool name".into()));
    }
    let arguments = match request.payload.arguments.as_ref() {
        Some(value) => {
            let domain = convert::value_to_json(value)?;
            if !matches!(
                domain,
                ycoding_core::ycoding_schema::JsonValue::Object(_)
                    | ycoding_core::ycoding_schema::JsonValue::Null
            ) {
                return Err(Failure::Invalid(
                    "MCP tool arguments must be a JSON object".into(),
                ));
            }
            domain
        }
        None => ycoding_core::ycoding_schema::JsonValue::Null,
    };
    let Some((id, message, call, service)) = resolve_app_service(
        &invocation,
        &request.params.session_id,
        &request.payload.message_id,
        &request.payload.call_id,
    )
    .await?
    else {
        return Ok(v5::McpAppCallResult { data: None });
    };
    let result = service
        .app_call_tool(&id, &message, &call, &tool, &arguments)
        .await
        .map_err(|_| Failure::Unavailable("MCP App tool call failed".into()))?;
    let data = result.as_ref().map(json_to_v5).transpose()?;
    Ok(v5::McpAppCallResult { data })
}

pub async fn app_resource(
    invocation: Invocation,
    request: v5::McpAppResourceRequest,
) -> Result<v5::McpAppResourceResult, Failure> {
    let uri = convert::domain(&request.query.uri)?
        .to_utf8()
        .map_err(|_| Failure::Invalid("Invalid MCP resource URI".into()))?;
    if uri.is_empty() || uri.len() > 2048 || uri.chars().any(char::is_control) {
        return Err(Failure::Invalid("Invalid MCP resource URI".into()));
    }
    let Some((id, message, call, service)) = resolve_app_service(
        &invocation,
        &request.params.session_id,
        &request.query.message_id,
        &request.query.call_id,
    )
    .await?
    else {
        return Ok(v5::McpAppResourceResult { data: None });
    };
    let result = service
        .app_read_resource(&id, &message, &call, &uri)
        .await
        .map_err(|_| Failure::Unavailable("MCP App resource read failed".into()))?;
    let data = result.as_ref().map(json_to_v5).transpose()?;
    Ok(v5::McpAppResourceResult { data })
}

async fn resolve(
    invocation: &Invocation,
    query: &v5::LocationQuery,
) -> Result<(v5::LocationInfo, Arc<Service>), Failure> {
    let location = invocation.location_async(query.location.as_ref()).await?;
    let resolver = invocation
        .core()?
        .mcp
        .as_ref()
        .ok_or_else(|| Failure::Unavailable("Location MCP resolver is not composed".into()))?;
    let service = resolver(&location.info)
        .map_err(|_| Failure::Unavailable("Location MCP manager unavailable".into()))?;
    service
        .bind_events(
            invocation.core()?.events.clone(),
            Some(ycoding_core::ycoding_schema::location::Ref {
                directory: location.info.directory.clone(),
                workspace_id: location.info.workspace_id.clone(),
            }),
        )
        .map_err(Failure::Unavailable)?;
    Ok((convert::location_info(&location.info), service))
}

fn name(value: &v5::LosslessString) -> Result<(LosslessString, String), Failure> {
    let name = convert::domain(value)?;
    let scalar = name
        .to_utf8()
        .map_err(|_| Failure::Unavailable("Core MCP names require scalar strings".into()))?;
    Ok((name, scalar))
}

fn failure(error: Error, server: LosslessString) -> Failure {
    match error {
        Error::NotFound(_) => Failure::McpServerNotFound(server),
        _ => Failure::Unavailable("MCP operation failed".into()),
    }
}

pub async fn add(
    invocation: Invocation,
    request: v5::McpAddRequest,
) -> Result<v5::McpAddResult, Failure> {
    let (_, service) = resolve(&invocation, &request.query).await?;
    let (server, scalar) = name(&request.params.server)?;
    service
        .add(&scalar, mcp_convert::config(&request.payload.config)?)
        .await
        .map_err(|error| failure(error, server))?;
    Ok(v5::McpAddResult { data: v5::Empty {} })
}

pub async fn connect(
    invocation: Invocation,
    request: v5::McpConnectRequest,
) -> Result<v5::McpConnectResult, Failure> {
    let (_, service) = resolve(&invocation, &request.query).await?;
    let (server, scalar) = name(&request.params.server)?;
    service
        .connect(&scalar)
        .await
        .map_err(|error| failure(error, server))?;
    Ok(v5::McpConnectResult { data: v5::Empty {} })
}

pub async fn disconnect(
    invocation: Invocation,
    request: v5::McpDisconnectRequest,
) -> Result<v5::McpDisconnectResult, Failure> {
    let (_, service) = resolve(&invocation, &request.query).await?;
    let (server, scalar) = name(&request.params.server)?;
    service
        .disconnect(&scalar)
        .await
        .map_err(|error| failure(error, server))?;
    Ok(v5::McpDisconnectResult { data: v5::Empty {} })
}

pub async fn remove(
    invocation: Invocation,
    request: v5::McpRemoveRequest,
) -> Result<v5::McpRemoveResult, Failure> {
    let (_, service) = resolve(&invocation, &request.query).await?;
    let (server, scalar) = name(&request.params.server)?;
    service
        .remove(&scalar)
        .await
        .map_err(|error| failure(error, server))?;
    Ok(v5::McpRemoveResult { data: v5::Empty {} })
}

pub async fn list(
    invocation: Invocation,
    request: v5::McpListRequest,
) -> Result<v5::McpListResult, Failure> {
    let (location, service) = resolve(&invocation, &request.query).await?;
    let servers = service
        .servers()
        .map_err(|_| Failure::Unavailable("MCP manager unavailable".into()))?;
    Ok(v5::McpListResult {
        location,
        data: v5::McpListResultData {
            items: servers.iter().map(mcp_convert::server).collect(),
        },
    })
}

pub async fn resource_catalog(
    invocation: Invocation,
    request: v5::McpResourceCatalogRequest,
) -> Result<v5::McpResourceCatalogResult, Failure> {
    let (location, service) = resolve(&invocation, &request.query).await?;
    let catalog = service
        .resource_catalog_typed()
        .await
        .map_err(|_| Failure::Unavailable("MCP resource catalog unavailable".into()))?;
    Ok(v5::McpResourceCatalogResult {
        location,
        data: mcp_convert::catalog(&catalog),
    })
}
