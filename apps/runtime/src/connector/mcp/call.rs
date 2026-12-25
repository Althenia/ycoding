use super::{
    Context, REQUEST_BYTES, RESULT_BYTES,
    catalog::{self, DIRECTORY, Rule, Scope, Spec},
    json::{base64, base64_len, domain, extend, get, object, string, text, value},
};
use crate::{Invocation, Settled, convert};
use prost::{Message, Name};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use ycoding_core::ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, session, session_error, stringify_json,
};
use ycoding_core::{
    tools::{code_mode::Cancellation, external},
    ycoding_ai::llm::ToolOutput,
};
use ycoding_protocol::{
    domain_json::{self, Domain},
    v5,
};

static NEXT: AtomicU64 = AtomicU64::new(1);
const LOG_PAGE: usize = 128;

pub(super) enum Problem {
    Invalid(String),
    Engine(&'static str, String),
    Declared(String, JsonValue),
    Cancelled,
    Unknown,
}

pub(super) async fn run(cx: &Context, spec: &Spec, arguments: &JsonValue) -> (JsonValue, bool) {
    let outcome = match execute(cx, spec, arguments).await {
        Ok(value) => complete(value),
        Err(problem) => Err(problem),
    };
    match outcome {
        Ok(result) => (result, false),
        Err(Problem::Invalid(message)) => (
            engine_failure(
                "invalid_arguments",
                &format!("Invalid arguments for {}: {message}", spec.tool.name),
            ),
            false,
        ),
        Err(Problem::Engine(code, message)) => (engine_failure(code, &message), false),
        Err(Problem::Declared(type_name, value)) => (declared_failure(&type_name, value), false),
        Err(Problem::Cancelled) => (
            engine_failure("cancelled", "The request was cancelled"),
            false,
        ),
        Err(Problem::Unknown) => (
            engine_failure(
                "outcome_unknown",
                "The local dispatch ended without a settled outcome. Inspect the Session's current state before retrying; the request was not replayed.",
            ),
            true,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_direct(
    dispatcher: std::sync::Arc<crate::Dispatcher>,
    environment: std::sync::Arc<crate::Environment>,
    home: Option<&Path>,
    request_id: &LosslessString,
    spec: &Spec,
    arguments: &JsonValue,
    cancellation: Cancellation,
    external: Option<crate::dispatch::ExternalAdmission>,
) -> external::Outcome {
    match execute_direct(
        dispatcher,
        environment,
        home,
        request_id,
        spec,
        arguments,
        cancellation,
        external,
    )
    .await
    {
        Ok(value) => external::Outcome::Completed(ToolOutput {
            structured: value,
            content: Vec::new(),
        }),
        Err(Problem::Invalid(message)) => external::Outcome::Failed(session_error::Error {
            r#type: "tool.invalid_arguments".into(),
            message: format!("Invalid arguments for {}: {message}", spec.tool.name).into(),
        }),
        Err(Problem::Engine(code, message)) => external::Outcome::Failed(session_error::Error {
            r#type: format!("tool.{code}").into(),
            message: message.into(),
        }),
        Err(Problem::Declared(r#type, value)) => external::Outcome::Failed(session_error::Error {
            r#type: r#type.into(),
            message: stringify_json(&value).into(),
        }),
        Err(Problem::Cancelled) => external::Outcome::Cancelled,
        Err(Problem::Unknown) => external::Outcome::OutcomeUnknown,
    }
}

pub(super) fn validate_direct(
    spec: &Spec,
    arguments: &JsonValue,
) -> Result<(), ycoding_core::tools::registry::Failure> {
    let validate = || -> Result<(), Problem> {
        let arguments = top_level(spec, arguments)?;
        if spec.tool.name == DIRECTORY {
            return Ok(());
        }
        let descriptor = spec
            .descriptor
            .ok_or_else(|| Problem::Engine("internal_error", "The tool has no operation".into()))?;
        let session = get(arguments, "sessionID").and_then(text);
        let input = request_input(spec, get(arguments, "input"))?;
        let input = inject(spec, defaults(spec, input), session)?;
        domain_json::encode(&descriptor.request_type, &input, REQUEST_BYTES).map_err(|error| {
            Problem::Invalid(encode_error(&descriptor.request_type, &input, error))
        })?;
        Ok(())
    };
    validate().map_err(|problem| match problem {
        Problem::Invalid(message) => {
            let text = format!("Invalid arguments for {}: {message}", spec.tool.name);
            ycoding_core::tools::registry::Failure::Tool {
                message: text.clone(),
                error: Some(session_error::Error {
                    r#type: "tool.invalid_arguments".into(),
                    message: text.into(),
                }),
            }
        }
        Problem::Engine(code, message) => ycoding_core::tools::registry::Failure::Tool {
            message: message.clone(),
            error: Some(session_error::Error {
                r#type: format!("tool.{code}").into(),
                message: message.into(),
            }),
        },
        Problem::Declared(kind, value) => {
            let text = stringify_json(&value);
            ycoding_core::tools::registry::Failure::Tool {
                message: format!("{kind}: {text}"),
                error: Some(session_error::Error {
                    r#type: kind.into(),
                    message: text.into(),
                }),
            }
        }
        Problem::Cancelled => ycoding_core::tools::registry::Failure::Cancelled,
        Problem::Unknown => {
            ycoding_core::tools::registry::Failure::message("Tool validation failed")
        }
    })
}

#[allow(clippy::too_many_arguments)]
async fn execute_direct(
    dispatcher: std::sync::Arc<crate::Dispatcher>,
    environment: std::sync::Arc<crate::Environment>,
    home: Option<&Path>,
    request_id: &LosslessString,
    spec: &Spec,
    arguments: &JsonValue,
    cancellation: Cancellation,
    external: Option<crate::dispatch::ExternalAdmission>,
) -> Result<JsonValue, Problem> {
    let arguments = top_level(spec, arguments)?;
    if spec.tool.name == DIRECTORY {
        let home = home.ok_or_else(|| {
            Problem::Engine("agent_unavailable", "Machine home is unavailable".into())
        })?;
        let request_id = request_id
            .to_utf8()
            .map_err(|_| Problem::Invalid("request identity must be well-formed text".into()))?;
        let connection_id = if external.is_some() {
            "dots-direct-mcp"
        } else {
            "local-direct-mcp"
        };
        let work = std::pin::pin!(directory_with(
            environment,
            connection_id.into(),
            home,
            request_id,
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            external,
            true,
            get(arguments, "input"),
        ));
        let cancel = std::pin::pin!(cancellation.cancelled());
        return match futures_util::future::select(work, cancel).await {
            futures_util::future::Either::Left((result, _)) => result,
            futures_util::future::Either::Right(_) => Err(Problem::Unknown),
        };
    }
    let descriptor = spec
        .descriptor
        .ok_or_else(|| Problem::Engine("internal_error", "The tool has no operation".into()))?;
    let session = get(arguments, "sessionID").and_then(text);
    let input = request_input(spec, get(arguments, "input"))?;
    let input = inject(spec, defaults(spec, input), session)?;
    let payload = domain_json::encode(&descriptor.request_type, &input, REQUEST_BYTES)
        .map_err(|error| Problem::Invalid(encode_error(&descriptor.request_type, &input, error)))?;
    let target = match (spec.scope, session) {
        (Scope::Session | Scope::OptionalSession, Some(id)) => {
            v5::scope::Target::Session(id.to_owned())
        }
        (Scope::Form, Some(id)) => v5::scope::Target::Form(id.to_owned()),
        (Scope::Workspace, _) => v5::scope::Target::Workspace(
            get(arguments, "workspace")
                .and_then(text)
                .unwrap_or_default()
                .to_owned(),
        ),
        (Scope::Location, _) => {
            let home = home.ok_or_else(|| {
                Problem::Engine("agent_unavailable", "Machine home is unavailable".into())
            })?;
            let directory = get(arguments, "directory")
                .and_then(text)
                .ok_or_else(|| Problem::Invalid("missing argument directory".into()))?;
            let directory = admitted_direct_directory(true, home, Path::new(directory))?;
            v5::scope::Target::Location(convert::text(&directory))
        }
        (Scope::Global, _) => v5::scope::Target::Global(v5::Empty {}),
        _ => v5::scope::Target::Machine(v5::Empty {}),
    };
    let log = (descriptor.diagnostic_name == "session.log").then(|| payload.clone());
    let request = v5::Request {
        request_id: request_id
            .to_utf8()
            .map_err(|_| Problem::Invalid("request identity must be well-formed text".into()))?,
        operation_id: descriptor.operation_id,
        scope: v5::Scope {
            target: Some(target),
        },
        payload,
    };
    let mutation = spec.tool.mutation;
    let mut task = ycoding_core::exec::spawn(async move {
        let settled = match external {
            Some(external) => {
                dispatcher
                    .invoke_external(
                        environment.clone(),
                        "dots-direct-mcp".into(),
                        request,
                        external,
                    )
                    .await
            }
            None => {
                dispatcher
                    .invoke(environment.clone(), "local-direct-mcp".into(), request)
                    .await
            }
        };
        settled.map(|settled| (settled, environment))
    });
    let (settled, environment) = {
        let cancel = std::pin::pin!(cancellation.cancelled());
        match futures_util::future::select(&mut task, cancel).await {
            futures_util::future::Either::Left((result, _)) => result
                .map_err(|_| {
                    if mutation {
                        Problem::Unknown
                    } else {
                        Problem::Engine(
                            "internal_error",
                            "The local read ended without a result".into(),
                        )
                    }
                })?
                .ok_or_else(|| {
                    Problem::Engine(
                        "unknown_operation",
                        "The operation is not available on this machine".into(),
                    )
                })?,
            futures_util::future::Either::Right(_) => {
                task.abort();
                return Err(if mutation {
                    Problem::Unknown
                } else {
                    Problem::Cancelled
                });
            }
        }
    };
    let result = settled_value(settled)?;
    match log {
        Some(payload) => collect_log_environment(&environment, &payload),
        None => Ok(result),
    }
}

async fn execute(cx: &Context, spec: &Spec, arguments: &JsonValue) -> Result<JsonValue, Problem> {
    let arguments = top_level(spec, arguments)?;
    if !cx.authorized() {
        return Err(Problem::Engine(
            "unauthorized",
            "The remote connection is no longer authenticated; the request was not executed".into(),
        ));
    }
    if spec.tool.name == DIRECTORY {
        return directory(cx, get(arguments, "input")).await;
    }
    let descriptor = spec
        .descriptor
        .ok_or_else(|| Problem::Engine("internal_error", "The tool has no operation".into()))?;
    let session = get(arguments, "sessionID").and_then(text);
    let input = request_input(spec, get(arguments, "input"))?;
    let input = inject(spec, defaults(spec, input), session)?;
    let access = cx.access.clone();
    if located(&descriptor.request_type, &input) {
        return Err(Problem::Invalid(
            "Relay MCP tools cannot select a Location".into(),
        ));
    }
    let payload = domain_json::encode(&descriptor.request_type, &input, REQUEST_BYTES)
        .map_err(|error| Problem::Invalid(encode_error(&descriptor.request_type, &input, error)))?;
    let target = match (spec.scope, session) {
        (Scope::Session | Scope::OptionalSession, Some(id)) => {
            v5::scope::Target::Session(id.to_owned())
        }
        (Scope::Form, Some(id)) => v5::scope::Target::Form(id.to_owned()),
        (Scope::Workspace, _) => v5::scope::Target::Workspace(
            get(arguments, "workspace")
                .and_then(text)
                .unwrap_or_default()
                .to_owned(),
        ),
        (Scope::Location, _) => {
            return Err(Problem::Invalid(
                "Relay MCP tools cannot select a Location".into(),
            ));
        }
        (Scope::Global, _) => v5::scope::Target::Global(v5::Empty {}),
        _ => v5::scope::Target::Machine(v5::Empty {}),
    };
    let request = v5::Request {
        request_id: format!("mcp-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
        operation_id: descriptor.operation_id,
        scope: v5::Scope {
            target: Some(target),
        },
        payload,
    };
    let log = (descriptor.diagnostic_name == "session.log").then(|| request.payload.clone());
    let settled = dispatch(cx, spec, request, access).await?;
    let result = settled_value(settled)?;
    match log {
        Some(payload) => collect_log(cx, &payload),
        None => Ok(result),
    }
}

fn top_level<'a>(spec: &Spec, arguments: &'a JsonValue) -> Result<&'a JsonValue, Problem> {
    let JsonValue::Object(entries) = arguments else {
        return Err(Problem::Invalid("arguments must be an object".into()));
    };
    let properties = get(&spec.schema, "properties");
    for (key, _) in entries.iter() {
        if properties
            .and_then(|properties| get(properties, key.as_str().unwrap_or("")))
            .is_none()
        {
            return Err(Problem::Invalid(format!(
                "unknown argument {}",
                convert::readable(key)
            )));
        }
    }
    if let Some(JsonValue::Array(required)) = get(&spec.schema, "required") {
        for key in required.iter().filter_map(text) {
            if get(arguments, key).is_none() {
                return Err(Problem::Invalid(format!("missing argument {key}")));
            }
        }
    }
    if let Some(id) = get(arguments, "sessionID") {
        check(Rule::Session, id)
            .map_err(|message| Problem::Invalid(format!("sessionID {message}")))?;
    }
    if let Some(workspace) = get(arguments, "workspace") {
        let valid =
            text(workspace).is_some_and(|value| (1..=256).contains(&value.encode_utf16().count()));
        if !valid {
            return Err(Problem::Invalid(
                "workspace must be an advertised workspace ID".into(),
            ));
        }
    }
    if let Some(directory) = get(arguments, "directory") {
        let valid = text(directory)
            .is_some_and(|value| !value.is_empty() && Path::new(value).is_absolute());
        if !valid {
            return Err(Problem::Invalid(
                "directory must be an absolute path".into(),
            ));
        }
    }
    Ok(arguments)
}

fn request_input(spec: &Spec, input: Option<&JsonValue>) -> Result<Domain, Problem> {
    if spec.tool.name == "session_goal_stop" {
        let mut fields = vec![(units("goal"), Domain::Null)];
        if let Some(input) = input {
            let Domain::Object(entries) = domain(input) else {
                return Err(Problem::Invalid("input must be an object".into()));
            };
            for (key, value) in entries {
                if key != units("expectedRevision") {
                    return Err(Problem::Invalid(
                        "a goal stop accepts only input.expectedRevision".into(),
                    ));
                }
                fields.push((key, value));
            }
        }
        return Ok(object_domain([("payload", Domain::Object(fields))]));
    }
    let input = input.map(domain).unwrap_or(Domain::Object(vec![]));
    let Domain::Object(_) = &input else {
        return Err(Problem::Invalid("input must be an object".into()));
    };
    if spec.tool.name == "session_goal_set" {
        let payload = field(&input, "payload")
            .ok_or_else(|| Problem::Invalid("missing input.payload".into()))?;
        let Domain::Object(entries) = payload else {
            return Err(Problem::Invalid("input.payload must be an object".into()));
        };
        if entries.iter().any(|(key, _)| {
            *key != units("goal") && *key != units("maxNoProgress") && *key != units("generation")
        }) || matches!(&input, Domain::Object(items) if items.len() != 1)
        {
            return Err(Problem::Invalid(
                "a goal accepts only payload.goal, payload.maxNoProgress and payload.generation"
                    .into(),
            ));
        }
        if !matches!(field(payload, "goal"), Some(Domain::Text(goal)) if !goal.is_empty()) {
            return Err(Problem::Invalid(
                "payload.goal must be nonempty text".into(),
            ));
        }
    }
    for (path, rule) in spec.rules {
        let value = path
            .split('.')
            .try_fold(&input, |value, key| field(value, key));
        match (rule, value) {
            (Rule::Required, None) => {
                return Err(Problem::Invalid(format!("missing input.{path}")));
            }
            (Rule::Absent, Some(_)) => {
                return Err(Problem::Invalid(format!("input.{path} is not accepted")));
            }
            (Rule::Required | Rule::Absent, _) | (_, None) => {}
            (rule, Some(value)) => check_domain(*rule, value)
                .map_err(|message| Problem::Invalid(format!("input.{path} {message}")))?,
        }
    }
    Ok(input)
}

fn defaults(spec: &Spec, input: Domain) -> Domain {
    let Domain::Object(mut entries) = input else {
        return input;
    };
    for name in catalog::defaulted(spec) {
        if !entries.iter().any(|(key, _)| *key == units(name)) {
            entries.push((units(name), Domain::Object(vec![])));
        }
    }
    Domain::Object(entries)
}

fn inject(spec: &Spec, input: Domain, session: Option<&str>) -> Result<Domain, Problem> {
    let Some(name) = catalog::injected(spec) else {
        return Ok(input);
    };
    let Some(session) = session else {
        return Ok(input);
    };
    let Domain::Object(mut entries) = input else {
        return Err(Problem::Invalid("input must be an object".into()));
    };
    let position = entries.iter().position(|(key, _)| *key == units("params"));
    let mut params = match position {
        Some(index) => match entries.remove(index).1 {
            Domain::Object(params) => params,
            _ => return Err(Problem::Invalid("input.params must be an object".into())),
        },
        None => vec![],
    };
    if params.iter().any(|(key, _)| *key == units(name)) {
        return Err(Problem::Invalid(format!(
            "input.params.{name} is supplied by the top-level sessionID"
        )));
    }
    params.push((units(name), Domain::Text(units(session))));
    entries.push((units("params"), Domain::Object(params)));
    Ok(Domain::Object(entries))
}

fn located(name: &str, value: &Domain) -> bool {
    if name == "ycoding.v5.LosslessString" || name == "ycoding.v5.Value" {
        return false;
    }
    let Some(message) = domain_json::message(name) else {
        return false;
    };
    if let [field] = message.fields
        && field.repeated
    {
        return match value {
            Domain::List(items) if field.kind == 11 => {
                items.iter().any(|item| located(field.target, item))
            }
            _ => false,
        };
    }
    if message.oneofs.len() == 1 && message.fields.iter().all(|field| field.oneof.is_some()) {
        return message
            .fields
            .iter()
            .any(|field| field.kind == 11 && located(field.target, value));
    }
    let Domain::Object(entries) = value else {
        return false;
    };
    entries.iter().any(|(key, item)| {
        let Some(field) = message
            .fields
            .iter()
            .find(|field| units(field.name) == *key)
        else {
            return false;
        };
        if field.name == "location" {
            return true;
        }
        field.kind == 11
            && match item {
                Domain::List(items) if field.repeated => {
                    items.iter().any(|item| located(field.target, item))
                }
                item => located(field.target, item),
            }
    })
}

async fn dispatch(
    cx: &Context,
    spec: &Spec,
    request: v5::Request,
    access: super::Access,
) -> Result<Settled, Problem> {
    let dispatcher = cx.dispatcher.clone();
    let environment = cx.environment.clone();
    let connection = cx.connection_id.clone();
    let peer = cx.peer.clone();
    let task = ycoding_core::exec::spawn(async move {
        dispatcher
            .dispatch_mcp(environment, connection, &peer, request, access)
            .await
    });
    struct Guard {
        task: Option<ycoding_core::exec::TaskHandle<Option<Settled>>>,
        mutation: bool,
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            if let Some(task) = self.task.take()
                && self.mutation
            {
                task.detach();
            }
        }
    }
    let mut guard = Guard {
        task: Some(task),
        mutation: spec.tool.mutation,
    };
    let outcome = guard.task.as_mut().unwrap().await;
    guard.task = None;
    match outcome {
        Ok(Some(settled)) => Ok(settled),
        Ok(None) => Err(Problem::Engine(
            "unknown_operation",
            "The operation is not available on this machine. Update YCoding on this machine and reconnect Remote.".into(),
        )),
        Err(_) if spec.tool.mutation => Err(Problem::Unknown),
        Err(_) => Err(Problem::Engine(
            "internal_error",
            "The local read ended without a result".into(),
        )),
    }
}

fn settled_value(settled: Settled) -> Result<JsonValue, Problem> {
    match settled {
        Settled::Result(result) => match result.outcome {
            Some(v5::result::Outcome::Success(payload)) => {
                decoded(&payload.type_name, &payload.payload)
            }
            Some(v5::result::Outcome::Error(payload)) => {
                let value = decoded(&payload.type_name, &payload.payload)?;
                Err(Problem::Declared(payload.type_name, value))
            }
            _ => Err(Problem::Engine(
                "internal_error",
                "The local agent returned no typed result".into(),
            )),
        },
        Settled::Bulk(bulk) => decoded(&bulk.type_name, &bulk.body),
        Settled::Asset { metadata, bulk } => {
            let Some(v5::result::Outcome::AssetMetadata(asset)) = metadata.outcome else {
                return Err(Problem::Engine(
                    "internal_error",
                    "The local agent returned an asset without metadata".into(),
                ));
            };
            if base64_len(bulk.body.len()) > RESULT_BYTES {
                return Err(too_large(base64_len(bulk.body.len())));
            }
            let result = decoded(&asset.metadata.type_name, &asset.metadata.payload)?;
            Ok(extend(
                result,
                vec![("base64", string(&base64(&bulk.body)))],
            ))
        }
    }
}

fn decoded(type_name: &str, bytes: &[u8]) -> Result<JsonValue, Problem> {
    domain_json::decode(type_name, bytes)
        .map(|domain| value(&domain))
        .map_err(|error| {
            Problem::Engine(
                "internal_error",
                format!(
                    "The local agent returned an unreadable {type_name}: {}",
                    error.0
                ),
            )
        })
}

fn collect_log(cx: &Context, payload: &[u8]) -> Result<JsonValue, Problem> {
    collect_log_environment(&cx.environment, payload)
}

fn collect_log_environment(
    environment: &crate::Environment,
    payload: &[u8],
) -> Result<JsonValue, Problem> {
    let internal = |message: &str| Problem::Engine("internal_error", message.to_owned());
    let query = v5::SessionLogRequest::decode(payload)
        .map_err(|_| internal("The Session log request could not be read"))?;
    let id = convert::domain(&query.params.session_id)
        .ok()
        .and_then(|id| session::Id::decode(&JsonValue::String(id)).ok())
        .ok_or_else(|| internal("The Session log request named an invalid Session"))?;
    let core = environment
        .services
        .core
        .as_ref()
        .ok_or_else(|| Problem::Engine("agent_unavailable", "Core is not ready".into()))?;
    let epoch = LosslessString::from(environment.services.identity.source_epoch.as_str());
    let mut after = query.query.after.map(|after| after as i64);
    let mut items = Vec::new();
    let mut bytes = 0usize;
    loop {
        let page = core
            .sessions
            .log(&id, after, LOG_PAGE)
            .map_err(|_| internal("The Session log could not be read"))?;
        for entry in &page.events {
            after = Some(entry.seq);
            let versioned = format!(
                "{}.{}",
                entry.event.0.event_type.as_str().unwrap_or(""),
                entry.version
            );
            if crate::log::excluded(&versioned) {
                continue;
            }
            let record = crate::log::record(entry, &id, &epoch)
                .map_err(|_| internal("A Session log event is not representable"))?;
            items.push(log_item(&record.item, &mut bytes)?);
        }
        if page.events.len() < LOG_PAGE {
            items.push(log_item(
                &crate::log::synced(&id, page.watermark, &epoch),
                &mut bytes,
            )?);
            break;
        }
    }
    Ok(object([("items", JsonValue::Array(items))]))
}

fn log_item(item: &v5::SessionLogItem, bytes: &mut usize) -> Result<JsonValue, Problem> {
    let encoded = item.encode_to_vec();
    *bytes += encoded.len();
    if *bytes > RESULT_BYTES {
        return Err(too_large(*bytes));
    }
    decoded(&v5::SessionLogItem::full_name(), &encoded)
}

async fn directory(cx: &Context, input: Option<&JsonValue>) -> Result<JsonValue, Problem> {
    directory_with(
        cx.environment.clone(),
        cx.connection_id.clone(),
        &cx.home,
        format!("mcp-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
        cx.access.cancellation(),
        None,
        false,
        input,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn directory_with(
    environment: std::sync::Arc<crate::Environment>,
    connection_id: String,
    home: &Path,
    request_id: String,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    external: Option<crate::dispatch::ExternalAdmission>,
    direct: bool,
    input: Option<&JsonValue>,
) -> Result<JsonValue, Problem> {
    let input = input.map(domain).unwrap_or(Domain::Object(vec![]));
    let Domain::Object(entries) = &input else {
        return Err(Problem::Invalid("input must be an object".into()));
    };
    if let Some((key, _)) = entries.iter().find(|(key, _)| {
        !["id", "directory", "agent", "model", "title"]
            .iter()
            .any(|name| units(name) == *key)
    }) {
        return Err(Problem::Invalid(format!(
            "unknown input field {}",
            String::from_utf16_lossy(key)
        )));
    }
    let id = field(&input, "id").ok_or_else(|| Problem::Invalid("missing input.id".into()))?;
    check_domain(Rule::Session, id)
        .map_err(|message| Problem::Invalid(format!("input.id {message}")))?;
    let Some(Domain::Text(id)) = field(&input, "id") else {
        return Err(Problem::Invalid("input.id must be text".into()));
    };
    let id =
        String::from_utf16(id).map_err(|_| Problem::Invalid("input.id must be text".into()))?;
    let Some(Domain::Text(directory)) = field(&input, "directory") else {
        return Err(Problem::Invalid("input.directory must be text".into()));
    };
    let directory = String::from_utf16(directory)
        .map_err(|_| Problem::Invalid("input.directory must be well-formed text".into()))?;
    let agent = match field(&input, "agent") {
        None => None,
        Some(Domain::Text(agent)) if (1..=128).contains(&agent.len()) => Some(
            String::from_utf16(agent)
                .map_err(|_| Problem::Invalid("input.agent must be well-formed text".into()))?,
        ),
        Some(_) => {
            return Err(Problem::Invalid(
                "input.agent must be 1–128 characters".into(),
            ));
        }
    };
    let title = match field(&input, "title") {
        None => None,
        Some(Domain::Text(title)) => {
            Some(convert::text(&String::from_utf16(title).map_err(|_| {
                Problem::Invalid("input.title must be well-formed text".into())
            })?))
        }
        Some(_) => return Err(Problem::Invalid("input.title must be text".into())),
    };
    let model = field(&input, "model")
        .map(|model| {
            domain_json::encode("ycoding.v5.Model_Ref", model, REQUEST_BYTES)
                .ok()
                .and_then(|bytes| v5::ModelRef::decode(bytes.as_slice()).ok())
                .ok_or_else(|| Problem::Invalid("input.model is not a model reference".into()))
        })
        .transpose()?;
    if !Path::new(&directory).is_absolute() {
        return Err(Problem::Invalid(
            "input.directory must be an absolute path".into(),
        ));
    }
    let core = environment
        .services
        .core
        .as_ref()
        .ok_or_else(|| Problem::Engine("agent_unavailable", "Core is not ready".into()))?;
    if let Some(external) = &external {
        external
            .validate(&environment)
            .await
            .map_err(|_| Problem::Cancelled)?;
    }
    let directory = admitted_direct_directory(direct, home, Path::new(&directory))?;
    let session_id = session::Id::decode(&JsonValue::String(id.as_str().into()))
        .map_err(|_| Problem::Invalid("input.id is not a Session ID".into()))?;
    if let Some(recorded) = core.sessions.get_async(&session_id).await.map_err(|_| {
        Problem::Engine(
            "agent_unavailable",
            "The Session store is unavailable".into(),
        )
    })? && (recorded.parent_id.is_some()
        || recorded.location.directory.as_lossless().as_str() != Some(directory.as_str())
        || recorded.location.workspace_id.is_some())
    {
        return Err(Problem::Engine(
            "invalid_message",
            "The Session ID belongs to another Location or Session family".into(),
        ));
    }
    let invocation = Invocation {
        environment: environment.clone(),
        connection_id,
        scope: v5::Scope {
            target: Some(v5::scope::Target::Location(convert::text(&directory))),
        },
        request_id,
        remote: false,
        older_peer: false,
        mcp: None,
        external,
        cancelled,
    };
    let created = crate::session_create::create(
        invocation,
        v5::SessionCreateRequest {
            payload: v5::SessionCreateRequestPayload {
                id: Some(convert::text(&id)),
                parent_id: None,
                agent: agent.as_deref().map(convert::text),
                model,
                location: direct.then(|| v5::LocationRef {
                    directory: convert::text(&directory),
                    workspace_id: None,
                }),
                title,
                scope: None,
            },
        },
    )
    .await
    .map_err(|failure| {
        Problem::Engine(
            "invalid_message",
            format!("Session creation was refused: {failure:?}"),
        )
    })?;
    crate::remote_derived::target::verify_async(core, &session_id)
        .await
        .map_err(|_| {
            Problem::Engine(
                "agent_unavailable",
                "The created Session's backend Location could not be verified".into(),
            )
        })?;
    decoded(
        &v5::SessionCreateResult::full_name(),
        &created.encode_to_vec(),
    )
}

fn home_descendant(home: &Path, directory: &Path) -> Result<String, Problem> {
    let home = std::fs::canonicalize(home).map_err(|_| {
        Problem::Engine("internal_error", "The home directory is unavailable".into())
    })?;
    let canonical = std::fs::canonicalize(directory)
        .ok()
        .filter(|path| path.is_dir())
        .ok_or_else(|| {
            Problem::Invalid("input.directory does not name an existing directory".into())
        })?;
    if canonical
        .strip_prefix(&home)
        .map_or(true, |relative| relative.as_os_str().is_empty())
    {
        return Err(Problem::Invalid(
            "input.directory must be strictly below the home directory".into(),
        ));
    }
    canonical
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| Problem::Invalid("input.directory must be well-formed text".into()))
}

fn admitted_direct_directory(
    native: bool,
    home: &Path,
    directory: &Path,
) -> Result<String, Problem> {
    if native {
        return existing_directory(directory);
    }
    home_descendant(home, directory)
}

fn existing_directory(directory: &Path) -> Result<String, Problem> {
    std::fs::metadata(directory)
        .ok()
        .filter(|metadata| metadata.is_dir())
        .and_then(|_| directory.to_str().map(str::to_owned))
        .ok_or_else(|| {
            Problem::Invalid("input.directory does not name an existing directory".into())
        })
}

pub(super) fn complete(value: JsonValue) -> Result<JsonValue, Problem> {
    let text = stringify_json(&value);
    let length = text.encode_utf16().count();
    if length > RESULT_BYTES {
        return Err(too_large(length));
    }
    Ok(object([
        (
            "content",
            JsonValue::Array(vec![object([
                ("type", string("text")),
                ("text", string(&text)),
            ])]),
        ),
        ("structuredContent", value),
    ]))
}

fn too_large(length: usize) -> Problem {
    Problem::Engine(
        "message_too_large",
        format!(
            "Result is {length} characters, above the {RESULT_BYTES} character limit. Narrow the request or page with a cursor, after, or limit."
        ),
    )
}

pub(super) fn engine_failure(code: &str, message: &str) -> JsonValue {
    object([
        ("isError", JsonValue::Bool(true)),
        (
            "content",
            JsonValue::Array(vec![object([
                ("type", string("text")),
                ("text", string(&format!("{code}: {message}"))),
            ])]),
        ),
        (
            "structuredContent",
            object([(
                "error",
                object([("code", string(code)), ("message", string(message))]),
            )]),
        ),
    ])
}

fn declared_failure(type_name: &str, value: JsonValue) -> JsonValue {
    let summary = [
        get(&value, "code"),
        get(&value, "kind"),
        get(&value, "message"),
    ]
    .into_iter()
    .flatten()
    .filter_map(text)
    .collect::<Vec<_>>()
    .join(": ");
    let text_value = if summary.is_empty() {
        type_name.to_owned()
    } else {
        format!("{type_name}: {summary}")
    };
    object([
        ("isError", JsonValue::Bool(true)),
        (
            "content",
            JsonValue::Array(vec![object([
                ("type", string("text")),
                ("text", string(&text_value)),
            ])]),
        ),
        (
            "structuredContent",
            object([(
                "error",
                object([("type", string(type_name)), ("value", value)]),
            )]),
        ),
    ])
}

fn check(rule: Rule, value: &JsonValue) -> Result<(), String> {
    check_domain(rule, &domain(value))
}

fn check_domain(rule: Rule, value: &Domain) -> Result<(), String> {
    let Domain::Text(units) = value else {
        return Err("must be text".into());
    };
    let text = String::from_utf16(units).map_err(|_| "must be well-formed text".to_owned())?;
    let identifier = |prefix: &str, max: usize, punctuation: bool| {
        text.encode_utf16().count() <= max
            && text.strip_prefix(prefix).is_some_and(|rest| {
                !rest.is_empty()
                    && rest.chars().all(|character| {
                        character.is_ascii_alphanumeric()
                            || (punctuation && (character == '_' || character == '-'))
                    })
            })
    };
    let valid = match rule {
        Rule::Prefix(prefix, max) => identifier(prefix, max, true),
        Rule::Session => identifier("ses", 128, true),
        Rule::Shell => identifier("sh_", 128, false),
        Rule::Nonblank => text.chars().any(|character| !pattern_space(character)),
        Rule::Required | Rule::Absent => true,
    };
    if valid {
        return Ok(());
    }
    Err(match rule {
        Rule::Prefix(prefix, max) => {
            format!("must match ^{prefix}[A-Za-z0-9_-]+$ within {max} characters")
        }
        Rule::Session => "must match ^ses[A-Za-z0-9_-]+$".into(),
        Rule::Shell => "must match ^sh_[A-Za-z0-9]+$".into(),
        _ => "must contain a non-whitespace character".into(),
    })
}

fn pattern_space(character: char) -> bool {
    matches!(
        character,
        '\t' | '\n' | '\u{000b}' | '\u{000c}' | '\r' | ' ' | '\u{00a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

fn field<'a>(value: &'a Domain, key: &str) -> Option<&'a Domain> {
    let Domain::Object(entries) = value else {
        return None;
    };
    let key = units(key);
    entries
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value)
}

fn object_domain<const N: usize>(entries: [(&str, Domain); N]) -> Domain {
    Domain::Object(
        entries
            .into_iter()
            .map(|(key, value)| (units(key), value))
            .collect(),
    )
}

fn units(value: &str) -> Vec<u16> {
    value.encode_utf16().collect()
}

fn encode_error(type_name: &str, value: &Domain, error: domain_json::Error) -> String {
    if matches!(
        error.0,
        "integer constraint" | "text constraint" | "count constraint" | "collection limit"
    ) && let Some(detail) = find_constraint_violation(type_name, value, "")
    {
        return detail;
    }
    error.0.to_owned()
}

fn find_constraint_violation(type_name: &str, value: &Domain, path: &str) -> Option<String> {
    if type_name == "ycoding.v5.LosslessString" || type_name == "ycoding.v5.Value" {
        return None;
    }
    let message = domain_json::message(type_name)?;
    if let [field] = message.fields
        && field.repeated
    {
        if field.name == "entries" && field.kind == 11 {
            let Domain::Object(entries) = value else {
                return None;
            };
            if let Some(detail) = check_count_constraint(field, entries.len(), path) {
                return Some(detail);
            }
            let entry_value = domain_json::message(field.target)?
                .fields
                .iter()
                .find(|item| item.name == "value")?;
            for (key, item) in entries {
                let entry_path = format!("{path}.{}", String::from_utf16_lossy(key));
                if let Some(detail) = check_scalar_constraint(entry_value, item, &entry_path) {
                    return Some(detail);
                }
            }
            return None;
        }
        let Domain::List(items) = value else {
            return None;
        };
        if let Some(detail) = check_count_constraint(field, items.len(), path) {
            return Some(detail);
        }
        for (index, item) in items.iter().enumerate() {
            if let Some(detail) = check_scalar_constraint(field, item, &format!("{path}[{index}]"))
            {
                return Some(detail);
            }
        }
        return None;
    }
    if message.oneofs.len() == 1 && message.fields.iter().all(|field| field.oneof.is_some()) {
        return None;
    }
    let Domain::Object(entries) = value else {
        return None;
    };
    for field in message.fields {
        let field_path = if path.is_empty() {
            format!("input.{}", field.name)
        } else {
            format!("{path}.{}", field.name)
        };
        let key = units(field.name);
        let Some((_, item)) = entries.iter().find(|(name, _)| *name == key) else {
            if field.repeated
                && let Some(detail) = check_count_constraint(field, 0, &field_path)
            {
                return Some(detail);
            }
            continue;
        };
        if field.repeated {
            let Domain::List(items) = item else {
                continue;
            };
            if let Some(detail) = check_count_constraint(field, items.len(), &field_path) {
                return Some(detail);
            }
            for (index, element) in items.iter().enumerate() {
                if let Some(detail) =
                    check_scalar_constraint(field, element, &format!("{field_path}[{index}]"))
                {
                    return Some(detail);
                }
            }
            continue;
        }
        if let Some(detail) = check_scalar_constraint(field, item, &field_path) {
            return Some(detail);
        }
    }
    None
}

fn check_scalar_constraint(
    field: &domain_json::Field,
    value: &Domain,
    path: &str,
) -> Option<String> {
    match field.kind {
        3 | 4 | 5 | 13 => {
            let (Some(constraints), Domain::Number(number)) = (field.constraints, value) else {
                return None;
            };
            let integer = *number as i128;
            if constraints.integer_min.is_some_and(|min| integer < min)
                || constraints.integer_max.is_some_and(|max| integer > max)
            {
                return Some(format!(
                    "{path} must be an integer {} (got {integer})",
                    describe_bounds(constraints.integer_min, constraints.integer_max)
                ));
            }
            None
        }
        9 | 11 if field.kind == 9 || field.target == "ycoding.v5.LosslessString" => {
            let (Some(constraints), Domain::Text(units)) = (field.constraints, value) else {
                return None;
            };
            let utf16_len = units.len() as u64;
            if out_of_bounds(utf16_len, constraints.utf16_min, constraints.utf16_max) {
                return Some(format!(
                    "{path} length must be {} (got {utf16_len})",
                    describe_bounds(constraints.utf16_min, constraints.utf16_max)
                ));
            }
            let points: Vec<_> = char::decode_utf16(units.iter().copied())
                .map(|item| item.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect();
            let codepoints = points.len() as u64;
            if out_of_bounds(
                codepoints,
                constraints.codepoints_min,
                constraints.codepoints_max,
            ) {
                return Some(format!(
                    "{path} code point length must be {} (got {codepoints})",
                    describe_bounds(constraints.codepoints_min, constraints.codepoints_max)
                ));
            }
            let utf8_bytes: u64 = points.iter().map(|ch| ch.len_utf8() as u64).sum();
            if out_of_bounds(
                utf8_bytes,
                constraints.utf8_bytes_min,
                constraints.utf8_bytes_max,
            ) {
                return Some(format!(
                    "{path} UTF-8 byte length must be {} (got {utf8_bytes})",
                    describe_bounds(constraints.utf8_bytes_min, constraints.utf8_bytes_max)
                ));
            }
            None
        }
        12 => {
            let (Some(constraints), Domain::Bytes(bytes)) = (field.constraints, value) else {
                return None;
            };
            let len = bytes.len() as u64;
            if out_of_bounds(len, constraints.count_min, constraints.count_max) {
                return Some(format!(
                    "{path} byte length must be {} (got {len})",
                    describe_bounds(constraints.count_min, constraints.count_max)
                ));
            }
            None
        }
        11 => find_constraint_violation(field.target, value, path),
        _ => None,
    }
}

fn check_count_constraint(field: &domain_json::Field, count: usize, path: &str) -> Option<String> {
    let constraints = field.constraints?;
    let count = count as u64;
    if out_of_bounds(count, constraints.count_min, constraints.count_max) {
        return Some(format!(
            "{path} item count must be {} (got {count})",
            describe_bounds(constraints.count_min, constraints.count_max)
        ));
    }
    None
}

fn out_of_bounds(value: u64, min: Option<u64>, max: Option<u64>) -> bool {
    min.is_some_and(|min| value < min) || max.is_some_and(|max| value > max)
}

fn describe_bounds<T: std::fmt::Display>(min: Option<T>, max: Option<T>) -> String {
    match (min, max) {
        (Some(min), Some(max)) => format!("between {min} and {max}"),
        (Some(min), None) => format!("at least {min}"),
        (None, Some(max)) => format!("at most {max}"),
        (None, None) => "within allowed bounds".into(),
    }
}

#[cfg(test)]
mod directory_tests {
    use super::*;
    use std::path::PathBuf;

    struct Directory(PathBuf);

    impl Directory {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let path = std::env::temp_dir().join(format!(
                "ycoding-direct-directory-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn native_directory_admission_accepts_existing_absolute_paths_without_relay_home_clamp() {
        let root = Directory::new();
        let home = root.0.join("home");
        let below = home.join("project");
        let outside = root.0.join("outside");
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(&below).unwrap();
        std::fs::create_dir(&outside).unwrap();
        let file = root.0.join("file");
        std::fs::write(&file, "fixture").unwrap();

        for directory in [&home, &below, &outside] {
            let Ok(admitted) = admitted_direct_directory(true, &home, directory) else {
                panic!("native directory was rejected: {}", directory.display());
            };
            assert_eq!(admitted, directory.to_str().unwrap());
        }
        assert!(admitted_direct_directory(false, &home, &home).is_err());
        assert!(admitted_direct_directory(false, &home, &outside).is_err());
        assert!(admitted_direct_directory(true, &home, Path::new("relative")).is_err());
        assert!(admitted_direct_directory(true, &home, &root.0.join("missing")).is_err());
        assert!(admitted_direct_directory(true, &home, &file).is_err());
    }

    #[test]
    fn validate_direct_reports_invalid_arguments_with_tool_and_constraint_context() {
        let subagent_list =
            catalog::direct_spec("session_subagent_list").expect("session_subagent_list spec");
        for valid_limit in [1.0, 10.0] {
            let input = object([
                ("sessionID", string("ses_parent_1")),
                (
                    "input",
                    object([("query", object([("limit", JsonValue::Number(valid_limit))]))]),
                ),
            ]);
            assert!(
                validate_direct(subagent_list, &input).is_ok(),
                "limit {valid_limit} should be accepted"
            );
        }
        for invalid_limit in [0.0, 20.0] {
            let input = object([
                ("sessionID", string("ses_parent_1")),
                (
                    "input",
                    object([(
                        "query",
                        object([("limit", JsonValue::Number(invalid_limit))]),
                    )]),
                ),
            ]);
            let Err(ycoding_core::tools::registry::Failure::Tool { message, error }) =
                validate_direct(subagent_list, &input)
            else {
                panic!("out-of-range limit {invalid_limit} must fail validation");
            };
            let error = error.expect("validation failure must carry structured error");
            assert_eq!(error.r#type.as_str(), Some("tool.invalid_arguments"));
            assert_eq!(error.message.as_str(), Some(message.as_str()));
            assert!(
                message.contains("session_subagent_list"),
                "missing tool name in: {message}"
            );
            assert!(
                message.contains("limit"),
                "missing field name in: {message}"
            );
            assert!(
                message.contains("1") && message.contains("10"),
                "missing constraint bounds in: {message}"
            );
        }

        let snapshot = catalog::direct_spec("session_snapshot").expect("session_snapshot spec");
        let empty_before = object([
            ("sessionID", string("ses_parent_1")),
            (
                "input",
                object([("query", object([("before", string(""))]))]),
            ),
        ]);
        let Err(ycoding_core::tools::registry::Failure::Tool { message, error }) =
            validate_direct(snapshot, &empty_before)
        else {
            panic!("empty before cursor must fail validation");
        };
        let error = error.expect("text constraint failure must carry structured error");
        assert_eq!(error.r#type.as_str(), Some("tool.invalid_arguments"));
        assert!(
            message.contains("session_snapshot") && message.contains("before"),
            "missing tool or field in: {message}"
        );

        let prompt_costs =
            catalog::direct_spec("session_prompt_costs").expect("session_prompt_costs spec");
        let empty_ids = object([
            ("sessionID", string("ses_parent_1")),
            (
                "input",
                object([("query", object([("inputIDs", JsonValue::Array(vec![]))]))]),
            ),
        ]);
        let Err(ycoding_core::tools::registry::Failure::Tool { message, error }) =
            validate_direct(prompt_costs, &empty_ids)
        else {
            panic!("empty inputIDs must fail validation");
        };
        let error = error.expect("count constraint failure must carry structured error");
        assert_eq!(error.r#type.as_str(), Some("tool.invalid_arguments"));
        assert!(
            message.contains("session_prompt_costs")
                && message.contains("inputIDs")
                && message.contains("1")
                && message.contains("100"),
            "missing tool, field, or bounds in: {message}"
        );
    }
}
