use super::{CatalogSnapshot, ConnectorToolSpec, Error, Service, catalog::PluginSummary};
use crate::{
    exec::TaskHandle,
    resources::mcp::client::{Content, ToolResult},
    tools::{
        context::{Context, policy::LeafPolicy},
        registry::{
            ExternalSupport, Failure, Options, Registration, RegistrationError, Registry, Tool,
            ToolFuture,
        },
    },
};
use futures_channel::mpsc;
use futures_util::StreamExt;
use maitake_sync::Mutex as AsyncMutex;
use see::sync as watch;
use serde_json::{Map, Value, json};
use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use ycoding_ai::llm::{ToolDefinition, ToolOutput};
use ycoding_schema::{
    JsonObject, JsonValue, LosslessString,
    llm::{ToolContent, ToolFileContent, ToolTextContent},
    parse_json,
};

#[derive(Debug)]
pub enum WatchError {
    Registration(RegistrationError),
}

const FIRST_RETRY: Duration = Duration::from_secs(5);
const LAST_RETRY: Duration = Duration::from_secs(300);
const PLUGIN_PAGE: u32 = 20;
const FIRST_LIST_WAIT: Duration = Duration::from_secs(3);

#[derive(Default)]
pub struct FirstWait(OnceLock<Instant>);

impl FirstWait {
    pub const fn new() -> Self {
        Self(OnceLock::new())
    }
}

#[derive(Clone)]
pub struct Listing {
    known: watch::Receiver<Option<bool>>,
    complete: watch::Receiver<bool>,
}

impl Listing {
    pub async fn wait(&self, first: &FirstWait) {
        let deadline = *first.0.get_or_init(|| Instant::now() + FIRST_LIST_WAIT);
        if Instant::now() >= deadline {
            return;
        }
        let _ = crate::exec::timeout_at(deadline, async {
            let mut known = self.known.clone();
            if known
                .wait_for(Option::is_some)
                .await
                .is_ok_and(|known| *known == Some(false))
            {
                let mut complete = self.complete.clone();
                let _ = complete.wait_for(|complete| *complete).await;
            }
        })
        .await;
    }
}

pub struct ChatGptTools {
    task: TaskHandle<Result<(), WatchError>>,
    readiness: watch::Receiver<bool>,
    known: watch::Receiver<Option<bool>>,
    service: Arc<Service>,
    reconciler: Arc<Reconciler>,
}

struct Reconciler {
    service: Arc<Service>,
    registry: Arc<Registry>,
    policy: Arc<LeafPolicy>,
    registration: AsyncMutex<Option<Registration>>,
}

impl ChatGptTools {
    pub fn start(service: Arc<Service>, registry: Arc<Registry>, policy: Arc<LeafPolicy>) -> Self {
        let enabled = service.enabled();
        let (ready, readiness) = watch::channel(!enabled);
        let (found, known) = watch::channel((!enabled).then_some(true));
        let reconciler = Arc::new(Reconciler {
            service: service.clone(),
            registry,
            policy,
            registration: AsyncMutex::new(None),
        });
        reconciler.registry.set_connectors_pending(enabled);
        let runner = reconciler.clone();
        let task = crate::exec::spawn(async move {
            if enabled {
                let listed = match runner.service.known().await {
                    Some((snapshot, listed)) => {
                        runner
                            .install(&snapshot)
                            .await
                            .map_err(WatchError::Registration)?;
                        runner.registry.set_connectors_pending(!listed);
                        listed
                    }
                    None => false,
                };
                let _ = found.send_replace(Some(listed));
            }
            let mut delay = FIRST_RETRY;
            loop {
                let outcome = runner.reconcile().await;
                runner.registry.set_connectors_pending(false);
                let _ = ready.send_replace(true);
                if !outcome? {
                    return Ok(());
                }
                crate::exec::sleep(delay).await;
                delay = (delay * 2).min(LAST_RETRY);
            }
        });
        Self {
            task,
            readiness,
            known,
            service,
            reconciler,
        }
    }

    pub fn readiness(&self) -> watch::Receiver<bool> {
        self.readiness.clone()
    }

    pub fn listing(&self) -> Listing {
        Listing {
            known: self.known.clone(),
            complete: self.readiness.clone(),
        }
    }

    pub async fn refresh(&self) -> Result<CatalogSnapshot, Error> {
        let snapshot = self.service.refresh().await?;
        self.reconciler
            .install(&snapshot)
            .await
            .map_err(|error| Error::Mcp(error.message))?;
        Ok(snapshot)
    }

    pub async fn stop(mut self) -> Result<(), WatchError> {
        self.task.abort();
        let outcome = match (&mut self.task).await {
            Ok(result) => result,
            Err(error) if error.is_cancelled() => Ok(()),
            Err(_) => Ok(()),
        };
        self.service.close().await;
        outcome
    }
}

impl Drop for ChatGptTools {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Reconciler {
    async fn reconcile(self: &Arc<Self>) -> Result<bool, WatchError> {
        let (progress, mut partial) = mpsc::unbounded();
        let service = self.service.clone();
        let loading = async move { service.reload(Some(&progress)).await };
        let installing = async {
            while let Some(snapshot) = partial.next().await {
                self.install(&snapshot).await?;
            }
            Ok::<_, RegistrationError>(())
        };
        let (loaded, installed) = futures_util::future::join(loading, installing).await;
        installed.map_err(WatchError::Registration)?;
        let snapshot = match loaded {
            Ok(snapshot) => snapshot,
            Err(Error::Disabled) => CatalogSnapshot::default(),
            Err(error) => {
                tracing::warn!(reason = %error, "ChatGPT connector refresh failed");
                return Ok(true);
            }
        };
        self.install(&snapshot)
            .await
            .map_err(WatchError::Registration)?;
        Ok(snapshot.failures.iter().any(|failure| failure.retry))
    }

    async fn install(
        self: &Arc<Self>,
        snapshot: &CatalogSnapshot,
    ) -> Result<(), RegistrationError> {
        let mut entries: Vec<(String, Arc<dyn Tool>)> = Vec::new();
        let enabled = snapshot.credential_id.is_some();

        if enabled {
            let credential_id = snapshot.credential_id.clone().unwrap_or_default();
            let account_generation = snapshot.account_generation.unwrap_or_default();

            for spec in &snapshot.tools {
                entries.push((
                    spec.registry_name.clone(),
                    Arc::new(ConnectorTool {
                        service: self.service.clone(),
                        policy: self.policy.clone(),
                        spec: spec.clone(),
                        credential_id: credential_id.clone(),
                        account_generation,
                    }),
                ));
            }

            for kind in [
                PluginCatalogOp::List,
                PluginCatalogOp::Search,
                PluginCatalogOp::Get,
                PluginCatalogOp::Refresh,
            ] {
                entries.push((
                    kind.action().to_owned(),
                    Arc::new(PluginCatalogTool {
                        reconciler: self.clone(),
                        op: kind,
                        code_path: LosslessString::from(kind.code_path()),
                    }),
                ));
            }
        }

        let mut guard = self.registration.lock().await;
        if entries.is_empty() {
            *guard = None;
            return Ok(());
        }
        let next = self.registry.register_batch(vec![(
            entries,
            Options {
                namespace: Some("chatgpt".into()),
                codemode: true,
            },
        )])?;
        *guard = Some(next);
        Ok(())
    }
}

struct ConnectorTool {
    service: Arc<Service>,
    policy: Arc<LeafPolicy>,
    spec: ConnectorToolSpec,
    credential_id: LosslessString,
    account_generation: i64,
}

impl Tool for ConnectorTool {
    fn external_support(&self) -> ExternalSupport {
        ExternalSupport::Session
    }

    fn code_path(&self) -> Option<&LosslessString> {
        Some(&self.spec.code_path)
    }

    fn permission(&self) -> Option<&str> {
        Some(&self.spec.permission_action)
    }

    fn connector(&self) -> Option<(&str, &str)> {
        Some((&self.spec.connector_slug, &self.spec.connector_name))
    }

    fn definition(&self, name: &str) -> ToolDefinition {
        let input_schema = normalize_input_schema(&self.spec.input_schema);
        let output_schema = self
            .spec
            .output_schema
            .as_ref()
            .and_then(|schema| parse_json(&schema.to_string()).ok());
        ToolDefinition {
            name: name.into(),
            description: self.spec.description.clone().into(),
            input_schema,
            output_schema,
            cache: None,
            metadata: None,
            native: None,
        }
    }

    fn settle(&self, input: JsonValue, context: Context) -> ToolFuture<'_> {
        Box::pin(async move {
            let args = decode_arguments(&input)?;
            let mut perm_meta = JsonObject::new();
            perm_meta.insert(
                "connectorID".into(),
                JsonValue::String(self.spec.connector_id.as_str().into()),
            );
            perm_meta.insert(
                "connectorName".into(),
                JsonValue::String(self.spec.connector_name.as_str().into()),
            );
            if let Some(plugin_id) = &self.spec.plugin_id {
                perm_meta.insert(
                    "pluginID".into(),
                    JsonValue::String(plugin_id.as_str().into()),
                );
            }

            self.policy
                .assert(
                    &context,
                    &self.spec.permission_action,
                    vec![self.spec.connector_id.as_str().into()],
                    vec!["*".into()],
                    Some(perm_meta),
                )
                .await?;

            let arg_keys = args
                .keys()
                .map(|key| JsonValue::String(key.as_str().into()))
                .collect();
            let mut guardrail_meta = JsonObject::new();
            guardrail_meta.insert("arguments".into(), JsonValue::Array(arg_keys));
            let _reservation = self
                .policy
                .reserve(
                    &context,
                    "mcp_execute",
                    vec![
                        format!(
                            "chatgpt/{}/{}",
                            self.spec.connector_id, self.spec.raw_tool_name
                        )
                        .into(),
                    ],
                    Some(guardrail_meta),
                )
                .await?;

            if context.cancellation.is_cancelled() {
                return Err(Failure::Cancelled);
            }

            let result = self
                .service
                .call_tool(
                    &self.spec,
                    &self.credential_id,
                    self.account_generation,
                    Value::Object(args),
                    None,
                )
                .await
                .map_err(|error| Failure::message(error.to_string()))?;

            if context.cancellation.is_cancelled() {
                return Err(Failure::Cancelled);
            }
            tool_result_to_output(result)
        })
    }
}

#[derive(Clone, Copy)]
enum PluginCatalogOp {
    List,
    Search,
    Get,
    Refresh,
}

impl PluginCatalogOp {
    fn action(self) -> &'static str {
        match self {
            Self::List => "chatgpt_plugins_list",
            Self::Search => "chatgpt_plugins_search",
            Self::Get => "chatgpt_plugins_get",
            Self::Refresh => "chatgpt_plugins_refresh",
        }
    }

    fn code_path(self) -> &'static str {
        match self {
            Self::List => "chatgpt.plugins.list",
            Self::Search => "chatgpt.plugins.search",
            Self::Get => "chatgpt.plugins.get",
            Self::Refresh => "chatgpt.plugins.refresh",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::List => {
                "ChatGPT Plugins: List installed ChatGPT plugins or browse the remote plugin catalog."
            }
            Self::Search => "ChatGPT Plugins: Search the ChatGPT plugin catalog by keyword.",
            Self::Get => {
                "ChatGPT Plugins: Fetch detailed metadata, contributed app IDs, MCP servers, and skills for a ChatGPT plugin."
            }
            Self::Refresh => {
                "ChatGPT Plugins: Refresh ChatGPT connectors and installed plugin tools in the live tool catalog."
            }
        }
    }

    fn input_schema(self) -> JsonValue {
        let raw = match self {
            Self::List => {
                r#"{"type":"object","properties":{"installedOnly":{"type":"boolean"},"scope":{"type":"string","enum":["GLOBAL","USER","WORKSPACE"]},"limit":{"type":"integer","minimum":1,"maximum":100},"pageToken":{"type":"string"}},"additionalProperties":false}"#
            }
            Self::Search => {
                r#"{"type":"object","properties":{"query":{"type":"string","minLength":1},"limit":{"type":"integer","minimum":1,"maximum":100}},"required":["query"],"additionalProperties":false}"#
            }
            Self::Get => {
                r#"{"type":"object","properties":{"pluginID":{"type":"string","minLength":1}},"required":["pluginID"],"additionalProperties":false}"#
            }
            Self::Refresh => r#"{"type":"object","properties":{},"additionalProperties":false}"#,
        };
        parse_json(raw).unwrap_or(JsonValue::Null)
    }
}

struct PluginCatalogTool {
    reconciler: Arc<Reconciler>,
    op: PluginCatalogOp,
    code_path: LosslessString,
}

impl Tool for PluginCatalogTool {
    fn external_support(&self) -> ExternalSupport {
        ExternalSupport::Session
    }

    fn code_path(&self) -> Option<&LosslessString> {
        Some(&self.code_path)
    }

    fn permission(&self) -> Option<&str> {
        Some(self.op.action())
    }

    fn definition(&self, name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.into(),
            description: self.op.description().into(),
            input_schema: self.op.input_schema(),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        }
    }

    fn settle(&self, input: JsonValue, context: Context) -> ToolFuture<'_> {
        Box::pin(async move {
            let args = decode_arguments(&input)?;
            self.reconciler
                .policy
                .assert(
                    &context,
                    self.op.action(),
                    vec!["chatgpt_plugins".into()],
                    vec!["*".into()],
                    Some(JsonObject::new()),
                )
                .await?;
            let _reservation = self
                .reconciler
                .policy
                .reserve(
                    &context,
                    "mcp_execute",
                    vec![format!("chatgpt/{}", self.op.action()).into()],
                    None,
                )
                .await?;

            let service = &self.reconciler.service;
            let payload: Value = match self.op {
                PluginCatalogOp::List => {
                    let account = service
                        .resolve_account()
                        .await
                        .map_err(|error| Failure::message(error.to_string()))?;
                    let installed_only = args
                        .get("installedOnly")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    if installed_only {
                        let plugins = service
                            .backend()
                            .list_installed_plugins(&account)
                            .await
                            .map_err(|error| Failure::message(error.to_string()))?;
                        let failures = service.current_snapshot().await.failures;
                        json!({ "plugins": plugins, "failures": failures })
                    } else {
                        let scope = args.get("scope").and_then(Value::as_str).or(Some("GLOBAL"));
                        let limit = args
                            .get("limit")
                            .and_then(Value::as_u64)
                            .map_or(PLUGIN_PAGE, |value| value as u32);
                        let page_token = args.get("pageToken").and_then(Value::as_str);
                        let response = service
                            .backend()
                            .list_plugins(&account, scope, Some(limit), page_token)
                            .await
                            .map_err(|error| Failure::message(error.to_string()))?;
                        serde_json::to_value(response)
                            .map_err(|_| Failure::Defect("Failed to encode plugin list".into()))?
                    }
                }
                PluginCatalogOp::Search => {
                    let query = args
                        .get("query")
                        .and_then(Value::as_str)
                        .filter(|value| !value.trim().is_empty())
                        .ok_or_else(|| {
                            Failure::message("Invalid tool input: Expected non-empty query")
                        })?;
                    let limit = args
                        .get("limit")
                        .and_then(Value::as_u64)
                        .map_or(PLUGIN_PAGE, |value| value as u32);
                    let account = service
                        .resolve_account()
                        .await
                        .map_err(|error| Failure::message(error.to_string()))?;
                    let response = service
                        .backend()
                        .search_plugins(&account, query, Some(limit))
                        .await
                        .map_err(|error| Failure::message(error.to_string()))?;
                    serde_json::to_value(response)
                        .map_err(|_| Failure::Defect("Failed to encode plugin search".into()))?
                }
                PluginCatalogOp::Get => {
                    let plugin_id = args
                        .get("pluginID")
                        .and_then(Value::as_str)
                        .filter(|value| !value.trim().is_empty())
                        .ok_or_else(|| {
                            Failure::message("Invalid tool input: Expected non-empty pluginID")
                        })?;
                    let account = service
                        .resolve_account()
                        .await
                        .map_err(|error| Failure::message(error.to_string()))?;
                    let plugin = service
                        .backend()
                        .get_plugin(&account, plugin_id)
                        .await
                        .map_err(|error| Failure::message(error.to_string()))?;
                    serde_json::to_value(plugin)
                        .map_err(|_| Failure::Defect("Failed to encode plugin detail".into()))?
                }
                PluginCatalogOp::Refresh => {
                    let snapshot = service
                        .refresh()
                        .await
                        .map_err(|error| Failure::message(error.to_string()))?;
                    self.reconciler
                        .install(&snapshot)
                        .await
                        .map_err(|error| Failure::message(error.message))?;
                    let tools: Vec<Value> = snapshot
                        .tools
                        .iter()
                        .map(|spec| {
                            json!({
                                "path": format!("tools.{}", spec.code_path.as_str().unwrap_or_default()),
                                "connectorID": spec.connector_id,
                                "connectorName": spec.connector_name,
                                "pluginID": spec.plugin_id,
                                "pluginName": spec.plugin_name,
                            })
                        })
                        .collect();
                    let plugins: Vec<&PluginSummary> = snapshot.plugins.iter().collect();
                    json!({
                        "toolCount": tools.len(),
                        "pluginCount": plugins.len(),
                        "tools": tools,
                        "plugins": plugins,
                        "failures": snapshot.failures,
                    })
                }
            };

            let encoded = payload.to_string();
            let structured = parse_json(&encoded)
                .map_err(|_| Failure::Defect("Invalid ChatGPT plugin JSON".into()))?;
            Ok(ToolOutput {
                structured,
                content: vec![ToolContent::Text(ToolTextContent {
                    text: encoded.into(),
                })],
            })
        })
    }
}

fn normalize_input_schema(raw: &Value) -> JsonValue {
    let mut schema = raw.as_object().cloned().unwrap_or_default();
    let properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    schema.insert("type".into(), Value::String("object".into()));
    schema.insert("properties".into(), Value::Object(properties));
    parse_json(&Value::Object(schema).to_string()).unwrap_or(JsonValue::Null)
}

fn decode_arguments(input: &JsonValue) -> Result<Map<String, Value>, Failure> {
    let value = match input {
        JsonValue::Null => Value::Object(Map::new()),
        JsonValue::Object(_) => serde_json::from_str(&ycoding_schema::stringify_json(input))
            .map_err(|_| Failure::message("Invalid tool input"))?,
        _ => return Err(Failure::message("Invalid tool input: Expected object")),
    };
    match value {
        Value::Object(args) => Ok(args),
        _ => Err(Failure::message("Invalid tool input: Expected object")),
    }
}

fn tool_result_to_output(result: ToolResult) -> Result<ToolOutput, Failure> {
    let text = result
        .content
        .iter()
        .filter_map(|part| match part {
            Content::Text(text) => Some(text.as_str()),
            Content::Media { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    if result.is_error {
        return Err(Failure::message(if text.trim().is_empty() {
            "ChatGPT connector tool returned an error".into()
        } else {
            text.trim().to_owned()
        }));
    }
    let structured = match result.structured.filter(|value| !value.is_null()) {
        Some(value) => parse_json(&value.to_string())
            .map_err(|_| Failure::Defect("Invalid ChatGPT connector structured content".into()))?,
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
