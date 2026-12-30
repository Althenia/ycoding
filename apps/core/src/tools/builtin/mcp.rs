use crate::exec::TaskHandle;
use crate::{
    job::{BlockInput, BlockResult, Jobs, StartInput, Status},
    process::guardrails::Reservation,
    resources::mcp::{
        self, AppCall, AppTicket, Event, Service,
        client::{Content, ElicitationHandler, Error as ClientError, ToolResult},
    },
    session::run_coordinator::Coordinator,
    tools::{
        context::{
            Context,
            policy::{DirectLeaf, LeafPolicy},
        },
        policy::forms::Forms,
        registry::{Failure, Options, Registration, RegistrationError, Registry, Tool, ToolFuture},
    },
};
use async_broadcast::RecvError;
use futures_util::FutureExt;
use see::sync as watch;
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use ycoding_ai::llm::{ToolDefinition, ToolOutput};
use ycoding_schema::{
    DomainDecode, JsonObject, JsonValue, LosslessString, form,
    llm::{ToolContent, ToolFileContent, ToolTextContent},
    parse_json, session, stringify_json,
};

const BACKGROUND_NOTE: &str = " Background mode (background=true) returns immediately, notifies you on completion, and must not be polled.";
const BACKGROUND_PROPERTY: &str = "Run in the background and return immediately. You will be notified when it completes. Do not poll its progress.";

#[derive(Clone, Debug, PartialEq)]
pub struct Notification {
    pub session_id: session::Id,
    pub job_id: String,
    pub description: String,
    pub state: &'static str,
    pub text: String,
}
pub type Notifier =
    Arc<dyn Fn(Notification) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

#[derive(Clone)]
pub struct Background {
    pub jobs: Jobs,
    pub notifier: Notifier,
}

#[derive(Debug)]
pub enum Error {
    Service(ClientError),
    Registration(RegistrationError),
}

pub struct McpTools(TaskHandle<Result<(), Error>>, watch::Receiver<bool>);

impl McpTools {
    pub fn start(
        service: Arc<Service>,
        registry: Arc<Registry>,
        policy: Arc<LeafPolicy>,
        background: Option<Background>,
        forms: Option<Forms>,
    ) -> Self {
        let mut events = service.subscribe();
        let (ready, readiness) = watch::channel(false);
        Self(
            crate::exec::spawn(async move {
                let mut current = None;
                reconcile(
                    &service,
                    &registry,
                    &policy,
                    &background,
                    &forms,
                    &mut current,
                )
                .await?;
                let _ = ready.send_replace(true);
                loop {
                    match events.recv().await {
                        Ok(Event::ToolsChanged(_)) | Err(RecvError::Overflowed(_)) => {
                            reconcile(
                                &service,
                                &registry,
                                &policy,
                                &background,
                                &forms,
                                &mut current,
                            )
                            .await?
                        }
                        Ok(_) => {}
                        Err(RecvError::Closed) => return Ok(()),
                    }
                }
            }),
            readiness,
        )
    }

    pub fn readiness(&self) -> watch::Receiver<bool> {
        self.1.clone()
    }

    pub fn is_finished(&self) -> bool {
        self.0.is_finished()
    }

    pub async fn stop(mut self) -> Result<(), Error> {
        self.0.abort();
        match (&mut self.0).await {
            Ok(result) => result,
            Err(error) if error.is_cancelled() => Ok(()),
            Err(_) => panic!("MCP tool watcher panicked"),
        }
    }
}

impl Drop for McpTools {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn reconcile(
    service: &Arc<Service>,
    registry: &Registry,
    policy: &Arc<LeafPolicy>,
    background: &Option<Background>,
    forms: &Option<Forms>,
    current: &mut Option<Registration>,
) -> Result<(), Error> {
    let mut groups = BTreeMap::<String, (Vec<(String, Arc<dyn Tool>)>, bool)>::new();
    for tool in service.tools().await.map_err(Error::Service)? {
        if !mcp::model_visible(&tool.definition) {
            continue;
        }
        let Some(name) = tool.definition["name"].as_str() else {
            continue;
        };
        let call = Arc::new(Call {
            service: service.clone(),
            policy: policy.clone(),
            background: background.clone(),
            forms: forms.clone(),
            server: tool.server.clone(),
            tool: name.into(),
            action: action(&tool.server, name),
            backgroundable: mcp::backgroundable(name),
            definition: tool.definition.clone(),
            native_input: mcp::output_schema::compile(&tool.definition["inputSchema"]).ok(),
        });
        let group = groups
            .entry(tool.server.clone())
            .or_insert_with(|| (Vec::new(), tool.codemode != Some(false)));
        group.0.push((name.into(), call));
    }
    let next = registry
        .register_batch(
            groups
                .into_iter()
                .map(|(server, (tools, codemode))| {
                    (
                        tools,
                        Options {
                            namespace: Some(crate::tools::registry::normalize_name(&server)),
                            codemode,
                        },
                    )
                })
                .collect(),
        )
        .map_err(Error::Registration)?;
    *current = Some(next);
    Ok(())
}

fn action(server: &str, tool: &str) -> String {
    mcp::tool_name(&server.into(), &tool.into())
        .to_utf8()
        .unwrap_or_default()
}

fn description(definition: &Value, background: bool) -> String {
    format!(
        "{}{}",
        definition["description"].as_str().unwrap_or_default(),
        if background { BACKGROUND_NOTE } else { "" }
    )
}

fn input_schema(definition: &Value, background: bool) -> JsonValue {
    let mut schema = definition["inputSchema"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let mut properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if background {
        properties.insert(
            "background".into(),
            json!({"type":"boolean","description":BACKGROUND_PROPERTY}),
        );
    }
    schema.insert("type".into(), "object".into());
    schema.insert("properties".into(), Value::Object(properties));
    schema.insert("additionalProperties".into(), Value::Bool(false));
    parse_json(&Value::Object(schema).to_string()).unwrap_or(JsonValue::Null)
}

pub struct Call {
    forms: Option<Forms>,
    service: Arc<Service>,
    policy: Arc<LeafPolicy>,
    background: Option<Background>,
    server: String,
    tool: String,
    action: String,
    backgroundable: bool,
    definition: Value,
    native_input: Option<jsonschema::Validator>,
}

type CallResult = Result<(ToolResult, Option<AppCall>), ClientError>;

impl Tool for Call {
    fn external_support(&self) -> crate::tools::registry::ExternalSupport {
        crate::tools::registry::ExternalSupport::Session
    }
    fn definition(&self, name: &str) -> ToolDefinition {
        let background = self.backgroundable && self.background.is_some();
        ToolDefinition {
            name: name.into(),
            description: description(&self.definition, background).into(),
            input_schema: input_schema(&self.definition, background),
            output_schema: self
                .definition
                .get("outputSchema")
                .and_then(|schema| parse_json(&schema.to_string()).ok()),
            cache: None,
            metadata: None,
            native: None,
        }
    }

    fn permission(&self) -> Option<&str> {
        Some(&self.action)
    }

    fn mcp(&self) -> Option<&Call> {
        self.native_input.as_ref().map(|_| self)
    }

    fn settle(&self, input: JsonValue, context: Context) -> ToolFuture<'_> {
        Box::pin(self.run(input, context))
    }
}

impl Call {
    pub fn server(&self) -> &str {
        &self.server
    }
    pub fn name(&self) -> &str {
        &self.tool
    }
    pub fn mcp_definition(&self) -> &Value {
        &self.definition
    }

    pub fn accepts_native(&self, args: &Value) -> bool {
        args.is_object()
            && self
                .native_input
                .as_ref()
                .is_some_and(|schema| schema.is_valid(args))
    }

    fn asker(&self, session: &session::Id) -> Option<ElicitationHandler> {
        let forms = self.forms.clone()?;
        let session = session.clone();
        Some(Arc::new(move |server, params, _| {
            let (forms, session) = (forms.clone(), session.clone());
            Box::pin(async move { Ok(ask(forms, &session, &server, &params).await) })
        }))
    }

    async fn authorize(&self, context: &Context) -> Result<(), Failure> {
        self.policy
            .assert(
                context,
                &self.action,
                vec!["*".into()],
                vec!["*".into()],
                Some(JsonObject::new()),
            )
            .await
            .map_err(|error| self.unable(error))
    }

    async fn reserve(
        &self,
        context: &Context,
        args: &Map<String, Value>,
    ) -> Result<Option<Reservation>, Failure> {
        Ok(if self.backgroundable {
            let (resources, metadata) = self.guardrail_request(args);
            Some(
                self.policy
                    .reserve(context, "mcp_execute", resources, metadata)
                    .await
                    .map_err(|error| self.unable(error))?,
            )
        } else {
            None
        })
    }

    fn guardrail_request(
        &self,
        args: &Map<String, Value>,
    ) -> (Vec<LosslessString>, Option<JsonObject>) {
        let keys = args
            .keys()
            .map(|key| JsonValue::String(key.as_str().into()))
            .collect();
        let mut metadata = JsonObject::new();
        metadata.insert("arguments".into(), JsonValue::Array(keys));
        (
            vec![format!("{}/{}", self.server, self.tool).into()],
            Some(metadata),
        )
    }

    pub async fn call_native(
        &self,
        args: Value,
        context: DirectLeaf,
        coordinator: &Coordinator,
        current: impl FnOnce() -> bool + Send,
    ) -> Result<Value, Failure> {
        self.call_native_on(args, context, coordinator, |_| current())
            .await
    }

    pub(crate) async fn call_native_on(
        &self,
        args: Value,
        context: DirectLeaf,
        coordinator: &Coordinator,
        current: impl FnOnce(&Arc<mcp::client::Connection>) -> bool + Send,
    ) -> Result<Value, Failure> {
        if !self.accepts_native(&args) {
            return Err(Failure::message(
                "MCP arguments do not match the tool input schema",
            ));
        }
        self.policy
            .assert_direct(
                &context,
                &self.action,
                vec!["*".into()],
                vec!["*".into()],
                Some(JsonObject::new()),
            )
            .await?;
        let _reservation = if self.backgroundable {
            let (resources, metadata) =
                self.guardrail_request(args.as_object().expect("validated MCP arguments"));
            Some(
                self.policy
                    .reserve_direct(&context, "mcp_execute", resources, metadata)
                    .await?,
            )
        } else {
            None
        };
        let _transition = coordinator
            .transition(&context.session_id)
            .await
            .map_err(|error| Failure::Defect(error.to_string()))?;
        let asker = self.asker(&context.session_id);
        futures_util::select_biased! {
            () = context.cancellation.cancelled().fuse() => Err(Failure::Cancelled),
            result = self.service.call_registered_tool(&self.server, &self.tool, &self.definition, args, asker, current).fuse() =>
                result.map_err(|error| match error { ClientError::Cancelled => Failure::Cancelled, _ => Failure::message(failure_text(&error)) }),
        }
    }

    async fn run(&self, input: JsonValue, context: Context) -> Result<ToolOutput, Failure> {
        let ticket = self.service.begin_app_call(&context);
        self.authorize(&context).await?;
        let (args, background) = arguments(&input)?;
        let reservation = self.reserve(&context, &args).await?;
        if let Some(hosted) = &self.background {
            return self
                .hosted(hosted, args, background, reservation, &context, ticket)
                .await;
        }
        let release = || {
            if let Some(reservation) = &reservation {
                reservation.release();
            }
        };
        let asker = self.asker(&context.session_id);
        let result = futures_util::select_biased! {
            () = context.cancellation.cancelled().fuse() => {
                release();
                return Err(Failure::Cancelled);
            },
            result = self.service.call_tool_for_app(&self.server, &self.tool, Value::Object(args), ticket.is_some(), asker).fuse() => result,
        };
        release();
        match result {
            Ok(result) => self.inline(result, &context, ticket).await,
            Err(ClientError::Cancelled) => Err(Failure::Cancelled),
            Err(error) => Err(Failure::message(failure_text(&error))),
        }
    }

    async fn hosted(
        &self,
        hosted: &Background,
        args: Map<String, Value>,
        requested: bool,
        reservation: Option<Reservation>,
        context: &Context,
        ticket: Option<AppTicket>,
    ) -> Result<ToolOutput, Failure> {
        let id = context.invocation_id().to_utf8().unwrap_or_default();
        let slot = Arc::new(Mutex::new(None::<CallResult>));
        let title = if args.is_empty() {
            self.tool.clone()
        } else {
            format!(
                "{} ({})",
                self.tool,
                args.keys()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let mut metadata = Map::new();
        metadata.insert(
            "sessionID".into(),
            Value::String(
                context
                    .session_id
                    .as_lossless()
                    .to_utf8()
                    .unwrap_or_default(),
            ),
        );
        let run = {
            let observe_app = !requested && ticket.is_some();
            let (service, server, tool, slot) = (
                self.service.clone(),
                self.server.clone(),
                self.tool.clone(),
                slot.clone(),
            );
            let asker = self.asker(&context.session_id);
            Box::pin(async move {
                let _held = reservation;
                let result = service
                    .call_tool_for_app(&server, &tool, Value::Object(args), observe_app, asker)
                    .await;
                let outcome = match &result {
                    Ok((result, _)) => Ok(texts(result)),
                    Err(error) => Err(failure_text(error)),
                };
                *slot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(result);
                outcome
            })
        };
        hosted
            .jobs
            .start(StartInput {
                id: Some(id.clone()),
                kind: self.action.clone(),
                title: Some(title),
                metadata: Some(metadata),
                run,
            })
            .map_err(|_| Failure::message(format!("Unable to execute {}", self.action)))?;
        if requested {
            hosted.jobs.background(&id);
            return Ok(self.moved(hosted, context, id));
        }
        let blocked = futures_util::select_biased! {
            () = context.cancellation.cancelled().fuse() => None,
            blocked = hosted.jobs.block_owned(BlockInput {
                id: id.clone(),
                session_id: context.session_id.clone(),
                background_after: None,
            }).fuse() => Some(blocked),
        };
        let Some(blocked) = blocked else {
            hosted.jobs.cancel(&id).await;
            return Err(Failure::Cancelled);
        };
        let taken = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        match blocked {
            Some(BlockResult::Backgrounded { .. }) => Ok(self.moved(hosted, context, id)),
            Some(BlockResult::Finished(info)) => match (info.status, taken) {
                (Status::Error, Some(Err(ClientError::Cancelled))) => Err(Failure::Cancelled),
                (Status::Error, _) => Err(Failure::message(
                    info.error.unwrap_or_else(|| "MCP tool failed".into()),
                )),
                (Status::Cancelled, _) => Err(Failure::message("MCP tool cancelled")),
                (Status::Completed, Some(Ok(result))) => self.inline(result, context, ticket).await,
                _ => Err(Failure::message("MCP tool completed without a result")),
            },
            None => Err(Failure::message("MCP tool completed without a result")),
        }
    }

    async fn inline(
        &self,
        (result, app): (ToolResult, Option<AppCall>),
        context: &Context,
        ticket: Option<AppTicket>,
    ) -> Result<ToolOutput, Failure> {
        let output = output(result)?;
        if context.cancellation.is_cancelled() {
            return Err(Failure::Cancelled);
        }
        if let (Some(ticket), Some(app)) = (ticket, app) {
            self.service.publish_app_call(context, ticket, app).await;
        }
        Ok(output)
    }

    fn moved(&self, hosted: &Background, context: &Context, id: String) -> ToolOutput {
        let (jobs, notifier) = (hosted.jobs.clone(), hosted.notifier.clone());
        let (session_id, description, action) = (
            context.session_id.clone(),
            self.tool.clone(),
            self.action.clone(),
        );
        crate::exec::spawn(async move {
            let Some(info) = jobs.wait(&id, None).await.info else {
                return;
            };
            let (state, text) = match info.status {
                Status::Completed => ("completed", info.output.unwrap_or_default()),
                Status::Error => (
                    "error",
                    info.error.unwrap_or_else(|| "MCP tool failed".into()),
                ),
                Status::Cancelled => ("cancelled", "MCP tool cancelled".into()),
                Status::Running => return,
            };
            notifier(Notification {
                session_id,
                job_id: id.clone(),
                description,
                state,
                text: format!(
                    "<mcp id=\"{id}\" state=\"{state}\" tool=\"{action}\">\n{text}\n</mcp>"
                ),
            })
            .await;
        })
        .detach();
        ToolOutput {
            structured: JsonValue::Null,
            content: vec![ToolContent::Text(ToolTextContent {
                text: "The MCP tool was moved to the background.".into(),
            })],
        }
    }

    fn unable(&self, error: Failure) -> Failure {
        match error {
            Failure::Tool { .. } => Failure::message(format!("Unable to execute {}", self.action)),
            other => other,
        }
    }
}

struct Open {
    forms: Forms,
    id: form::Id,
}

impl Drop for Open {
    fn drop(&mut self) {
        let (forms, id) = (self.forms.clone(), self.id.clone());
        crate::exec::spawn_blocking(move || forms.cancel(&id)).detach();
    }
}

async fn ask(forms: Forms, session: &session::Id, server: &str, params: &Value) -> Value {
    let Some(form) = elicitation(session, server, params) else {
        return json!({"action":"decline"});
    };
    let id = form.id.clone();
    let creating = forms.clone();
    let opened = crate::exec::spawn_blocking(move || {
        let id = form.id.clone();
        creating.ask(form).map(|wait| {
            let open = Open {
                forms: creating.clone(),
                id,
            };
            (open, wait)
        })
    });
    let Ok(Ok((_open, wait))) = opened.await else {
        return json!({"action":"cancel"});
    };
    match wait.await {
        Ok(form::State::Answered(answer)) => {
            let content = stringify_json(&JsonValue::Object(answer.0));
            serde_json::from_str::<Value>(&content).map_or_else(
                |_| json!({"action":"cancel"}),
                |content| json!({"action":"accept","content":content}),
            )
        }
        Ok(form::State::Cancelled) if forms.failure(&id).is_none() => json!({"action":"decline"}),
        _ => json!({"action":"cancel"}),
    }
}

fn elicitation(session: &session::Id, server: &str, params: &Value) -> Option<form::Info> {
    let message = params["message"].as_str().unwrap_or_default();
    let (title, fields) = if params["mode"] == "url" {
        let url = params["url"]
            .as_str()
            .filter(|url| url.starts_with("https://") || url.starts_with("http://"))?;
        (
            format!("{server} asks you to open a link"),
            vec![json!({"key":"link","type":"external","url":url,"title":message})],
        )
    } else {
        let schema = &params["requestedSchema"];
        let required = schema["required"].as_array();
        let fields = schema["properties"]
            .as_object()?
            .iter()
            .map(|(key, property)| {
                elicitation_field(
                    key,
                    property,
                    required.is_some_and(|names| names.iter().any(|name| name == key)),
                )
            })
            .collect::<Option<Vec<_>>>()?;
        (format!("{server}: {message}"), fields)
    };
    let form = json!({
        "id": crate::platform::identifier("frm_").ok()?,
        "sessionID": session.as_lossless().to_utf8().ok()?,
        "title": title,
        "metadata": {"kind":"mcp","server":server},
        "fields": fields,
    });
    form::Info::decode(&parse_json(&form.to_string()).ok()?).ok()
}

fn elicitation_field(key: &str, property: &Value, required: bool) -> Option<Value> {
    let title = property["title"].as_str().unwrap_or(key);
    let description = property["description"].as_str();
    let secret = [Some(key), Some(title), description]
        .into_iter()
        .flatten()
        .any(|text| {
            let text = text.to_ascii_lowercase();
            [
                "password",
                "passphrase",
                "secret",
                "token",
                "api key",
                "api_key",
                "apikey",
            ]
            .iter()
            .any(|word| text.contains(word))
        });
    if secret {
        return None;
    }
    if [
        "const",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "multipleOf",
    ]
    .iter()
    .any(|name| !property[name].is_null())
    {
        return None;
    }
    let choices = |schema: &Value| match schema["enum"].as_array() {
        Some(values) => values
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let value = value.as_str()?;
                let label = schema["enumNames"][index].as_str().unwrap_or(value);
                Some(json!({"value":value,"label":label}))
            })
            .collect::<Option<Vec<_>>>(),
        None => schema["oneOf"]
            .as_array()
            .or_else(|| schema["anyOf"].as_array())?
            .iter()
            .map(|option| {
                let value = option["const"].as_str()?;
                let label = option["title"].as_str().unwrap_or(value);
                Some(json!({"value":value,"label":label}))
            })
            .collect::<Option<Vec<_>>>(),
    };
    let carry = |field: &mut Value, names: &[&str]| {
        for name in names {
            if !property[name].is_null() {
                field[*name] = property[name].clone();
            }
        }
    };
    let mut field = json!({"key":key,"title":title,"required":required});
    if let Some(description) = description {
        field["description"] = json!(description);
    }
    match property["type"].as_str()? {
        "string" => {
            field["type"] = json!("string");
            if ["enum", "oneOf", "anyOf"]
                .iter()
                .any(|name| !property[name].is_null())
            {
                field["options"] = json!(choices(property)?);
                field["custom"] = json!(false);
            }
            carry(
                &mut field,
                &["format", "default", "minLength", "maxLength", "pattern"],
            );
        }
        kind @ ("number" | "integer" | "boolean") => {
            if !property["enum"].is_null() {
                return None;
            }
            field["type"] = json!(kind);
            if kind == "boolean" {
                carry(&mut field, &["default"]);
            } else {
                carry(&mut field, &["minimum", "maximum", "default"]);
            }
        }
        "array" => {
            field["type"] = json!("multiselect");
            field["options"] = json!(choices(&property["items"])?);
            field["custom"] = json!(false);
            carry(&mut field, &["minItems", "maxItems", "default"]);
        }
        _ => return None,
    }
    Some(field)
}

fn arguments(input: &JsonValue) -> Result<(Map<String, Value>, bool), Failure> {
    let invalid = || Failure::message("Invalid tool input: Expected object");
    let value = match input {
        JsonValue::Null => Value::Object(Map::new()),
        JsonValue::Object(_) => serde_json::from_str(&ycoding_schema::stringify_json(input))
            .map_err(|_| Failure::message("Invalid tool input"))?,
        _ => return Err(invalid()),
    };
    let Value::Object(mut args) = value else {
        return Err(invalid());
    };
    let background = args.remove("background") == Some(Value::Bool(true));
    Ok((args, background))
}

fn failure_text(error: &ClientError) -> String {
    match error {
        ClientError::NotFound(server) => format!("MCP server \"{server}\" is not available"),
        other => other.to_string(),
    }
}

fn texts(result: &ToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|part| match part {
            Content::Text(text) => Some(text.as_str()),
            Content::Media { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn output(result: ToolResult) -> Result<ToolOutput, Failure> {
    let text = texts(&result);
    if result.is_error {
        return Err(Failure::message(if text.trim().is_empty() {
            "MCP tool returned an error".into()
        } else {
            text.trim().to_owned()
        }));
    }
    let structured = match result.structured.filter(|value| !value.is_null()) {
        Some(value) => parse_json(&value.to_string())
            .map_err(|_| Failure::Defect("Invalid MCP structured content".into()))?,
        None if text.is_empty() => JsonValue::Null,
        None => JsonValue::String(LosslessString::from(text)),
    };
    Ok(ToolOutput {
        structured,
        content: result
            .content
            .into_iter()
            .map(|part| match part {
                Content::Text(text) => ToolContent::Text(ToolTextContent { text: text.into() }),
                Content::Media { data, mime_type } => ToolContent::File(ToolFileContent {
                    uri: format!("data:{mime_type};base64,{data}").into(),
                    mime: mime_type.into(),
                    name: None,
                }),
            })
            .collect(),
    })
}
