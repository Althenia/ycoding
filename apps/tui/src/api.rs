use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, ffi::OsString, io};
use ycoding_client::{Location, Scope};
use ycoding_protocol::{
    OPERATIONS,
    domain_json::{self, Field, Message},
    v5::{PeerRole, ScopeKind, Streaming},
};

const SURFACE: &str = include_str!("../assets/cli-surface.json");
pub(crate) const HELP: &str = "Usage: ycoding api [flags] <operation>\n\n  --server <url>     Connect to a server\n  --standalone       Run with a private server\n  --param key=value  Named operation parameter; sessionID=<id> selects the Session\n  -d, --data <json>  Request body\n  -H, --header <name:value>  Protocol or Location header\n";

struct Surface {
    method: String,
    operation: String,
    alias: Option<String>,
    path: Vec<String>,
    empty: bool,
}

fn surface() -> io::Result<Vec<Surface>> {
    let entries: Vec<Value> = serde_json::from_str(SURFACE)
        .map_err(|_| io::Error::other("Invalid generated client surface"))?;
    entries
        .into_iter()
        .map(|current| {
            let string = |key: &str| current.get(key).and_then(Value::as_str).map(str::to_owned);
            Ok(Surface {
                method: string("method")
                    .ok_or_else(|| io::Error::other("Invalid generated client method"))?,
                operation: string("operation")
                    .ok_or_else(|| io::Error::other("Invalid generated client operation"))?,
                alias: string("cliAlias"),
                path: current
                    .get("cliResultPath")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default(),
                empty: current
                    .get("empty")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect()
}

pub(crate) struct Request {
    server: Option<String>,
    standalone: bool,
    operation: String,
    scope: Scope,
    body: Value,
    path: Vec<String>,
    empty: bool,
    stream: bool,
}
pub(crate) enum Invocation {
    Help,
    Request(Box<Request>),
}

fn error(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn decode_directory(value: &str) -> io::Result<String> {
    let mut bytes = Vec::new();
    let mut input = value.as_bytes().iter().copied();
    while let Some(byte) = input.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let digit = |byte: u8| (byte as char).to_digit(16);
        let high = input
            .next()
            .and_then(digit)
            .ok_or_else(|| error("Invalid Location directory encoding"))?;
        let low = input
            .next()
            .and_then(digit)
            .ok_or_else(|| error("Invalid Location directory encoding"))?;
        bytes.push((high * 16 + low) as u8);
    }
    String::from_utf8(bytes).map_err(|_| error("Invalid Location directory encoding"))
}
fn schema(name: &str) -> io::Result<&'static Message> {
    domain_json::message(name).ok_or_else(|| error("Missing operation schema"))
}
fn field<'a>(message: &'a Message, name: &str) -> Option<&'a Field> {
    message.fields.iter().find(|field| field.name == name)
}

fn parameter(field: &Field, text: &str, name: &str) -> io::Result<Value> {
    let invalid = || error(format!("Invalid parameter: {name}"));
    if field.repeated {
        if text.starts_with('[') {
            return serde_json::from_str::<Value>(text)
                .ok()
                .filter(Value::is_array)
                .ok_or_else(invalid);
        }
        let single = Field {
            name: field.name,
            tag: field.tag,
            kind: field.kind,
            required: field.required,
            repeated: false,
            target: field.target,
            oneof: field.oneof,
            literal: field.literal,
            constraints: field.constraints,
        };
        return Ok(Value::Array(vec![parameter(&single, text, name)?]));
    }
    match field.kind {
        9 | 14 => Ok(Value::String(text.into())),
        8 => match text {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err(invalid()),
        },
        11 if field.target == "ycoding.v5.LosslessString" => Ok(Value::String(text.into())),
        11 => {
            let nested = schema(field.target)?;
            if nested.oneofs.len() == 1 && nested.fields.iter().all(|f| f.oneof.is_some()) {
                if text == "null" && nested.fields.iter().any(|f| f.name == "clear") {
                    return Ok(Value::Null);
                }
                for branch in nested
                    .fields
                    .iter()
                    .filter(|f| f.name != "clear" && f.name != "none")
                {
                    if let Ok(value) = parameter(branch, text, name) {
                        return Ok(value);
                    }
                }
                return Err(invalid());
            }
            serde_json::from_str(text).map_err(|_| invalid())
        }
        12 => Err(invalid()),
        _ => {
            if text.starts_with('+') {
                return Err(invalid());
            }
            if let Ok(value) = text.parse::<i64>() {
                return Ok(Value::Number(value.into()));
            }
            text.parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number)
                .ok_or_else(invalid)
        }
    }
}

pub(crate) fn parse(args: Vec<OsString>) -> io::Result<Invocation> {
    use clap::{Arg, ArgAction, Command, error::ErrorKind};
    let command = Command::new("ycoding api")
        .disable_version_flag(true)
        .arg(
            Arg::new("server")
                .long("server")
                .conflicts_with("standalone"),
        )
        .arg(
            Arg::new("standalone")
                .long("standalone")
                .action(ArgAction::SetTrue),
        )
        .arg(Arg::new("param").long("param").action(ArgAction::Append))
        .arg(Arg::new("data").short('d').long("data"))
        .arg(
            Arg::new("header")
                .short('H')
                .long("header")
                .action(ArgAction::Append),
        )
        .arg(Arg::new("operation").required(true));
    let matches = match command
        .try_get_matches_from(std::iter::once(OsString::from("ycoding api")).chain(args))
    {
        Ok(matches) => matches,
        Err(err) if err.kind() == ErrorKind::DisplayHelp => return Ok(Invocation::Help),
        Err(err) => return Err(error(err.to_string())),
    };
    let name = matches.get_one::<String>("operation").unwrap();
    let surface = surface()?;
    let coverage = surface
        .iter()
        .find(|entry| entry.method == *name || entry.alias.as_deref() == Some(name));
    let canonical = coverage
        .map(|entry| entry.operation.as_str())
        .unwrap_or(name);
    let descriptor = OPERATIONS
        .iter()
        .find(|op| {
            op.diagnostic_name == canonical
                && op.diagnostic_name != "coordination.memberExecution"
                && op.roles.contains(&(PeerRole::LocalClient as i32))
        })
        .ok_or_else(|| error(format!("Operation not found: {name}")))?;
    let coverage = coverage.or_else(|| surface.iter().find(|entry| entry.operation == canonical));
    let root = schema(&descriptor.request_type)?;
    let mut params = BTreeMap::new();
    for value in matches.get_many::<String>("param").into_iter().flatten() {
        let (key, value) = value
            .split_once('=')
            .filter(|(key, _)| !key.is_empty())
            .ok_or_else(|| error(format!("Invalid parameter: {value}")))?;
        params.insert(key.to_owned(), value.to_owned());
    }
    let mut headers = BTreeMap::new();
    for value in matches.get_many::<String>("header").into_iter().flatten() {
        let (key, value) = value
            .split_once(':')
            .filter(|(key, _)| !key.trim().is_empty())
            .ok_or_else(|| error(format!("Invalid header, expected name:value: {value}")))?;
        headers.insert(key.trim().to_ascii_lowercase(), value.trim().to_owned());
    }
    let mut data = Map::new();
    let mut path_values = Map::new();
    if let Some(path) = field(root, "params") {
        for item in schema(path.target)?.fields {
            if let Some(value) = params.remove(item.name) {
                path_values.insert(item.name.into(), parameter(item, &value, item.name)?);
            } else if item.required {
                return Err(error(format!("Missing path parameter: {}", item.name)));
            }
        }
        data.insert("params".into(), Value::Object(path_values.clone()));
    }
    let session_scoped = [ScopeKind::Session, ScopeKind::Form]
        .iter()
        .any(|kind| *kind as i32 == descriptor.scope);
    let names_session = match field(root, "params") {
        Some(path) => {
            let path = schema(path.target)?;
            ["sessionID", "parentID"]
                .iter()
                .any(|name| field(path, name).is_some())
        }
        None => false,
    };
    let selector = (session_scoped && !names_session)
        .then(|| params.remove("sessionID"))
        .flatten();
    let query_schema = field(root, "query")
        .map(|field| schema(field.target))
        .transpose()?;
    let mut query = Map::new();
    for (name, value) in params {
        if let Some(direct) = field(root, &name)
            .filter(|f| !["params", "query", "payload", "headers", "scope"].contains(&f.name))
        {
            data.insert(name.clone(), parameter(direct, &value, &name)?);
            continue;
        }
        let (key, child) = match name.split_once('[') {
            Some((key, rest)) if rest.ends_with(']') => (key, Some(&rest[..rest.len() - 1])),
            _ => (name.as_str(), None),
        };
        let item = query_schema
            .and_then(|q| field(q, key))
            .ok_or_else(|| error(format!("Unknown query parameter: {name}")))?;
        if let Some(child) = child {
            let child_field = field(schema(item.target)?, child)
                .ok_or_else(|| error(format!("Invalid query parameter: {name}")))?;
            let nested = query
                .entry(key)
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .ok_or_else(|| error(format!("Invalid query parameter: {name}")))?;
            nested.insert(child.into(), parameter(child_field, &value, &name)?);
        } else {
            if query.contains_key(key) {
                return Err(error(format!("Conflicting query parameter: {name}")));
            }
            query.insert(key.into(), parameter(item, &value, &name)?);
        }
    }
    let directory = headers
        .remove("x-ycoding-directory")
        .map(|value| decode_directory(&value))
        .transpose()?;
    let workspace = headers.remove("x-ycoding-workspace");
    if descriptor.scope == ScopeKind::Session as i32 && (directory.is_some() || workspace.is_some())
    {
        return Err(error(
            "Use sessionID or parentID to select the Session; v5 does not accept Location overrides for Session operations",
        ));
    }
    if let Some(query_schema) = query_schema {
        if (directory.is_some() || workspace.is_some()) && field(query_schema, "location").is_some()
        {
            let location = query
                .entry("location")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .ok_or_else(|| error("Invalid Location query"))?;
            for (key, selected) in [("directory", &directory), ("workspace", &workspace)] {
                if let Some(selected) = selected {
                    if location
                        .get(key)
                        .is_some_and(|v| v.as_str() != Some(selected))
                    {
                        return Err(error(format!("Conflicting Location {key} selectors")));
                    }
                    location.insert(key.into(), Value::String(selected.clone()));
                }
            }
        }
        data.insert("query".into(), Value::Object(query));
    }
    let body = matches.get_one::<String>("data");
    if let Some(payload) = field(root, "payload") {
        if let Some(body) = body {
            let body =
                serde_json::from_str(body).map_err(|_| error("Invalid JSON request body"))?;
            data.insert("payload".into(), body);
        } else if payload.required {
            data.insert("payload".into(), json!({}));
        }
    } else if body.is_some() {
        return Err(error(format!(
            "Operation does not accept a request body: {name}"
        )));
    }
    if let Some(fields) = field(root, "headers") {
        let mut result = Map::new();
        for item in schema(fields.target)?.fields {
            let name = item.name.replace('_', "-");
            let value = headers
                .remove(&name)
                .ok_or_else(|| error(format!("Missing request header: {name}")))?;
            result.insert(item.name.into(), parameter(item, &value, &name)?);
        }
        data.insert("headers".into(), Value::Object(result));
    }
    if !headers.is_empty() {
        return Err(error(
            "This transport does not support additional request headers",
        ));
    }
    if field(root, "scope").is_some() {
        data.insert("scope".into(), json!({"global":{}}));
    }
    let query_location = data.get("query").and_then(|query| query.get("location"));
    let location = || -> io::Result<Location> {
        let selected_directory = query_location
            .and_then(|location| location.get("directory"))
            .and_then(Value::as_str)
            .or(directory.as_deref());
        let directory = match selected_directory {
            Some(directory) => directory.to_owned(),
            None => std::env::current_dir()?
                .into_os_string()
                .into_string()
                .map_err(|_| error("the starting directory is not valid UTF-8"))?,
        };
        Ok(Location {
            directory,
            workspace_id: query_location
                .and_then(|location| location.get("workspace"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| workspace.clone()),
        })
    };
    let session = || {
        path_values
            .get("sessionID")
            .or_else(|| path_values.get("parentID"))
            .and_then(Value::as_str)
            .or(selector.as_deref())
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| error("Missing Session selector"))
    };
    let scope = match ScopeKind::try_from(descriptor.scope)
        .map_err(|_| error("Invalid operation scope"))?
    {
        ScopeKind::Global => Scope::Global,
        ScopeKind::Machine => Scope::Machine,
        ScopeKind::Location => Scope::Location(location()?),
        ScopeKind::GlobalForm => Scope::GlobalForm(location()?),
        ScopeKind::Session => Scope::Session(session()?),
        ScopeKind::Form => Scope::Form(session()?),
        ScopeKind::Workspace => Scope::Workspace(
            path_values
                .get("workspaceID")
                .and_then(Value::as_str)
                .ok_or_else(|| error("Missing workspace selector"))?
                .to_owned(),
        ),
    };
    let body = Value::Object(data);
    if canonical != "event.subscribe" {
        domain_json::encode(
            &descriptor.request_type,
            &crate::wire::encode(body.clone()),
            ycoding_protocol::limits::INLINE_BODY_BYTES as usize,
        )
        .map_err(|e| error(format!("Invalid request: {}", e.0)))?;
    }
    Ok(Invocation::Request(Box::new(Request {
        server: matches.get_one::<String>("server").cloned(),
        standalone: matches.get_flag("standalone"),
        operation: canonical.to_owned(),
        scope,
        body,
        path: coverage.map(|entry| entry.path.clone()).unwrap_or_default(),
        empty: coverage.is_some_and(|entry| entry.empty),
        stream: descriptor.streaming == Streaming::Events as i32,
    })))
}

#[cfg(unix)]
pub(crate) fn run(request: Request) -> io::Result<()> {
    use std::io::Write;
    let runtime = compio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let args = crate::launch::Arguments::operator(request.server.clone(), request.standalone);
        let location = args.location()?;
        let never = std::future::pending::<()>();
        let mut never = std::pin::pin!(never);
        let Some((mut target, _, _)) =
            crate::launch::Target::prepare(args, location, never.as_mut()).await?
        else {
            return Err(error("connection cancelled"));
        };
        let result = async {
            let client = target.connect_operator().await?;
            let result = if request.stream && request.operation == "session.log" {
                session_log(&client, &request).await
            } else if request.stream {
                let mut stream = client
                    .subscribe(
                        &request.operation,
                        request.scope,
                        crate::wire::encode(request.body),
                    )
                    .await
                    .map_err(client_error)?;
                while let Some(event) = stream.next().await.map_err(client_error)? {
                    println!(
                        "data: {}\n",
                        serde_json::to_string(&crate::wire::decode(event)?)
                            .map_err(io::Error::other)?
                    );
                }
                Ok(())
            } else {
                let result = client
                    .call(
                        &request.operation,
                        request.scope,
                        crate::wire::encode(request.body),
                    )
                    .await
                    .map_err(client_error)?;
                let mut value = crate::wire::decode(result)?;
                for key in request.path {
                    value = value
                        .get(&key)
                        .cloned()
                        .ok_or_else(|| error("Invalid operation result"))?;
                }
                if !request.empty {
                    println!(
                        "{}",
                        serde_json::to_string(&value).map_err(io::Error::other)?
                    );
                }
                io::stdout().flush()
            };
            let closed = client.shutdown().await.map_err(client_error);
            result.and(closed)
        }
        .await;
        let closed = target.close().await;
        result.and(closed)
    })
}

#[cfg(unix)]
const LOG_REST_PAGE: u64 = 16;

#[cfg(unix)]
async fn session_log(client: &ycoding_client::Client, request: &Request) -> io::Result<()> {
    let follow = request.body["query"]["follow"] == true;
    let mut body = request.body.clone();
    let mut cursor = body["query"]["after"].as_u64();
    let mut synced = false;
    loop {
        let before = cursor;
        let mut stream = client
            .subscribe(
                &request.operation,
                request.scope.clone(),
                crate::wire::encode(body.clone()),
            )
            .await
            .map_err(client_error)?;
        let cut = loop {
            match stream.next().await {
                Ok(Some(event)) => {
                    let event = crate::wire::decode(event)?;
                    if event["type"] == "log.synced" && std::mem::replace(&mut synced, true) {
                        continue;
                    }
                    cursor = event["durable"]["seq"].as_u64().or(cursor);
                    print_event(&event)?;
                }
                Ok(None) => break None,
                Err(error @ ycoding_client::Error::ResyncRequired(_))
                    if !error.track_terminal() && !error.source_changed() =>
                {
                    break Some(error);
                }
                Err(error) => return Err(client_error(error)),
            }
        };
        if synced && !follow {
            return Ok(());
        }
        let watermark = read_log_rest(client, request, &mut cursor).await?;
        if !follow {
            let mut marker = json!({
                "type": "log.synced",
                "sourceEpoch": client.source_epoch(),
                "aggregateID": body["params"]["sessionID"],
            });
            if let Some(watermark) = watermark {
                marker["seq"] = json!(watermark);
            }
            return print_event(&marker);
        }
        if cursor == before {
            return cut.map_or(Ok(()), |cut| Err(client_error(cut)));
        }
        if let Some(cursor) = cursor {
            body["query"]["after"] = json!(cursor);
        }
    }
}

#[cfg(unix)]
async fn read_log_rest(
    client: &ycoding_client::Client,
    request: &Request,
    cursor: &mut Option<u64>,
) -> io::Result<Option<u64>> {
    loop {
        let after = *cursor;
        let mut query = json!({"limit": LOG_REST_PAGE});
        if let Some(after) = after {
            query["after"] = json!(after);
        }
        let page = client
            .call(
                "session.log.read",
                request.scope.clone(),
                crate::wire::encode(json!({"params": request.body["params"], "query": query})),
            )
            .await
            .map_err(client_error)?;
        let page = crate::wire::decode(page)?;
        let items = page["data"]["items"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut last = after;
        for event in items {
            if event["sourceEpoch"] != client.source_epoch() {
                return Err(error(
                    "The runtime restarted while the log was being read. Read the log again.",
                ));
            }
            if event["durable"]["aggregateID"] != request.body["params"]["sessionID"] {
                return Err(error("The log read returned another Session's event"));
            }
            let seq = event["durable"]["seq"].as_u64();
            if seq <= last {
                return Err(error("The log read returned events out of order"));
            }
            last = seq;
        }
        let next = page["data"]["next"].as_u64();
        if let Some(next) = next.filter(|next| Some(*next) <= after || Some(*next) < last) {
            return Err(error(format!(
                "The log read did not advance: next {next} is not past the last event"
            )));
        }
        for event in items {
            print_event(event)?;
        }
        *cursor = next.or(last);
        if next.is_none() {
            return Ok(page["data"]["watermark"].as_u64());
        }
    }
}

#[cfg(unix)]
fn print_event(event: &Value) -> io::Result<()> {
    println!(
        "data: {}\n",
        serde_json::to_string(event).map_err(io::Error::other)?
    );
    Ok(())
}

#[cfg(unix)]
fn client_error(error: ycoding_client::Error) -> io::Error {
    if let ycoding_client::Error::Server { type_name, payload } = error {
        if let Ok(value) = crate::wire::decode(payload) {
            let tag = value
                .get("_tag")
                .and_then(Value::as_str)
                .unwrap_or(&type_name)
                .to_owned();
            println!("{value}");
            return io::Error::other(tag);
        }
        return io::Error::other(type_name);
    }
    io::Error::other(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(args: &[&str]) -> Request {
        match parse(args.iter().map(OsString::from).collect()).unwrap() {
            Invocation::Request(request) => *request,
            Invocation::Help => panic!("unexpected help"),
        }
    }

    #[test]
    fn member_execution_is_not_a_generic_cli_operation() {
        let name = "coordination.memberExecution";
        assert!(
            OPERATIONS
                .iter()
                .any(|op| op.operation_id == 6010 && op.diagnostic_name == name)
        );
        let args = [
            name,
            "--param",
            "groupID=cgrp_fixture",
            "--data",
            r#"{"masterSessionID":"ses_master","revision":3,"memberCount":1,"execution":"full_access"}"#,
        ];
        let Err(error) = parse(args.into_iter().map(OsString::from).collect()) else {
            panic!("generic API exposed member execution");
        };
        assert_eq!(error.to_string(), format!("Operation not found: {name}"));
        assert_eq!(request(&["coordination.list"]).scope, Scope::Machine);
    }

    #[test]
    fn live_control_operations_are_session_scoped_cli_requests() {
        let capabilities = request(&[
            "session.interaction.capabilities",
            "--param",
            "sessionID=ses_fixture",
        ]);
        assert_eq!(capabilities.operation, "session.interaction.capabilities");
        assert_eq!(capabilities.scope, Scope::Session("ses_fixture".into()));
        let control = request(&[
            "session.interaction.control",
            "--param",
            "sessionID=ses_fixture",
            "--data",
            r#"{"generation":"gen_1","action":"steer","text":"use the left slider","source":"typed"}"#,
        ]);
        assert_eq!(control.operation, "session.interaction.control");
        assert_eq!(control.scope, Scope::Session("ses_fixture".into()));
        assert_eq!(
            control.body,
            json!({
                "params": {"sessionID": "ses_fixture"},
                "payload": {"generation": "gen_1", "action": "steer", "text": "use the left slider", "source": "typed"}
            })
        );
    }

    #[test]
    fn named_session_reads_and_goal_controls_preserve_typed_requests() {
        let read = request(&[
            "session.snapshot",
            "--server",
            "http://127.0.0.1:1234",
            "--param",
            "sessionID=ses_fixture",
            "--param",
            "limit=12",
            "--param",
            "before=001",
        ]);
        assert_eq!(read.scope, Scope::Session("ses_fixture".into()));
        assert_eq!(
            read.body,
            json!({"params":{"sessionID":"ses_fixture"},"query":{"limit":12,"before":"001"}})
        );
        assert_eq!(read.path, ["data"]);
        let roots = request(&[
            "session.list",
            "--param",
            "parentID=null",
            "--param",
            "limit=50",
        ]);
        assert_eq!(roots.scope, Scope::Machine);
        assert_eq!(roots.body, json!({"query":{"parentID":null,"limit":50}}));
        for goal in [json!(true), json!(null), json!("finish the task")] {
            let data = json!({"goal": goal});
            let control = request(&[
                "session.autonomy.set",
                "--param",
                "sessionID=ses_fixture",
                "--data",
                &data.to_string(),
            ]);
            assert_eq!(control.scope, Scope::Session("ses_fixture".into()));
            assert_eq!(
                control.body,
                json!({"params":{"sessionID":"ses_fixture"},"payload":data})
            );
            assert_eq!(control.operation, "session.autonomy.set");
        }
        let alias = request(&[
            "server.session.session.todo.list",
            "--param",
            "sessionID=ses_fixture",
        ]);
        assert_eq!(alias.operation, "session.todo.list");
        let scoped = request(&[
            "config.diagnostics",
            "-H",
            "x-ycoding-directory:%2Ftmp%2Fproject",
            "-H",
            "x-ycoding-workspace:ws_fixture",
        ]);
        assert_eq!(
            scoped.scope,
            Scope::Location(Location {
                directory: "/tmp/project".into(),
                workspace_id: Some("ws_fixture".into())
            })
        );
        assert_eq!(
            scoped.body,
            json!({"query":{"location":{"directory":"/tmp/project","workspace":"ws_fixture"}}})
        );
    }

    #[test]
    fn named_requests_reject_invalid_scope_parameters_and_body() {
        for (args, expected) in [
            (
                vec![
                    "session.get",
                    "--param",
                    "sessionID=ses_fixture",
                    "-H",
                    "x-ycoding-directory:/other",
                ],
                "Location overrides",
            ),
            (
                vec![
                    "session.snapshot",
                    "--param",
                    "sessionID=ses_fixture",
                    "--param",
                    "limit=one",
                ],
                "Invalid parameter: limit",
            ),
            (
                vec![
                    "session.get",
                    "--param",
                    "sessionID=ses_fixture",
                    "--param",
                    "extra=1",
                ],
                "Unknown query parameter: extra",
            ),
            (
                vec![
                    "session.get",
                    "--param",
                    "sessionID=ses_fixture",
                    "-d",
                    "{}",
                ],
                "does not accept a request body",
            ),
            (
                vec![
                    "session.autonomy.set",
                    "--param",
                    "sessionID=ses_fixture",
                    "-d",
                    "{\"goal\":false}",
                ],
                "Invalid request",
            ),
        ] {
            let error = match parse(args.iter().map(OsString::from).collect()) {
                Err(error) => error,
                Ok(_) => panic!("invalid request accepted"),
            };
            assert!(error.to_string().contains(expected), "{error}");
        }
    }

    #[test]
    fn project_home_read_is_machine_scoped_and_preserves_the_opaque_revision() {
        assert!(
            surface()
                .unwrap()
                .iter()
                .any(|entry| entry.operation == "coordination.continuity")
        );
        let initial = request(&["coordination.continuity", "--param", "groupID=cgrp_demo"]);
        assert_eq!(initial.body, json!({"params":{"groupID":"cgrp_demo"}}));
        assert!(parse(vec!["coordination.continuity".into()]).is_err());
        let read = request(&[
            "coordination.continuity",
            "--param",
            "groupID=cgrp_demo",
            "--param",
            "sinceRevision=rev_123",
        ]);
        assert_eq!(read.scope, Scope::Machine);
        assert_eq!(
            read.body,
            json!({"params":{"groupID":"cgrp_demo","sinceRevision":"rev_123"}})
        );
    }

    #[test]
    fn event_subscribe_parses_global_scope_for_streaming() {
        let subscribed = request(&["event.subscribe", "--server", "http://127.0.0.1:1234"]);
        assert_eq!(subscribed.operation, "event.subscribe");
        assert_eq!(subscribed.scope, Scope::Global);
        assert!(subscribed.stream);
        assert_eq!(subscribed.body, json!({"scope": {"global": {}}}));
    }

    #[test]
    fn session_archive_cli_preserves_absent_payload_and_accepts_removed_flag() {
        let absent = request(&["session.archive", "--param", "sessionID=ses_fixture"]);
        assert_eq!(absent.operation, "session.archive");
        assert_eq!(absent.scope, Scope::Session("ses_fixture".into()));
        assert_eq!(absent.body, json!({"params": {"sessionID": "ses_fixture"}}));
        assert!(absent.body.get("payload").is_none());

        let removed = request(&[
            "session.archive",
            "--param",
            "sessionID=ses_fixture",
            "-d",
            r#"{"removed":true}"#,
        ]);
        assert_eq!(removed.operation, "session.archive");
        assert_eq!(removed.scope, Scope::Session("ses_fixture".into()));
        assert_eq!(
            removed.body,
            json!({"params": {"sessionID": "ses_fixture"}, "payload": {"removed": true}})
        );

        let empty = request(&[
            "session.archive",
            "--param",
            "sessionID=ses_fixture",
            "-d",
            "{}",
        ]);
        assert_eq!(
            empty.body,
            json!({"params": {"sessionID": "ses_fixture"}, "payload": {}})
        );

        for bad in [
            r#"{"removed":"yes"}"#,
            r#"{"input":{"removed":true}}"#,
            r#"{"removed":true,"extra":false}"#,
        ] {
            let error = match parse(
                [
                    "session.archive",
                    "--param",
                    "sessionID=ses_fixture",
                    "-d",
                    bad,
                ]
                .into_iter()
                .map(OsString::from)
                .collect(),
            ) {
                Err(error) => error,
                Ok(_) => panic!("invalid archive payload accepted: {bad}"),
            };
            assert!(error.to_string().contains("Invalid request"), "{error}");
        }

        let created = request(&["session.create"]);
        assert_eq!(created.operation, "session.create");
        assert_eq!(created.body, json!({"payload": {}}));
    }
}
