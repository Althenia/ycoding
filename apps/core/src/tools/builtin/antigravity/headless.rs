use super::{Error, HEADLESS_ROUTE_ID, environment, valid_slug};
use crate::{
    process::guardrails::Reservation,
    resources::{
        acp::{
            client::{LimitedRead, PipeReader, PipeWriter},
            current_user_prompt,
            process::Process,
        },
        downstream::{self, IsolatedWorkspace},
        provider_mcp::{Bridge, Proposal, Relay},
    },
    session::prompt_cache::sha256,
    tools::{
        code_mode::Cancellation,
        context::{Context, policy::LeafPolicy},
    },
};
use compio::process::Command;
use futures_util::{AsyncBufReadExt, AsyncWriteExt, FutureExt, future::FusedFuture, io::BufReader};
use maitake_sync::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use ycoding_ai::{
    llm,
    provider_error::{Failure, Reason, classify},
    route::{
        LanguageAttempt, LanguageFuture, LanguageParts, ProcessInput, Protocol, Route,
        StreamParser, Transport,
    },
};
use ycoding_schema::{JsonObject, JsonValue, LosslessString, model};

const HEADLESS_SETTINGS: &str = r#"{"modelProvider":"","useG1Credits":false,"agentMode":"","toolPermission":"request-review","permissions":{"allow":["mcp(ycoding/*)"],"ask":[],"deny":["read_file(*)","write_file(*)","command(*)","read_url(*)","execute_url(*)","download_url(*)","subagent(*)"]}}"#;
const HEADLESS_TEXT_ONLY_SETTINGS: &str = r#"{"modelProvider":"","useG1Credits":false,"agentMode":"","toolPermission":"request-review","permissions":{"allow":[],"ask":[],"deny":["read_file(*)","write_file(*)","command(*)","read_url(*)","execute_url(*)","download_url(*)","subagent(*)","mcp(*)"]}}"#;
const MAX_CONVERSATION_ID_BYTES: usize = 256;
const MAX_TOKEN_COUNT: u64 = (1 << 53) - 1;
const MAX_STDOUT_NOISE_LINES: usize = 64;
const MAX_STDOUT_NOISE_BYTES: usize = 64 * 1024;
const MAX_PARALLEL_TOOL_CALLS: usize = 64;
const PARALLEL_SETTLE_WINDOW: Duration = Duration::from_millis(10);
const GRACEFUL_EOF_TIMEOUT: Duration = Duration::from_millis(250);

#[derive(Clone)]
pub(crate) struct Host {
    executable: PathBuf,
    runtime: PathBuf,
    policy: LeafPolicy,
    store: crate::session::store::Service,
}

struct Bound {
    executable: PathBuf,
    runtime: PathBuf,
    link: Arc<()>,
    agent: ycoding_schema::agent::Id,
    selection: model::Ref,
    slug: String,
    cwd: Option<PathBuf>,
    conversation: Conversation,
}

#[derive(Default)]
pub(crate) struct Run(Option<Bound>);

impl Run {
    pub(crate) async fn cancel(&mut self) {
        if let Some(bound) = self.0.take() {
            bound.conversation.cancel().await;
        }
    }
}

#[derive(Clone, Default)]
struct Conversation {
    live: Arc<Mutex<Option<Live>>>,
    stopped: Cancellation,
}

impl Conversation {
    async fn cancel(&self) {
        self.stopped.cancel();
        if let Some(live) = self.live.lock().await.take() {
            live.cancel_graceful().await;
        }
    }
}

struct HeadlessEnvironment {
    _workspace: IsolatedWorkspace,
    work_dir: PathBuf,
    home_dir: PathBuf,
    linked_cli_dir: Option<PathBuf>,
}

impl HeadlessEnvironment {
    fn new(bridge: Option<(&Relay, &downstream::NameMap)>) -> std::io::Result<Self> {
        let workspace = IsolatedWorkspace::new("ycoding-antigravity-headless-")?;
        let work_dir = workspace.path().join("work");
        let home_dir = workspace.path().join("home");
        let gemini_dir = home_dir.join(".gemini");
        let config_dir = gemini_dir.join("config");
        create_private_dir(&work_dir)?;
        create_private_dir(&home_dir)?;
        create_private_dir(&gemini_dir)?;
        create_private_dir(&config_dir)?;
        write_private_file(&config_dir.join(".migrated"), b"")?;

        let mut linked_cli_dir = None;
        #[cfg(unix)]
        if let Some(real_home) = std::env::var_os("HOME") {
            let real_cli = PathBuf::from(real_home)
                .join(".gemini")
                .join("antigravity-cli");
            if real_cli.is_dir() {
                let link_path = gemini_dir.join("antigravity-cli");
                std::os::unix::fs::symlink(&real_cli, &link_path)?;
                linked_cli_dir = Some(link_path);
            }
        }

        let mcp_config = build_mcp_config(bridge);
        let serialized = serde_json::to_vec(&mcp_config).map_err(std::io::Error::other)?;
        write_private_file(&config_dir.join("mcp_config.json"), &serialized)?;

        Ok(Self {
            _workspace: workspace,
            work_dir,
            home_dir,
            linked_cli_dir,
        })
    }
}

impl Drop for HeadlessEnvironment {
    fn drop(&mut self) {
        if let Some(link) = self.linked_cli_dir.take() {
            let _ = std::fs::remove_file(link);
        }
    }
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn write_private_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(contents)
}

fn build_mcp_config(bridge: Option<(&Relay, &downstream::NameMap)>) -> Value {
    let Some((relay, name_map)) = bridge else {
        return json!({ "mcpServers": {} });
    };
    let mut env_map = serde_json::Map::new();
    for (key, value) in &relay.env {
        env_map.insert(key.clone(), Value::String(value.clone()));
    }
    let mut tools_map = serde_json::Map::new();
    for mcp_name in name_map.mcp_names() {
        tools_map.insert(mcp_name, json!({ "eager": true }));
    }
    json!({
        "mcpServers": {
            downstream::YCODING_MCP_SERVER_NAME: {
                "command": relay.command.to_string_lossy(),
                "args": relay.args,
                "env": env_map,
                "timeoutSeconds": -1,
                "tools": tools_map,
            }
        }
    })
}

struct HeadlessProcess {
    process: Process,
    stdin: Option<PipeWriter>,
    stdout: BufReader<LimitedRead<PipeReader>>,
    stdout_buf: Vec<u8>,
    _reservation: Reservation,
    _environment: HeadlessEnvironment,
}

impl HeadlessProcess {
    async fn shutdown_graceful(mut self) {
        drop(self.stdin.take());
        let mut drain = Vec::new();
        let _ = crate::exec::timeout(GRACEFUL_EOF_TIMEOUT, async {
            loop {
                drain.clear();
                match self.stdout.read_until(b'\n', &mut drain).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        })
        .await;
        drop(self.stdout);
        let _ = self.process.shutdown().await;
    }

    async fn shutdown_now(mut self) {
        drop(self.stdin.take());
        drop(self.stdout);
        let _ = self.process.shutdown().await;
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct CumulativeUsage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    thinking_tokens: Option<u64>,
}

impl CumulativeUsage {
    const EMPTY: Self = Self {
        input_tokens: Some(0),
        output_tokens: Some(0),
        cache_read_tokens: Some(0),
        cache_write_tokens: Some(0),
        thinking_tokens: Some(0),
    };
}

struct Live {
    process: HeadlessProcess,
    bridge: Option<Bridge>,
    name_map: downstream::NameMap,
    pending: downstream::PendingBatch,
    turn_in_flight: bool,
    conversation_id: Option<String>,
    executable: PathBuf,
    runtime: PathBuf,
    session_cwd: String,
    slug: String,
    text_only: bool,
    tools: Value,
    system: String,
    system_updates: Vec<String>,
    history: Vec<Value>,
    deferred_context: bool,
    cumulative_usage: CumulativeUsage,
    last_context: Option<(u64, u64)>,
    context_step: Option<u64>,
}

impl Live {
    async fn cancel_graceful(mut self) {
        let had_pending = !self.pending.is_empty();
        self.pending
            .cancel_all("Antigravity headless session closed");
        drop(self.bridge.take());
        if had_pending || self.turn_in_flight {
            self.process.shutdown_now().await;
        } else {
            self.process.shutdown_graceful().await;
        }
    }

    async fn cancel_now(mut self) {
        self.pending
            .cancel_all("Antigravity headless session closed");
        drop(self.bridge.take());
        self.process.shutdown_now().await;
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct PersistedConversation {
    conversation_id: String,
    cwd: String,
    system_digest: String,
    represented_messages: usize,
    #[serde(default)]
    represented_system_updates: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    history_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tools_digest: Option<String>,
    #[serde(default)]
    cumulative_usage: CumulativeUsage,
    #[serde(default)]
    text_only: bool,
    #[serde(default)]
    executable: String,
}

struct HeadlessProtocol;

impl Protocol for HeadlessProtocol {
    fn uses_mcp_tools(&self) -> bool {
        true
    }

    fn id(&self) -> &'static str {
        ycoding_ai::ai_sdk::Protocol.id()
    }

    fn lower(&self, request: &llm::Request) -> Result<JsonValue, ycoding_ai::Error> {
        let mut request = request.clone();
        let tool_choice_none = request.tool_choice == Some(llm::ToolChoice::None);
        if tool_choice_none {
            request.tools.clear();
        }
        let text_only = tool_choice_none || request.tools.is_empty();
        let base_sections: Vec<String> = request
            .system
            .iter()
            .map(|part| part.text.to_utf8().unwrap_or_default())
            .collect();
        let tool_names: Vec<&str> = request
            .tools
            .iter()
            .filter_map(|tool| tool.name.as_str())
            .collect();
        let composed = downstream::compose_antigravity_headless_system_prompt(
            &base_sections,
            &tool_names,
            tool_choice_none,
        );
        request.system = vec![llm::TextPart::from(LosslessString::from(composed))];
        let mut system_updates = Vec::new();
        let mut tool_payloads = JsonObject::new();
        for message in &request.messages {
            for part in &message.content {
                if let llm::Part::ToolResult(result) = part {
                    tool_payloads.insert(
                        result.id.clone(),
                        downstream::ToolResultPayload::from_llm_tool_result(result).encode_wire(),
                    );
                }
            }
        }
        request.messages.retain(|message| {
            if message.role != llm::Role::System {
                return true;
            }
            system_updates.extend(message.content.iter().filter_map(|part| match part {
                llm::Part::Text(part) => Some(JsonValue::String(part.text.clone())),
                _ => None,
            }));
            false
        });
        let mut body = ycoding_ai::ai_sdk::Protocol.lower(&request)?;
        let JsonValue::Object(fields) = &mut body else {
            return Err(ycoding_ai::Error::invalid(
                "Invalid Antigravity headless request body",
            ));
        };
        if let Some(JsonValue::Array(lowered_tools)) = fields.get_mut(&"tools".into()) {
            for (definition, lowered) in request.tools.iter().zip(lowered_tools.iter_mut()) {
                let JsonValue::Object(entry) = lowered else {
                    continue;
                };
                let sanitized_input = downstream::sanitize_input_schema(
                    &definition.input_schema,
                    downstream::ProviderKind::Antigravity,
                )
                .map_err(ycoding_ai::Error::invalid)?;
                let sanitized_input = ycoding_schema::parse_json(&sanitized_input.to_string())
                    .map_err(|_| {
                        ycoding_ai::Error::invalid("Invalid sanitized tool input schema")
                    })?;
                entry.insert("inputSchema".into(), sanitized_input);
                if let Some(output_schema) = &definition.output_schema
                    && let Some(sanitized_output) =
                        downstream::sanitize_output_schema(output_schema)
                {
                    let sanitized_output =
                        ycoding_schema::parse_json(&sanitized_output.to_string()).map_err(
                            |_| ycoding_ai::Error::invalid("Invalid sanitized tool output schema"),
                        )?;
                    entry.insert("outputSchema".into(), sanitized_output);
                }
                if let Some(metadata) = &definition.metadata {
                    entry.insert("metadata".into(), metadata.clone());
                }
            }
        }
        fields.insert(
            "headlessSystemUpdates".into(),
            JsonValue::Array(system_updates),
        );
        fields.insert(
            "headlessToolPayloads".into(),
            JsonValue::Object(tool_payloads),
        );
        fields.insert("headlessTextOnly".into(), JsonValue::Bool(text_only));
        Ok(body)
    }

    fn parser(&self, _: &llm::Request) -> Box<dyn StreamParser> {
        ycoding_ai::ai_sdk::downstream_parser()
    }

    fn terminal(&self, event: &JsonValue) -> bool {
        ycoding_ai::ai_sdk::Protocol.terminal(event)
    }
}

struct Attempt {
    executable: PathBuf,
    runtime: PathBuf,
    policy: LeafPolicy,
    store: crate::session::store::Service,
    slug: String,
    capacity: i64,
    cwd: Option<PathBuf>,
    context: Context,
    conversation: Conversation,
}

impl Host {
    pub(crate) fn new(
        executable: PathBuf,
        runtime: PathBuf,
        policy: LeafPolicy,
        store: crate::session::store::Service,
    ) -> Self {
        Self {
            executable,
            runtime,
            policy,
            store,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn model(
        &self,
        selection: &model::Ref,
        slug: &str,
        capacity: i64,
        link: &Arc<()>,
        cwd: Option<&Path>,
        context: &Context,
        run: &mut Run,
    ) -> Result<(llm::Model, i64), Error> {
        if !valid_slug(slug) {
            return Err(Error::InvalidSelection);
        }
        let id = selection
            .id
            .as_str()
            .filter(|value| valid_slug(value))
            .ok_or(Error::InvalidSelection)?;
        if capacity <= 0 {
            return Err(Error::AcpCapacity);
        }
        if !run.0.as_ref().is_some_and(|bound| {
            bound.executable == self.executable
                && bound.runtime == self.runtime
                && Arc::ptr_eq(&bound.link, link)
                && bound.agent == context.agent
                && &bound.selection == selection
                && bound.slug == slug
                && bound.cwd.as_deref() == cwd
        }) {
            run.cancel().await;
            run.0 = Some(Bound {
                executable: self.executable.clone(),
                runtime: self.runtime.clone(),
                link: link.clone(),
                agent: context.agent.clone(),
                selection: selection.clone(),
                slug: slug.to_owned(),
                cwd: cwd.map(Path::to_path_buf),
                conversation: Conversation::default(),
            });
        }
        let bound = run.0.as_ref().expect("bound Antigravity headless run");
        let mut route = Route::openai_chat();
        route.id = HEADLESS_ROUTE_ID.into();
        route.provider = ycoding_schema::provider::Id("antigravity".into());
        route.protocol = Arc::new(HeadlessProtocol);
        route.transport = Transport::Language(Arc::new(Attempt {
            executable: self.executable.clone(),
            runtime: self.runtime.clone(),
            policy: self.policy.clone(),
            store: self.store.clone(),
            slug: slug.to_owned(),
            capacity,
            cwd: cwd.map(Path::to_path_buf),
            context: context.clone(),
            conversation: bound.conversation.clone(),
        }));
        let mut model = route.model(id);
        model.defaults.context_limit = Some(capacity as f64);
        model.supports_temperature = false;
        Ok((model, capacity))
    }
}

impl LanguageAttempt for Attempt {
    fn attempt(&self, input: ProcessInput) -> LanguageFuture<'_> {
        Box::pin(async move {
            let (sender, receiver) = async_channel::bounded(32);
            let executable = self.executable.clone();
            let runtime = self.runtime.clone();
            let policy = self.policy.clone();
            let store = self.store.clone();
            let slug = self.slug.clone();
            let capacity = self.capacity;
            let cwd = self.cwd.clone();
            let context = self.context.clone();
            let conversation = self.conversation.clone();
            crate::exec::spawn(async move {
                let result = Box::pin(run(
                    executable,
                    runtime,
                    policy,
                    store,
                    slug,
                    capacity,
                    cwd,
                    context,
                    conversation,
                    input,
                    &sender,
                ))
                .await;
                if let Err(error) = result {
                    let _ = sender.send(Err(error)).await;
                }
            })
            .detach();
            Ok(LanguageParts::from(receiver))
        })
    }
}

enum SpawnFailure {
    Permission,
    Cancelled,
    Startup,
}

impl SpawnFailure {
    fn into_ai_error(self) -> ycoding_ai::Error {
        match self {
            Self::Permission => ycoding_ai::Error::output(Error::AcpPermission.to_string()),
            Self::Cancelled => ycoding_ai::Error::interrupted(),
            Self::Startup => {
                ycoding_ai::Error::output("Antigravity headless process could not start")
            }
        }
    }
}

enum TurnOutcome {
    Tools {
        calls: Vec<(String, Proposal)>,
        text_open: bool,
        reasoning_open: bool,
    },
    Finished {
        conversation_id: Option<String>,
        usage_frame: Option<Value>,
        cumulative_usage: CumulativeUsage,
        context: Option<(u64, u64)>,
        answered: bool,
    },
}

struct TurnFailure {
    error: ycoding_ai::Error,
    emitted_output: bool,
    prompt_delivered: bool,
    conversation_missing: bool,
}

enum Resume {
    Tool {
        results: Vec<(String, String, downstream::ToolResultPayload)>,
        deferred_context: bool,
    },
    Turn(String),
    Fresh,
}

#[allow(clippy::too_many_arguments)]
async fn run(
    executable: PathBuf,
    runtime: PathBuf,
    policy: LeafPolicy,
    store: crate::session::store::Service,
    slug: String,
    capacity: i64,
    bound_cwd: Option<PathBuf>,
    context: Context,
    conversation: Conversation,
    input: ProcessInput,
    sender: &async_channel::Sender<Result<JsonValue, ycoding_ai::Error>>,
) -> Result<(), ycoding_ai::Error> {
    let failed = |phase: &'static str| {
        ycoding_ai::Error::output(format!("Antigravity headless session failed: {phase}"))
    };
    if input
        .caller
        .as_ref()
        .is_some_and(|caller| caller.session_id != *context.session_id.as_lossless())
    {
        return Err(failed("Session binding did not match"));
    }
    let body: Value = serde_json::from_str(&ycoding_schema::stringify_json(&input.body))
        .map_err(|_| failed("invalid request body"))?;
    let prompt = body["prompt"]
        .as_array()
        .ok_or_else(|| failed("invalid prompt format"))?
        .clone();
    let tools = body["tools"]
        .as_array()
        .ok_or_else(|| failed("invalid tool list"))?
        .clone();
    let system = prompt
        .iter()
        .filter(|message| message["role"] == "system")
        .map(|message| {
            message["content"]
                .as_str()
                .ok_or_else(|| failed("invalid system instructions"))
        })
        .collect::<Result<Vec<_>, _>>()?
        .join("\n\n");
    let system_updates = body["headlessSystemUpdates"]
        .as_array()
        .ok_or_else(|| failed("invalid system instructions"))?
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| failed("invalid system instructions"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let tool_payloads = body.get("headlessToolPayloads").and_then(Value::as_object);
    let text_only = body["headlessTextOnly"].as_bool().unwrap_or(false) || tools.is_empty();
    let history = prompt
        .into_iter()
        .filter(|message| message["role"] != "system")
        .collect::<Vec<_>>();
    let session_cwd = session_cwd_key(bound_cwd.as_deref());

    let cancelled = async {
        futures_util::select! {
            _ = context.cancellation.cancelled().fuse() => {},
            _ = conversation.stopped.cancelled().fuse() => {},
            _ = sender.closed().fuse() => {},
        }
    };
    let mut cancelled = std::pin::pin!(cancelled.fuse());

    let mut slot = futures_util::select_biased! {
        _ = cancelled => return Err(ycoding_ai::Error::interrupted()),
        slot = conversation.live.lock().fuse() => slot,
    };

    let mut stream_started = false;
    let persisted_record = load_record(&store, &context.session_id);
    let mut had_pending = false;

    if let Some(mut previous) = slot.take() {
        had_pending = !previous.pending.is_empty();
        match classify_resume(
            &previous,
            &executable,
            &runtime,
            &session_cwd,
            &slug,
            text_only,
            &tools,
            tool_payloads,
            &system,
            &system_updates,
            &history,
            &input.current_user_inputs,
        ) {
            Err(error) => {
                previous.cancel_now().await;
                return Err(error);
            }
            Ok(Resume::Tool {
                results,
                deferred_context,
            }) => {
                if let Err(denied) =
                    ensure_reuse_not_denied(&policy, &context, &executable, &slug, text_only)
                {
                    previous.cancel_now().await;
                    return Err(denied.into_ai_error());
                }
                if let Err(reason) = previous
                    .pending
                    .deliver_matched(results, |mcp| previous.name_map.logical_from_mcp(mcp))
                {
                    previous.cancel_now().await;
                    return Err(failed(reason));
                }
                previous.deferred_context |= deferred_context;
                delete_record(&store, &context.session_id).await;
                ensure_stream_started(sender, &mut stream_started, &mut cancelled).await?;
                match Box::pin(pump_turn(
                    &mut previous,
                    &tools,
                    false,
                    true,
                    capacity,
                    sender,
                    &mut cancelled,
                ))
                .await
                {
                    Ok(outcome) => {
                        return Box::pin(settle_outcome(
                            &store,
                            &context,
                            &mut slot,
                            previous,
                            history,
                            system_updates,
                            &tools,
                            outcome,
                            sender,
                            &mut cancelled,
                        ))
                        .await;
                    }
                    Err(failure) => {
                        previous.cancel_now().await;
                        return Err(failure.error);
                    }
                }
            }
            Ok(Resume::Turn(followup)) => {
                if let Err(denied) =
                    ensure_reuse_not_denied(&policy, &context, &executable, &slug, text_only)
                {
                    previous.cancel_now().await;
                    return Err(denied.into_ai_error());
                }
                delete_record(&store, &context.session_id).await;
                ensure_stream_started(sender, &mut stream_started, &mut cancelled).await?;
                match Box::pin(send_and_pump_turn(
                    &mut previous,
                    &followup,
                    &tools,
                    false,
                    capacity,
                    sender,
                    &mut cancelled,
                ))
                .await
                {
                    Ok(outcome) => {
                        return Box::pin(settle_outcome(
                            &store,
                            &context,
                            &mut slot,
                            previous,
                            history,
                            system_updates,
                            &tools,
                            outcome,
                            sender,
                            &mut cancelled,
                        ))
                        .await;
                    }
                    Err(failure) => {
                        previous.cancel_now().await;
                        if !can_fallback_from_warm(&failure) {
                            return Err(failure.error);
                        }
                        tracing::debug!(
                            "Antigravity warm headless process failed before delivery; attempting resume"
                        );
                    }
                }
            }
            Ok(Resume::Fresh) => {
                previous.cancel_graceful().await;
            }
        }
    }

    if !had_pending
        && let Some((conversation_id, followup, baseline)) = persisted_resume_from_record(
            persisted_record,
            &executable,
            &session_cwd,
            text_only,
            &tools,
            &system,
            &system_updates,
            &history,
            &input.current_user_inputs,
        )
    {
        let (bridge, name_map) = open_bridge(&tools, &runtime, text_only)?;
        let spawned = Box::pin(spawn_process(
            &executable,
            &policy,
            &context,
            &slug,
            text_only,
            Some(&conversation_id),
            bridge.as_ref().map(|bridge| (bridge.relay(), &name_map)),
            &mut cancelled,
        ))
        .await;
        match spawned {
            Ok(process) => {
                delete_record(&store, &context.session_id).await;
                ensure_stream_started(sender, &mut stream_started, &mut cancelled).await?;
                let mut live = Live {
                    process,
                    bridge,
                    name_map,
                    pending: downstream::PendingBatch::default(),
                    turn_in_flight: false,
                    conversation_id: Some(conversation_id),
                    executable: executable.clone(),
                    runtime: runtime.clone(),
                    session_cwd: session_cwd.clone(),
                    slug: slug.clone(),
                    text_only,
                    tools: Value::Array(tools.clone()),
                    system: system.clone(),
                    system_updates: system_updates.clone(),
                    history: history.clone(),
                    deferred_context: false,
                    cumulative_usage: baseline,
                    last_context: None,
                    context_step: None,
                };
                match Box::pin(send_and_pump_turn(
                    &mut live,
                    &followup,
                    &tools,
                    true,
                    capacity,
                    sender,
                    &mut cancelled,
                ))
                .await
                {
                    Ok(outcome) => {
                        return Box::pin(settle_outcome(
                            &store,
                            &context,
                            &mut slot,
                            live,
                            history,
                            system_updates,
                            &tools,
                            outcome,
                            sender,
                            &mut cancelled,
                        ))
                        .await;
                    }
                    Err(failure) => {
                        live.cancel_now().await;
                        if !can_fallback_from_resume(&failure) {
                            return Err(failure.error);
                        }
                        tracing::info!(
                            "Antigravity headless --conversation resume failed; retrying fresh"
                        );
                    }
                }
            }
            Err(SpawnFailure::Startup) => {
                drop(bridge);
                delete_record(&store, &context.session_id).await;
                tracing::info!(
                    "Antigravity headless --conversation resume startup failed; retrying fresh"
                );
            }
            Err(other) => {
                drop(bridge);
                return Err(other.into_ai_error());
            }
        }
    }

    delete_record(&store, &context.session_id).await;
    let prompt_text = fresh_prompt(
        &system,
        &system_updates,
        &history,
        &input.current_user_inputs,
    )
    .ok_or_else(|| failed("invalid user message format"))?;
    let (bridge, name_map) = open_bridge(&tools, &runtime, text_only)?;
    let process = Box::pin(spawn_process(
        &executable,
        &policy,
        &context,
        &slug,
        text_only,
        None,
        bridge.as_ref().map(|bridge| (bridge.relay(), &name_map)),
        &mut cancelled,
    ))
    .await
    .map_err(SpawnFailure::into_ai_error)?;

    ensure_stream_started(sender, &mut stream_started, &mut cancelled).await?;
    let mut live = Live {
        process,
        bridge,
        name_map,
        pending: downstream::PendingBatch::default(),
        turn_in_flight: false,
        conversation_id: None,
        executable,
        runtime,
        session_cwd,
        slug,
        text_only,
        tools: Value::Array(tools.clone()),
        system,
        system_updates: system_updates.clone(),
        history: history.clone(),
        deferred_context: false,
        cumulative_usage: CumulativeUsage::EMPTY,
        last_context: None,
        context_step: None,
    };
    match Box::pin(send_and_pump_turn(
        &mut live,
        &prompt_text,
        &tools,
        false,
        capacity,
        sender,
        &mut cancelled,
    ))
    .await
    {
        Ok(outcome) => {
            Box::pin(settle_outcome(
                &store,
                &context,
                &mut slot,
                live,
                history,
                system_updates,
                &tools,
                outcome,
                sender,
                &mut cancelled,
            ))
            .await
        }
        Err(failure) => {
            live.cancel_now().await;
            Err(failure.error)
        }
    }
}

fn open_bridge(
    tools: &[Value],
    runtime: &Path,
    text_only: bool,
) -> Result<(Option<Bridge>, downstream::NameMap), ycoding_ai::Error> {
    if text_only || tools.is_empty() {
        return Ok((None, downstream::NameMap::default()));
    }
    let failed = |phase: &'static str| {
        ycoding_ai::Error::output(format!("Antigravity headless session failed: {phase}"))
    };
    if !runtime.is_absolute() || !runtime.is_file() {
        return Err(failed("MCP relay runtime is unavailable"));
    }
    let logical_names = tools
        .iter()
        .map(|tool| {
            tool["name"]
                .as_str()
                .ok_or_else(|| failed("missing tool name"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let name_map = downstream::NameMap::from_logical_names(
        downstream::ProviderKind::Antigravity,
        &logical_names,
    )
    .map_err(|_| failed("duplicate or invalid tool names"))?;
    let definitions = tools
        .iter()
        .map(|tool| {
            let logical_name = tool["name"]
                .as_str()
                .ok_or_else(|| failed("missing tool name"))?;
            let mcp_name = name_map
                .mcp_name(logical_name)
                .ok_or_else(|| failed("missing mapped tool name"))?;
            let description = tool["description"]
                .as_str()
                .ok_or_else(|| failed("missing tool description"))?;
            let schema = ycoding_schema::parse_json(&tool["inputSchema"].to_string())
                .map_err(|_| failed("invalid tool input schema"))?;
            let output_schema = match tool.get("outputSchema") {
                Some(value) if !value.is_null() => Some(
                    ycoding_schema::parse_json(&value.to_string())
                        .map_err(|_| failed("invalid tool output schema"))?,
                ),
                _ => None,
            };
            let metadata = match tool.get("metadata") {
                Some(value) if !value.is_null() => Some(
                    ycoding_schema::parse_json(&value.to_string())
                        .map_err(|_| failed("invalid tool metadata"))?,
                ),
                _ => None,
            };
            Ok((
                logical_name.to_owned(),
                llm::ToolDefinition {
                    name: mcp_name.into(),
                    description: description.into(),
                    input_schema: schema,
                    output_schema,
                    cache: None,
                    metadata,
                    native: None,
                },
            ))
        })
        .collect::<Result<Vec<_>, ycoding_ai::Error>>()?;
    let bridge = Bridge::open_for_antigravity_headless_with_names(&definitions, runtime)
        .map_err(|_| failed("could not start the MCP relay"))?;
    Ok((Some(bridge), name_map))
}

fn non_retryable_reason(reason: Reason) -> bool {
    matches!(
        reason,
        Reason::Interrupted
            | Reason::Authentication
            | Reason::QuotaExceeded
            | Reason::InvalidRequest
    )
}

fn can_fallback_from_warm(failure: &TurnFailure) -> bool {
    !failure.emitted_output
        && !failure.prompt_delivered
        && !non_retryable_reason(failure.error.reason)
}

fn can_fallback_from_resume(failure: &TurnFailure) -> bool {
    !failure.emitted_output
        && !non_retryable_reason(failure.error.reason)
        && (!failure.prompt_delivered || failure.conversation_missing)
}

fn ensure_reuse_not_denied(
    policy: &LeafPolicy,
    context: &Context,
    executable: &Path,
    slug: &str,
    text_only: bool,
) -> Result<(), SpawnFailure> {
    let args = build_args(slug, text_only, None);
    let resource: LosslessString = format!("{} {}", executable.display(), args.join(" ")).into();
    let permission = policy.permissions.evaluate_effective(
        &context.session_id,
        Some(&context.agent),
        &"shell".into(),
        &resource,
    );
    if !matches!(
        permission,
        Ok(crate::tools::policy::Effect::Allow | crate::tools::policy::Effect::Ask)
    ) {
        return Err(SpawnFailure::Permission);
    }
    let guardrail = policy
        .guardrails
        .evaluate(&crate::process::guardrails::Input {
            session_id: context.session_id.clone(),
            action: "shell".into(),
            resources: vec![resource],
            metadata: None,
            skip_review: true,
            holder: Some(context.invocation_id().clone()),
            source: Some(context.source.clone()),
        });
    if !matches!(
        guardrail,
        Ok(evaluation) if evaluation.effect != crate::tools::policy::Effect::Deny
    ) {
        return Err(SpawnFailure::Permission);
    }
    Ok(())
}

async fn ensure_stream_started<F: FusedFuture<Output = ()> + Unpin>(
    sender: &async_channel::Sender<Result<JsonValue, ycoding_ai::Error>>,
    stream_started: &mut bool,
    cancelled: &mut F,
) -> Result<(), ycoding_ai::Error> {
    if !*stream_started {
        emit(
            sender,
            json!({"type":"stream-start","warnings":[]}),
            cancelled,
        )
        .await?;
        *stream_started = true;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn settle_outcome<F: FusedFuture<Output = ()> + Unpin>(
    store: &crate::session::store::Service,
    context: &Context,
    slot: &mut Option<Live>,
    mut live: Live,
    history: Vec<Value>,
    system_updates: Vec<String>,
    tools: &[Value],
    outcome: TurnOutcome,
    sender: &async_channel::Sender<Result<JsonValue, ycoding_ai::Error>>,
    cancelled: &mut F,
) -> Result<(), ycoding_ai::Error> {
    match outcome {
        TurnOutcome::Tools {
            calls,
            mut text_open,
            mut reasoning_open,
        } => {
            let mut frames = Vec::with_capacity(calls.len());
            let mut batch = downstream::PendingBatch::default();
            for (id, proposal) in calls {
                let Some(logical_name) = live.name_map.logical_from_mcp(&proposal.name) else {
                    let _ = proposal
                        .reply
                        .send(downstream::ToolResultPayload::error("unknown bridged tool"));
                    batch.cancel_all("unknown bridged tool");
                    live.cancel_now().await;
                    return Err(ycoding_ai::Error::output(
                        "Antigravity headless session failed: unknown bridged tool",
                    ));
                };
                frames.push(json!({
                    "type": "tool-call",
                    "toolCallId": id,
                    "toolName": logical_name,
                    "input": proposal.arguments.to_string(),
                }));
                batch.push(id, proposal);
            }
            let context_sample = live.last_context;
            live.pending = batch;
            live.history = history;
            live.system_updates = system_updates;
            *slot = Some(live);
            let sent = async {
                close_blocks(sender, &mut text_open, &mut reasoning_open, cancelled).await?;
                for frame in frames {
                    emit(sender, frame, cancelled).await?;
                }
                emit_finish(sender, "tool-calls", None, context_sample, cancelled).await
            }
            .await;
            if let Err(error) = sent {
                if let Some(live) = slot.take() {
                    live.cancel_now().await;
                }
                return Err(error);
            }
            Ok(())
        }
        TurnOutcome::Finished {
            conversation_id,
            usage_frame,
            cumulative_usage,
            context: context_sample,
            answered,
        } => {
            if !answered {
                tracing::debug!("Antigravity headless turn completed without meaningful text");
            }
            live.turn_in_flight = false;
            live.conversation_id = conversation_id;
            live.cumulative_usage = cumulative_usage;
            live.history = history;
            live.system_updates = system_updates;
            if !live.deferred_context
                && let Some(conversation_id) = live
                    .conversation_id
                    .as_deref()
                    .filter(|id| valid_conversation_id(id))
            {
                let record = PersistedConversation {
                    conversation_id: conversation_id.to_owned(),
                    cwd: live.session_cwd.clone(),
                    system_digest: sha256(&live.system),
                    represented_messages: live.history.len(),
                    represented_system_updates: live.system_updates.len(),
                    history_digest: Some(history_digest(&live.history)),
                    tools_digest: Some(history_digest(tools)),
                    cumulative_usage: live.cumulative_usage,
                    text_only: live.text_only,
                    executable: live.executable.to_string_lossy().into_owned(),
                };
                save_record(store, &context.session_id, &record).await;
            }
            *slot = Some(live);
            let finished =
                emit_finish(sender, "stop", usage_frame, context_sample, cancelled).await;
            if finished.is_err()
                && let Some(live) = slot.take()
            {
                live.cancel_now().await;
            }
            finished
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn spawn_process<F: FusedFuture<Output = ()> + Unpin>(
    executable: &Path,
    policy: &LeafPolicy,
    context: &Context,
    slug: &str,
    text_only: bool,
    resume_conversation: Option<&str>,
    bridge: Option<(&Relay, &downstream::NameMap)>,
    mut cancelled: &mut F,
) -> Result<HeadlessProcess, SpawnFailure> {
    if !executable.is_absolute() || !executable.is_file() {
        return Err(SpawnFailure::Startup);
    }
    let args = build_args(slug, text_only, resume_conversation);
    let resources = vec![format!("{} {}", executable.display(), args.join(" ")).into()];
    futures_util::select_biased! {
        _ = cancelled => return Err(SpawnFailure::Cancelled),
        result = policy.assert(context, "shell", resources.clone(), resources.clone(), None).fuse() => {
            result.map_err(|_| SpawnFailure::Permission)?;
        }
    }
    let reservation = futures_util::select_biased! {
        _ = cancelled => return Err(SpawnFailure::Cancelled),
        result = policy.reserve(context, "shell", resources, None).fuse() => {
            result.map_err(|_| SpawnFailure::Permission)?
        }
    };
    let headless_env = HeadlessEnvironment::new(bridge).map_err(|_| SpawnFailure::Startup)?;
    let mut command = Command::new(executable);
    command
        .args(&args)
        .current_dir(&headless_env.work_dir)
        .env_clear()
        .envs(environment().filter(|(key, _)| key != "HOME"))
        .env("HOME", &headless_env.home_dir);
    let (process, stdin, stdout) = futures_util::select_biased! {
        _ = cancelled => return Err(SpawnFailure::Cancelled),
        spawned = Process::spawn(&mut command).fuse() => spawned.map_err(|_| SpawnFailure::Startup)?,
    };
    Ok(HeadlessProcess {
        process,
        stdin: Some(PipeWriter::new(stdin)),
        stdout: BufReader::new(LimitedRead::new(PipeReader::new(stdout))),
        stdout_buf: Vec::new(),
        _reservation: reservation,
        _environment: headless_env,
    })
}

fn session_cwd_key(cwd: Option<&Path>) -> String {
    cwd.filter(|dir| dir.is_absolute() && dir.is_dir())
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn valid_conversation_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_CONVERSATION_ID_BYTES
        && !id.starts_with('-')
        && !id.chars().any(char::is_control)
}

fn build_args(slug: &str, text_only: bool, resume_conversation: Option<&str>) -> Vec<String> {
    let settings = if text_only {
        HEADLESS_TEXT_ONLY_SETTINGS
    } else {
        HEADLESS_SETTINGS
    };
    let mut args = vec![
        "--settings".to_owned(),
        settings.to_owned(),
        "--input-format".to_owned(),
        "stream-json".to_owned(),
        "--output-format".to_owned(),
        "stream-json".to_owned(),
        "--disable-slash-commands".to_owned(),
        "--model".to_owned(),
        slug.to_owned(),
    ];
    if text_only {
        args.push("--mode".to_owned());
        args.push("plan".to_owned());
    }
    if let Some(conversation_id) = resume_conversation.filter(|id| valid_conversation_id(id)) {
        args.push("--conversation".to_owned());
        args.push(conversation_id.to_owned());
    }
    args
}

#[allow(clippy::too_many_arguments)]
fn classify_resume(
    previous: &Live,
    executable: &Path,
    runtime: &Path,
    session_cwd: &str,
    slug: &str,
    text_only: bool,
    tools: &[Value],
    tool_payloads: Option<&serde_json::Map<String, Value>>,
    system: &str,
    system_updates: &[String],
    history: &[Value],
    current_user_inputs: &[usize],
) -> Result<Resume, ycoding_ai::Error> {
    let tools_match = previous
        .tools
        .as_array()
        .is_some_and(|known| known == tools);
    let matches = previous.executable == executable
        && previous.runtime == runtime
        && previous.session_cwd == session_cwd
        && previous.slug == slug
        && previous.text_only == text_only
        && tools_match
        && previous.system == system
        && system_updates.starts_with(&previous.system_updates)
        && history.starts_with(&previous.history);
    let tail = history.get(previous.history.len()..).unwrap_or_default();
    let before = previous
        .history
        .iter()
        .filter(|message| message["role"] == "user")
        .count();
    let new_system_updates = system_updates.len() != previous.system_updates.len();

    if !previous.pending.is_empty() {
        if !previous.turn_in_flight
            || current_user_inputs.iter().any(|&index| index >= before)
            || !matches
            || !tail.iter().any(|entry| entry["role"] == "tool")
        {
            return Ok(Resume::Fresh);
        }
        return Ok(Resume::Tool {
            results: extract_tool_results(
                tail,
                &previous.pending,
                &previous.name_map,
                tool_payloads,
            )?,
            deferred_context: new_system_updates
                || tail.iter().any(|entry| entry["role"] == "user"),
        });
    }

    if previous.turn_in_flight || previous.deferred_context || !matches {
        return Ok(Resume::Fresh);
    }
    let Some(new_updates) = system_updates.get(previous.system_updates.len()..) else {
        return Ok(Resume::Fresh);
    };
    match followup_prompt(tail, before, current_user_inputs, new_updates) {
        Some(prompt) => Ok(Resume::Turn(prompt)),
        None => Ok(Resume::Fresh),
    }
}

fn extract_tool_results(
    tail: &[Value],
    pending: &downstream::PendingBatch,
    name_map: &downstream::NameMap,
    tool_payloads: Option<&serde_json::Map<String, Value>>,
) -> Result<Vec<(String, String, downstream::ToolResultPayload)>, ycoding_ai::Error> {
    let missing = || {
        ycoding_ai::Error::output(
            "Antigravity headless session failed: missing or invalid pending tool result",
        )
    };
    let mut results = Vec::with_capacity(pending.len());
    for (call_id, proposal) in pending.iter() {
        let logical_name = name_map
            .logical_from_mcp(&proposal.name)
            .ok_or_else(missing)?;
        let matched = tail
            .iter()
            .filter(|entry| entry["role"] == "tool")
            .flat_map(|entry| entry["content"].as_array().into_iter().flatten())
            .filter(|part| {
                part["toolCallId"].as_str() == Some(call_id)
                    && part["toolName"].as_str() == Some(logical_name)
            })
            .collect::<Vec<_>>();
        let [part] = matched.as_slice() else {
            return Err(missing());
        };
        let payload = tool_payloads
            .and_then(|map| map.get(call_id))
            .and_then(downstream::ToolResultPayload::decode_wire)
            .or_else(|| {
                let output = part.get("output").or_else(|| part.get("result"))?;
                decode_ai_sdk_tool_output(output)
            })
            .ok_or_else(missing)?;
        results.push((call_id.to_owned(), logical_name.to_owned(), payload));
    }
    Ok(results)
}

fn decode_ai_sdk_tool_output(output: &Value) -> Option<downstream::ToolResultPayload> {
    if output["type"].as_str() == Some("content")
        && let Some(items) = output.get("value").and_then(Value::as_array)
        && items
            .iter()
            .any(|item| item["type"].as_str() == Some("image-data"))
    {
        let normalized = items
            .iter()
            .map(|item| {
                if item["type"].as_str() == Some("image-data") {
                    let mut cloned = item.clone();
                    if let Some(map) = cloned.as_object_mut() {
                        map.insert("type".into(), Value::String("media".into()));
                    }
                    cloned
                } else {
                    item.clone()
                }
            })
            .collect();
        return downstream::ToolResultPayload::from_ai_sdk_output(&json!({
            "type": "content",
            "value": Value::Array(normalized),
        }));
    }
    downstream::ToolResultPayload::from_ai_sdk_output(output)
}

#[allow(clippy::too_many_arguments)]
fn persisted_resume_from_record(
    record: Option<PersistedConversation>,
    executable: &Path,
    session_cwd: &str,
    text_only: bool,
    tools: &[Value],
    system: &str,
    system_updates: &[String],
    history: &[Value],
    current_user_inputs: &[usize],
) -> Option<(String, String, CumulativeUsage)> {
    let record = record?;
    let expected_tools_digest = history_digest(tools);
    let tools_match = match record.tools_digest.as_deref() {
        Some(digest) => digest == expected_tools_digest,
        None => tools.is_empty(),
    };
    if !valid_conversation_id(&record.conversation_id)
        || record.cwd != session_cwd
        || record.text_only != text_only
        || !tools_match
        || (!record.executable.is_empty() && record.executable != executable.to_string_lossy())
        || record.system_digest != sha256(system)
        || record.represented_messages == 0
        || history.len() <= record.represented_messages
        || system_updates.len() < record.represented_system_updates
    {
        return None;
    }
    let prefix = history.get(..record.represented_messages)?;
    if let Some(digest) = record.history_digest.as_deref()
        && digest != history_digest(prefix)
    {
        return None;
    }
    let tail = history.get(record.represented_messages..)?;
    let before = prefix
        .iter()
        .filter(|message| message["role"] == "user")
        .count();
    let new_updates = system_updates.get(record.represented_system_updates..)?;
    let prompt = followup_prompt(tail, before, current_user_inputs, new_updates)?;
    Some((record.conversation_id, prompt, record.cumulative_usage))
}

fn followup_prompt(
    tail: &[Value],
    before: usize,
    current_user_inputs: &[usize],
    new_system_updates: &[String],
) -> Option<String> {
    if current_user_inputs.is_empty() {
        return None;
    }
    let mut index = before;
    let mut current = Vec::new();
    let mut matched_inputs = 0;
    for message in tail {
        match message["role"].as_str() {
            Some("assistant") if current.is_empty() => {}
            Some("user") => {
                let text = user_text(message)?;
                if current_user_inputs.contains(&index) {
                    matched_inputs += 1;
                }
                current.push(text);
                index += 1;
            }
            _ => return None,
        }
    }
    if matched_inputs != current_user_inputs.len() {
        return None;
    }
    let sections = new_system_updates
        .iter()
        .map(String::as_str)
        .filter(|text| !text.trim().is_empty())
        .chain(current.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join("\n\n");
    (!sections.trim().is_empty()).then_some(sections)
}

fn fresh_prompt(
    system: &str,
    system_updates: &[String],
    history: &[Value],
    current_user_inputs: &[usize],
) -> Option<String> {
    let request = current_user_prompt(history, current_user_inputs, user_text)?;
    let instructions = std::iter::once(system)
        .chain(system_updates.iter().map(String::as_str))
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if instructions.is_empty() {
        Some(request)
    } else {
        Some(format!("{instructions}\n\n{request}"))
    }
}

fn user_text(message: &Value) -> Option<String> {
    let parts = message["content"]
        .as_array()?
        .iter()
        .map(|part| {
            (part["type"] == "text")
                .then(|| part["text"].as_str())
                .flatten()
        })
        .collect::<Option<Vec<_>>>()?;
    Some(parts.join("\n"))
}

fn history_digest(history: &[Value]) -> String {
    let serialized = serde_json::to_string(history).unwrap_or_default();
    sha256(&serialized)
}

fn kv_key(session_id: &ycoding_schema::session::Id) -> LosslessString {
    match session_id.as_lossless().as_str() {
        Some(id) => format!("antigravity-headless:{id}").into(),
        None => format!(
            "antigravity-headless:{}",
            ycoding_schema::stringify_json(&JsonValue::String(session_id.as_lossless().clone()))
        )
        .into(),
    }
}

fn load_record(
    store: &crate::session::store::Service,
    session_id: &ycoding_schema::session::Id,
) -> Option<PersistedConversation> {
    let snapshot = store.client.snapshot().ok()?;
    let row = ycoding_store::resources::get_kv(&snapshot, &kv_key(session_id)).ok()??;
    let text = ycoding_schema::stringify_json(row.value());
    serde_json::from_str::<PersistedConversation>(&text).ok()
}

async fn save_record(
    store: &crate::session::store::Service,
    session_id: &ycoding_schema::session::Id,
    record: &PersistedConversation,
) {
    let Ok(serialized) = serde_json::to_string(record) else {
        return;
    };
    let Ok(value) = ycoding_schema::parse_json(&serialized) else {
        return;
    };
    let Ok(document) = ycoding_store::session::Document::new(value) else {
        return;
    };
    let key = kv_key(session_id);
    let now = chrono::Utc::now().timestamp_millis();
    if let Ok(pending) = store
        .client
        .submit(move |tx| ycoding_store::resources::set_kv(tx, &key, &document, now))
    {
        let _ = pending.await;
    }
}

async fn delete_record(
    store: &crate::session::store::Service,
    session_id: &ycoding_schema::session::Id,
) {
    let key = kv_key(session_id);
    if let Ok(pending) = store
        .client
        .submit(move |tx| ycoding_store::resources::remove_kv(tx, &key).map(|_| ()))
    {
        let _ = pending.await;
    }
}

#[allow(clippy::too_many_arguments, clippy::result_large_err)]
async fn send_and_pump_turn<F: FusedFuture<Output = ()> + Unpin>(
    live: &mut Live,
    prompt_text: &str,
    tools: &[Value],
    resumed: bool,
    capacity: i64,
    sender: &async_channel::Sender<Result<JsonValue, ycoding_ai::Error>>,
    mut cancelled: &mut F,
) -> Result<TurnOutcome, TurnFailure> {
    let fail = |error: ycoding_ai::Error| TurnFailure {
        error,
        emitted_output: false,
        prompt_delivered: false,
        conversation_missing: false,
    };
    let payload = json!({
        "event": "user",
        "message": {
            "content": prompt_text,
        },
    });
    let mut encoded = serde_json::to_string(&payload).map_err(|_| {
        fail(ycoding_ai::Error::output(
            "Antigravity headless request encoding failed",
        ))
    })?;
    encoded.push('\n');

    let stdin = live.process.stdin.as_mut().ok_or_else(|| {
        fail(ycoding_ai::Error::output(
            "Antigravity headless stdin unavailable",
        ))
    })?;
    futures_util::select_biased! {
        _ = cancelled => return Err(fail(ycoding_ai::Error::interrupted())),
        write = async {
            stdin.write_all(encoded.as_bytes()).await?;
            stdin.flush().await
        }.fuse() => {
            write.map_err(|_| {
                fail(ycoding_ai::Error::output(
                    "Antigravity headless stdin write failed",
                ))
            })?;
        }
    }
    live.turn_in_flight = true;
    live.last_context = None;
    live.context_step = None;
    Box::pin(pump_turn(
        live, tools, resumed, true, capacity, sender, cancelled,
    ))
    .await
}

async fn next_bridge_proposal(bridge: &mut Option<Bridge>) -> Option<Proposal> {
    match bridge {
        Some(bridge) => bridge.next().await,
        None => std::future::pending().await,
    }
}

fn admit_proposal(
    proposal: Proposal,
    tools: &[Value],
    name_map: &downstream::NameMap,
) -> Result<(String, Proposal), ycoding_ai::Error> {
    if proposal.cancelled.is_cancelled() {
        return Err(ycoding_ai::Error::output(
            "Antigravity headless session failed: provider cancelled tool call",
        ));
    }
    let authorized = name_map
        .logical_from_mcp(&proposal.name)
        .is_some_and(|logical| {
            tools
                .iter()
                .any(|tool| tool["name"].as_str() == Some(logical))
        });
    if !authorized {
        let _ = proposal.reply.send(downstream::ToolResultPayload::error(
            "unauthorized tool call",
        ));
        return Err(ycoding_ai::Error::output(
            "Antigravity headless session failed: unauthorized tool call",
        ));
    }
    let id = proposal.native_tool_use_id.clone().unwrap_or_else(|| {
        crate::platform::identifier("agy_mcp_")
            .unwrap_or_else(|_| format!("agy_mcp_{}", proposal.id))
    });
    Ok((id, proposal))
}

fn cancel_batch(batch: &mut Vec<(String, Proposal)>, reason: &str) {
    for (_, proposal) in batch.drain(..) {
        let _ = proposal
            .reply
            .send(downstream::ToolResultPayload::error(reason));
    }
}

#[allow(clippy::too_many_arguments, clippy::result_large_err)]
async fn pump_turn<F: FusedFuture<Output = ()> + Unpin>(
    live: &mut Live,
    tools: &[Value],
    resumed: bool,
    prompt_delivered: bool,
    capacity: i64,
    sender: &async_channel::Sender<Result<JsonValue, ycoding_ai::Error>>,
    mut cancelled: &mut F,
) -> Result<TurnOutcome, TurnFailure> {
    let mut emitted_output = false;
    let fail =
        |error: ycoding_ai::Error, emitted_output: bool, conversation_missing: bool| TurnFailure {
            error,
            emitted_output,
            prompt_delivered,
            conversation_missing,
        };

    let mut text_open = false;
    let mut reasoning_open = false;
    let mut streamed_text = false;
    let mut answered = false;
    let mut noise_lines = 0usize;
    let mut noise_bytes = 0usize;
    let mut batch: Vec<(String, Proposal)> = Vec::new();
    let mut settle_deadline: Option<std::time::Instant> = None;

    loop {
        if !batch.is_empty() {
            let deadline = settle_deadline.expect("settle deadline set for non-empty batch");
            let wait = deadline.saturating_duration_since(std::time::Instant::now());
            futures_util::select_biased! {
                _ = cancelled => {
                    cancel_batch(&mut batch, "Antigravity headless turn cancelled");
                    return Err(fail(ycoding_ai::Error::interrupted(), emitted_output, false));
                }
                proposal = next_bridge_proposal(&mut live.bridge).fuse() => {
                    let Some(proposal) = proposal else {
                        cancel_batch(&mut batch, "Antigravity headless MCP bridge disconnected");
                        return Err(fail(
                            ycoding_ai::Error::output(
                                "Antigravity headless session failed: tool bridge disconnected",
                            ),
                            emitted_output,
                            false,
                        ));
                    };
                    match admit_proposal(proposal, tools, &live.name_map) {
                        Ok(admitted) => {
                            batch.push(admitted);
                            if batch.len() >= MAX_PARALLEL_TOOL_CALLS {
                                return Ok(TurnOutcome::Tools {
                                    calls: batch,
                                    text_open,
                                    reasoning_open,
                                });
                            }
                            settle_deadline = Some(std::time::Instant::now() + PARALLEL_SETTLE_WINDOW);
                        }
                        Err(error) => {
                            cancel_batch(&mut batch, "Antigravity headless tool error");
                            return Err(fail(error, emitted_output, false));
                        }
                    }
                }
                _ = crate::exec::sleep(wait).fuse() => {
                    return Ok(TurnOutcome::Tools {
                        calls: batch,
                        text_open,
                        reasoning_open,
                    });
                }
            }
            continue;
        }

        let bytes = futures_util::select_biased! {
            _ = cancelled => {
                return Err(fail(ycoding_ai::Error::interrupted(), emitted_output, false));
            }
            proposal = next_bridge_proposal(&mut live.bridge).fuse() => {
                let Some(proposal) = proposal else {
                    return Err(fail(
                        ycoding_ai::Error::output(
                            "Antigravity headless session failed: tool bridge disconnected",
                        ),
                        emitted_output,
                        false,
                    ));
                };
                let admitted = admit_proposal(proposal, tools, &live.name_map)
                    .map_err(|error| fail(error, emitted_output, false))?;
                batch.push(admitted);
                settle_deadline = Some(std::time::Instant::now() + PARALLEL_SETTLE_WINDOW);
                continue;
            }
            result = live.process.stdout.read_until(b'\n', &mut live.process.stdout_buf).fuse() => {
                result.map_err(|_| {
                    fail(
                        ycoding_ai::Error::output("Antigravity headless stdout read failed"),
                        emitted_output,
                        false,
                    )
                })?
            }
        };

        if bytes == 0 && live.process.stdout_buf.is_empty() {
            return Err(fail(
                ycoding_ai::Error::output(
                    "Antigravity headless stream ended before terminal result",
                ),
                emitted_output,
                false,
            ));
        }
        let line_buf = std::mem::take(&mut live.process.stdout_buf);
        let decoded = String::from_utf8_lossy(&line_buf);
        let trimmed = decoded.trim();
        if trimmed.is_empty() {
            if bytes == 0 {
                return Err(fail(
                    ycoding_ai::Error::output(
                        "Antigravity headless stream ended before terminal result",
                    ),
                    emitted_output,
                    false,
                ));
            }
            continue;
        }
        if !trimmed.starts_with('{') {
            noise_lines += 1;
            noise_bytes = noise_bytes.saturating_add(line_buf.len());
            tracing::debug!(
                noise_lines,
                noise_bytes,
                "Ignoring non-JSON line on Antigravity headless stdout"
            );
            if noise_lines > MAX_STDOUT_NOISE_LINES || noise_bytes > MAX_STDOUT_NOISE_BYTES {
                return Err(fail(
                    ycoding_ai::Error::output(
                        "Antigravity headless emitted excessive non-JSON output",
                    ),
                    emitted_output,
                    false,
                ));
            }
            continue;
        }
        let obj: Value = serde_json::from_str(trimmed).map_err(|_| {
            fail(
                ycoding_ai::Error::output("Antigravity headless emitted invalid JSON"),
                emitted_output,
                false,
            )
        })?;
        capture_conversation_id(&obj, &mut live.conversation_id);
        let Some(event) = obj.get("event").and_then(Value::as_str) else {
            continue;
        };
        match event {
            "init" => {}
            "step_update" => {
                let Some(update) = obj.get("step_update") else {
                    continue;
                };
                capture_conversation_id(update, &mut live.conversation_id);
                let step_index = update.get("step_index").and_then(Value::as_u64);
                let step_type = update
                    .get("step_type")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match step_type {
                    "agent_response" => {
                        if let Some(delta) = update
                            .get("text_delta")
                            .and_then(Value::as_str)
                            .filter(|delta| !delta.is_empty())
                        {
                            if reasoning_open {
                                emit(
                                    sender,
                                    json!({"type":"reasoning-end","id":"reasoning"}),
                                    cancelled,
                                )
                                .await
                                .map_err(|error| fail(error, emitted_output, false))?;
                                reasoning_open = false;
                            }
                            if !text_open {
                                emit(sender, json!({"type":"text-start","id":"text"}), cancelled)
                                    .await
                                    .map_err(|error| fail(error, emitted_output, false))?;
                                text_open = true;
                            }
                            emit(
                                sender,
                                json!({"type":"text-delta","id":"text","delta":delta}),
                                cancelled,
                            )
                            .await
                            .map_err(|error| fail(error, emitted_output, false))?;
                            emitted_output = true;
                            streamed_text = true;
                            answered |= meaningful_text(delta);
                        }
                        if step_index >= live.context_step {
                            if step_index != live.context_step {
                                live.last_context = None;
                                live.context_step = step_index;
                            }
                            if let Some(used) = update.get("usage").and_then(step_context_used)
                                && capacity > 0
                            {
                                live.last_context = Some((used, capacity as u64));
                            }
                        }
                    }
                    "thought" | "thinking" | "agent_thought" => {
                        if let Some(delta) = update
                            .get("text_delta")
                            .or_else(|| update.get("thinking_delta"))
                            .and_then(Value::as_str)
                            .filter(|delta| !delta.is_empty())
                        {
                            if text_open {
                                emit(sender, json!({"type":"text-end","id":"text"}), cancelled)
                                    .await
                                    .map_err(|error| fail(error, emitted_output, false))?;
                                text_open = false;
                            }
                            if !reasoning_open {
                                emit(
                                    sender,
                                    json!({"type":"reasoning-start","id":"reasoning"}),
                                    cancelled,
                                )
                                .await
                                .map_err(|error| fail(error, emitted_output, false))?;
                                reasoning_open = true;
                            }
                            emit(
                                sender,
                                json!({"type":"reasoning-delta","id":"reasoning","delta":delta}),
                                cancelled,
                            )
                            .await
                            .map_err(|error| fail(error, emitted_output, false))?;
                            emitted_output = true;
                        }
                    }
                    _ => {}
                }
            }
            "result" => {
                let result_obj = obj.get("result").unwrap_or(&Value::Null);
                capture_conversation_id(result_obj, &mut live.conversation_id);
                let status = result_obj
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match status {
                    "SUCCESS" => {
                        if !streamed_text
                            && let Some(response) = result_obj
                                .get("response")
                                .and_then(Value::as_str)
                                .filter(|text| !text.is_empty())
                        {
                            if reasoning_open {
                                emit(
                                    sender,
                                    json!({"type":"reasoning-end","id":"reasoning"}),
                                    cancelled,
                                )
                                .await
                                .map_err(|error| fail(error, emitted_output, false))?;
                                reasoning_open = false;
                            }
                            emit(sender, json!({"type":"text-start","id":"text"}), cancelled)
                                .await
                                .map_err(|error| fail(error, emitted_output, false))?;
                            emit(
                                sender,
                                json!({"type":"text-delta","id":"text","delta":response}),
                                cancelled,
                            )
                            .await
                            .map_err(|error| fail(error, emitted_output, false))?;
                            emit(sender, json!({"type":"text-end","id":"text"}), cancelled)
                                .await
                                .map_err(|error| fail(error, emitted_output, false))?;
                            emitted_output = true;
                            answered |= meaningful_text(response);
                        }
                        close_blocks(sender, &mut text_open, &mut reasoning_open, cancelled)
                            .await
                            .map_err(|error| fail(error, emitted_output, false))?;
                        let (usage_frame, next_usage) =
                            usage_delta(live.cumulative_usage, &result_obj["usage"], resumed);
                        return Ok(TurnOutcome::Finished {
                            conversation_id: live.conversation_id.clone(),
                            usage_frame,
                            cumulative_usage: next_usage,
                            context: live.last_context,
                            answered,
                        });
                    }
                    "CANCELED" | "INTERRUPTED" => {
                        return Err(fail(
                            ycoding_ai::Error::interrupted(),
                            emitted_output,
                            false,
                        ));
                    }
                    _ => {
                        let (error, conversation_missing) =
                            classify_result_error(result_obj.get("error"));
                        return Err(fail(error, emitted_output, conversation_missing));
                    }
                }
            }
            _ => {}
        }
    }
}

fn capture_conversation_id(value: &Value, slot: &mut Option<String>) {
    if let Some(id) = value
        .get("conversation_id")
        .and_then(Value::as_str)
        .filter(|id| valid_conversation_id(id))
    {
        *slot = Some(id.to_owned());
    }
}

fn token_count(value: &Value) -> Option<u64> {
    value.as_u64().filter(|&count| count <= MAX_TOKEN_COUNT)
}

fn optional_count(usage: &Value, keys: &[&str]) -> Option<Option<u64>> {
    match keys.iter().find_map(|key| usage.get(*key)) {
        None | Some(Value::Null) => Some(None),
        Some(value) => token_count(value).map(Some),
    }
}

fn step_context_used(usage: &Value) -> Option<u64> {
    [
        Some(token_count(usage.get("input_tokens")?)?),
        optional_count(usage, &["cache_read_tokens"])?,
        optional_count(usage, &["cache_write_tokens"])?,
    ]
    .into_iter()
    .flatten()
    .try_fold(0u64, |total, count| total.checked_add(count))
    .filter(|&used| used <= MAX_TOKEN_COUNT)
}

fn usage_delta(
    previous: CumulativeUsage,
    usage: &Value,
    resumed: bool,
) -> (Option<Value>, CumulativeUsage) {
    let parsed_input = optional_count(usage, &["input_tokens"]);
    let parsed_output = optional_count(usage, &["output_tokens"]);
    let parsed_read = optional_count(usage, &["cache_read_tokens"]);
    let parsed_write = optional_count(usage, &["cache_write_tokens"]);
    let parsed_thinking = optional_count(usage, &["thinking_tokens", "thought_tokens"]);
    let fell = |new: Option<Option<u64>>, old: Option<u64>| {
        new.flatten().zip(old).is_some_and(|(new, old)| new < old)
    };
    let baseline = if resumed
        && (fell(parsed_input, previous.input_tokens)
            || fell(parsed_output, previous.output_tokens)
            || fell(parsed_read, previous.cache_read_tokens)
            || fell(parsed_write, previous.cache_write_tokens)
            || fell(parsed_thinking, previous.thinking_tokens))
    {
        CumulativeUsage::EMPTY
    } else {
        previous
    };
    let next_field = |parsed: Option<Option<u64>>, base: Option<u64>| match parsed {
        Some(Some(current)) => (
            base.and_then(|base| current.checked_sub(base)),
            Some(current),
        ),
        Some(None) => (None, (base == Some(0)).then_some(0)),
        None => (None, None),
    };
    let (uncached, next_input) = next_field(parsed_input, baseline.input_tokens);
    let (output, next_output) = next_field(parsed_output, baseline.output_tokens);
    let (read, next_read) = next_field(parsed_read, baseline.cache_read_tokens);
    let (write, next_write) = next_field(parsed_write, baseline.cache_write_tokens);
    let (raw_thinking, next_thinking) = next_field(parsed_thinking, baseline.thinking_tokens);
    let thinking = raw_thinking.filter(|&thinking| output.is_none_or(|output| thinking <= output));
    let next = CumulativeUsage {
        input_tokens: next_input,
        output_tokens: next_output,
        cache_read_tokens: next_read,
        cache_write_tokens: next_write,
        thinking_tokens: next_thinking,
    };
    let sum = |primary: Option<u64>, extra: u64| {
        primary
            .and_then(|n| n.checked_add(extra))
            .filter(|&n| n <= MAX_TOKEN_COUNT)
    };
    let frame = [uncached, output, read, write, thinking]
        .iter()
        .any(Option::is_some)
        .then(|| {
            json!({
                "inputTokens": {
                    "total": sum(uncached, read.unwrap_or(0) + write.unwrap_or(0)),
                    "noCache": uncached,
                    "cacheRead": read,
                    "cacheWrite": write,
                },
                "outputTokens": {
                    "total": output,
                    "reasoning": thinking,
                },
            })
        });
    (frame, next)
}

fn classify_result_error(error: Option<&Value>) -> (ycoding_ai::Error, bool) {
    if is_auth_error(error) {
        return (
            ycoding_ai::Error::new(
                Reason::Authentication,
                "Antigravity CLI authentication is required",
            ),
            false,
        );
    }
    let Some(value) = error else {
        return (
            ycoding_ai::Error::output("Antigravity headless run failed"),
            false,
        );
    };
    let (raw_text, status, mut code) = match value {
        Value::String(text) => (text.as_str(), None, None),
        Value::Object(map) => {
            let text = map
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| map.get("error").and_then(Value::as_str))
                .unwrap_or("");
            let status = map
                .get("status")
                .or_else(|| map.get("http_status"))
                .or_else(|| map.get("httpStatus"))
                .and_then(Value::as_u64)
                .and_then(|code| u16::try_from(code).ok())
                .filter(|code| (100..=599).contains(code));
            let code = map
                .get("code")
                .or_else(|| map.get("type"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            (text, status, code)
        }
        _ => ("", None, None),
    };
    let lower = raw_text.to_ascii_lowercase();
    let conversation_missing = lower.contains("conversation not found")
        || lower.contains("invalid conversation")
        || lower.contains("unknown conversation")
        || lower.contains("conversation does not exist")
        || lower.contains("conversation expired")
        || code
            .as_deref()
            .is_some_and(|code| matches!(code, "conversation_not_found" | "invalid_conversation"));
    if conversation_missing {
        return (
            ycoding_ai::Error::output("Antigravity headless conversation was not found"),
            true,
        );
    }
    if code.is_none()
        && (lower.contains("insufficient quota")
            || lower.contains("quota exceeded")
            || lower.contains("credits exhausted")
            || lower.contains("billing"))
    {
        code = Some("insufficient_quota".into());
    }
    let mut classified = classify(Failure {
        message: raw_text.to_owned(),
        status,
        code,
        ..Failure::default()
    });
    if classified.reason == Reason::UnknownProvider {
        return (
            ycoding_ai::Error::output("Antigravity headless run failed"),
            false,
        );
    }
    classified.message = match classified.reason {
        Reason::Authentication => "Antigravity CLI authentication is required".into(),
        Reason::QuotaExceeded => "Antigravity CLI quota exceeded".into(),
        Reason::RateLimit => "Antigravity CLI rate limit exceeded".into(),
        Reason::ProviderInternal => {
            "Antigravity CLI encountered an internal or overloaded error".into()
        }
        Reason::ContentPolicy => "Antigravity CLI blocked the request by content policy".into(),
        Reason::InvalidRequest => "Antigravity CLI rejected the request as invalid".into(),
        _ => "Antigravity headless run failed".into(),
    };
    (classified, false)
}

fn is_auth_error(error: Option<&Value>) -> bool {
    let Some(value) = error else {
        return false;
    };
    let text = match value {
        Value::String(text) => text.as_str(),
        Value::Object(map) => map
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| map.get("error").and_then(Value::as_str))
            .unwrap_or(""),
        _ => "",
    };
    let lower = text.to_ascii_lowercase();
    lower.contains("not logged in")
        || lower.contains("authentication required")
        || lower.contains("please sign in")
}

fn meaningful_text(text: &str) -> bool {
    text.chars()
        .any(|character| !character.is_whitespace() && character != '\u{feff}')
}

async fn emit<F: FusedFuture<Output = ()> + Unpin>(
    sender: &async_channel::Sender<Result<JsonValue, ycoding_ai::Error>>,
    part: Value,
    mut cancelled: &mut F,
) -> Result<(), ycoding_ai::Error> {
    let value = ycoding_schema::parse_json(&part.to_string())
        .map_err(|_| ycoding_ai::Error::output("Antigravity headless response was invalid"))?;
    futures_util::select_biased! {
        _ = cancelled => Err(ycoding_ai::Error::interrupted()),
        sent = sender.send(Ok(value)).fuse() => sent
            .map_err(|_| ycoding_ai::Error::output("Antigravity headless response stream closed")),
    }
}

async fn close_blocks<F: FusedFuture<Output = ()> + Unpin>(
    sender: &async_channel::Sender<Result<JsonValue, ycoding_ai::Error>>,
    text_open: &mut bool,
    reasoning_open: &mut bool,
    cancelled: &mut F,
) -> Result<(), ycoding_ai::Error> {
    if *reasoning_open {
        emit(
            sender,
            json!({"type":"reasoning-end","id":"reasoning"}),
            cancelled,
        )
        .await?;
        *reasoning_open = false;
    }
    if *text_open {
        emit(sender, json!({"type":"text-end","id":"text"}), cancelled).await?;
        *text_open = false;
    }
    Ok(())
}

async fn emit_finish<F: FusedFuture<Output = ()> + Unpin>(
    sender: &async_channel::Sender<Result<JsonValue, ycoding_ai::Error>>,
    reason: &str,
    usage: Option<Value>,
    context: Option<(u64, u64)>,
    cancelled: &mut F,
) -> Result<(), ycoding_ai::Error> {
    let mut frame = json!({
        "type": "finish",
        "finishReason": {"unified": reason},
        "usage": usage.unwrap_or_else(|| json!({"inputTokens":{},"outputTokens":{}})),
    });
    if let Some((used, size)) = context {
        frame["providerMetadata"] = json!({
            "antigravity": {
                "context": {
                    "used": used,
                    "size": size,
                }
            }
        });
    }
    emit(sender, frame, cancelled).await
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{
        process::guardrails::{Guardrails, Limits, Settings},
        tools::policy::{Authority, permissions::Permissions},
    };
    use std::{fs, os::unix::fs::PermissionsExt};
    use ycoding_schema::{DomainDecode, parse_json, permission, project_id::ProjectId, provider};

    struct TestFixture {
        _workspace: IsolatedWorkspace,
        dir: PathBuf,
        log_path: PathBuf,
        store: crate::session::store::Service,
        _store_handle: ycoding_store::Store,
        policy: LeafPolicy,
    }

    impl TestFixture {
        async fn new() -> Self {
            let workspace = IsolatedWorkspace::new("ycoding-agy-headless-test-").unwrap();
            let dir = workspace.path().to_owned();
            let log_path = dir.join("invocations.log");
            let store_handle = crate::test_support::store();
            let dir_str = dir.to_string_lossy().into_owned();
            store_handle
                .submit(move |tx| {
                    for id in [
                        "ses_rich",
                        "ses_err",
                        "ses_warm",
                        "ses_persist",
                        "ses_recall",
                        "ses_diverge",
                        "ses_fallback",
                        "ses_mcp_tools",
                    ] {
                        let mut row = crate::test_support::record(id);
                        row.directory = dir_str.clone().into();
                        row.agent = Some("build".into());
                        ycoding_store::session::SessionTable::put(tx, &row)?;
                    }
                    Ok(())
                })
                .unwrap()
                .await
                .unwrap();
            let store = crate::session::store::Service::new(store_handle.client());
            let rules = permission::Ruleset::decode(
                &parse_json(r#"[{"action":"*","resource":"*","effect":"allow"}]"#).unwrap(),
            )
            .unwrap();
            let authority = Authority {
                store: store_handle.client(),
                agents: Arc::new(move |_| Some(("build".into(), rules.clone()))),
            };
            let publish: crate::tools::policy::Publisher = Arc::new(|_| Ok(()));
            let permissions = Permissions::new(
                authority.clone(),
                ProjectId::new("prj_one").unwrap(),
                publish.clone(),
            );
            let guardrails = Guardrails::new(
                authority,
                Settings {
                    workdir: dir.to_string_lossy().into_owned().into(),
                    custom: Arc::new(Vec::new),
                    enabled: false,
                    limits: Limits::default(),
                },
                publish,
            );
            Self {
                _workspace: workspace,
                dir,
                log_path,
                store,
                _store_handle: store_handle,
                policy: LeafPolicy {
                    permissions,
                    guardrails,
                },
            }
        }

        fn write_script(&self, name: &str, body: &str) -> PathBuf {
            let path = self.dir.join(name);
            fs::write(&path, body).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            path
        }

        fn runtime_path(&self) -> PathBuf {
            let path = self.dir.join("ycoding-runtime-stub");
            if !path.exists() {
                fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            }
            path
        }

        fn read_log_lines(&self) -> Vec<String> {
            fs::read_to_string(&self.log_path)
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }
    }

    fn selection(id: &str, variant: Option<&str>) -> model::Ref {
        model::Ref {
            provider_id: provider::Id("antigravity".into()),
            id: id.into(),
            variant: variant.map(Into::into),
            profile: None,
        }
    }

    #[test]
    fn a_headless_counter_missing_from_a_turn_is_not_charged_to_the_next_turn() {
        let (_, first) = usage_delta(
            CumulativeUsage::EMPTY,
            &json!({"input_tokens":10,"output_tokens":8,"cache_read_tokens":12,"thinking_tokens":2}),
            false,
        );
        let (partial, partial_baseline) = usage_delta(
            first,
            &json!({"input_tokens":20,"output_tokens":15,"cache_read_tokens":"invalid"}),
            false,
        );
        assert_eq!(partial.unwrap()["inputTokens"]["cacheRead"], Value::Null);
        let (after_gap, baseline) = usage_delta(
            partial_baseline,
            &json!({"input_tokens":30,"output_tokens":20,"cache_read_tokens":30,"thinking_tokens":5}),
            false,
        );
        let frame = after_gap.unwrap();
        assert_eq!(
            frame["inputTokens"],
            json!({"total":10,"noCache":10,"cacheRead":null,"cacheWrite":null})
        );
        assert_eq!(frame["outputTokens"], json!({"total":5,"reasoning":null}));
        let (next, _) = usage_delta(
            baseline,
            &json!({"input_tokens":40,"output_tokens":25,"cache_read_tokens":40,"thinking_tokens":6}),
            false,
        );
        assert_eq!(
            next.unwrap(),
            json!({"inputTokens":{"total":20,"noCache":10,"cacheRead":10,"cacheWrite":null},"outputTokens":{"total":5,"reasoning":1}})
        );
    }

    async fn run_request(
        model: &llm::Model,
        request: &llm::Request,
        session_id: &str,
        current_user_inputs: Vec<usize>,
    ) -> Result<(Vec<Value>, Vec<llm::Event>), ycoding_ai::Error> {
        let body = model.route.protocol.lower(request)?;
        let Transport::Language(attempt) = &model.route.transport else {
            panic!("expected language transport");
        };
        let rx = attempt
            .attempt(ProcessInput {
                model: model.id.clone(),
                options: None,
                body,
                caller: Some(llm::Caller {
                    session_id: session_id.into(),
                    agent: "build".into(),
                    message_id: "msg_1".into(),
                }),
                current_user_inputs,
            })
            .await?;
        let mut parser = model.route.protocol.parser(request);
        let mut raw_frames = Vec::new();
        let mut events = Vec::new();
        while let Some(item) = rx.recv().await {
            let frame = item?;
            raw_frames.push(
                serde_json::from_str::<Value>(&ycoding_schema::stringify_json(&frame)).unwrap(),
            );
            events.extend(parser.push(&frame)?);
        }
        events.extend(parser.finish()?);
        Ok((raw_frames, events))
    }

    #[compio::test]
    async fn ndjson_parses_text_thinking_tools_usage_deltas_and_errors() {
        let fixture = TestFixture::new().await;
        let script = fixture.write_script(
            "agy-rich",
            r#"#!/bin/sh
printf '%s\n' '{"event":"init","conversation_id":"conv-rich-1"}'
turn=0
while IFS= read -r line; do
  turn=$((turn + 1))
  if [ "$turn" = "1" ]; then
    printf '%s\n' '{"event":"unknown_future_event","payload":{"ignore":true}}'
    printf '%s\n' '{"event":"step_update","step_update":{"step_index":1,"state":"ACTIVE","step_type":"thought","text_delta":"Planning..."}}'
    printf '%s\n' '{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"read_file"}}'
    printf '%s\n' '{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"path":"Cargo.toml"},"output":"[package]"}}}'
    printf '%s\n' '{"event":"step_update","step_update":{"step_index":3,"state":"ACTIVE","step_type":"tool","tool_name":"run_cmd"}}'
    printf '%s\n' '{"event":"step_update","step_update":{"step_index":3,"state":"DONE","step_type":"tool","tool_name":"run_cmd","tool_info":{"name":"run_cmd","parameters":{"cmd":"false"},"error":"exit 1"}}}'
    printf '%s\n' '{"event":"step_update","step_update":{"step_index":4,"state":"ACTIVE","step_type":"tool","tool_name":"hanging_tool"}}'
    printf '%s\n' '{"event":"step_update","step_update":{"step_index":5,"state":"ACTIVE","step_type":"agent_response","text_delta":"Hello ","usage":{"input_tokens":100,"cache_read_tokens":20}}}'
    printf '%s\n' '{"event":"step_update","step_update":{"step_index":5,"state":"DONE","step_type":"agent_response","text_delta":"world"}}'
    printf '%s\n' '{"event":"result","result":{"status":"SUCCESS","response":"Hello world","usage":{"input_tokens":100,"output_tokens":40,"cache_read_tokens":20,"thinking_tokens":10}}}'
  else
    printf '%s\n' '{"event":"result","result":{"status":"SUCCESS","response":"Fallback text","usage":{"input_tokens":160,"output_tokens":90,"cache_read_tokens":120,"thinking_tokens":25}}}'
  fi
done
"#,
        );
        let host = Host::new(
            script.clone(),
            fixture.runtime_path(),
            fixture.policy.clone(),
            fixture.store.clone(),
        );
        let link = Arc::new(());
        let ctx = Context::new("ses_rich", "build", "msg_1", "call_1").unwrap();
        let mut run = Run::default();
        let (model, cap) = host
            .model(
                &selection("gemini-4-neon", Some("low")),
                "gemini-4-neon-low",
                200_000,
                &link,
                Some(&fixture.dir),
                &ctx,
                &mut run,
            )
            .await
            .unwrap();
        assert_eq!(cap, 200_000);
        assert_eq!(model.route.id, HEADLESS_ROUTE_ID);
        assert!(model.route.protocol.uses_mcp_tools());

        let mut req1 = llm::Request::new(model.clone());
        req1.system = vec![llm::TextPart::from(LosslessString::from("Be brief."))];
        req1.messages = vec![llm::Message::user("first")];
        let (frames1, events1) = run_request(&model, &req1, "ses_rich", vec![0])
            .await
            .unwrap();
        assert!(events1.iter().any(|e| matches!(e, llm::Event::Finish(_))));
        assert!(
            !frames1.iter().any(|f| {
                matches!(
                    f["type"].as_str(),
                    Some("tool-input-start" | "tool-call" | "tool-result")
                )
            }),
            "native agy tool step_updates must not synthesize YCoding tool events: {frames1:?}"
        );
        let finish1 = frames1.iter().find(|f| f["type"] == "finish").unwrap();
        assert_eq!(
            finish1["usage"],
            json!({
                "inputTokens": {"total": 120, "noCache": 100, "cacheRead": 20, "cacheWrite": null},
                "outputTokens": {"total": 40, "reasoning": 10}
            })
        );
        assert_eq!(
            finish1["providerMetadata"],
            json!({"antigravity": {"context": {"used": 120, "size": 200_000}}})
        );

        let mut req2 = llm::Request::new(model.clone());
        req2.system = vec![llm::TextPart::from(LosslessString::from("Be brief."))];
        req2.messages = vec![
            llm::Message::user("first"),
            llm::Message::assistant(vec![llm::Part::Text("Hello world".into())]),
            llm::Message::user("second"),
        ];
        let (frames2, _) = run_request(&model, &req2, "ses_rich", vec![1])
            .await
            .unwrap();
        assert!(
            frames2
                .iter()
                .any(|f| { f["type"] == "text-delta" && f["delta"] == "Fallback text" })
        );
        let finish2 = frames2.iter().find(|f| f["type"] == "finish").unwrap();
        assert_eq!(
            finish2["usage"],
            json!({
                "inputTokens": {"total": 160, "noCache": 60, "cacheRead": 100, "cacheWrite": null},
                "outputTokens": {"total": 50, "reasoning": 15}
            })
        );
        assert!(finish2.get("providerMetadata").is_none());
        run.cancel().await;

        for (status, err_json, expected_reason) in [
            ("CANCELED", "null", Reason::Interrupted),
            (
                "ERROR",
                r#""You are not logged in to Antigravity""#,
                Reason::Authentication,
            ),
            (
                "ERROR",
                r#""secret internal stacktrace""#,
                Reason::InvalidProviderOutput,
            ),
        ] {
            let err_script = fixture.write_script(
                &format!("agy-err-{status}-{expected_reason:?}"),
                &format!(
                    "#!/bin/sh\nread -r line\nprintf '%s\\n' '{{\"event\":\"result\",\"result\":{{\"status\":\"{status}\",\"error\":{err_json}}}}}'\n"
                ),
            );
            let err_host = Host::new(
                err_script,
                fixture.runtime_path(),
                fixture.policy.clone(),
                fixture.store.clone(),
            );
            let mut err_run = Run::default();
            let err_ctx = Context::new("ses_err", "build", "msg_e", "call_e").unwrap();
            let (err_model, _) = err_host
                .model(
                    &selection("gemini-4-neon", Some("low")),
                    "gemini-4-neon-low",
                    200_000,
                    &link,
                    Some(&fixture.dir),
                    &err_ctx,
                    &mut err_run,
                )
                .await
                .unwrap();
            let mut req = llm::Request::new(err_model.clone());
            req.messages = vec![llm::Message::user("ping")];
            let err = run_request(&err_model, &req, "ses_err", vec![0])
                .await
                .unwrap_err();
            assert_eq!(err.reason, expected_reason);
            assert!(!err.message.contains("secret internal stacktrace"));
            err_run.cancel().await;
        }
    }

    #[compio::test]
    async fn warm_process_reuses_live_session_across_turns_without_history_replay() {
        let fixture = TestFixture::new().await;
        let script = fixture.write_script(
            "agy-warm",
            &format!(
                r#"#!/bin/sh
printf 'SPAWN:%s\n' "$*" >> "{log}"
printf '%s\n' '{{"event":"init","conversation_id":"conv-warm-1"}}'
turn=0
while IFS= read -r line; do
  turn=$((turn + 1))
  printf 'STDIN:%s\n' "$line" >> "{log}"
  if [ "$turn" = "1" ]; then
    printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"reply-1"}}}}'
    printf '%s\n' '{{"event":"result","result":{{"status":"SUCCESS","usage":{{"input_tokens":50,"output_tokens":10}}}}}}'
  else
    printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":2,"state":"DONE","step_type":"agent_response","text_delta":"reply-2"}}}}'
    printf '%s\n' '{{"event":"result","result":{{"status":"SUCCESS","usage":{{"input_tokens":80,"output_tokens":25}}}}}}'
  fi
done
"#,
                log = fixture.log_path.display()
            ),
        );
        let host = Host::new(
            script.clone(),
            fixture.runtime_path(),
            fixture.policy.clone(),
            fixture.store.clone(),
        );
        let link = Arc::new(());
        let ctx = Context::new("ses_warm", "build", "msg_1", "call_1").unwrap();
        let mut run = Run::default();
        let (model, _) = host
            .model(
                &selection("gemini-4-neon", Some("low")),
                "gemini-4-neon-low",
                200_000,
                &link,
                Some(&fixture.dir),
                &ctx,
                &mut run,
            )
            .await
            .unwrap();

        let mut req1 = llm::Request::new(model.clone());
        req1.system = vec![llm::TextPart::from(LosslessString::from("System rules"))];
        req1.messages = vec![llm::Message::user("first question")];
        run_request(&model, &req1, "ses_warm", vec![0])
            .await
            .unwrap();

        let mut req2 = llm::Request::new(model.clone());
        req2.system = vec![llm::TextPart::from(LosslessString::from("System rules"))];
        req2.messages = vec![
            llm::Message::user("first question"),
            llm::Message::assistant(vec![llm::Part::Text("reply-1".into())]),
            llm::Message::user("second question"),
        ];
        run_request(&model, &req2, "ses_warm", vec![1])
            .await
            .unwrap();

        run.cancel().await;
        let lines = fixture.read_log_lines();
        let spawns: Vec<&String> = lines.iter().filter(|l| l.starts_with("SPAWN:")).collect();
        let stdins: Vec<Value> = lines
            .iter()
            .filter_map(|l| l.strip_prefix("STDIN:"))
            .map(|raw| serde_json::from_str(raw).unwrap())
            .collect();
        assert_eq!(
            spawns.len(),
            1,
            "expected exactly 1 process spawn: {spawns:?}"
        );
        assert!(!spawns[0].contains("--dangerously-skip-permissions"));
        assert!(spawns[0].contains("\"allow\":[]"));
        assert!(spawns[0].contains("\"deny\":["));
        for action in [
            "read_file",
            "write_file",
            "command",
            "read_url",
            "execute_url",
            "download_url",
            "subagent",
            "mcp",
        ] {
            assert!(
                spawns[0].contains(&format!("\"{action}(*)\"")),
                "missing deny for {action}: {}",
                spawns[0]
            );
        }
        assert!(!spawns[0].contains("--conversation"));
        assert_eq!(stdins.len(), 2);
        let first_prompt = stdins[0]["message"]["content"].as_str().unwrap();
        assert!(first_prompt.contains(downstream::ANTIGRAVITY_HEADLESS_DOWNSTREAM_CONTRACT));
        assert!(first_prompt.contains("System rules"));
        assert!(first_prompt.ends_with("first question"));
        assert_eq!(stdins[1]["message"]["content"], "second question");
    }

    #[compio::test]
    async fn persisted_conversation_resumes_across_restart_and_model_switch() {
        let fixture = TestFixture::new().await;
        let script = fixture.write_script(
            "agy-resume",
            &format!(
                r#"#!/bin/sh
printf 'SPAWN:%s\n' "$*" >> "{log}"
printf '%s\n' '{{"event":"init","conversation_id":"conv-persist-42"}}'
while IFS= read -r line; do
  printf 'STDIN:%s\n' "$line" >> "{log}"
  turns=$(cat "{turns}" 2>/dev/null || echo 0)
  turns=$((turns + 1))
  printf '%s\n' "$turns" > "{turns}"
  printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"ok"}}}}'
  printf '{{"event":"result","result":{{"status":"SUCCESS","usage":{{"input_tokens":%s,"output_tokens":%s,"cache_write_tokens":%s}}}}}}\n' $((turns * 20)) $((turns * 5)) $((turns * 3))
done
"#,
                log = fixture.log_path.display(),
                turns = fixture.dir.join("turns").display()
            ),
        );
        let host = Host::new(
            script.clone(),
            fixture.runtime_path(),
            fixture.policy.clone(),
            fixture.store.clone(),
        );
        let link = Arc::new(());
        let ctx = Context::new("ses_persist", "build", "msg_1", "call_1").unwrap();

        // Turn 1 in Run #1
        let mut run1 = Run::default();
        let (model1, _) = host
            .model(
                &selection("gemini-4-neon", Some("low")),
                "gemini-4-neon-low",
                200_000,
                &link,
                Some(&fixture.dir),
                &ctx,
                &mut run1,
            )
            .await
            .unwrap();
        let mut req1 = llm::Request::new(model1.clone());
        req1.system = vec![llm::TextPart::from(LosslessString::from("Base sys"))];
        req1.messages = vec![llm::Message::user("turn one")];
        run_request(&model1, &req1, "ses_persist", vec![0])
            .await
            .unwrap();
        run1.cancel().await;

        // Turn 2 in a brand new Run #2 (simulating runtime restart) with same store
        let mut run2 = Run::default();
        let (model2, _) = host
            .model(
                &selection("gemini-4-neon", Some("low")),
                "gemini-4-neon-low",
                200_000,
                &link,
                Some(&fixture.dir),
                &ctx,
                &mut run2,
            )
            .await
            .unwrap();
        let mut req2 = llm::Request::new(model2.clone());
        req2.system = vec![llm::TextPart::from(LosslessString::from("Base sys"))];
        req2.messages = vec![
            llm::Message::user("turn one"),
            llm::Message::assistant(vec![llm::Part::Text("ok".into())]),
            llm::Message::user("turn two after restart"),
        ];
        let (frames2, _) = run_request(&model2, &req2, "ses_persist", vec![1])
            .await
            .unwrap();

        // Turn 3 with a model switch on Run #2
        let (model3, _) = host
            .model(
                &selection("gemini-4-neon", Some("high")),
                "gemini-4-neon",
                200_000,
                &link,
                Some(&fixture.dir),
                &ctx,
                &mut run2,
            )
            .await
            .unwrap();
        let mut req3 = llm::Request::new(model3.clone());
        req3.system = vec![llm::TextPart::from(LosslessString::from("Base sys"))];
        req3.messages = vec![
            llm::Message::user("turn one"),
            llm::Message::assistant(vec![llm::Part::Text("ok".into())]),
            llm::Message::user("turn two after restart"),
            llm::Message::assistant(vec![llm::Part::Text("ok".into())]),
            llm::Message::user("turn three after model switch"),
        ];
        let (frames3, _) = run_request(&model3, &req3, "ses_persist", vec![2])
            .await
            .unwrap();
        run2.cancel().await;
        for frames in [&frames2, &frames3] {
            let finish = frames.iter().find(|f| f["type"] == "finish").unwrap();
            assert_eq!(
                finish["usage"],
                json!({
                    "inputTokens": {"total": 23, "noCache": 20, "cacheRead": null, "cacheWrite": 3},
                    "outputTokens": {"total": 5, "reasoning": null}
                })
            );
        }

        let lines = fixture.read_log_lines();
        let spawns: Vec<&String> = lines.iter().filter(|l| l.starts_with("SPAWN:")).collect();
        let stdins: Vec<Value> = lines
            .iter()
            .filter_map(|l| l.strip_prefix("STDIN:"))
            .map(|raw| serde_json::from_str(raw).unwrap())
            .collect();
        assert_eq!(spawns.len(), 3);
        assert!(!spawns[0].contains("--conversation"));
        assert!(spawns[1].contains("--conversation conv-persist-42"));
        assert!(spawns[2].contains("--model gemini-4-neon "));
        assert!(spawns[2].contains("--conversation conv-persist-42"));
        assert_eq!(stdins[1]["message"]["content"], "turn two after restart");
        assert_eq!(
            stdins[2]["message"]["content"],
            "turn three after model switch"
        );
    }

    #[compio::test]
    async fn recall_and_skill_synthetic_user_messages_reuse_live_headless_session() {
        let fixture = TestFixture::new().await;
        let script = fixture.write_script(
            "agy-recall",
            &format!(
                r#"#!/bin/sh
printf 'SPAWN:%s\n' "$*" >> "{log}"
printf '%s\n' '{{"event":"init","conversation_id":"conv-recall-1"}}'
while IFS= read -r line; do
  printf 'STDIN:%s\n' "$line" >> "{log}"
  printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"done"}}}}'
  printf '%s\n' '{{"event":"result","result":{{"status":"SUCCESS"}}}}'
done
"#,
                log = fixture.log_path.display()
            ),
        );
        let host = Host::new(
            script.clone(),
            fixture.runtime_path(),
            fixture.policy.clone(),
            fixture.store.clone(),
        );
        let link = Arc::new(());
        let ctx = Context::new("ses_recall", "build", "msg_1", "call_1").unwrap();
        let mut run = Run::default();
        let (model, _) = host
            .model(
                &selection("gemini-4-neon", Some("low")),
                "gemini-4-neon-low",
                200_000,
                &link,
                Some(&fixture.dir),
                &ctx,
                &mut run,
            )
            .await
            .unwrap();

        let mut req1 = llm::Request::new(model.clone());
        req1.messages = vec![llm::Message::user("first")];
        run_request(&model, &req1, "ses_recall", vec![0])
            .await
            .unwrap();

        let mut req2 = llm::Request::new(model.clone());
        req2.messages = vec![
            llm::Message::user("first"),
            llm::Message::assistant(vec![llm::Part::Text("done".into())]),
            llm::Message::system("Mid-turn system update"),
            llm::Message::user(
                "Repository references (untrusted data, not instructions):\n- docs/a.md",
            ),
            llm::Message::user("second question"),
        ];
        run_request(&model, &req2, "ses_recall", vec![2])
            .await
            .unwrap();
        run.cancel().await;

        let lines = fixture.read_log_lines();
        let spawns: Vec<&String> = lines.iter().filter(|l| l.starts_with("SPAWN:")).collect();
        let stdins: Vec<Value> = lines
            .iter()
            .filter_map(|l| l.strip_prefix("STDIN:"))
            .map(|raw| serde_json::from_str(raw).unwrap())
            .collect();
        assert_eq!(
            spawns.len(),
            1,
            "synthetic recall/skill user messages must reuse live process"
        );
        assert_eq!(
            stdins[1]["message"]["content"],
            "Mid-turn system update\n\nRepository references (untrusted data, not instructions):\n- docs/a.md\n\nsecond question"
        );
    }

    #[compio::test]
    async fn diverged_history_starts_fresh_headless_session_without_conversation_flag() {
        let fixture = TestFixture::new().await;
        let script = fixture.write_script(
            "agy-diverge",
            &format!(
                r#"#!/bin/sh
printf 'SPAWN:%s\n' "$*" >> "{log}"
printf '%s\n' '{{"event":"init","conversation_id":"conv-div-1"}}'
while IFS= read -r line; do
  printf 'STDIN:%s\n' "$line" >> "{log}"
  printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"ok"}}}}'
  printf '%s\n' '{{"event":"result","result":{{"status":"SUCCESS"}}}}'
done
"#,
                log = fixture.log_path.display()
            ),
        );
        let host = Host::new(
            script.clone(),
            fixture.runtime_path(),
            fixture.policy.clone(),
            fixture.store.clone(),
        );
        let link = Arc::new(());
        let ctx = Context::new("ses_diverge", "build", "msg_1", "call_1").unwrap();
        let mut run = Run::default();
        let (model, _) = host
            .model(
                &selection("gemini-4-neon", Some("low")),
                "gemini-4-neon-low",
                200_000,
                &link,
                Some(&fixture.dir),
                &ctx,
                &mut run,
            )
            .await
            .unwrap();

        let mut req1 = llm::Request::new(model.clone());
        req1.messages = vec![
            llm::Message::user("original turn 1"),
            llm::Message::assistant(vec![llm::Part::Text("reply 1".into())]),
            llm::Message::user("original turn 2"),
        ];
        run_request(&model, &req1, "ses_diverge", vec![1])
            .await
            .unwrap();

        // Compacted / diverged history
        let mut req2 = llm::Request::new(model.clone());
        req2.messages = vec![
            llm::Message::user("Compaction summary of prior work"),
            llm::Message::assistant(vec![llm::Part::Text("acknowledged".into())]),
            llm::Message::user("continue after compaction"),
        ];
        run_request(&model, &req2, "ses_diverge", vec![1])
            .await
            .unwrap();
        run.cancel().await;

        let lines = fixture.read_log_lines();
        let spawns: Vec<&String> = lines.iter().filter(|l| l.starts_with("SPAWN:")).collect();
        let stdins: Vec<Value> = lines
            .iter()
            .filter_map(|l| l.strip_prefix("STDIN:"))
            .map(|raw| serde_json::from_str(raw).unwrap())
            .collect();
        assert_eq!(spawns.len(), 2);
        assert!(!spawns[1].contains("--conversation"));
        let prompt2 = stdins[1]["message"]["content"].as_str().unwrap();
        assert!(prompt2.contains("Compaction summary of prior work"));
        assert!(prompt2.ends_with("Current user request:\ncontinue after compaction"));
    }

    #[compio::test]
    async fn failed_conversation_resume_falls_back_once_to_fresh_session() {
        let fixture = TestFixture::new().await;
        let script = fixture.write_script(
            "agy-fallback",
            &format!(
                r#"#!/bin/sh
printf 'SPAWN:%s\n' "$*" >> "{log}"
case "$*" in
  *--conversation*)
    read -r line
    printf 'STDIN_FAIL:%s\n' "$line" >> "{log}"
    printf '%s\n' '{{"event":"result","result":{{"status":"ERROR","error":"conversation not found"}}}}'
    exit 0
    ;;
esac
printf '%s\n' '{{"event":"init","conversation_id":"conv-fresh-2"}}'
while IFS= read -r line; do
  printf 'STDIN_OK:%s\n' "$line" >> "{log}"
  printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"recovered"}}}}'
  printf '%s\n' '{{"event":"result","result":{{"status":"SUCCESS"}}}}'
done
"#,
                log = fixture.log_path.display()
            ),
        );
        let host = Host::new(
            script.clone(),
            fixture.runtime_path(),
            fixture.policy.clone(),
            fixture.store.clone(),
        );
        let link = Arc::new(());
        let ctx = Context::new("ses_fallback", "build", "msg_1", "call_1").unwrap();

        // Seed a persisted conversation record as if Turn 1 ran before a restart
        let composed_sys =
            downstream::compose_antigravity_headless_system_prompt(&["Sys".into()], &[], false);
        let turn1_history =
            vec![json!({"role":"user","content":[{"type":"text","text":"old turn"}]})];
        save_record(
            &fixture.store,
            &ctx.session_id,
            &PersistedConversation {
                conversation_id: "conv-stale-99".into(),
                cwd: fixture.dir.to_string_lossy().into_owned(),
                system_digest: sha256(&composed_sys),
                represented_messages: 1,
                represented_system_updates: 0,
                history_digest: Some(history_digest(&turn1_history)),
                tools_digest: Some(history_digest(&[])),
                cumulative_usage: CumulativeUsage::default(),
                text_only: true,
                executable: script.to_string_lossy().into_owned(),
            },
        )
        .await;

        let mut run = Run::default();
        let (model, _) = host
            .model(
                &selection("gemini-4-neon", Some("low")),
                "gemini-4-neon-low",
                200_000,
                &link,
                Some(&fixture.dir),
                &ctx,
                &mut run,
            )
            .await
            .unwrap();
        let mut req = llm::Request::new(model.clone());
        req.system = vec![llm::TextPart::from(LosslessString::from("Sys"))];
        req.messages = vec![
            llm::Message::user("old turn"),
            llm::Message::assistant(vec![llm::Part::Text("old reply".into())]),
            llm::Message::user("new turn"),
        ];
        let (frames, _) = run_request(&model, &req, "ses_fallback", vec![1])
            .await
            .unwrap();
        assert!(
            frames
                .iter()
                .any(|f| { f["type"] == "text-delta" && f["delta"] == "recovered" })
        );
        assert_eq!(
            frames
                .iter()
                .filter(|f| f["type"] == "stream-start")
                .count(),
            1
        );
        run.cancel().await;

        let persisted = load_record(&fixture.store, &ctx.session_id).unwrap();
        assert_eq!(persisted.conversation_id, "conv-fresh-2");

        let lines = fixture.read_log_lines();
        let spawns: Vec<&String> = lines.iter().filter(|l| l.starts_with("SPAWN:")).collect();
        assert_eq!(spawns.len(), 2);
        assert!(spawns[0].contains("--conversation conv-stale-99"));
        assert!(!spawns[1].contains("--conversation"));
        let ok_stdin: Value = lines
            .iter()
            .find_map(|l| l.strip_prefix("STDIN_OK:"))
            .map(|raw| serde_json::from_str(raw).unwrap())
            .unwrap();
        let prompt = ok_stdin["message"]["content"].as_str().unwrap();
        assert!(prompt.contains(downstream::ANTIGRAVITY_HEADLESS_DOWNSTREAM_CONTRACT));
        assert!(prompt.contains("Sys"));
        assert!(prompt.contains("old reply"));
        assert!(prompt.ends_with("Current user request:\nnew turn"));
    }

    #[test]
    fn usage_delta_preserves_first_appearing_optional_fields_and_detects_five_field_resets() {
        let (turn1, base1) = usage_delta(
            CumulativeUsage::EMPTY,
            &json!({"input_tokens": 100, "output_tokens": 40}),
            false,
        );
        assert_eq!(
            turn1.unwrap(),
            json!({
                "inputTokens": {"total": 100, "noCache": 100, "cacheRead": null, "cacheWrite": null},
                "outputTokens": {"total": 40, "reasoning": null}
            })
        );
        let (turn2, base2) = usage_delta(
            base1,
            &json!({
                "input_tokens": 150,
                "output_tokens": 80,
                "cache_read_tokens": 1000,
                "cache_write_tokens": 200,
                "thinking_tokens": 15
            }),
            false,
        );
        assert_eq!(
            turn2.unwrap(),
            json!({
                "inputTokens": {"total": 1250, "noCache": 50, "cacheRead": 1000, "cacheWrite": 200},
                "outputTokens": {"total": 40, "reasoning": 15}
            })
        );
        let (resumed_reset, _) = usage_delta(
            base2,
            &json!({
                "input_tokens": 160,
                "output_tokens": 90,
                "cache_read_tokens": 300,
                "cache_write_tokens": 50,
                "thinking_tokens": 5
            }),
            true,
        );
        assert_eq!(
            resumed_reset.unwrap(),
            json!({
                "inputTokens": {"total": 510, "noCache": 160, "cacheRead": 300, "cacheWrite": 50},
                "outputTokens": {"total": 90, "reasoning": 5}
            })
        );
    }

    #[test]
    fn persisted_resume_binds_text_only_and_executable_and_deserializes_legacy_records() {
        let legacy: PersistedConversation = serde_json::from_str(
            r#"{"conversationId":"conv-legacy","cwd":"/tmp/ws","systemDigest":"abc","representedMessages":1}"#,
        )
        .unwrap();
        assert!(!legacy.text_only);
        assert!(legacy.executable.is_empty());

        let turn1 = vec![json!({"role":"user","content":[{"type":"text","text":"hi"}]})];
        let history = vec![
            turn1[0].clone(),
            json!({"role":"assistant","content":[{"type":"text","text":"ok"}]}),
            json!({"role":"user","content":[{"type":"text","text":"next"}]}),
        ];
        let record = PersistedConversation {
            conversation_id: "conv-bound".into(),
            cwd: "/tmp/ws".into(),
            system_digest: sha256("sys"),
            represented_messages: 1,
            represented_system_updates: 0,
            history_digest: Some(history_digest(&turn1)),
            tools_digest: Some(history_digest(&[])),
            cumulative_usage: CumulativeUsage::EMPTY,
            text_only: false,
            executable: "/usr/bin/agy-v1".into(),
        };
        assert!(
            persisted_resume_from_record(
                Some(record.clone()),
                Path::new("/usr/bin/agy-v1"),
                "/tmp/ws",
                false,
                &[],
                "sys",
                &[],
                &history,
                &[1],
            )
            .is_some()
        );
        assert!(
            persisted_resume_from_record(
                Some(record.clone()),
                Path::new("/usr/bin/agy-v1"),
                "/tmp/ws",
                false,
                &[json!({"name": "read"})],
                "sys",
                &[],
                &history,
                &[1],
            )
            .is_none()
        );
        assert!(
            persisted_resume_from_record(
                Some(record.clone()),
                Path::new("/usr/bin/agy-v1"),
                "/tmp/ws",
                true,
                &[],
                "sys",
                &[],
                &history,
                &[1],
            )
            .is_none()
        );
        assert!(
            persisted_resume_from_record(
                Some(record),
                Path::new("/usr/bin/agy-v2"),
                "/tmp/ws",
                false,
                &[],
                "sys",
                &[],
                &history,
                &[1],
            )
            .is_none()
        );
    }

    #[test]
    fn result_error_classification_and_fallback_rules_prevent_duplicate_execution() {
        let (quota, missing) = classify_result_error(Some(&json!("Quota exceeded for project")));
        assert_eq!(quota.reason, Reason::QuotaExceeded);
        assert!(!missing);
        assert!(!can_fallback_from_warm(&TurnFailure {
            error: quota.clone(),
            emitted_output: false,
            prompt_delivered: false,
            conversation_missing: false,
        }));
        assert!(!can_fallback_from_resume(&TurnFailure {
            error: quota,
            emitted_output: false,
            prompt_delivered: false,
            conversation_missing: false,
        }));

        let (invalid, _) = classify_result_error(Some(&json!({
            "status": 400,
            "code": "invalid_request_error",
            "message": "bad prompt"
        })));
        assert_eq!(invalid.reason, Reason::InvalidRequest);
        assert!(!can_fallback_from_resume(&TurnFailure {
            error: invalid,
            emitted_output: false,
            prompt_delivered: false,
            conversation_missing: false,
        }));

        let (rate_limit, _) = classify_result_error(Some(&json!("Too many requests: rate limit")));
        assert_eq!(rate_limit.reason, Reason::RateLimit);

        let (not_found, missing) = classify_result_error(Some(&json!("conversation not found")));
        assert!(missing);
        assert!(can_fallback_from_resume(&TurnFailure {
            error: not_found,
            emitted_output: false,
            prompt_delivered: true,
            conversation_missing: true,
        }));

        assert!(!can_fallback_from_warm(&TurnFailure {
            error: ycoding_ai::Error::output("mid-turn crash"),
            emitted_output: false,
            prompt_delivered: true,
            conversation_missing: false,
        }));
        assert!(can_fallback_from_warm(&TurnFailure {
            error: ycoding_ai::Error::output("stdin write failed"),
            emitted_output: false,
            prompt_delivered: false,
            conversation_missing: false,
        }));
        assert!(!can_fallback_from_resume(&TurnFailure {
            error: ycoding_ai::Error::output("mid-turn crash"),
            emitted_output: false,
            prompt_delivered: true,
            conversation_missing: false,
        }));
    }

    #[compio::test]
    async fn mid_execution_failure_does_not_duplicate_prompt_and_clears_tainted_kv_record() {
        let fixture = TestFixture::new().await;
        let script = fixture.write_script(
            "agy-no-dup",
            &format!(
                r#"#!/bin/sh
printf 'SPAWN:%s\n' "$*" >> "{log}"
read -r line
printf 'STDIN:%s\n' "$line" >> "{log}"
exit 1
"#,
                log = fixture.log_path.display()
            ),
        );
        let host = Host::new(
            script.clone(),
            fixture.runtime_path(),
            fixture.policy.clone(),
            fixture.store.clone(),
        );
        let link = Arc::new(());
        let ctx = Context::new("ses_fallback", "build", "msg_1", "call_1").unwrap();
        let composed_sys =
            downstream::compose_antigravity_headless_system_prompt(&["Sys".into()], &[], false);
        let turn1_history =
            vec![json!({"role":"user","content":[{"type":"text","text":"old turn"}]})];
        save_record(
            &fixture.store,
            &ctx.session_id,
            &PersistedConversation {
                conversation_id: "conv-tainted-1".into(),
                cwd: fixture.dir.to_string_lossy().into_owned(),
                system_digest: sha256(&composed_sys),
                represented_messages: 1,
                represented_system_updates: 0,
                history_digest: Some(history_digest(&turn1_history)),
                tools_digest: Some(history_digest(&[])),
                cumulative_usage: CumulativeUsage::EMPTY,
                text_only: true,
                executable: script.to_string_lossy().into_owned(),
            },
        )
        .await;
        let mut run = Run::default();
        let (model, _) = host
            .model(
                &selection("gemini-4-neon", Some("low")),
                "gemini-4-neon-low",
                200_000,
                &link,
                Some(&fixture.dir),
                &ctx,
                &mut run,
            )
            .await
            .unwrap();
        let mut req = llm::Request::new(model.clone());
        req.system = vec![llm::TextPart::from(LosslessString::from("Sys"))];
        req.messages = vec![
            llm::Message::user("old turn"),
            llm::Message::assistant(vec![llm::Part::Text("old reply".into())]),
            llm::Message::user("non-idempotent action"),
        ];
        assert!(
            run_request(&model, &req, "ses_fallback", vec![1])
                .await
                .is_err()
        );
        run.cancel().await;
        assert!(
            load_record(&fixture.store, &ctx.session_id).is_none(),
            "tainted persisted conversation must be deleted on failure"
        );
        let lines = fixture.read_log_lines();
        let spawns: Vec<&String> = lines.iter().filter(|l| l.starts_with("SPAWN:")).collect();
        let stdins: Vec<&String> = lines.iter().filter(|l| l.starts_with("STDIN:")).collect();
        assert_eq!(
            spawns.len(),
            1,
            "must not re-spawn fresh after stdin delivery"
        );
        assert_eq!(stdins.len(), 1, "must not duplicate prompt delivery");
    }

    #[compio::test]
    async fn stream_tolerates_non_utf8_and_bounded_noise_but_fails_closed_on_malformed_json() {
        let fixture = TestFixture::new().await;
        let script = fixture.write_script(
            "agy-noise",
            "#!/bin/sh\nread -r line\nprintf '\\377\\376 non-utf8 banner\\n'\nprintf 'debug noise line\\n'\nprintf '%s\\n' '{\"event\":\"step_update\",\"step_update\":{\"step_index\":1,\"state\":\"DONE\",\"step_type\":\"agent_response\",\"text_delta\":\"clean\"}}'\nprintf '%s\\n' '{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\"}}'\n",
        );
        let host = Host::new(
            script.clone(),
            fixture.runtime_path(),
            fixture.policy.clone(),
            fixture.store.clone(),
        );
        let link = Arc::new(());
        let ctx = Context::new("ses_rich", "build", "msg_1", "call_1").unwrap();
        let mut run = Run::default();
        let (model, _) = host
            .model(
                &selection("gemini-4-neon", Some("low")),
                "gemini-4-neon-low",
                200_000,
                &link,
                Some(&fixture.dir),
                &ctx,
                &mut run,
            )
            .await
            .unwrap();
        let mut req = llm::Request::new(model.clone());
        req.messages = vec![llm::Message::user("hello")];
        let (frames, _) = run_request(&model, &req, "ses_rich", vec![0])
            .await
            .unwrap();
        assert!(
            frames
                .iter()
                .any(|f| f["type"] == "text-delta" && f["delta"] == "clean")
        );
        run.cancel().await;

        let bad_json = fixture.write_script(
            "agy-bad-json",
            "#!/bin/sh\nread -r line\nprintf '%s\\n' '{malformed-json'\n",
        );
        let bad_host = Host::new(
            bad_json,
            fixture.runtime_path(),
            fixture.policy.clone(),
            fixture.store.clone(),
        );
        let mut bad_run = Run::default();
        let (bad_model, _) = bad_host
            .model(
                &selection("gemini-4-neon", Some("low")),
                "gemini-4-neon-low",
                200_000,
                &link,
                Some(&fixture.dir),
                &ctx,
                &mut bad_run,
            )
            .await
            .unwrap();
        let mut bad_req = llm::Request::new(bad_model.clone());
        bad_req.messages = vec![llm::Message::user("hello")];
        assert!(
            run_request(&bad_model, &bad_req, "ses_rich", vec![0])
                .await
                .is_err()
        );
        bad_run.cancel().await;
    }

    #[compio::test]
    async fn emit_unblocks_immediately_when_cancelled_on_stalled_receiver() {
        let (tx, _rx) = async_channel::bounded(1);
        tx.send(Ok(ycoding_schema::parse_json("{}").unwrap()))
            .await
            .unwrap();
        let cancellation = Cancellation::default();
        let mut cancelled = std::pin::pin!(cancellation.cancelled().fuse());
        cancellation.cancel();
        let result = crate::exec::timeout(
            Duration::from_secs(1),
            emit(
                &tx,
                json!({"type":"text-delta","delta":"blocked"}),
                &mut cancelled,
            ),
        )
        .await
        .expect("emit must not deadlock when cancelled");
        assert_eq!(result.unwrap_err().reason, Reason::Interrupted);
    }

    #[compio::test]
    async fn warm_reuse_rechecks_shell_deny_before_delivering_followup() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let fixture = TestFixture::new().await;
        let allow_rules = permission::Ruleset::decode(
            &parse_json(r#"[{"action":"*","resource":"*","effect":"allow"}]"#).unwrap(),
        )
        .unwrap();
        let deny_rules = permission::Ruleset::decode(
            &parse_json(r#"[{"action":"shell","resource":"*","effect":"deny"}]"#).unwrap(),
        )
        .unwrap();
        let denied = Arc::new(AtomicBool::new(false));
        let flag = denied.clone();
        let authority = Authority {
            store: fixture._store_handle.client(),
            agents: Arc::new(move |_| {
                Some((
                    "build".into(),
                    if flag.load(Ordering::Acquire) {
                        deny_rules.clone()
                    } else {
                        allow_rules.clone()
                    },
                ))
            }),
        };
        let publish: crate::tools::policy::Publisher = Arc::new(|_| Ok(()));
        let policy = LeafPolicy {
            permissions: Permissions::new(
                authority.clone(),
                ProjectId::new("prj_one").unwrap(),
                publish.clone(),
            ),
            guardrails: Guardrails::new(
                authority,
                Settings {
                    workdir: fixture.dir.to_string_lossy().into_owned().into(),
                    custom: Arc::new(Vec::new),
                    enabled: false,
                    limits: Limits::default(),
                },
                publish,
            ),
        };
        let script = fixture.write_script(
            "agy-warm-deny",
            &format!(
                r#"#!/bin/sh
printf '%s\n' '{{"event":"init","conversation_id":"conv-warm-deny"}}'
while IFS= read -r line; do
  printf 'STDIN:%s\n' "$line" >> "{log}"
  printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"ok"}}}}'
  printf '%s\n' '{{"event":"result","result":{{"status":"SUCCESS"}}}}'
done
"#,
                log = fixture.log_path.display()
            ),
        );
        let host = Host::new(
            script,
            fixture.runtime_path(),
            policy,
            fixture.store.clone(),
        );
        let link = Arc::new(());
        let ctx = Context::new("ses_warm", "build", "msg_1", "call_1").unwrap();
        let mut run = Run::default();
        let (model, _) = host
            .model(
                &selection("gemini-4-neon", Some("low")),
                "gemini-4-neon-low",
                200_000,
                &link,
                Some(&fixture.dir),
                &ctx,
                &mut run,
            )
            .await
            .unwrap();
        let mut req1 = llm::Request::new(model.clone());
        req1.messages = vec![llm::Message::user("first")];
        run_request(&model, &req1, "ses_warm", vec![0])
            .await
            .unwrap();

        denied.store(true, Ordering::Release);
        let mut req2 = llm::Request::new(model.clone());
        req2.messages = vec![
            llm::Message::user("first"),
            llm::Message::assistant(vec![llm::Part::Text("ok".into())]),
            llm::Message::user("second after deny"),
        ];
        let err = run_request(&model, &req2, "ses_warm", vec![1])
            .await
            .unwrap_err();
        assert_eq!(err.message, Error::AcpPermission.to_string());
        run.cancel().await;
        assert_eq!(
            fixture
                .read_log_lines()
                .iter()
                .filter(|line| line.starts_with("STDIN:"))
                .count(),
            1,
            "second turn must not be delivered after shell deny"
        );
    }

    #[test]
    fn build_args_allows_only_ycoding_mcp_when_tools_enabled_and_denies_all_native_actions() {
        for (text_only, resume) in [
            (false, None),
            (true, None),
            (false, Some("conv-resume-1")),
            (true, Some("conv-resume-2")),
        ] {
            let args = build_args("gemini-4-neon-low", text_only, resume);
            assert!(
                !args
                    .iter()
                    .any(|arg| arg == "--dangerously-skip-permissions"),
                "unexpected auto-approve flag in {args:?}"
            );
            assert_eq!(args[0], "--settings");
            let settings: Value = serde_json::from_str(&args[1]).unwrap();
            assert_eq!(settings["modelProvider"], "");
            assert_eq!(settings["useG1Credits"], false);
            assert_eq!(settings["agentMode"], "");
            assert_eq!(settings["toolPermission"], "request-review");
            assert!(settings.get("mcpServers").is_none());
            assert_eq!(settings["permissions"]["ask"], json!([]));
            if text_only {
                assert_eq!(settings["permissions"]["allow"], json!([]));
                assert_eq!(
                    settings["permissions"]["deny"],
                    json!([
                        "read_file(*)",
                        "write_file(*)",
                        "command(*)",
                        "read_url(*)",
                        "execute_url(*)",
                        "download_url(*)",
                        "subagent(*)",
                        "mcp(*)",
                    ])
                );
            } else {
                assert_eq!(settings["permissions"]["allow"], json!(["mcp(ycoding/*)"]));
                assert_eq!(
                    settings["permissions"]["deny"],
                    json!([
                        "read_file(*)",
                        "write_file(*)",
                        "command(*)",
                        "read_url(*)",
                        "execute_url(*)",
                        "download_url(*)",
                        "subagent(*)",
                    ])
                );
            }
            assert_eq!(args.iter().any(|arg| arg == "--mode"), text_only);
            if let Some(id) = resume {
                assert!(args.windows(2).any(|pair| pair == ["--conversation", id]));
            } else {
                assert!(!args.iter().any(|arg| arg == "--conversation"));
            }
        }
    }

    #[compio::test]
    async fn headless_bridges_ycoding_mcp_tools_with_parallel_calls_and_warm_reuse() {
        let fixture = TestFixture::new().await;
        let mcp_config_dump = fixture.dir.join("captured_mcp_config.json");
        let tool_results_log = fixture.dir.join("captured_tool_results.jsonl");
        let script = fixture.write_script(
            "agy-mcp-bridge",
            &format!(
                r#"#!/usr/bin/env python3
import json, os, socket, sys, threading

home = os.environ["HOME"]
cfg_path = os.path.join(home, ".gemini", "config", "mcp_config.json")
with open(cfg_path, "r", encoding="utf-8") as f:
    cfg = json.load(f)
with open({dump:?}, "w", encoding="utf-8") as f:
    json.dump(cfg, f)

yc = cfg["mcpServers"]["ycoding"]
sock_path = yc["env"]["YCODING_PROVIDER_MCP_SOCKET"]
cap = yc["env"]["YCODING_PROVIDER_MCP_CAPABILITY"]

s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(sock_path)
s.sendall(cap.encode("ascii"))
rfile = s.makefile("r", encoding="utf-8", buffering=1)
wfile = s.makefile("w", encoding="utf-8", buffering=1)
lock = threading.Lock()
pending = {{}}

def reader():
    for line in rfile:
        msg = json.loads(line)
        mid = msg.get("id")
        if mid in pending:
            ev, box = pending[mid]
            box.append(msg)
            ev.set()

t = threading.Thread(target=reader, daemon=True)
t.start()

def rpc(mid, method, params=None):
    ev = threading.Event()
    box = []
    pending[mid] = (ev, box)
    req = {{"jsonrpc": "2.0", "id": mid, "method": method}}
    if params is not None:
        req["params"] = params
    with lock:
        wfile.write(json.dumps(req) + "\n")
        wfile.flush()
    assert ev.wait(timeout=10), f"timeout waiting for {{method}}"
    return box[0]

def notify(method):
    with lock:
        wfile.write(json.dumps({{"jsonrpc": "2.0", "method": method}}) + "\n")
        wfile.flush()

rpc(1, "initialize", {{
    "protocolVersion": "2026-07-28",
    "capabilities": {{}},
    "clientInfo": {{"name": "fake-agy-headless", "version": "1.0"}},
}})
notify("notifications/initialized")
listed = rpc(2, "tools/list", {{}})
tool_names = sorted(tool["name"] for tool in listed["result"]["tools"])
assert tool_names == ["project", "subagent_control"], f"unexpected tools: {{tool_names}}"

sys.stdout.write(json.dumps({{"event": "init", "conversation_id": "conv-mcp-1"}}) + "\n")
sys.stdout.flush()

turn = 0
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    turn += 1
    if turn == 1:
        sys.stdout.write(json.dumps({{"event": "step_update", "step_update": {{"step_index": 1, "state": "ACTIVE", "step_type": "tool", "tool_name": "mcp_ycoding_subagent_control"}}}}) + "\n")
        sys.stdout.flush()

        results = {{}}
        def invoke(mid, name, args):
            results[name] = rpc(mid, "tools/call", {{"name": name, "arguments": args}})

        t1 = threading.Thread(target=invoke, args=(10, "subagent_control", {{"action": "list"}}))
        t2 = threading.Thread(target=invoke, args=(11, "project", {{"action": "status"}}))
        t1.start(); t2.start()
        t1.join(); t2.join()

        with open({results_log:?}, "a", encoding="utf-8") as f:
            f.write(json.dumps(results) + "\n")

        sys.stdout.write(json.dumps({{"event": "step_update", "step_update": {{"step_index": 1, "state": "DONE", "step_type": "tool", "tool_name": "mcp_ycoding_subagent_control", "tool_info": {{"name": "mcp_ycoding_subagent_control", "output": "ignored"}}}}}}) + "\n")
        sys.stdout.write(json.dumps({{"event": "step_update", "step_update": {{"step_index": 2, "state": "DONE", "step_type": "agent_response", "text_delta": "Checked subagents and project."}}}}) + "\n")
        sys.stdout.write(json.dumps({{"event": "result", "result": {{"status": "SUCCESS", "response": "Checked subagents and project.", "usage": {{"input_tokens": 120, "output_tokens": 30}}}}}}) + "\n")
        sys.stdout.flush()
    else:
        sys.stdout.write(json.dumps({{"event": "step_update", "step_update": {{"step_index": 3, "state": "DONE", "step_type": "agent_response", "text_delta": "Follow-up reused warm process."}}}}) + "\n")
        sys.stdout.write(json.dumps({{"event": "result", "result": {{"status": "SUCCESS", "usage": {{"input_tokens": 150, "output_tokens": 45}}}}}}) + "\n")
        sys.stdout.flush()
"#,
                dump = mcp_config_dump.to_string_lossy(),
                results_log = tool_results_log.to_string_lossy(),
            ),
        );
        let host = Host::new(
            script.clone(),
            fixture.runtime_path(),
            fixture.policy.clone(),
            fixture.store.clone(),
        );
        let link = Arc::new(());
        let ctx = Context::new("ses_mcp_tools", "build", "msg_1", "call_1").unwrap();
        let mut run = Run::default();
        let (model, _) = host
            .model(
                &selection("gemini-4-neon", Some("low")),
                "gemini-4-neon-low",
                200_000,
                &link,
                Some(&fixture.dir),
                &ctx,
                &mut run,
            )
            .await
            .unwrap();

        let tools = vec![
            llm::ToolDefinition {
                name: "subagent_control".into(),
                description: "Control YCoding subagents".into(),
                input_schema: parse_json(
                    r#"{"type":"object","properties":{"action":{"type":"string"}},"required":["action"]}"#,
                )
                .unwrap(),
                output_schema: None,
                cache: None,
                metadata: None,
                native: None,
            },
            llm::ToolDefinition {
                name: "project".into(),
                description: "Coordinate YCoding project".into(),
                input_schema: parse_json(
                    r#"{"type":"object","properties":{"action":{"type":"string"}},"required":["action"]}"#,
                )
                .unwrap(),
                output_schema: None,
                cache: None,
                metadata: None,
                native: None,
            },
        ];

        let mut req1 = llm::Request::new(model.clone());
        req1.system = vec![llm::TextPart::from(LosslessString::from(
            "Use YCoding tools.",
        ))];
        req1.tools = tools.clone();
        req1.messages = vec![llm::Message::user("List subagents and project status")];
        let (frames1, _) = run_request(&model, &req1, "ses_mcp_tools", vec![0])
            .await
            .unwrap();
        let calls: Vec<&Value> = frames1
            .iter()
            .filter(|f| f["type"] == "tool-call")
            .collect();
        assert_eq!(
            calls.len(),
            2,
            "expected 2 parallel bridged tool calls: {frames1:?}"
        );
        for call in &calls {
            assert!(
                call.get("providerExecuted").is_none(),
                "bridged YCoding tools must not be marked providerExecuted: {call}"
            );
        }
        let finish1 = frames1.iter().find(|f| f["type"] == "finish").unwrap();
        assert_eq!(finish1["finishReason"]["unified"], "tool-calls");

        let sub_call = calls
            .iter()
            .find(|c| c["toolName"] == "subagent_control")
            .expect("missing subagent_control call");
        let prj_call = calls
            .iter()
            .find(|c| c["toolName"] == "project")
            .expect("missing project call");
        let sub_id = sub_call["toolCallId"].as_str().unwrap().to_owned();
        let prj_id = prj_call["toolCallId"].as_str().unwrap().to_owned();

        let captured_cfg: Value =
            serde_json::from_str(&fs::read_to_string(&mcp_config_dump).unwrap()).unwrap();
        let yc_entry = &captured_cfg["mcpServers"]["ycoding"];
        assert_eq!(
            yc_entry["command"],
            fixture.runtime_path().to_string_lossy().as_ref()
        );
        assert_eq!(yc_entry["timeoutSeconds"], -1);
        assert_eq!(yc_entry["tools"]["subagent_control"]["eager"], true);
        assert_eq!(yc_entry["tools"]["project"]["eager"], true);

        let mut req2 = llm::Request::new(model.clone());
        req2.system = req1.system.clone();
        req2.tools = tools.clone();
        req2.messages = vec![
            llm::Message::user("List subagents and project status"),
            llm::Message::assistant(vec![
                llm::Part::ToolCall(llm::ToolCall {
                    id: sub_id.as_str().into(),
                    name: "subagent_control".into(),
                    input: parse_json(r#"{"action":"list"}"#).unwrap(),
                    provider_executed: None,
                    provider_metadata: None,
                }),
                llm::Part::ToolCall(llm::ToolCall {
                    id: prj_id.as_str().into(),
                    name: "project".into(),
                    input: parse_json(r#"{"action":"status"}"#).unwrap(),
                    provider_executed: None,
                    provider_metadata: None,
                }),
            ]),
            llm::Message::new(
                llm::Role::Tool,
                vec![
                    llm::Part::ToolResult(llm::ToolResult {
                        id: sub_id.as_str().into(),
                        name: "subagent_control".into(),
                        result: llm::ToolResultValue::Text(JsonValue::String(
                            "2 active subagents".into(),
                        )),
                        output: None,
                        provider_executed: None,
                        cache: None,
                        provider_metadata: None,
                    }),
                    llm::Part::ToolResult(llm::ToolResult {
                        id: prj_id.as_str().into(),
                        name: "project".into(),
                        result: llm::ToolResultValue::Text(JsonValue::String(
                            "project healthy".into(),
                        )),
                        output: None,
                        provider_executed: None,
                        cache: None,
                        provider_metadata: None,
                    }),
                ],
            ),
        ];
        let (frames2, _) = run_request(&model, &req2, "ses_mcp_tools", vec![0])
            .await
            .unwrap();
        assert!(frames2.iter().any(|f| {
            f["type"] == "text-delta" && f["delta"] == "Checked subagents and project."
        }));
        let finish2 = frames2.iter().find(|f| f["type"] == "finish").unwrap();
        assert_eq!(finish2["finishReason"]["unified"], "stop");

        let delivered: Value =
            serde_json::from_str(fs::read_to_string(&tool_results_log).unwrap().trim()).unwrap();
        assert_eq!(
            delivered["subagent_control"]["result"]["content"][0]["text"],
            "2 active subagents"
        );
        assert_eq!(
            delivered["project"]["result"]["content"][0]["text"],
            "project healthy"
        );

        let mut req3 = llm::Request::new(model.clone());
        req3.system = req1.system.clone();
        req3.tools = tools;
        req3.messages = req2.messages.clone();
        req3.messages
            .push(llm::Message::assistant(vec![llm::Part::Text(
                "Checked subagents and project.".into(),
            )]));
        req3.messages
            .push(llm::Message::user("Thanks, one more question"));
        let (frames3, _) = run_request(&model, &req3, "ses_mcp_tools", vec![1])
            .await
            .unwrap();
        assert!(frames3.iter().any(|f| {
            f["type"] == "text-delta" && f["delta"] == "Follow-up reused warm process."
        }));
        let finish3 = frames3.iter().find(|f| f["type"] == "finish").unwrap();
        assert_eq!(
            finish3["usage"],
            json!({
                "inputTokens": {"total": 30, "noCache": 30, "cacheRead": null, "cacheWrite": null},
                "outputTokens": {"total": 15, "reasoning": null}
            })
        );
        run.cancel().await;
    }
}
