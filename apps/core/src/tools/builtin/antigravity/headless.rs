use super::{Error, HEADLESS_ROUTE_ID, environment, valid_slug};
use crate::{
    process::guardrails::Reservation,
    resources::{
        acp::{client::LimitedRead, current_user_prompt, process::Process},
        downstream::IsolatedWorkspace,
    },
    session::prompt_cache::sha256,
    tools::{
        code_mode::Cancellation,
        context::{Context, policy::LeafPolicy},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout, Command},
    sync::{Mutex, mpsc},
};
use ycoding_ai::{
    llm,
    provider_error::{Failure, Reason, classify},
    route::{
        LanguageAttempt, LanguageFuture, ProcessInput, Protocol, Route, StreamParser, Transport,
    },
};
use ycoding_schema::{JsonValue, LosslessString, model};

const HEADLESS_SETTINGS: &str = r#"{"modelProvider":"","useG1Credits":false,"permissions":{"deny":["read_file(*)","write_file(*)","command(*)","read_url(*)","execute_url(*)","download_url(*)","subagent(*)","mcp(*)"]}}"#;
const MAX_CONVERSATION_ID_BYTES: usize = 256;
const MAX_TOKEN_COUNT: u64 = (1 << 53) - 1;
const MAX_STDOUT_NOISE_LINES: usize = 64;
const MAX_STDOUT_NOISE_BYTES: usize = 64 * 1024;
const GRACEFUL_EOF_TIMEOUT: Duration = Duration::from_millis(250);

#[derive(Clone)]
pub(crate) struct Host {
    executable: PathBuf,
    policy: LeafPolicy,
    store: crate::session::store::Service,
}

struct Bound {
    executable: PathBuf,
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
            live.process.shutdown_graceful().await;
        }
    }
}

struct HeadlessProcess {
    process: Process,
    stdin: Option<ChildStdin>,
    stdout: BufReader<LimitedRead<ChildStdout>>,
    _reservation: Reservation,
    _lifetime: Option<Arc<dyn Send + Sync>>,
}

impl HeadlessProcess {
    async fn shutdown_graceful(mut self) {
        drop(self.stdin.take());
        let mut drain = Vec::new();
        let _ = tokio::time::timeout(GRACEFUL_EOF_TIMEOUT, async {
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
    conversation_id: Option<String>,
    executable: PathBuf,
    cwd: PathBuf,
    slug: String,
    text_only: bool,
    system: String,
    system_updates: Vec<String>,
    history: Vec<Value>,
    cumulative_usage: CumulativeUsage,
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
        false
    }

    fn id(&self) -> &'static str {
        ycoding_ai::ai_sdk::Protocol.id()
    }

    fn lower(&self, request: &llm::Request) -> Result<JsonValue, ycoding_ai::Error> {
        let mut request = request.clone();
        let mut system_updates = Vec::new();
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
        let text_only = request.tool_choice == Some(llm::ToolChoice::None);
        let mut body = ycoding_ai::ai_sdk::Protocol.lower(&request)?;
        let JsonValue::Object(fields) = &mut body else {
            return Err(ycoding_ai::Error::invalid(
                "Invalid Antigravity headless request body",
            ));
        };
        fields.insert(
            "headlessSystemUpdates".into(),
            JsonValue::Array(system_updates),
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
        policy: LeafPolicy,
        store: crate::session::store::Service,
    ) -> Self {
        Self {
            executable,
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
                && Arc::ptr_eq(&bound.link, link)
                && bound.agent == context.agent
                && &bound.selection == selection
                && bound.slug == slug
                && bound.cwd.as_deref() == cwd
        }) {
            run.cancel().await;
            run.0 = Some(Bound {
                executable: self.executable.clone(),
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
            let (sender, receiver) = mpsc::channel(32);
            let executable = self.executable.clone();
            let policy = self.policy.clone();
            let store = self.store.clone();
            let slug = self.slug.clone();
            let capacity = self.capacity;
            let cwd = self.cwd.clone();
            let context = self.context.clone();
            let conversation = self.conversation.clone();
            tokio::spawn(async move {
                let result = run(
                    executable,
                    policy,
                    store,
                    slug,
                    capacity,
                    cwd,
                    context,
                    conversation,
                    input,
                    &sender,
                )
                .await;
                if let Err(error) = result {
                    let _ = sender.send(Err(error)).await;
                }
            });
            Ok(receiver)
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

struct TurnSuccess {
    conversation_id: Option<String>,
    usage_frame: Option<Value>,
    cumulative_usage: CumulativeUsage,
    context: Option<(u64, u64)>,
    answered: bool,
}

struct TurnFailure {
    error: ycoding_ai::Error,
    emitted_output: bool,
    prompt_delivered: bool,
    conversation_missing: bool,
}

#[allow(clippy::too_many_arguments)]
async fn run(
    executable: PathBuf,
    policy: LeafPolicy,
    store: crate::session::store::Service,
    slug: String,
    capacity: i64,
    bound_cwd: Option<PathBuf>,
    context: Context,
    conversation: Conversation,
    input: ProcessInput,
    sender: &mpsc::Sender<Result<JsonValue, ycoding_ai::Error>>,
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
    let text_only = body["headlessTextOnly"].as_bool().unwrap_or(false);
    let history = prompt
        .into_iter()
        .filter(|message| message["role"] != "system")
        .collect::<Vec<_>>();

    let (cwd, lifetime) = resolve_cwd(bound_cwd.as_deref())
        .map_err(|_| failed("execution workspace is unavailable"))?;

    let cancelled = async {
        tokio::select! {
            _ = context.cancellation.cancelled() => {},
            _ = conversation.stopped.cancelled() => {},
            _ = sender.closed() => {},
        }
    };
    tokio::pin!(cancelled);

    let mut slot = tokio::select! {
        biased;
        _ = &mut cancelled => return Err(ycoding_ai::Error::interrupted()),
        slot = conversation.live.lock() => slot,
    };

    let mut stream_started = false;
    let persisted_record = load_record(&store, &context.session_id);

    if let Some(mut previous) = slot.take() {
        let warm_prompt = can_reuse_live(
            &previous,
            &executable,
            &cwd,
            &slug,
            text_only,
            &system,
            &system_updates,
            &history,
            &input.current_user_inputs,
        );
        if let Some(followup) = warm_prompt {
            if let Err(denied) =
                ensure_reuse_not_denied(&policy, &context, &executable, &slug, text_only)
            {
                previous.process.shutdown_now().await;
                return Err(denied.into_ai_error());
            }
            delete_record(&store, &context.session_id).await;
            ensure_stream_started(sender, &mut stream_started, &mut cancelled).await?;
            match execute_turn(
                &mut previous.process,
                &followup,
                previous.conversation_id.clone(),
                previous.cumulative_usage,
                false,
                capacity,
                sender,
                &mut cancelled,
            )
            .await
            {
                Ok(outcome) => {
                    previous.conversation_id = outcome.conversation_id;
                    previous.cumulative_usage = outcome.cumulative_usage;
                    previous.history = history;
                    previous.system_updates = system_updates;
                    return settle_success(
                        &store,
                        &context,
                        &mut slot,
                        previous,
                        (outcome.usage_frame, outcome.context),
                        outcome.answered,
                        sender,
                        &mut cancelled,
                    )
                    .await;
                }
                Err(failure) => {
                    previous.process.shutdown_now().await;
                    if !can_fallback_from_warm(&failure) {
                        return Err(failure.error);
                    }
                    tracing::debug!(
                        "Antigravity warm headless process failed before delivery; attempting resume"
                    );
                }
            }
        } else {
            previous.process.shutdown_graceful().await;
        }
    }

    if let Some((conversation_id, followup, baseline)) = persisted_resume_from_record(
        persisted_record,
        &executable,
        &cwd,
        text_only,
        &system,
        &system_updates,
        &history,
        &input.current_user_inputs,
    ) {
        let spawned = spawn_process(
            &executable,
            &policy,
            &context,
            &cwd,
            lifetime.clone(),
            &slug,
            text_only,
            Some(&conversation_id),
            &mut cancelled,
        )
        .await;
        match spawned {
            Ok(mut process) => {
                delete_record(&store, &context.session_id).await;
                ensure_stream_started(sender, &mut stream_started, &mut cancelled).await?;
                match execute_turn(
                    &mut process,
                    &followup,
                    Some(conversation_id),
                    baseline,
                    true,
                    capacity,
                    sender,
                    &mut cancelled,
                )
                .await
                {
                    Ok(outcome) => {
                        let live = Live {
                            process,
                            conversation_id: outcome.conversation_id,
                            executable,
                            cwd,
                            slug,
                            text_only,
                            system,
                            system_updates,
                            history,
                            cumulative_usage: outcome.cumulative_usage,
                        };
                        return settle_success(
                            &store,
                            &context,
                            &mut slot,
                            live,
                            (outcome.usage_frame, outcome.context),
                            outcome.answered,
                            sender,
                            &mut cancelled,
                        )
                        .await;
                    }
                    Err(failure) => {
                        process.shutdown_now().await;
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
                delete_record(&store, &context.session_id).await;
                tracing::info!(
                    "Antigravity headless --conversation resume startup failed; retrying fresh"
                );
            }
            Err(other) => return Err(other.into_ai_error()),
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
    let mut process = spawn_process(
        &executable,
        &policy,
        &context,
        &cwd,
        lifetime,
        &slug,
        text_only,
        None,
        &mut cancelled,
    )
    .await
    .map_err(SpawnFailure::into_ai_error)?;

    ensure_stream_started(sender, &mut stream_started, &mut cancelled).await?;
    match execute_turn(
        &mut process,
        &prompt_text,
        None,
        CumulativeUsage::EMPTY,
        false,
        capacity,
        sender,
        &mut cancelled,
    )
    .await
    {
        Ok(outcome) => {
            let live = Live {
                process,
                conversation_id: outcome.conversation_id,
                executable,
                cwd,
                slug,
                text_only,
                system,
                system_updates,
                history,
                cumulative_usage: outcome.cumulative_usage,
            };
            settle_success(
                &store,
                &context,
                &mut slot,
                live,
                (outcome.usage_frame, outcome.context),
                outcome.answered,
                sender,
                &mut cancelled,
            )
            .await
        }
        Err(failure) => {
            process.shutdown_now().await;
            Err(failure.error)
        }
    }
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

async fn ensure_stream_started<F: std::future::Future<Output = ()> + Unpin>(
    sender: &mpsc::Sender<Result<JsonValue, ycoding_ai::Error>>,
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
async fn settle_success<F: std::future::Future<Output = ()> + Unpin>(
    store: &crate::session::store::Service,
    context: &Context,
    slot: &mut Option<Live>,
    live: Live,
    (usage_frame, context_sample): (Option<Value>, Option<(u64, u64)>),
    answered: bool,
    sender: &mpsc::Sender<Result<JsonValue, ycoding_ai::Error>>,
    cancelled: &mut F,
) -> Result<(), ycoding_ai::Error> {
    if !answered {
        tracing::debug!("Antigravity headless turn completed without meaningful text");
    }
    if let Some(conversation_id) = live
        .conversation_id
        .as_deref()
        .filter(|id| valid_conversation_id(id))
    {
        let record = PersistedConversation {
            conversation_id: conversation_id.to_owned(),
            cwd: live.cwd.to_string_lossy().into_owned(),
            system_digest: sha256(&live.system),
            represented_messages: live.history.len(),
            represented_system_updates: live.system_updates.len(),
            history_digest: Some(history_digest(&live.history)),
            cumulative_usage: live.cumulative_usage,
            text_only: live.text_only,
            executable: live.executable.to_string_lossy().into_owned(),
        };
        save_record(store, &context.session_id, &record).await;
    }
    *slot = Some(live);
    let finished = emit_finish(sender, usage_frame, context_sample, cancelled).await;
    if finished.is_err()
        && let Some(live) = slot.take()
    {
        live.process.shutdown_now().await;
    }
    finished
}

#[allow(clippy::too_many_arguments)]
async fn spawn_process<F: std::future::Future<Output = ()> + Unpin>(
    executable: &Path,
    policy: &LeafPolicy,
    context: &Context,
    cwd: &Path,
    lifetime: Option<Arc<dyn Send + Sync>>,
    slug: &str,
    text_only: bool,
    resume_conversation: Option<&str>,
    cancelled: &mut F,
) -> Result<HeadlessProcess, SpawnFailure> {
    if !executable.is_absolute() || !executable.is_file() || !cwd.is_absolute() || !cwd.is_dir() {
        return Err(SpawnFailure::Startup);
    }
    let args = build_args(slug, text_only, resume_conversation);
    let resources = vec![format!("{} {}", executable.display(), args.join(" ")).into()];
    tokio::select! {
        biased;
        _ = &mut *cancelled => return Err(SpawnFailure::Cancelled),
        result = policy.assert(context, "shell", resources.clone(), resources.clone(), None) => {
            result.map_err(|_| SpawnFailure::Permission)?;
        }
    }
    let reservation = tokio::select! {
        biased;
        _ = &mut *cancelled => return Err(SpawnFailure::Cancelled),
        result = policy.reserve(context, "shell", resources, None) => {
            result.map_err(|_| SpawnFailure::Permission)?
        }
    };
    let mut command = Command::new(executable);
    command
        .args(&args)
        .current_dir(cwd)
        .env_clear()
        .envs(environment());
    let (process, stdin, stdout) = tokio::select! {
        biased;
        _ = &mut *cancelled => return Err(SpawnFailure::Cancelled),
        spawned = Process::spawn(&mut command) => spawned.map_err(|_| SpawnFailure::Startup)?,
    };
    Ok(HeadlessProcess {
        process,
        stdin: Some(stdin),
        stdout: BufReader::new(LimitedRead::new(stdout)),
        _reservation: reservation,
        _lifetime: lifetime,
    })
}

fn resolve_cwd(cwd: Option<&Path>) -> Result<(PathBuf, Option<Arc<dyn Send + Sync>>), Error> {
    if let Some(dir) = cwd.filter(|dir| dir.is_absolute() && dir.is_dir()) {
        Ok((dir.to_owned(), None))
    } else {
        let scratch = Arc::new(
            IsolatedWorkspace::new("ycoding-antigravity-")
                .map_err(|_| Error::ConfinementUnavailable)?,
        );
        let dir = scratch.path().to_owned();
        Ok((dir, Some(scratch)))
    }
}

fn valid_conversation_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_CONVERSATION_ID_BYTES
        && !id.starts_with('-')
        && !id.chars().any(char::is_control)
}

fn build_args(slug: &str, text_only: bool, resume_conversation: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "--settings".to_owned(),
        HEADLESS_SETTINGS.to_owned(),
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
fn can_reuse_live(
    previous: &Live,
    executable: &Path,
    cwd: &Path,
    slug: &str,
    text_only: bool,
    system: &str,
    system_updates: &[String],
    history: &[Value],
    current_user_inputs: &[usize],
) -> Option<String> {
    if previous.executable != executable
        || previous.cwd != cwd
        || previous.slug != slug
        || previous.text_only != text_only
        || previous.system != system
        || !system_updates.starts_with(&previous.system_updates)
        || !history.starts_with(&previous.history)
    {
        return None;
    }
    let tail = history.get(previous.history.len()..)?;
    let before = previous
        .history
        .iter()
        .filter(|message| message["role"] == "user")
        .count();
    let new_updates = system_updates.get(previous.system_updates.len()..)?;
    followup_prompt(tail, before, current_user_inputs, new_updates)
}

#[allow(clippy::too_many_arguments)]
fn persisted_resume_from_record(
    record: Option<PersistedConversation>,
    executable: &Path,
    cwd: &Path,
    text_only: bool,
    system: &str,
    system_updates: &[String],
    history: &[Value],
    current_user_inputs: &[usize],
) -> Option<(String, String, CumulativeUsage)> {
    let record = record?;
    if !valid_conversation_id(&record.conversation_id)
        || record.cwd != cwd.to_string_lossy()
        || record.text_only != text_only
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
async fn execute_turn<F: std::future::Future<Output = ()> + Unpin>(
    process: &mut HeadlessProcess,
    prompt_text: &str,
    mut conversation_id: Option<String>,
    previous_usage: CumulativeUsage,
    resumed: bool,
    capacity: i64,
    sender: &mpsc::Sender<Result<JsonValue, ycoding_ai::Error>>,
    cancelled: &mut F,
) -> Result<TurnSuccess, TurnFailure> {
    let mut emitted_output = false;
    let fail = |error: ycoding_ai::Error,
                emitted_output: bool,
                prompt_delivered: bool,
                conversation_missing: bool| TurnFailure {
        error,
        emitted_output,
        prompt_delivered,
        conversation_missing,
    };

    let payload = json!({
        "event": "user",
        "message": {
            "content": prompt_text,
        },
    });
    let mut encoded = serde_json::to_string(&payload).map_err(|_| {
        fail(
            ycoding_ai::Error::output("Antigravity headless request encoding failed"),
            false,
            false,
            false,
        )
    })?;
    encoded.push('\n');

    let stdin = process.stdin.as_mut().ok_or_else(|| {
        fail(
            ycoding_ai::Error::output("Antigravity headless stdin unavailable"),
            false,
            false,
            false,
        )
    })?;
    tokio::select! {
        biased;
        _ = &mut *cancelled => return Err(fail(ycoding_ai::Error::interrupted(), false, false, false)),
        write = async {
            stdin.write_all(encoded.as_bytes()).await?;
            stdin.flush().await
        } => {
            write.map_err(|_| {
                fail(
                    ycoding_ai::Error::output("Antigravity headless stdin write failed"),
                    false,
                    false,
                    false,
                )
            })?;
        }
    }
    let prompt_delivered = true;

    let mut last_context = None;
    let mut context_step = None;
    let mut text_open = false;
    let mut reasoning_open = false;
    let mut streamed_text = false;
    let mut answered = false;
    let mut active_tools: BTreeMap<u64, String> = BTreeMap::new();
    let mut settled_tools: BTreeSet<u64> = BTreeSet::new();
    let mut buf = Vec::new();
    let mut noise_lines = 0usize;
    let mut noise_bytes = 0usize;

    loop {
        buf.clear();
        let read = tokio::select! {
            biased;
            _ = &mut *cancelled => {
                return Err(fail(ycoding_ai::Error::interrupted(), emitted_output, prompt_delivered, false));
            }
            result = process.stdout.read_until(b'\n', &mut buf) => result,
        };
        let bytes = read.map_err(|_| {
            fail(
                ycoding_ai::Error::output("Antigravity headless stdout read failed"),
                emitted_output,
                prompt_delivered,
                false,
            )
        })?;
        if bytes == 0 {
            return Err(fail(
                ycoding_ai::Error::output(
                    "Antigravity headless stream ended before terminal result",
                ),
                emitted_output,
                prompt_delivered,
                false,
            ));
        }
        let decoded = String::from_utf8_lossy(&buf);
        let trimmed = decoded.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !trimmed.starts_with('{') {
            noise_lines += 1;
            noise_bytes = noise_bytes.saturating_add(buf.len());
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
                    prompt_delivered,
                    false,
                ));
            }
            continue;
        }
        let obj: Value = serde_json::from_str(trimmed).map_err(|_| {
            fail(
                ycoding_ai::Error::output("Antigravity headless emitted invalid JSON"),
                emitted_output,
                prompt_delivered,
                false,
            )
        })?;
        capture_conversation_id(&obj, &mut conversation_id);
        let Some(event) = obj.get("event").and_then(Value::as_str) else {
            continue;
        };
        match event {
            "init" => {}
            "step_update" => {
                let Some(update) = obj.get("step_update") else {
                    continue;
                };
                capture_conversation_id(update, &mut conversation_id);
                let step_index = update.get("step_index").and_then(Value::as_u64);
                let state = update.get("state").and_then(Value::as_str).unwrap_or("");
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
                                .map_err(|error| {
                                    fail(error, emitted_output, prompt_delivered, false)
                                })?;
                                reasoning_open = false;
                            }
                            if !text_open {
                                emit(sender, json!({"type":"text-start","id":"text"}), cancelled)
                                    .await
                                    .map_err(|error| {
                                        fail(error, emitted_output, prompt_delivered, false)
                                    })?;
                                text_open = true;
                            }
                            emit(
                                sender,
                                json!({"type":"text-delta","id":"text","delta":delta}),
                                cancelled,
                            )
                            .await
                            .map_err(|error| {
                                fail(error, emitted_output, prompt_delivered, false)
                            })?;
                            emitted_output = true;
                            streamed_text = true;
                            answered |= meaningful_text(delta);
                        }
                        if step_index >= context_step {
                            if step_index != context_step {
                                last_context = None;
                                context_step = step_index;
                            }
                            if let Some(used) = update.get("usage").and_then(step_context_used)
                                && capacity > 0
                            {
                                last_context = Some((used, capacity as u64));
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
                                    .map_err(|error| {
                                        fail(error, emitted_output, prompt_delivered, false)
                                    })?;
                                text_open = false;
                            }
                            if !reasoning_open {
                                emit(
                                    sender,
                                    json!({"type":"reasoning-start","id":"reasoning"}),
                                    cancelled,
                                )
                                .await
                                .map_err(|error| {
                                    fail(error, emitted_output, prompt_delivered, false)
                                })?;
                                reasoning_open = true;
                            }
                            emit(
                                sender,
                                json!({"type":"reasoning-delta","id":"reasoning","delta":delta}),
                                cancelled,
                            )
                            .await
                            .map_err(|error| {
                                fail(error, emitted_output, prompt_delivered, false)
                            })?;
                            emitted_output = true;
                        }
                    }
                    "tool" => {
                        let Some(step_index) = step_index else {
                            continue;
                        };
                        let call_id = format!("agy_step_{step_index}");
                        if state == "ACTIVE" {
                            if let Some(tool_name) = update
                                .get("tool_name")
                                .and_then(Value::as_str)
                                .filter(|name| !name.is_empty())
                                && !active_tools.contains_key(&step_index)
                                && !settled_tools.contains(&step_index)
                            {
                                close_blocks(
                                    sender,
                                    &mut text_open,
                                    &mut reasoning_open,
                                    cancelled,
                                )
                                .await
                                .map_err(|error| {
                                    fail(error, emitted_output, prompt_delivered, false)
                                })?;
                                emit(
                                    sender,
                                    json!({
                                        "type": "tool-input-start",
                                        "id": call_id,
                                        "toolName": tool_name,
                                        "providerExecuted": true,
                                    }),
                                    cancelled,
                                )
                                .await
                                .map_err(|error| {
                                    fail(error, emitted_output, prompt_delivered, false)
                                })?;
                                emitted_output = true;
                                active_tools.insert(step_index, tool_name.to_owned());
                            }
                        } else if state == "DONE" && !settled_tools.contains(&step_index) {
                            let tool_info = update.get("tool_info");
                            let active_name = active_tools.remove(&step_index);
                            let name = tool_info
                                .and_then(|info| info.get("name"))
                                .and_then(Value::as_str)
                                .filter(|name| !name.is_empty())
                                .or_else(|| {
                                    update
                                        .get("tool_name")
                                        .and_then(Value::as_str)
                                        .filter(|name| !name.is_empty())
                                })
                                .or(active_name.as_deref())
                                .unwrap_or("tool");
                            let parameters = tool_info
                                .and_then(|info| info.get("parameters"))
                                .filter(|value| !value.is_null())
                                .cloned()
                                .unwrap_or_else(|| json!({}));
                            let (is_error, result_val) = match tool_info
                                .and_then(|info| info.get("error"))
                                .filter(|value| !value.is_null())
                            {
                                Some(error) => (true, encode_tool_result(true, error.clone())),
                                None => {
                                    let output = tool_info
                                        .and_then(|info| info.get("output"))
                                        .filter(|value| !value.is_null())
                                        .cloned()
                                        .unwrap_or_else(|| Value::String(String::new()));
                                    (false, encode_tool_result(false, output))
                                }
                            };
                            close_blocks(sender, &mut text_open, &mut reasoning_open, cancelled)
                                .await
                                .map_err(|error| {
                                    fail(error, emitted_output, prompt_delivered, false)
                                })?;
                            settled_tools.insert(step_index);
                            emit(
                                sender,
                                json!({
                                    "type": "tool-call",
                                    "toolCallId": call_id,
                                    "toolName": name,
                                    "input": parameters.to_string(),
                                    "providerExecuted": true,
                                }),
                                cancelled,
                            )
                            .await
                            .map_err(|error| {
                                fail(error, emitted_output, prompt_delivered, false)
                            })?;
                            emitted_output = true;
                            emit(
                                sender,
                                json!({
                                    "type": "tool-result",
                                    "toolCallId": call_id,
                                    "toolName": name,
                                    "result": result_val,
                                    "isError": is_error,
                                }),
                                cancelled,
                            )
                            .await
                            .map_err(|error| {
                                fail(error, emitted_output, prompt_delivered, false)
                            })?;
                        }
                    }
                    _ => {}
                }
            }
            "result" => {
                let result_obj = obj.get("result").unwrap_or(&Value::Null);
                capture_conversation_id(result_obj, &mut conversation_id);
                let status = result_obj
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match status {
                    "SUCCESS" => {
                        if !active_tools.is_empty() {
                            close_blocks(sender, &mut text_open, &mut reasoning_open, cancelled)
                                .await
                                .map_err(|error| {
                                    fail(error, emitted_output, prompt_delivered, false)
                                })?;
                            for (step_index, tool_name) in std::mem::take(&mut active_tools) {
                                let call_id = format!("agy_step_{step_index}");
                                settled_tools.insert(step_index);
                                emit(
                                    sender,
                                    json!({
                                        "type": "tool-call",
                                        "toolCallId": call_id,
                                        "toolName": tool_name,
                                        "input": "{}",
                                        "providerExecuted": true,
                                    }),
                                    cancelled,
                                )
                                .await
                                .map_err(|error| {
                                    fail(error, emitted_output, prompt_delivered, false)
                                })?;
                                emitted_output = true;
                                emit(
                                    sender,
                                    json!({
                                        "type": "tool-result",
                                        "toolCallId": call_id,
                                        "toolName": tool_name,
                                        "result": encode_tool_result(
                                            true,
                                            Value::String("Tool step did not finish".into()),
                                        ),
                                        "isError": true,
                                    }),
                                    cancelled,
                                )
                                .await
                                .map_err(|error| {
                                    fail(error, emitted_output, prompt_delivered, false)
                                })?;
                            }
                        }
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
                                .map_err(|error| {
                                    fail(error, emitted_output, prompt_delivered, false)
                                })?;
                                reasoning_open = false;
                            }
                            emit(sender, json!({"type":"text-start","id":"text"}), cancelled)
                                .await
                                .map_err(|error| {
                                    fail(error, emitted_output, prompt_delivered, false)
                                })?;
                            emit(
                                sender,
                                json!({"type":"text-delta","id":"text","delta":response}),
                                cancelled,
                            )
                            .await
                            .map_err(|error| {
                                fail(error, emitted_output, prompt_delivered, false)
                            })?;
                            emit(sender, json!({"type":"text-end","id":"text"}), cancelled)
                                .await
                                .map_err(|error| {
                                    fail(error, emitted_output, prompt_delivered, false)
                                })?;
                            emitted_output = true;
                            answered |= meaningful_text(response);
                        }
                        close_blocks(sender, &mut text_open, &mut reasoning_open, cancelled)
                            .await
                            .map_err(|error| {
                                fail(error, emitted_output, prompt_delivered, false)
                            })?;
                        let (usage_frame, next_usage) =
                            usage_delta(previous_usage, &result_obj["usage"], resumed);
                        return Ok(TurnSuccess {
                            conversation_id,
                            usage_frame,
                            cumulative_usage: next_usage,
                            context: last_context,
                            answered,
                        });
                    }
                    "CANCELED" | "INTERRUPTED" => {
                        return Err(fail(
                            ycoding_ai::Error::interrupted(),
                            emitted_output,
                            prompt_delivered,
                            false,
                        ));
                    }
                    _ => {
                        let (error, conversation_missing) =
                            classify_result_error(result_obj.get("error"));
                        return Err(fail(
                            error,
                            emitted_output,
                            prompt_delivered,
                            conversation_missing,
                        ));
                    }
                }
            }
            _ => {}
        }
    }
}

fn encode_tool_result(is_error: bool, value: Value) -> Value {
    if is_error {
        return json!({"type": "error", "value": value});
    }
    match value {
        Value::Object(map) => json!({"type": "json", "value": Value::Object(map)}),
        Value::String(text) => json!({"type": "text", "value": text}),
        other => json!({"type": "text", "value": other.to_string()}),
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

async fn emit<F: std::future::Future<Output = ()> + Unpin>(
    sender: &mpsc::Sender<Result<JsonValue, ycoding_ai::Error>>,
    part: Value,
    cancelled: &mut F,
) -> Result<(), ycoding_ai::Error> {
    let value = ycoding_schema::parse_json(&part.to_string())
        .map_err(|_| ycoding_ai::Error::output("Antigravity headless response was invalid"))?;
    tokio::select! {
        biased;
        _ = &mut *cancelled => Err(ycoding_ai::Error::interrupted()),
        sent = sender.send(Ok(value)) => sent
            .map_err(|_| ycoding_ai::Error::output("Antigravity headless response stream closed")),
    }
}

async fn close_blocks<F: std::future::Future<Output = ()> + Unpin>(
    sender: &mpsc::Sender<Result<JsonValue, ycoding_ai::Error>>,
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

async fn emit_finish<F: std::future::Future<Output = ()> + Unpin>(
    sender: &mpsc::Sender<Result<JsonValue, ycoding_ai::Error>>,
    usage: Option<Value>,
    context: Option<(u64, u64)>,
    cancelled: &mut F,
) -> Result<(), ycoding_ai::Error> {
    let mut frame = json!({
        "type": "finish",
        "finishReason": {"unified": "stop"},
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
        let mut rx = attempt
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

    #[tokio::test]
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
        assert!(!model.route.protocol.uses_mcp_tools());

        let mut req1 = llm::Request::new(model.clone());
        req1.system = vec![llm::TextPart::from(LosslessString::from("Be brief."))];
        req1.messages = vec![llm::Message::user("first")];
        let (frames1, events1) = run_request(&model, &req1, "ses_rich", vec![0])
            .await
            .unwrap();
        assert!(events1.iter().any(|e| matches!(e, llm::Event::Finish(_))));
        assert!(frames1.iter().any(|f| {
            f["type"] == "tool-call"
                && f["toolCallId"] == "agy_step_2"
                && f["toolName"] == "read_file"
                && f["providerExecuted"] == true
        }));
        assert!(frames1.iter().any(|f| {
            f["type"] == "tool-result"
                && f["toolCallId"] == "agy_step_2"
                && f["result"] == json!({"type": "text", "value": "[package]"})
                && f["isError"] == false
        }));
        assert!(frames1.iter().any(|f| {
            f["type"] == "tool-result"
                && f["toolCallId"] == "agy_step_3"
                && f["result"] == json!({"type": "error", "value": "exit 1"})
                && f["isError"] == true
        }));
        assert!(frames1.iter().any(|f| {
            f["type"] == "tool-result"
                && f["toolCallId"] == "agy_step_4"
                && f["result"] == json!({"type": "error", "value": "Tool step did not finish"})
                && f["isError"] == true
        }));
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
            let err_host = Host::new(err_script, fixture.policy.clone(), fixture.store.clone());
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

    #[tokio::test]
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
        assert!(!spawns[0].contains("\"allow\""));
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
        assert_eq!(
            stdins[0]["message"]["content"],
            "System rules\n\nfirst question"
        );
        assert_eq!(stdins[1]["message"]["content"], "second question");
    }

    #[tokio::test]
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

    #[tokio::test]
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

    #[tokio::test]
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

    #[tokio::test]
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
            fixture.policy.clone(),
            fixture.store.clone(),
        );
        let link = Arc::new(());
        let ctx = Context::new("ses_fallback", "build", "msg_1", "call_1").unwrap();

        // Seed a persisted conversation record as if Turn 1 ran before a restart
        let turn1_history =
            vec![json!({"role":"user","content":[{"type":"text","text":"old turn"}]})];
        save_record(
            &fixture.store,
            &ctx.session_id,
            &PersistedConversation {
                conversation_id: "conv-stale-99".into(),
                cwd: fixture.dir.to_string_lossy().into_owned(),
                system_digest: sha256("Sys"),
                represented_messages: 1,
                represented_system_updates: 0,
                history_digest: Some(history_digest(&turn1_history)),
                cumulative_usage: CumulativeUsage::default(),
                text_only: false,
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
        assert!(prompt.starts_with("Sys\n\n"));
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
            cumulative_usage: CumulativeUsage::EMPTY,
            text_only: false,
            executable: "/usr/bin/agy-v1".into(),
        };
        assert!(
            persisted_resume_from_record(
                Some(record.clone()),
                Path::new("/usr/bin/agy-v1"),
                Path::new("/tmp/ws"),
                false,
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
                Path::new("/tmp/ws"),
                true,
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
                Path::new("/tmp/ws"),
                false,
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

    #[tokio::test]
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
            fixture.policy.clone(),
            fixture.store.clone(),
        );
        let link = Arc::new(());
        let ctx = Context::new("ses_fallback", "build", "msg_1", "call_1").unwrap();
        let turn1_history =
            vec![json!({"role":"user","content":[{"type":"text","text":"old turn"}]})];
        save_record(
            &fixture.store,
            &ctx.session_id,
            &PersistedConversation {
                conversation_id: "conv-tainted-1".into(),
                cwd: fixture.dir.to_string_lossy().into_owned(),
                system_digest: sha256("Sys"),
                represented_messages: 1,
                represented_system_updates: 0,
                history_digest: Some(history_digest(&turn1_history)),
                cumulative_usage: CumulativeUsage::EMPTY,
                text_only: false,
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

    #[tokio::test]
    async fn stream_tolerates_non_utf8_and_bounded_noise_but_fails_closed_on_malformed_json() {
        let fixture = TestFixture::new().await;
        let script = fixture.write_script(
            "agy-noise",
            "#!/bin/sh\nread -r line\nprintf '\\377\\376 non-utf8 banner\\n'\nprintf 'debug noise line\\n'\nprintf '%s\\n' '{\"event\":\"step_update\",\"step_update\":{\"step_index\":1,\"state\":\"DONE\",\"step_type\":\"agent_response\",\"text_delta\":\"clean\"}}'\nprintf '%s\\n' '{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\"}}'\n",
        );
        let host = Host::new(
            script.clone(),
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
        let bad_host = Host::new(bad_json, fixture.policy.clone(), fixture.store.clone());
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

    #[tokio::test]
    async fn emit_unblocks_immediately_when_cancelled_on_stalled_receiver() {
        let (tx, _rx) = mpsc::channel(1);
        tx.send(Ok(ycoding_schema::parse_json("{}").unwrap()))
            .await
            .unwrap();
        let cancellation = Cancellation::default();
        let cancelled = cancellation.cancelled();
        tokio::pin!(cancelled);
        cancellation.cancel();
        let result = tokio::time::timeout(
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

    #[tokio::test]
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
        let host = Host::new(script, policy, fixture.store.clone());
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
    fn build_args_denies_all_native_actions_and_never_skips_permissions() {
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
            assert!(settings.get("mcpServers").is_none());
            assert!(settings["permissions"].get("allow").is_none());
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
            assert_eq!(args.iter().any(|arg| arg == "--mode"), text_only);
            if let Some(id) = resume {
                assert!(args.windows(2).any(|pair| pair == ["--conversation", id]));
            } else {
                assert!(!args.iter().any(|arg| arg == "--conversation"));
            }
        }
    }
}
