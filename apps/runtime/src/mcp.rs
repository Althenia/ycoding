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
    let service = crate::services::off_core(resolver, &location.info)
        .await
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
    let service = crate::services::off_core(resolver, &location.info)
        .await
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

const COMMAND_SERVER: &str =
    "A server that runs a command must be added or changed on the machine itself";

fn remote_config(config: &v5::McpAddRequestPayloadConfig) -> Result<(), Failure> {
    use v5::mcp_add_request_payload_config::Kind;
    match config.kind.as_ref() {
        Some(Kind::Value1(_)) => Err(Failure::Forbidden(COMMAND_SERVER.into())),
        Some(Kind::Value2(remote)) => {
            let url = name(&remote.url)?.1;
            let host = url
                .strip_prefix("https://")
                .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or_default());
            match host {
                Some(host) if !host.is_empty() && !host.contains('@') => Ok(()),
                _ => Err(Failure::Forbidden(
                    "Remote servers need an HTTPS URL without a user name or password".into(),
                )),
            }
        }
        None => Err(Failure::Forbidden(
            "Missing MCP server configuration".into(),
        )),
    }
}

fn redact(status: &mut v5::McpServerStatus) {
    use v5::mcp_server_status::Kind;
    let error = match status.kind.as_mut() {
        Some(Kind::Value4(failed)) => &mut failed.error,
        Some(Kind::Value6(failed)) => &mut failed.error,
        _ => return,
    };
    let Some(text) = convert::domain(error)
        .ok()
        .and_then(|value| value.to_utf8().ok())
    else {
        *error = convert::text("The server failed; open it on the connected machine.");
        return;
    };
    let safe: Vec<String> = text
        .split_whitespace()
        .map(|word| match word.find("://") {
            Some(scheme) => {
                let (head, rest) = word.split_at(scheme + 3);
                let rest = rest.split(['?', '#']).next().unwrap_or_default();
                let end = rest.find('/').unwrap_or(rest.len());
                let start = rest[..end].rfind('@').map_or(0, |at| at + 1);
                format!("{head}{}", &rest[start..])
            }
            None => word.to_owned(),
        })
        .collect();
    *error = convert::text(&safe.join(" ").chars().take(512).collect::<String>());
}

fn switched_on(invocation: &Invocation) -> Result<(), Failure> {
    if invocation.core()?.switches.mcp_servers() {
        return Ok(());
    }
    Err(Failure::Forbidden(
        "MCP servers are switched off on this machine".into(),
    ))
}

pub async fn add(
    invocation: Invocation,
    request: v5::McpAddRequest,
) -> Result<v5::McpAddResult, Failure> {
    if invocation.remote {
        remote_config(&request.payload.config)?;
    }
    switched_on(&invocation)?;
    let (_, service) = resolve(&invocation, &request.query).await?;
    let (server, scalar) = name(&request.params.server)?;
    if invocation.remote
        && service
            .runs_command(&scalar)
            .await
            .map_err(|error| failure(error, server.clone()))?
    {
        return Err(Failure::Forbidden(COMMAND_SERVER.into()));
    }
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
    switched_on(&invocation)?;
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
            items: servers
                .iter()
                .map(|server| {
                    let mut server = mcp_convert::server(server);
                    if invocation.remote {
                        redact(&mut server.status);
                    }
                    server
                })
                .collect(),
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

#[cfg(test)]
mod remote_tests {
    use super::*;

    #[test]
    fn a_failure_reason_crosses_the_relay_without_url_credentials_or_query() {
        let mut status = v5::McpServerStatus {
            kind: Some(v5::mcp_server_status::Kind::Value4(v5::McpStatusFailed {
                status: 1,
                error: convert::text(
                    "connect https://user:secret@example.test/mcp?token=abc failed: refused",
                ),
            })),
        };
        redact(&mut status);
        let Some(v5::mcp_server_status::Kind::Value4(failed)) = status.kind else {
            panic!("status kind changed");
        };
        assert_eq!(
            convert::domain(&failed.error).unwrap().to_utf8().unwrap(),
            "connect https://example.test/mcp failed: refused"
        );
    }
}
