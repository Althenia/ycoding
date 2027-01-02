mod answer;
mod antigravity;
mod failure;
pub use antigravity::AntigravityHost;
pub(crate) use antigravity::{
    HostError as AntigravityHostError, launch_context as antigravity_launch_context,
};
mod auth_refresh;
mod compaction;
mod diagnostics;
pub(super) mod guidance;
pub mod harness_hooks;
mod helper;
mod ingress;
mod max_steps;
pub(crate) mod messages;
mod notifier;
pub mod planning;
pub(super) mod project_context;
mod publication;
mod publisher;
pub mod react;
mod stall;
pub(crate) mod success;
mod title;
mod traffic;
pub mod unfinished_ending;

use super::recall::exposure::{Exposure, Kind as ContextKind, Plan as ContextPlan};
use crate::resources::recall::candidate::{Method as RecallMethod, Reason as RecallReason};
use crate::resources::recall::event::Transport as LessonTransport;
use futures_util::FutureExt;
pub use ingress::{CommandInput, IngressError, ShellInput};
pub use notifier::mcp_notifier;
pub use ycoding_ai::route::Executor;
use ycoding_schema::recall as recall_schema;

use super::{
    cache_diagnostics, compaction_gate, context_pressure, continuation, execution, harness_events,
    history, live_state, orchestration, projector, prompt_cache, provider_request,
    run_coordinator::{Drain, DrainRequest, Error, Outcome, RunFuture},
    skill,
    store::Service,
    usage::{self, AttemptUsage},
    usage_attribution::Attribution,
};
use crate::{
    instructions::Source,
    resources::{
        agent, attachment_store,
        config::Configuration,
        credential,
        decision::{engine::DecisionEngine, workflows},
        domain_state::DomainState,
        model,
    },
    tools::{
        code_mode,
        context::{Context, Progress},
        materialization,
        registry::{Failure, Registry},
    },
};
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use ycoding_ai::{llm, provider_error};
use ycoding_schema::{
    DomainDecode, JsonObject, JsonValue, LosslessString, ObjectEncoder, event, harness::RunOutcome,
    instruction, session, session_message, session_pending, session_status_event,
    skill as skill_schema,
};
use ycoding_store::analytics::operations::{self, Metric};

pub trait Clock: Send + Sync {
    fn now(&self) -> i64;
    fn nanos(&self) -> u64 {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START
            .get_or_init(std::time::Instant::now)
            .elapsed()
            .as_nanos() as u64
    }
    fn sleep(&self, milliseconds: u64) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}
async fn capture_snapshot(services: &Services) -> Option<ycoding_schema::snapshot::Id> {
    let snapshots = services.snapshots.clone()?;
    crate::exec::spawn_blocking(move || snapshots.capture())
        .await
        .ok()
        .flatten()
}

pub struct WallClock;
impl Clock for WallClock {
    fn now(&self) -> i64 {
        chrono::Utc::now().timestamp_millis()
    }
    fn sleep(&self, milliseconds: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(crate::exec::sleep(std::time::Duration::from_millis(
            milliseconds,
        )))
    }
}

pub struct Services {
    pub store: Service,
    pub events: crate::event_feed::Feed,
    pub location: ycoding_schema::location::Ref,
    pub models: Arc<model::Resolver>,
    pub agents: DomainState<agent::Service>,
    pub credentials: credential::Service,
    pub tools: Arc<Registry>,
    pub attachments: Arc<attachment_store::Store>,
    pub instructions: Vec<Source>,
    pub analysis: Option<Arc<super::analysis::Analysis>>,
    pub clock: Arc<dyn Clock>,
    pub generation: crate::generation_activity::Service,
    pub executor: Arc<Executor>,
    pub compaction: super::compaction_policy::Resolved,
    pub guardrails: crate::process::guardrails::Guardrails,
    pub helpers: crate::tools::policy::helper::Settings,
    pub claude: Option<model::ClaudeHost>,
    pub auth: Option<crate::resources::auth::Preparation>,
    pub skill_resolver: Option<Arc<dyn skill::Resolver>>,
    pub snapshots: Option<Arc<dyn super::revert::Snapshots + Send + Sync>>,
    pub configuration: Option<Arc<crate::resources::config::Configuration>>,
    pub image_analyzer: Option<super::image_analyzer::Service>,
    pub extensions: Vec<Arc<crate::extension::Extension>>,
    pub session_tools: Option<crate::tools::context::consumers::SessionTools>,
}

struct Work {
    fallback_model: Option<ycoding_schema::model::Ref>,
    attribution: Attribution,
    async_shells: Option<react::AsyncShells>,
    measured: Option<compaction::Measured>,
    assistant: session_message::Id,
    tasks: maitake_sync::Mutex<crate::exec::JoinSet<Outcome>>,
    cancellation: code_mode::Cancellation,
    progress_error: Mutex<Option<Error>>,
    usage: Mutex<Option<JsonValue>>,
    context_breakdown:
        std::sync::OnceLock<ycoding_schema::session_cache_diagnostics::ContextBreakdown>,
    latest_usage: Mutex<Option<llm::Usage>>,
    abandoned_usage: Mutex<AttemptUsage>,
    prior_route_usage: AttemptUsage,
    exposure: Exposure,
    active_charge: std::sync::atomic::AtomicBool,
    attempts: std::sync::atomic::AtomicU32,
    timing: Mutex<Timing>,
    meter: Mutex<Option<super::generation_meter::Meter>>,
    recording: Mutex<Option<Recording>>,
    continuation_used: bool,
    continuation_generation: Mutex<Option<i64>>,
    fallback: std::sync::atomic::AtomicBool,
    model_fallback: Mutex<Option<(Metric, bool)>>,
    overflow: std::sync::atomic::AtomicBool,
    reroutable: std::sync::atomic::AtomicBool,
    spend_limited: std::sync::atomic::AtomicBool,
    auth_rejected: std::sync::atomic::AtomicBool,
    unknown_tool: std::sync::atomic::AtomicBool,
    known_tool_call: std::sync::atomic::AtomicBool,
    text_only: bool,
    start_snapshot: Option<ycoding_schema::snapshot::Id>,
    queue: publication::Queue,
    live_draft: super::draft::LiveDraft,
}
impl Work {
    fn new(
        assistant: session_message::Id,
        attribution: Attribution,
        attempts: u32,
        continuation_used: bool,
        text_only: bool,
        start_snapshot: Option<ycoding_schema::snapshot::Id>,
    ) -> Self {
        Self {
            fallback_model: None,
            attribution,
            async_shells: None,
            measured: None,
            assistant,
            tasks: maitake_sync::Mutex::new(crate::exec::JoinSet::new()),
            cancellation: code_mode::Cancellation::default(),
            progress_error: Mutex::new(None),
            usage: Mutex::new(None),
            context_breakdown: std::sync::OnceLock::new(),
            latest_usage: Mutex::new(None),
            abandoned_usage: Mutex::new(AttemptUsage::default()),
            prior_route_usage: AttemptUsage::default(),
            exposure: Exposure::default(),
            active_charge: std::sync::atomic::AtomicBool::new(false),
            attempts: std::sync::atomic::AtomicU32::new(attempts),
            timing: Mutex::new(Timing {
                started: std::time::Instant::now(),
                first_output: None,
                ended: None,
                waiting: None,
                retry_wait: std::time::Duration::ZERO,
            }),
            meter: Mutex::new(None),
            recording: Mutex::new(None),
            continuation_used,
            continuation_generation: Mutex::new(None),
            fallback: std::sync::atomic::AtomicBool::new(false),
            model_fallback: Mutex::new(None),
            overflow: std::sync::atomic::AtomicBool::new(false),
            reroutable: std::sync::atomic::AtomicBool::new(false),
            spend_limited: std::sync::atomic::AtomicBool::new(false),
            auth_rejected: std::sync::atomic::AtomicBool::new(false),
            unknown_tool: std::sync::atomic::AtomicBool::new(false),
            known_tool_call: std::sync::atomic::AtomicBool::new(false),
            text_only,
            start_snapshot,
            queue: publication::Queue::default(),
            live_draft: super::draft::LiveDraft::default(),
        }
    }

    fn settle_model_fallback(&self, outcome: super::generation_meter::Outcome) {
        if let Some((metric, true)) = self
            .model_fallback
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            let outcome = match outcome {
                super::generation_meter::Outcome::Completed => operations::Outcome::Ok,
                super::generation_meter::Outcome::Failed => operations::Outcome::Failed,
                super::generation_meter::Outcome::Cancelled => operations::Outcome::Cancelled,
            };
            operations::record(metric, 1, outcome);
        }
    }
}
struct Restart {
    assistant: session_message::Id,
    attempts: u32,
    pending: Option<provider_request::Pending>,
    usage: AttemptUsage,
}
#[derive(Default)]
struct Route {
    primary: Option<ycoding_schema::model::Ref>,
    current: Option<ycoding_schema::model::Ref>,
    tried: Vec<ycoding_schema::model::Ref>,
    fallback_metric: Option<Metric>,
}
struct Reroute<'a> {
    session: &'a session::Id,
    agent: &'a ycoding_schema::agent::Id,
    assistant: &'a session_message::Id,
    from: &'a ycoding_schema::model::Ref,
    to: &'a ycoding_schema::model::Ref,
    failure: &'a Error,
    abandoned: Option<(&'a Tracked, &'a Work)>,
}
struct OverLimit<'a> {
    session: &'a session::Id,
    agent: &'a ycoding_schema::agent::Id,
    primary: &'a ycoding_schema::model::Ref,
    selection: &'a ycoding_schema::model::Ref,
    next: Option<&'a ycoding_schema::model::Ref>,
    failure: Error,
}
#[derive(Clone, Copy, PartialEq)]
enum Overflow {
    Pending,
    Used,
}
struct Timing {
    started: std::time::Instant,
    first_output: Option<std::time::Instant>,
    ended: Option<std::time::Instant>,
    waiting: Option<std::time::Instant>,
    retry_wait: std::time::Duration,
}
struct GrokLimits {
    profile: std::time::Duration,
    idle: std::time::Duration,
}

impl GrokLimits {
    fn new(seconds: u64) -> Self {
        Self {
            profile: std::time::Duration::from_secs(seconds.clamp(1, 45)),
            idle: std::time::Duration::from_secs(seconds.clamp(1, 90)),
        }
    }

    fn remaining(
        &self,
        elapsed: std::time::Duration,
        quiet: std::time::Duration,
    ) -> std::time::Duration {
        self.idle
            .saturating_sub(quiet)
            .min(self.idle.saturating_mul(4).saturating_sub(elapsed))
    }
}

struct GrokAttempt {
    started: std::time::Instant,
    correlation: u64,
    attempt: u32,
    handoff: ycoding_ai::route::Handoff,
    transport: &'static str,
    opened_ms: Option<u64>,
    first_event_ms: Option<u64>,
    first_progress_ms: Option<u64>,
    first_text_ms: Option<u64>,
    last_progress_ms: Option<u64>,
    text_bytes: u64,
    events: u64,
    calls: u64,
    terminal: bool,
    failure: Option<provider_error::Reason>,
    status: Option<u16>,
}

impl GrokAttempt {
    fn observe(&mut self, event: &llm::Event, output: bool) {
        self.events = self.events.saturating_add(1);
        let ms = self.started.elapsed().as_millis() as u64;
        self.first_event_ms.get_or_insert(ms);
        self.terminal |= event.terminal();
        if !output {
            return;
        }
        self.first_progress_ms.get_or_insert(ms);
        self.last_progress_ms = Some(ms);
        match event {
            llm::Event::TextDelta(delta) => {
                self.first_text_ms.get_or_insert(ms);
                if let Some(text) = delta.text.as_str() {
                    self.text_bytes = self.text_bytes.saturating_add(text.len() as u64);
                }
            }
            llm::Event::ToolCall(_) => self.calls = self.calls.saturating_add(1),
            _ => (),
        }
    }
}

struct EndOnExit {
    grok: Option<GrokAttempt>,
    work: Arc<Work>,
    clock: Arc<dyn Clock>,
    outcome: super::generation_meter::Outcome,
}
impl Drop for EndOnExit {
    fn drop(&mut self) {
        if let Some(meter) = self
            .work
            .meter
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_mut()
        {
            meter.settle(self.outcome, self.clock.nanos());
        }
        if let Some(trace) = &self.grok {
            let send = trace.handoff.state();
            tracing::debug!(
                correlation = trace.correlation,
                attempt = trace.attempt,
                transport = trace.transport,
                sends = send.sends,
                rejected = send.rejected,
                confirmed = send.confirmed,
                opened_ms = trace.opened_ms,
                first_event_ms = trace.first_event_ms,
                first_progress_ms = trace.first_progress_ms,
                first_text_ms = trace.first_text_ms,
                last_progress_ms = trace.last_progress_ms,
                elapsed_ms = trace.started.elapsed().as_millis() as u64,
                text_bytes = trace.text_bytes,
                events = trace.events,
                calls = trace.calls,
                terminal = trace.terminal,
                status = trace.status,
                failure = ?trace.failure,
                outcome = self.outcome.as_str(),
                "Grok provider attempt ended"
            );
        }
    }
}
struct Recording {
    tracked: Tracked,
    agent: ycoding_schema::agent::Id,
    costs: Vec<ycoding_schema::model::Cost>,
    route_id: String,
    api_model_id: String,
}
#[derive(Clone)]
struct Tracked {
    begin: provider_request::Begin,
    pending: provider_request::Pending,
    continuation: ContinuationPlan,
    project: Option<project_context::Fence>,
}
#[derive(Clone)]
struct ContinuationPlan {
    fingerprint: continuation::Fingerprint,
    eligible: bool,
    used: bool,
}
struct Inner {
    services: Services,
    antigravity: Option<Arc<AntigravityHost>>,
    refresh: Option<Refresh>,
    instructions: Option<super::instruction_assembly::Context>,
    recall: Option<super::recall::Context>,
    harness: std::sync::OnceLock<harness_hooks::Hooks>,
    harness_runs: Mutex<BTreeMap<session::Id, ActiveHarnessRun>>,
    harness_marks: Mutex<harness_hooks::Checkpoints>,
    title: Option<Arc<super::title::Service>>,
    titles: Mutex<BTreeMap<session::Id, TitleTask>>,
    providers: Result<Option<model::ProviderContext>, model::Error>,
    standalone: Option<Arc<super::standalone::State>>,
    shell_jobs: Option<crate::job::Jobs>,
    active: Mutex<BTreeMap<session::Id, Arc<Work>>>,
    active_acp: Mutex<BTreeMap<session::Id, AcpSlot>>,
    ingress: super::step_boundary::Registry<maitake_sync::Mutex<()>>,
    settling: super::step_boundary::Registry<()>,
}
type ActiveHarnessRun = Arc<maitake_sync::Mutex<HarnessRun>>;
type ActiveAcpRun = Arc<maitake_sync::Mutex<antigravity::Run>>;

/// A Session's ACP connection, kept between drains so follow-up turns reuse the live agent
/// session instead of relaunching it. `idle_since` is set while no drain owns the run.
struct AcpSlot {
    run: ActiveAcpRun,
    idle_since: Option<std::time::Instant>,
}

/// Parked ACP connections are closed after this idle period, oldest first beyond the cap.
const ACP_IDLE: std::time::Duration = std::time::Duration::from_secs(30 * 60);
const ACP_PARKED: usize = 32;
const MAX_COMPACTION_RESTARTS: usize = 8;
/// What is read at once for a model that does not state its window.
const UNKNOWN_WINDOW_HISTORY_TOKENS: i64 = 4_000_000;
const MAX_PROJECT_REPREPARES: usize = 4;
const SPACE_NOTICE_TICK: std::time::Duration = std::time::Duration::from_millis(500);
const AGENT_NOT_FOUND: &str = "agent.not-found";
const WAITING_FOR_SPACE: &str =
    "Waiting: less than 256 MB free on this disk. Free some space to continue.";
const LOW_SPACE_RESULT_BYTES: usize = 4 * 1024 * 1024;
const UNSAVED_RESULT: &str = "The tool ran, but its result is too large to save with less than 256 MB free on this disk. Its effects are unknown. Inspect the current state before retrying it.";

struct ToolMeasurement {
    started: std::time::Instant,
    outcome: Option<ycoding_store::analytics::operations::Outcome>,
}

impl ToolMeasurement {
    fn new() -> Self {
        Self {
            started: std::time::Instant::now(),
            outcome: Some(ycoding_store::analytics::operations::Outcome::Cancelled),
        }
    }
}

impl Drop for ToolMeasurement {
    fn drop(&mut self) {
        ycoding_store::analytics::operations::record(
            ycoding_store::analytics::operations::Metric::ToolMicros,
            self.started.elapsed().as_micros().min(u64::MAX as u128) as u64,
            self.outcome
                .take()
                .unwrap_or(ycoding_store::analytics::operations::Outcome::Cancelled),
        );
    }
}

struct HarnessRun {
    id: event::Id,
    plan: Option<success::Plan>,
    after: Option<i64>,
    phase: HarnessRunPhase,
}

enum HarnessRunPhase {
    Before(ycoding_store::Receipt<()>),
    Open,
    After(ycoding_store::Receipt<()>),
    Settled(Outcome),
}
pub(crate) struct CommandCue(pub(crate) Vec<String>);
#[derive(Default)]
pub(crate) struct InputCue {
    pub command: Option<CommandCue>,
    pub paths: Vec<super::attachment_admission::VerifiedPath>,
}
type CommandCues = Mutex<BTreeMap<(session::Id, session_message::Id, i64, i64), InputCue>>;
pub(crate) fn command_cues() -> &'static CommandCues {
    static CUES: std::sync::OnceLock<CommandCues> = std::sync::OnceLock::new();
    CUES.get_or_init(Default::default)
}
struct TitleTask {
    cancellation: code_mode::Cancellation,
    done: see::sync::Receiver<bool>,
    task: crate::exec::TaskHandle<Result<(), String>>,
}
#[derive(Clone)]
pub struct Local(Arc<Inner>);

pub struct Refreshed {
    pub runner: Local,
    pub generate: Arc<super::generate::Service>,
    pub owner: Arc<dyn Send + Sync>,
}

pub struct SessionMcpTools {
    pub agent: ycoding_schema::agent::Id,
    pub entries: BTreeMap<String, crate::tools::registry::Entry>,
}
pub type Refresh =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Refreshed, Error>> + Send>> + Send + Sync>;

enum AttemptError {
    Provider {
        failure: ycoding_ai::Error,
        stream: bool,
    },
    Local(Error),
    RefreshProject,
}
impl AttemptError {
    fn opening(failure: ycoding_ai::Error) -> Self {
        Self::Provider {
            failure,
            stream: false,
        }
    }
}

enum AttemptEnd {
    Finished,
    Unfinished(Error),
    RefreshProject,
}

impl Work {
    async fn settle_handoff(&self, outcome: LessonTransport) {
        use std::sync::atomic::Ordering;
        let pending = self
            .recording
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|recording| recording.tracked.pending.clone());
        let Some(pending) = pending else {
            return;
        };
        let first = self.attempts.load(Ordering::Relaxed).saturating_add(1);
        let Some(sends) = self
            .exposure
            .settle(pending.id.as_lossless(), first, outcome)
            .await
        else {
            return;
        };
        if sends == 0 {
            return;
        }
        self.active_charge.store(true, Ordering::Release);
        self.attempts.fetch_add(sends, Ordering::Relaxed);
        if let Some((_, dispatched)) = self
            .model_fallback
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            *dispatched = true;
        }
        let mut earlier = self
            .abandoned_usage
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for offset in 0..sends - 1 {
            pending.record_exposure(first + offset, super::recall::ContextEvidence::default());
            *earlier = earlier.add(AttemptUsage::missing());
        }
        pending.record_exposure(first + sends - 1, self.exposure.evidence());
    }

    fn request_usage(
        &self,
        current: Option<&llm::Usage>,
        costs: &[ycoding_schema::model::Cost],
        route_id: &str,
        context_used: Option<f64>,
    ) -> AttemptUsage {
        let latest = self
            .latest_usage
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let prior = *self
            .abandoned_usage
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !self
            .active_charge
            .load(std::sync::atomic::Ordering::Acquire)
            && current.is_none()
            && latest.is_none()
        {
            return prior;
        }
        prior.add(
            current
                .or(latest.as_ref())
                .map_or_else(AttemptUsage::missing, |report| {
                    AttemptUsage::reported(report, costs, route_id, context_used)
                }),
        )
    }
}
impl From<Error> for AttemptError {
    fn from(error: Error) -> Self {
        Self::Local(error)
    }
}
struct Consumption<'a> {
    ids: &'a [session_message::Id],
    observed: bool,
}

struct Resolution {
    resolved: model::Resolved,
    model: llm::Model,
    account_identity: Option<String>,
    connection: Option<credential::Info>,
    binding: Option<ycoding_schema::session_event::ProfileBinding>,
}

struct Unresolved {
    error: Error,
    unavailable: bool,
}
impl Unresolved {
    fn other(error: Error) -> Self {
        Self {
            error,
            unavailable: false,
        }
    }
    fn model(
        selection: &ycoding_schema::model::Ref,
        cause: model::Error,
        package: Option<&LosslessString>,
    ) -> Self {
        Self {
            unavailable: matches!(
                cause,
                model::Error::ModelUnavailable
                    | model::Error::VariantUnavailable
                    | model::Error::UnsupportedPackage
            ),
            error: model_resolution_error(selection, cause, package),
        }
    }
}

struct SelectedModel {
    resolved: model::Resolved,
    account_identity: Option<String>,
    connection: Option<credential::Info>,
    binding: Option<ycoding_schema::session_event::ProfileBinding>,
}

fn external_materialization_digest(materialization: &materialization::Materialization) -> String {
    prompt_cache::sha256(&ycoding_schema::stringify_json(&JsonValue::Array(
        materialization
            .definitions
            .iter()
            .map(|definition| {
                ObjectEncoder::new()
                    .field("name", &definition.name)
                    .field("description", &definition.description)
                    .field("input", &definition.input_schema)
                    .optional("output", &definition.output_schema)
                    .finish()
            })
            .collect(),
    )))
}

impl Local {
    async fn off_reactor<T: Send + 'static>(
        &self,
        read: impl FnOnce(&Local) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let local = self.clone();
        crate::exec::spawn_blocking(move || read(&local))
            .await
            .map_err(|_| Error::from(ycoding_store::Error::Closed))?
    }

    async fn read_session<T: Send + 'static>(
        &self,
        id: &session::Id,
        read: impl FnOnce(&Service, &session::Id) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let store = self.0.services.store.clone();
        let id = id.clone();
        crate::exec::spawn_read_blocking(move || read(&store, &id))
            .await
            .map_err(|_| Error::from(ycoding_store::Error::Closed))?
    }

    fn may_verify_file(&self, session: &session::Info, agent: &LosslessString, path: &str) -> bool {
        use crate::tools::policy::Effect;
        let resource: LosslessString = std::path::Path::new(path)
            .components()
            .filter_map(|part| match part {
                std::path::Component::Normal(value) => value.to_str(),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/")
            .into();
        let Ok(Some(current)) = self.0.services.store.get_cached(&session.id) else {
            return false;
        };
        if current.info.location != session.location
            || current.info.agent != session.agent
            || current.info.time.archived.is_some()
        {
            return false;
        }
        let agents = self.0.services.agents.snapshot();
        let Some(selected) = agents
            .resolve(current.info.agent.as_ref())
            .filter(|selected| selected.id == *agent)
        else {
            return false;
        };
        let Ok(ceiling) = self.tool_ceiling(&current.info) else {
            return false;
        };
        let rules = super::instruction_assembly::tool_permissions(selected, &ceiling);
        let action = LosslessString::from("read");
        let configured =
            crate::tools::policy::decision(&action, std::slice::from_ref(&resource), &rules, &[]);
        if configured == Effect::Deny {
            return false;
        }
        let allowed = match &self.0.recall {
            Some(context) => matches!(
                context.permissions.evaluate_effective(
                    &session.id,
                    Some(agent),
                    &action,
                    &resource
                ),
                Ok(Effect::Allow)
            ),
            None => configured == Effect::Allow,
        };
        allowed
            && self
                .0
                .services
                .guardrails
                .evaluate(&crate::process::guardrails::Input {
                    session_id: session.id.clone(),
                    action: "read".into(),
                    resources: vec![resource],
                    metadata: None,
                    skip_review: false,
                    holder: None,
                    source: None,
                })
                .is_ok_and(|evaluation| evaluation.effect == Effect::Allow)
    }

    fn tool_ceiling(
        &self,
        session: &session::Info,
    ) -> Result<super::instruction_assembly::Ceiling, Error> {
        let saved = session.permission_ceiling.as_deref().unwrap_or_default();
        match &self.0.instructions {
            Some(context) => context.ceiling(&session.id, saved).map_err(|_| {
                error(
                    "instructions",
                    "Session Project access could not be resolved",
                )
            }),
            None => Ok(super::instruction_assembly::project_ceiling(saved, false)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn external_current(
        &self,
        session: &session::Info,
        selected_agent: Option<ycoding_schema::agent::Id>,
        agent: ycoding_schema::agent::Id,
        ceiling: super::instruction_assembly::Ceiling,
        permissions: Vec<ycoding_schema::permission::Rule>,
        materialization: String,
        current: crate::tools::context::CurrentCheck,
    ) -> crate::tools::context::CurrentCheck {
        let runner = self.clone();
        let session_id = session.id.clone();
        let location = session.location.clone();
        Arc::new(move || {
            let runner = runner.clone();
            let session_id = session_id.clone();
            let location = location.clone();
            let selected_agent = selected_agent.clone();
            let agent = agent.clone();
            let ceiling = ceiling.clone();
            let permissions = permissions.clone();
            let materialization = materialization.clone();
            let current = current.clone();
            Box::pin(async move {
                current().await?;
                let session = runner
                    .0
                    .services
                    .store
                    .get_async(&session_id)
                    .await
                    .map_err(|_| Failure::Defect("Session state is unavailable".into()))?
                    .ok_or(Failure::Cancelled)?;
                let expected = session.clone();
                let current_ceiling = runner
                    .off_reactor(move |local| local.tool_ceiling(&expected))
                    .await
                    .map_err(|_| Failure::Cancelled)?;
                if session.location != location
                    || session.agent != selected_agent
                    || session.time.archived.is_some()
                    || current_ceiling != ceiling
                {
                    return Err(Failure::Cancelled);
                }
                let agents = runner.0.services.agents.snapshot();
                let current_agent = agents
                    .resolve(session.agent.as_ref())
                    .ok_or(Failure::Cancelled)?;
                if current_agent.id != agent {
                    return Err(Failure::Cancelled);
                }
                let current_permissions =
                    super::instruction_assembly::tool_permissions(current_agent, &ceiling);
                if current_permissions != permissions
                    || external_materialization_digest(
                        &runner
                            .0
                            .services
                            .tools
                            .materialize_external(&current_permissions),
                    ) != materialization
                {
                    return Err(Failure::Cancelled);
                }
                Ok(())
            })
        })
    }

    pub fn native_mcp_tools(&self, session: &session::Info) -> Result<SessionMcpTools, Error> {
        let agents = self.0.services.agents.snapshot();
        let agent = agents
            .resolve(session.agent.as_ref())
            .ok_or_else(|| error("agent.not-found", "Selected agent is unavailable"))?;
        let ceiling = self.tool_ceiling(session)?;
        let permissions = super::instruction_assembly::tool_permissions(agent, &ceiling);
        Ok(SessionMcpTools {
            agent: agent.id.clone(),
            entries: self.0.services.tools.mcp_tools(&permissions),
        })
    }

    pub fn external_scope(
        &self,
        session: &session::Info,
        source: ycoding_schema::tool_invocation::Source,
        current: crate::tools::context::CurrentCheck,
        cancellation: code_mode::Cancellation,
    ) -> Result<crate::tools::external::Scope, Error> {
        let agents = self.0.services.agents.snapshot();
        let agent = agents
            .resolve(session.agent.as_ref())
            .ok_or_else(|| error("agent.not-found", "Selected agent is unavailable"))?;
        let ceiling = self.tool_ceiling(session)?;
        let permissions = super::instruction_assembly::tool_permissions(agent, &ceiling);
        let materialization = self.0.services.tools.materialize_external(&permissions);
        let current = self.external_current(
            session,
            session.agent.clone(),
            agent.id.clone(),
            ceiling,
            permissions,
            external_materialization_digest(&materialization),
            current,
        );
        let invocation_id = source.call_id().clone();
        Ok(crate::tools::external::Scope {
            target: session.id.clone(),
            materialization,
            context: Context {
                session_id: session.id.clone(),
                agent: agent.id.clone(),
                source,
                invocation_id,
                current: Some(current),
                invocation_settled: None,
                history: Default::default(),
                attribution: Attribution::Unset,
                progress: None,
                cancellation,
            },
        })
    }
    pub fn external_catalog(
        &self,
        session: &session::Info,
        current: crate::tools::context::CurrentCheck,
    ) -> Result<crate::tools::external::CatalogScope, Error> {
        let agents = self.0.services.agents.snapshot();
        let agent = agents
            .resolve(session.agent.as_ref())
            .ok_or_else(|| error("agent.not-found", "Selected agent is unavailable"))?;
        let ceiling = self.tool_ceiling(session)?;
        let permissions = super::instruction_assembly::tool_permissions(agent, &ceiling);
        let materialization = self.0.services.tools.materialize_external(&permissions);
        let current = self.external_current(
            session,
            session.agent.clone(),
            agent.id.clone(),
            ceiling,
            permissions,
            external_materialization_digest(&materialization),
            current,
        );
        Ok(crate::tools::external::CatalogScope {
            target: session.id.clone(),
            materialization,
            current,
        })
    }
    pub fn new(services: Services) -> Self {
        let providers = services
            .auth
            .as_ref()
            .and_then(|auth| auth.providers.clone())
            .map(Ok)
            .unwrap_or_else(|| {
                model::ProviderContext::new(std::env::vars().collect(), env!("CARGO_PKG_VERSION"))
            });
        Self(Arc::new(Inner {
            services,
            antigravity: None,
            refresh: None,
            instructions: None,
            recall: None,
            harness: std::sync::OnceLock::new(),
            harness_runs: Mutex::default(),
            harness_marks: Mutex::default(),
            title: None,
            titles: Mutex::new(BTreeMap::new()),
            providers: providers.map(Some),
            standalone: None,
            shell_jobs: None,
            active: Mutex::new(BTreeMap::new()),
            active_acp: Mutex::new(BTreeMap::new()),
            ingress: Default::default(),
            settling: Default::default(),
        }))
    }

    pub fn with_refresh(mut self, refresh: Refresh) -> Self {
        Arc::get_mut(&mut self.0).expect("unshared runner").refresh = Some(refresh);
        self
    }

    pub fn standalone(services: Services, state: Arc<super::standalone::State>) -> Self {
        Self(Arc::new(Inner {
            services,
            antigravity: None,
            refresh: None,
            instructions: None,
            recall: None,
            harness: std::sync::OnceLock::new(),
            harness_runs: Mutex::default(),
            harness_marks: Mutex::default(),
            title: None,
            titles: Mutex::new(BTreeMap::new()),
            providers: Ok(None),
            standalone: Some(state),
            shell_jobs: None,
            active: Mutex::new(BTreeMap::new()),
            active_acp: Mutex::new(BTreeMap::new()),
            ingress: Default::default(),
            settling: Default::default(),
        }))
    }

    pub fn with_instructions(mut self, context: super::instruction_assembly::Context) -> Self {
        Arc::get_mut(&mut self.0)
            .expect("unshared runner")
            .instructions = Some(context);
        self
    }

    pub fn with_recall(mut self, context: super::recall::Context) -> Self {
        Arc::get_mut(&mut self.0).expect("unshared runner").recall = Some(context);
        self
    }

    pub fn install_harness(&self, hooks: harness_hooks::Hooks) -> bool {
        self.0.harness.set(hooks).is_ok()
    }

    pub fn with_title(mut self, title: Arc<super::title::Service>) -> Self {
        Arc::get_mut(&mut self.0).expect("unshared runner").title = Some(title);
        self
    }

    pub fn with_shell_jobs(mut self, jobs: crate::job::Jobs) -> Self {
        Arc::get_mut(&mut self.0)
            .expect("unshared runner")
            .shell_jobs = Some(jobs);
        self
    }

    fn select_model(
        &self,
        selection: &ycoding_schema::model::Ref,
        saved: &[credential::Info],
        saved_binding: Option<&ycoding_schema::session_event::ProfileBinding>,
    ) -> Result<SelectedModel, Error> {
        self.select_attempt(selection, saved, saved_binding)
            .map_err(|failure| failure.error)
    }

    fn select_attempt(
        &self,
        selection: &ycoding_schema::model::Ref,
        saved: &[credential::Info],
        saved_binding: Option<&ycoding_schema::session_event::ProfileBinding>,
    ) -> Result<SelectedModel, Unresolved> {
        if selection.provider_id.is_retired() {
            return Err(Unresolved::model(
                selection,
                model::Error::ProviderRetired,
                None,
            ));
        }
        let services = &self.0.services;
        if let Some(state) = &self.0.standalone {
            let selected = state
                .select(selection, saved_binding)
                .map_err(Unresolved::other)?;
            return Ok(SelectedModel {
                account_identity: Some(
                    model::account_identity(&selected.connection)
                        .to_utf8()
                        .map_err(|_| {
                            Unresolved::other(error(
                                "model.profile",
                                "Selected profile identity is invalid",
                            ))
                        })?,
                ),
                resolved: selected.resolved,
                connection: Some(selected.connection),
                binding: Some(selected.binding),
            });
        }
        let catalog = services.models.catalog();
        let provider = catalog
            .provider(&selection.provider_id)
            .ok_or_else(|| Unresolved::model(selection, model::Error::ModelUnavailable, None))?;
        let integration = provider
            .integration_id
            .as_ref()
            .map(|id| id.as_lossless())
            .unwrap_or(&provider.id.0);
        let binding = selection
            .profile
            .as_ref()
            .map(|profile| {
                if let Some(binding) = saved_binding.filter(|binding| {
                    binding.provider_id == selection.provider_id && binding.profile == *profile
                }) {
                    return Ok(credential::Binding::from_domain(binding.clone()));
                }
                services.credentials.bind(
                    selection.provider_id.0.clone(),
                    integration.clone(),
                    profile.0.clone(),
                )
            })
            .transpose()
            .map_err(|_| {
                Unresolved::other(error(
                    "model.profile",
                    "Selected profile is unavailable; select the profile again",
                ))
            })?;
        let connection = if let (Some(binding), Some(profile)) = (&binding, &selection.profile) {
            Some(
                services
                    .credentials
                    .resolve_selection(&selection.provider_id.0, integration, &profile.0, binding)
                    .map_err(|_| {
                        Unresolved::other(error(
                            "model.profile",
                            "Selected profile is unavailable; select the profile again",
                        ))
                    })?,
            )
        } else {
            services.credentials.active(integration).map_err(|_| {
                Unresolved::other(error("provider.auth", "Provider account is unavailable"))
            })?
        };
        let resolved = model::resolve_catalog(&catalog, selection, saved, connection.as_ref())
            .map_err(|cause| {
                let selected = catalog.get(
                    &selection.provider_id,
                    &selection.id,
                    selection.profile.as_ref(),
                    saved,
                );
                Unresolved::model(
                    selection,
                    cause,
                    selected.as_ref().and_then(|model| model.package.as_ref()),
                )
            })?;
        let account_identity =
            account_identity_digest(connection.as_ref(), &resolved.info, integration);
        let binding = binding
            .map(|binding| binding.domain())
            .transpose()
            .map_err(|_| {
                Unresolved::other(error(
                    "model.profile",
                    "Selected profile binding is invalid",
                ))
            })?;
        Ok(SelectedModel {
            resolved,
            account_identity,
            connection,
            binding,
        })
    }

    async fn resolve_model(
        &self,
        selection: &ycoding_schema::model::Ref,
        saved: &[credential::Info],
        saved_binding: Option<&ycoding_schema::session_event::ProfileBinding>,
    ) -> Result<Resolution, Error> {
        self.resolve_attempt(
            selection,
            saved,
            saved_binding,
            None,
            &mut antigravity::Run::default(),
        )
        .await
        .map_err(|failure| failure.error)
    }

    async fn resolve_attempt(
        &self,
        selection: &ycoding_schema::model::Ref,
        saved: &[credential::Info],
        saved_binding: Option<&ycoding_schema::session_event::ProfileBinding>,
        context: Option<&Context>,
        antigravity_run: &mut antigravity::Run,
    ) -> Result<Resolution, Unresolved> {
        let resolve = self.prepare_route(selection, saved, saved_binding, context, antigravity_run);
        if selection.provider_id.0.as_str() != Some(crate::resources::auth::grok::INTEGRATION) {
            return resolve.await;
        }
        let started = std::time::Instant::now();
        let seconds = self
            .0
            .services
            .configuration
            .as_deref()
            .map_or(45, Configuration::stall_timeout_seconds);
        let result = crate::exec::timeout(GrokLimits::new(seconds).profile, resolve).await;
        tracing::debug!(
            elapsed_ms = started.elapsed().as_millis() as u64,
            timed_out = result.is_err(),
            standalone = self.0.standalone.is_some(),
            "Grok profile resolution ended"
        );
        result.map_err(|_| {
            Unresolved::other(error(
                "model.profile",
                "Grok profile check timed out. No inference was sent.",
            ))
        })?
    }

    async fn prepare_route(
        &self,
        selection: &ycoding_schema::model::Ref,
        saved: &[credential::Info],
        saved_binding: Option<&ycoding_schema::session_event::ProfileBinding>,
        context: Option<&Context>,
        antigravity_run: &mut antigravity::Run,
    ) -> Result<Resolution, Unresolved> {
        if self.uses_antigravity_cli(selection) {
            let context = context.ok_or_else(|| {
                Unresolved::other(error(
                    "model.antigravity",
                    "Antigravity requires an active Session step.",
                ))
            })?;
            return self
                .resolve_antigravity(selection, context, antigravity_run)
                .await;
        }
        let services = &self.0.services;
        let (candidate, saved, saved_binding) =
            (selection.clone(), saved.to_vec(), saved_binding.cloned());
        let local = self.clone();
        let selected = crate::exec::spawn_blocking(move || {
            local.select_attempt(&candidate, &saved, saved_binding.as_ref())
        })
        .await
        .map_err(|_| {
            Unresolved::other(error(
                "provider.auth",
                "Provider selection could not be read",
            ))
        })??;
        let SelectedModel {
            resolved,
            account_identity,
            connection,
            binding,
        } = selected;
        let grok = selection.provider_id.0.as_str()
            == Some(crate::resources::auth::grok::INTEGRATION)
            || resolved
                .info
                .package
                .as_ref()
                .and_then(LosslessString::as_str)
                == Some(ycoding_ai::grok::PACKAGE);
        if let Some(state) = &self.0.standalone {
            let mut selected = super::standalone::Selected {
                resolved,
                connection: connection.ok_or_else(|| {
                    Unresolved::other(error("model.profile", "Standalone profile is missing"))
                })?,
                binding: binding.ok_or_else(|| {
                    Unresolved::other(error("model.profile", "Standalone binding is missing"))
                })?,
            };
            if grok {
                let unavailable = || {
                    Unresolved::other(error(
                        "model.profile",
                        "Grok profile could not be prepared. No inference was sent.",
                    ))
                };
                services
                    .auth
                    .clone()
                    .unwrap_or_default()
                    .prepare_value(
                        &state.credentials,
                        selected.connection.clone(),
                        services.clock.now(),
                        None,
                    )
                    .await
                    .map_err(|_| unavailable())?;
                let credentials = state.credentials.clone();
                let original = selected.connection.clone();
                selected.connection =
                    crate::exec::spawn_blocking(move || credentials.current_account(&original))
                        .await
                        .map_err(|_| unavailable())?
                        .map_err(|_| unavailable())?;
            }
            let model = state.model(&selected).map_err(Unresolved::other)?;
            return Ok(Resolution {
                resolved: selected.resolved,
                model,
                account_identity,
                connection: Some(selected.connection),
                binding: Some(selected.binding),
            });
        }
        let tool_context = context;
        let providers = self
            .0
            .providers
            .as_ref()
            .map_err(|_| {
                Unresolved::other(error("provider.auth", "Provider context is unavailable"))
            })?
            .as_ref()
            .ok_or_else(|| {
                Unresolved::other(error("provider.auth", "Provider context is unavailable"))
            })?;
        let located;
        let providers = match services.location.directory.as_lossless().as_str() {
            Some(directory) => {
                located = providers.at(std::path::Path::new(directory));
                &located
            }
            None => providers,
        };
        if !grok
            && let Some(mut model) = providers
                .language_model(&resolved.info)
                .await
                .map_err(|cause| Unresolved::other(ai_error(cause)))?
        {
            model.supports_temperature &= resolved.supports_temperature;
            return Ok(Resolution {
                resolved,
                model,
                account_identity,
                connection,
                binding,
            });
        }
        let is_claude_acp = resolved
            .info
            .package
            .as_ref()
            .and_then(LosslessString::as_str)
            == Some(crate::resources::auth::claude::sdk::PACKAGE);
        let preparation = services.auth.clone().unwrap_or_default();
        let secret = if is_claude_acp {
            None
        } else {
            match &connection {
                Some(connection) => {
                    let prepare = preparation.prepare_value(
                        &services.credentials,
                        connection.clone(),
                        services.clock.now(),
                        services.claude.as_ref().map(|host| &host.accounts),
                    );
                    let prepared = prepare.await.map_err(|_| {
                        Unresolved::other(error(
                            "model.profile",
                            if grok {
                                "Grok profile could not be prepared. No inference was sent."
                            } else if connection.integration_id().as_str() == Some("anthropic") {
                                ycoding_ai::claude_code::RECONNECT
                            } else {
                                "Selected profile requires reconnect. Sign in to this profile again."
                            },
                        ))
                    })?;
                    Some(prepared.domain().map_err(|_| {
                        Unresolved::other(error(
                            "provider.auth",
                            "Provider credentials are invalid",
                        ))
                    })?)
                }
                None => None,
            }
        };
        let mut model = providers
            .selected_model_with_context(
                &resolved.info,
                secret.as_ref(),
                connection.as_ref(),
                services.claude.as_ref(),
                tool_context.cloned(),
            )
            .await
            .map_err(|cause| match cause {
                model::Error::ProfileUnavailable => Unresolved::other(error(
                    "model.profile",
                    "Selected profile requires reconnect. Sign in to this profile again.",
                )),
                cause => Unresolved::model(selection, cause, resolved.info.package.as_ref()),
            })?;
        model.supports_temperature &= resolved.supports_temperature;
        Ok(Resolution {
            resolved,
            model,
            account_identity,
            connection,
            binding,
        })
    }

    async fn refresh_prepared_input(
        &self,
        session: &session::Id,
        input: &ycoding_store::session::Pending,
    ) -> Result<Option<ycoding_store::session::Pending>, Error> {
        let id = session_message::Id::new(input.id.clone())
            .map_err(|_| error("pending.invalid", "Invalid pending message ID"))?;
        let admitted_seq = input.admitted_seq;
        self.read_session(session, move |store, session| {
            Ok(store.pending(&id)?.filter(|current| {
                &current.session_id == session.as_lossless() && current.admitted_seq == admitted_seq
            }))
        })
        .await
    }

    async fn resolve_requested_skills(
        &self,
        session: &session::Info,
        agent: &ycoding_schema::agent::Info,
        ceiling: &super::instruction_assembly::Ceiling,
        inputs: &[ycoding_store::session::Pending],
        lifecycle: &[skill::LifecycleCue],
        trace: &mut super::activation::Trace,
    ) -> Result<Vec<(skill_schema::Info, ycoding_schema::LosslessString, bool)>, Error> {
        let services = &self.0.services;
        if services
            .analysis
            .as_ref()
            .is_some_and(|analysis| analysis.contains(&session.id))
        {
            return Ok(Vec::new());
        }
        let mut requested = Vec::new();
        for input in inputs
            .iter()
            .filter(|input| input.type_.as_str() == Some("user"))
        {
            let data = session_pending::UserData::decode(&input.data)
                .map_err(|_| error("skill.unavailable", "Pending skill metadata is invalid"))?;
            requested.extend(skill::selected_for_text(
                data.metadata.as_ref(),
                Some(&data.text),
            ));
        }
        if inputs.is_empty() {
            requested.extend(
                lifecycle
                    .iter()
                    .flat_map(|cue| cue.explicit.iter().cloned()),
            );
        }
        let Some(resolver) = &services.skill_resolver else {
            if requested.is_empty() {
                return Ok(Vec::new());
            }
            return Err(error(
                "skill.unavailable",
                "Session skill catalog is unavailable",
            ));
        };
        let mut catalog = resolver
            .list()
            .await
            .map_err(|_| error("skill.unavailable", "Session skills could not be listed"))?;
        catalog.sort_by(|a, b| a.id.cmp(&b.id));
        let available = catalog
            .iter()
            .map(|skill| skill.id.clone())
            .collect::<Vec<_>>();
        for input in inputs
            .iter()
            .filter(|input| input.type_.as_str() == Some("user"))
        {
            let data = session_pending::UserData::decode(&input.data)
                .map_err(|_| error("skill.unavailable", "Pending skill metadata is invalid"))?;
            requested.extend(skill::mentions(
                &super::shared_context::task_text(&data.text, data.metadata.as_ref()),
                &available,
            ));
        }
        if requested.is_empty() {
            requested.extend(
                lifecycle
                    .iter()
                    .flat_map(|cue| cue.explicit.iter().cloned()),
            );
        }
        if requested.is_empty() {
            let permissions = super::instruction_assembly::tool_permissions(agent, ceiling);
            let active = services.store.skills_async(&session.id, &[]).await?;
            let mut automatic = Vec::new();
            let mut remaining = super::recall::AUTOMATIC_TOKEN_LIMIT;
            let mut candidates = Vec::new();
            for info in &catalog {
                let in_location = skill::in_scope(info, session, services.configuration.as_deref());
                if info.autoinvoke != Some(true)
                    || !in_location
                    || crate::tools::policy::evaluate(&"skill".into(), &info.id, &permissions)
                        .effect
                        .0
                        .as_str()
                        != Some("allow")
                {
                    continue;
                }
                let Some(metadata) = resolver.activation_metadata(info).await else {
                    continue;
                };
                if !skill::valid_automatic(&metadata) {
                    continue;
                }
                let matched = cue_match(session, inputs, lifecycle, &metadata);
                candidates.push((info, metadata, matched));
            }
            let query = inputs
                .iter()
                .filter(|input| input.type_.as_str() == Some("user"))
                .filter_map(|input| session_pending::UserData::decode(&input.data).ok())
                .map(|data| {
                    super::shared_context::task_text(&data.text, data.metadata.as_ref())
                        .to_utf8()
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
                .join(" ");
            let implicit = candidates
                .iter()
                .map(|(info, metadata, _)| ((*info).clone(), metadata.clone()))
                .collect::<Vec<_>>();
            let mut ordered = Vec::new();
            for (index, (info, _, matched)) in candidates.iter().enumerate() {
                if let Some((reason, kind, subject)) = matched {
                    trace.cue(*kind, subject.clone());
                    ordered.push((
                        super::activation::candidate(
                            info.id.as_str().unwrap_or_default(),
                            RecallMethod::Cue,
                            *reason,
                            1.0,
                            &info.content.to_utf8().unwrap_or_default(),
                        ),
                        index,
                    ));
                }
            }
            for (index, mut candidate) in
                skill::ranked_implicit_async(implicit, query, resolver.semantic()).await
            {
                if !ordered.iter().any(|(_, existing)| *existing == index) {
                    let content = candidates[index].0.content.to_utf8().unwrap_or_default();
                    candidate.content_hash = super::prompt_cache::sha256(&content);
                    candidate.bytes = content.len();
                    ordered.push((candidate, index));
                }
            }
            super::activation::order(&mut ordered);
            let mut ranked_skill = false;
            for (candidate, index) in ordered {
                let info = candidates[index].0;
                let ranked = candidates[index].2.is_none();
                let text = info.content.to_utf8().unwrap_or_default();
                let source = super::activation::source(&candidate.id, &text);
                let mut tokens = super::context_pressure::estimate(&text);
                let active_skill = |id: &skill_schema::Id| {
                    active.iter().find(|status| {
                        status.id == *id
                            && status.state == ycoding_schema::session_skill_status::State::Active
                    })
                };
                let mut rejection = if let Some(status) = active_skill(&info.id) {
                    trace
                        .activations
                        .insert(info.id.clone(), status.activation_message_id.clone());
                    Some(recall_schema::Rejection::Duplicate)
                } else if info.conflicts.as_ref().is_some_and(|conflicts| {
                    !conflicts.instructions.is_empty()
                        || conflicts.skills.iter().any(|id| {
                            active_skill(id).is_some()
                                || automatic.iter().any(
                                    |(other, _, _): &(skill_schema::Info, LosslessString, bool)| {
                                        other.id == *id
                                    },
                                )
                        })
                }) || active.iter().any(|status| {
                    status.state == ycoding_schema::session_skill_status::State::Active
                        && status.declarations.skills.contains(&info.id)
                }) || automatic.iter().any(
                    |(other, _, _): &(skill_schema::Info, LosslessString, bool)| {
                        other
                            .conflicts
                            .as_ref()
                            .is_some_and(|conflicts| conflicts.skills.contains(&info.id))
                    },
                ) {
                    Some(recall_schema::Rejection::Conflict)
                } else {
                    None
                };
                let mut loaded = None;
                if rejection.is_none() && ranked && ranked_skill {
                    continue;
                }
                if rejection.is_none() {
                    let content = resolver.instructions(info).await.map_err(|_| {
                        error(
                            "skill.unavailable",
                            "Skill instructions could not be loaded",
                        )
                    })?;
                    let size = super::recall::message_tokens(&llm::Message::user(content.clone()));
                    tokens = size as i64;
                    if size > remaining {
                        rejection = Some(recall_schema::Rejection::OverBudget);
                    } else {
                        remaining -= size;
                        loaded = Some(content);
                    }
                }
                trace.items.push(super::activation::item(
                    &candidate, source, rejection, tokens,
                ));
                if let Some(content) = loaded {
                    ranked_skill |= ranked;
                    automatic.push((info.clone(), content, true));
                }
            }
            return Ok(automatic);
        }
        let mut ids = Vec::new();
        for id in requested {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut permissions = agent.permissions.clone();
        permissions.extend(
            session
                .permission_ceiling
                .as_deref()
                .unwrap_or_default()
                .iter()
                .cloned(),
        );
        let mut resolved = Vec::new();
        for id in ids {
            let Some(info) = catalog.iter().find(|info| info.id == id) else {
                return Err(error(
                    "skill.unavailable",
                    &format!("Skill unavailable: {}", id.to_utf8().unwrap_or_default()),
                ));
            };
            if crate::tools::policy::evaluate(&"skill".into(), &id, &permissions)
                .effect
                .0
                .as_str()
                == Some("deny")
            {
                return Err(error(
                    "permission.rejected",
                    &format!(
                        "Permission denied: skill ({})",
                        id.to_utf8().unwrap_or_default()
                    ),
                ));
            }
            let content = resolver.instructions(info).await.map_err(|_| {
                error(
                    "skill.unavailable",
                    "Skill instructions could not be loaded",
                )
            })?;
            let text = info.content.to_utf8().unwrap_or_default();
            trace.cue(
                recall_schema::CueKind::Explicit,
                id.to_utf8().ok().map(|id| id.to_string()),
            );
            trace.items.push(super::activation::item(
                &super::activation::candidate(
                    info.id.as_str().unwrap_or_default(),
                    RecallMethod::Explicit,
                    RecallReason::ExplicitId,
                    1.0,
                    &text,
                ),
                super::activation::source(info.id.as_str().unwrap_or_default(), &text),
                None,
                super::context_pressure::estimate(&text),
            ));
            resolved.push((info.clone(), content, false));
        }
        Ok(resolved)
    }

    async fn activate_skills(
        &self,
        session: &session::Info,
        assembly: &super::instruction_assembly::Assembly,
        skills: Vec<(skill_schema::Info, ycoding_schema::LosslessString, bool)>,
        mut trace: Option<&mut super::activation::Trace>,
    ) -> Outcome {
        let services = &self.0.services;
        let lock = self.ingress_lock(crate::instructions::join(
            &["skill:".into(), session.id.as_lossless().clone()],
            "",
        ));
        let _guard = lock.lock().await;
        let instruction_keys = assembly
            .current
            .iter()
            .filter_map(|(key, _)| instruction::Key::decode(&JsonValue::String(key.clone())).ok())
            .collect::<Vec<_>>();
        for (info, content, automatic) in skills {
            if let Some(active) = services
                .store
                .skills_async(&session.id, &instruction_keys)
                .await?
                .iter()
                .find(|status| {
                    status.id == info.id
                        && status.state == ycoding_schema::session_skill_status::State::Active
                })
            {
                if let Some(item) = trace
                    .as_deref_mut()
                    .and_then(|trace| trace.items.iter_mut().find(|item| item.id == info.id))
                {
                    item.stage = recall_schema::Stage::Rejected;
                    item.rejection = Some(recall_schema::Rejection::Duplicate);
                }
                if !automatic {
                    let key = skill::automatic_key(&session.id, &active.activation_message_id);
                    let now = services.clock.now();
                    services
                        .store
                        .client
                        .submit(move |tx| {
                            ycoding_store::resources::set_kv(
                                tx,
                                &key,
                                &ycoding_store::session::Document::new(JsonValue::Bool(false))?,
                                now,
                            )
                        })?
                        .await?;
                }
                continue;
            }
            let directory =
                std::path::Path::new(info.location.as_lossless().as_str().unwrap_or_default())
                    .parent()
                    .map(|directory| directory.to_string_lossy().into_owned())
                    .unwrap_or_default();
            let message = super::skill::activate_with_origin(
                &services.store,
                &session.id,
                ObjectEncoder::new()
                    .field("id", &info.id)
                    .field("name", &info.name)
                    .field("text", &content)
                    .field("directory", directory.as_str())
                    .optional("conflicts", &info.conflicts)
                    .finish(),
                services.clock.now(),
                automatic,
            )
            .await?;
            if let Some(trace) = trace.as_deref_mut() {
                trace.activations.insert(info.id, message);
            }
        }
        Ok(())
    }

    async fn run(&self, request: DrainRequest) -> Outcome {
        if self.0.harness.get().is_none() {
            return Box::pin(self.run_steps(request)).await;
        }
        let id = request.session_id.clone();
        let Some(_) = self.0.services.store.get_async(&id).await? else {
            return Box::pin(self.run_steps(request)).await;
        };
        self.0.services.store.pipeline.checked.take(&id);
        let lifecycle = self.start_harness_run(&id)?;
        let before = {
            let mut lifecycle = lifecycle.lock().await;
            let HarnessRunPhase::Before(receipt) = &mut lifecycle.phase else {
                unreachable!("new Harness run has a before receipt");
            };
            let result = receipt.await;
            lifecycle.phase = HarnessRunPhase::Open;
            result
        };
        if let Err(error) = before {
            self.remove_harness_run(&id);
            return Err(error.into());
        }
        let latest = self
            .read_session(&id, |store, id| {
                Ok(super::history::latest_seq(&store.client.snapshot()?, id)?.unwrap_or(-1))
            })
            .await;
        if latest.is_err() {
            self.harness_marks().take(&id);
            tracing::warn!(reason = "checkpoint-read", "Harness history gap");
        }
        lifecycle.lock().await.after = latest.ok();
        let outcome = Box::pin(self.run_steps(request)).await;
        let recorded = self.finish_harness_run(&id, &lifecycle, &outcome).await;
        self.remove_harness_run(&id);
        recorded.and(outcome)
    }

    fn harness_marks(&self) -> std::sync::MutexGuard<'_, harness_hooks::Checkpoints> {
        self.0
            .harness_marks
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn start_harness_run(&self, session: &session::Id) -> Result<ActiveHarnessRun, Error> {
        let mut active = self
            .0
            .harness_runs
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let std::collections::btree_map::Entry::Vacant(entry) = active.entry(session.clone())
        else {
            return Err(error("harness.active", "Harness run is already active"));
        };
        let id = projector::random_event_id()?;
        let receipt = harness_events::record_lifecycle(
            &self.0.services.store,
            session,
            &id,
            self.0.services.clock.now(),
            None,
        )?;
        Ok(entry
            .insert(Arc::new(maitake_sync::Mutex::new(HarnessRun {
                id,
                after: None,
                plan: None,
                phase: HarnessRunPhase::Before(receipt),
            })))
            .clone())
    }

    fn remove_harness_run(&self, id: &session::Id) -> Option<ActiveHarnessRun> {
        self.0
            .harness_runs
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(id)
    }

    async fn finish_harness_run(
        &self,
        session: &session::Id,
        active: &ActiveHarnessRun,
        outcome: &Outcome,
    ) -> Outcome {
        let mut run = active.lock().await;
        if let HarnessRunPhase::Before(receipt) = &mut run.phase {
            if let Err(cause) = receipt.await {
                let failure = Error::from(cause);
                run.phase = HarnessRunPhase::Settled(Err(failure.clone()));
                return Err(failure);
            }
            run.phase = HarnessRunPhase::Open;
        }
        let outcome = match outcome {
            Err(Error::Interrupted(_)) => RunOutcome::Interrupted,
            Err(_) => RunOutcome::Failed,
            Ok(()) => RunOutcome::Succeeded,
        };
        if matches!(run.phase, HarnessRunPhase::Open) {
            run.phase = HarnessRunPhase::After(harness_events::record_lifecycle(
                &self.0.services.store,
                session,
                &run.id,
                self.0.services.clock.now(),
                Some(outcome),
            )?);
        }
        let recorded = match &mut run.phase {
            HarnessRunPhase::Settled(result) => return result.clone(),
            HarnessRunPhase::After(receipt) => receipt.await.map_err(Error::from),
            _ => unreachable!("closing Harness run has an after receipt"),
        };
        run.phase = HarnessRunPhase::Settled(recorded.clone());
        recorded?;
        let Some(start) = run.after.take() else {
            return Ok(());
        };
        let plan = run.plan.take();
        drop(run);
        let previous = self.harness_marks().take(session);
        let checkpoint = self
            .read_session(session, move |store, id| {
                harness_hooks::Checkpoint::scan(store, id, previous, start)
            })
            .await;
        let Ok(Some(mut checkpoint)) = checkpoint else {
            tracing::warn!(reason = "incomplete-window", "Harness history gap");
            return Ok(());
        };
        if outcome != RunOutcome::Succeeded || checkpoint.unanswered() {
            self.harness_marks().save(session, checkpoint);
        } else if let (Some(hooks), Some(recall)) = (self.0.harness.get(), &self.0.recall) {
            let success = checkpoint.success.take();
            if let Some((family, agent, trigger)) = checkpoint
                .scoped_trigger(&self.0.services, recall, session)
                .await
            {
                hooks
                    .engine
                    .schedule(session.clone(), family, agent, trigger);
            } else if let Some(detector) = success
                && let Some(work) = detector
                    .prepare(&self.0.services, recall, session, plan)
                    .await
            {
                self.0
                    .services
                    .store
                    .pipeline
                    .checked
                    .stage(session.clone(), work);
            }
        }
        Ok(())
    }

    async fn run_steps(&self, request: DrainRequest) -> Outcome {
        let mut step = 1u64;
        let mut force = request.force;
        let mut recovery = false;
        let mut recovery_attempts = 0u8;
        let mut recovery_problem: Option<unfinished_ending::Problem> = None;
        let mut recovery_delay_ms: Option<u64> = None;
        let mut answer_correction: Option<answer::Correction> = None;
        let mut answer_corrected = false;
        let mut continuation = false;
        let mut overflow = None;
        let mut reloading_compaction = false;
        let mut auth_refreshed = false;
        let mut restart: Option<Restart> = None;
        let mut compaction_restarts = 0usize;
        let mut read_whole = false;
        let mut project_reprepare: Option<project_context::Fence> = None;
        let mut project_reprepares = 0usize;
        let mut prior_route_usage = AttemptUsage::default();
        let mut route = Route::default();
        let mut request_skills: Vec<(skill_schema::Info, ycoding_schema::LosslessString, bool)> =
            Vec::new();
        let mut current_input_ids = Vec::new();
        let mut promoted_input_ids = Vec::new();
        let mut work_promoted = false;
        let mut woken = false;
        let mut only_notices = !request.force;
        let mut skill_traces = Vec::new();
        let mut active_acp = None;
        let mut step_guard = None;
        self.0
            .services
            .store
            .fork_ready(&request.session_id, super::fork::Need::Context)
            .await?;
        loop {
            if !force
                && !self
                    .read_session(&request.session_id, |store, id| {
                        Ok(store.has_eligible_pending(id)?)
                    })
                    .await?
            {
                return Ok(());
            }
            let refreshed = match &self.0.refresh {
                Some(refresh) => Some(refresh().await?),
                None => None,
            };
            let local = refreshed.as_ref().map_or(self, |current| &current.runner);
            let services = &local.0.services;
            let (pending, eligible) = local
                .read_session(&request.session_id, |store, id| {
                    Ok((store.pending_list(id)?, store.has_eligible_pending(id)?))
                })
                .await?;
            if !force && !eligible {
                return Ok(());
            }
            if step_guard.is_none() {
                step_guard = Some(
                    super::step_boundary::for_client(&services.store.client)
                        .step_guard(&request.session_id)
                        .await,
                );
            }
            let session = services
                .store
                .get_async(&request.session_id)
                .await?
                .ok_or_else(|| error("not_found", "Session not found"))?;
            if session.location != services.location {
                return Err(error("location", "Session belongs to another Location"));
            }
            if session.parent_id.is_some() && orchestration::paused(&services.store, &session.id)? {
                let guard = step_guard.take().expect("Step boundary held");
                let wait = guard.wait_while(|| orchestration::paused(&services.store, &session.id));
                if let Some(owner) = execution::Execution::for_store(&services.store) {
                    owner.coordinator().park(&session.id, wait).await?;
                } else {
                    wait.await?;
                }
                continue;
            }
            if let Some(state) = local.0.standalone.clone() {
                let owner = session.id.clone();
                local.off_reactor(move |_| state.session(&owner)).await?;
                for input in pending
                    .iter()
                    .filter(|input| input.type_.as_str() == Some("user"))
                {
                    let data = session_pending::UserData::decode(&input.data)
                        .map_err(|_| error("scope.unavailable", "Standalone input is invalid"))?;
                    if data.files.as_ref().is_some_and(|files| !files.is_empty()) {
                        return Err(error(
                            "scope.unavailable",
                            "Attachments are unavailable in standalone scope",
                        ));
                    }
                }
            }
            let agents = services.agents.snapshot();
            let agent = agents
                .resolve(session.agent.as_ref())
                .ok_or_else(|| {
                    let name = session.agent.as_ref().and_then(|agent| agent.as_str());
                    error(
                        AGENT_NOT_FOUND,
                        &format!(
                            "Agent \"{}\" no longer exists. Choose another agent; your message starts then.",
                            name.unwrap_or("unknown")
                        ),
                    )
                })?;
            let owner = session.clone();
            let (saved, model_override, entry_sources, ceiling) = local
                .off_reactor(move |local| {
                    let services = &local.0.services;
                    let saved = services
                        .credentials
                        .all()
                        .map_err(|_| error("provider.auth", "Credentials could not be read"))?;
                    Ok((
                        saved,
                        super::coordination_model::current(&services.store, &owner.id)?,
                        services.store.instruction_entry_sources(&owner.id)?,
                        local.tool_ceiling(&owner)?,
                    ))
                })
                .await?;
            let guidance = model_override
                .clone()
                .or_else(|| session.model.clone())
                .or_else(|| services.models.catalog().default_selection(&saved));
            let sources = crate::instructions::combine(vec![
                services.instructions.clone(),
                entry_sources,
                guidance
                    .filter(|_| local.0.instructions.is_some() || services.configuration.is_some())
                    .map(|model| {
                        let clock = services.clock.clone();
                        crate::model_incident::guidance::source(
                            services.store.client.clone(),
                            crate::model_incident::ModelKey {
                                provider: model.provider_id,
                                model: model.id,
                            },
                            Arc::new(move || clock.now()),
                        )
                    })
                    .into_iter()
                    .collect(),
            ])
            .map_err(|_| error("instructions", "Instruction source keys are duplicated"))?;
            let sources = match &local.0.instructions {
                Some(context) => Box::pin(context.sources(sources, agent, &ceiling))
                    .await
                    .map_err(|_| {
                        error(
                            "instructions",
                            "Session instruction catalogs could not be prepared",
                        )
                    })?,
                None => services.configuration.as_ref().map_or_else(
                    || sources.clone(),
                    |configuration| {
                        super::instruction_assembly::select_sources(
                            &sources,
                            agent,
                            &ceiling,
                            configuration,
                            &services.tools,
                        )
                    },
                ),
            };
            let restarting = restart.is_some() || project_reprepare.is_some();
            if !restarting
                || local
                    .read_session(&session.id, |store, id| {
                        Ok(
                            super::instruction_state::read(&store.client.snapshot()?, id)?
                                .is_none(),
                        )
                    })
                    .await?
            {
                services
                    .store
                    .prepare_instructions(&session.id, &sources, services.clock.now())
                    .await
                    .map_err(|cause| match cause {
                        crate::instructions::Error::Store(
                            cause @ ycoding_store::Error::DiskFull,
                        ) => Error::from(cause),
                        _ => error("instructions", "Session instructions could not be prepared"),
                    })?;
            }
            let assembly = local
                .read_session(&session.id, move |store, id| {
                    store.assemble_instructions(id, &sources).map_err(|_| {
                        error(
                            "instructions",
                            "Session instructions could not be assembled",
                        )
                    })
                })
                .await?;
            let scoped_steer = pending.iter().any(super::voice::is_steer);
            if scoped_steer
                && super::voice::discard_stale(&services.store, &request, &pending).await?
            {
                continue;
            }
            let mut to_promote = if eligible && !continuation && !scoped_steer {
                pending
                    .iter()
                    .find(|pending| {
                        pending
                            .delivery
                            .as_ref()
                            .and_then(|delivery| delivery.as_str())
                            == Some("queue")
                    })
                    .cloned()
                    .into_iter()
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            to_promote.extend(
                pending
                    .iter()
                    .filter(|pending| {
                        pending
                            .delivery
                            .as_ref()
                            .and_then(|delivery| delivery.as_str())
                            == Some("steer")
                    })
                    .cloned(),
            );
            to_promote.sort_by(|left, right| {
                left.admitted_seq
                    .cmp(&right.admitted_seq)
                    .then_with(|| left.id.cmp(&right.id))
            });
            let promoting = !to_promote.is_empty()
                && !restarting
                && !local
                    .read_session(&session.id, |store, id| {
                        Ok(store.has_pending_compaction(id)?)
                    })
                    .await?;
            let model_override = match to_promote
                .iter()
                .rev()
                .find(|input| input.type_.as_str() == Some("user"))
            {
                Some(input) if promoting => super::coordination_model::requested(&input.data),
                _ => model_override,
            };
            let selection = model_override
                .as_ref()
                .or(session.model.as_ref())
                .or(agent.model.as_ref())
                .cloned()
                .or_else(|| services.models.catalog().default_selection(&saved))
                .ok_or_else(|| error("model.not-selected", "No model is selected"))?;
            let saved_binding = local
                .read_session(&session.id, |store, id| Ok(store.profile_binding(id)?))
                .await?;
            if route
                .primary
                .as_ref()
                .is_some_and(|primary| primary != &selection)
            {
                route = Route::default();
            }
            let primary = route.primary.clone().unwrap_or_else(|| selection.clone());
            let selection = route.current.clone().unwrap_or(selection);
            let uses_antigravity_cli = local.uses_antigravity_cli(&selection);
            if uses_antigravity_cli && active_acp.is_none() {
                active_acp = Some(self.claim_acp_run(&session.id));
            }
            let mut bound_acp = match &active_acp {
                Some(run) => Some(run.lock().await),
                None => None,
            };
            // A new user turn reuses the live Antigravity CLI session; the run itself rebinds
            // when the selection changes, and is closed only when the Session leaves CLI routes.
            if !uses_antigravity_cli {
                if let Some(run) = bound_acp.as_mut() {
                    run.cancel().await;
                } else if let Some(run) = self.release_acp_run(&session.id, true) {
                    run.lock().await.cancel().await;
                }
            }
            let mut empty_acp = antigravity::Run::default();
            let antigravity_run = bound_acp.as_deref_mut().unwrap_or(&mut empty_acp);
            let catalog = services.models.catalog();
            let is_claude_cli = [&primary, &selection].into_iter().any(|selected| {
                if selected.provider_id.0.as_str()
                    != Some(crate::resources::auth::claude::PROVIDER_ID)
                {
                    return false;
                }
                let relevant = saved
                    .iter()
                    .filter(|row| {
                        row.integration_id().as_str()
                            == Some(crate::resources::auth::claude::PROVIDER_ID)
                    })
                    .collect::<Vec<_>>();
                let matched = match selected.profile.as_ref() {
                    Some(profile) => relevant
                        .into_iter()
                        .filter(|row| row.label() == &profile.0)
                        .collect::<Vec<_>>(),
                    None => relevant
                        .iter()
                        .find(|row| row.active())
                        .copied()
                        .or_else(|| relevant.last().copied())
                        .into_iter()
                        .collect::<Vec<_>>(),
                };
                // A named profile that disappeared cannot authorize a different route.
                if selected.profile.is_some() && matched.is_empty() {
                    return true;
                }
                if matched.iter().any(|row| {
                    matches!(
                        row.secret().domain(),
                        Ok(ycoding_schema::credential::Value::Key(_))
                    )
                }) {
                    return false;
                }
                let has_managed = matched.iter().any(|row| {
                    row.secret().domain().ok().is_some_and(|value| {
                        crate::resources::auth::claude::credential_source(&value).is_some()
                    })
                });
                if catalog.uses_anthropic_acp() && has_managed {
                    return true;
                }
                catalog
                    .get(
                        &selected.provider_id,
                        &selected.id,
                        selected.profile.as_ref(),
                        &saved,
                    )
                    .is_some_and(|model| {
                        model.package.as_ref().and_then(LosslessString::as_str)
                            == Some(crate::resources::auth::claude::sdk::PACKAGE)
                    })
            });
            let analysis = services
                .analysis
                .as_ref()
                .is_some_and(|analysis| analysis.contains(&session.id));
            let next = if analysis
                || recovery
                || model_override.is_some()
                || is_claude_cli
                || uses_antigravity_cli
            {
                None
            } else {
                local.next_fallback(&primary, &selection, &route.tried, &saved)
            };
            let provider_context = if uses_antigravity_cli || is_claude_cli {
                let message_id = match &restart {
                    Some(restart) => restart.assistant.clone(),
                    None => session_message::Id::from_event(&projector::random_event_id()?),
                };
                let mut context = antigravity::launch_context(&session.id, &agent.id, message_id);
                if is_claude_cli {
                    let message_id = context
                        .assistant()
                        .expect("provider context is assistant-owned")
                        .message_id
                        .as_lossless()
                        .clone();
                    context.invocation_id =
                        crate::instructions::join(&["claude-agent-acp".into(), message_id], ":");
                    if let ycoding_schema::tool_invocation::Source::Assistant(source) =
                        &mut context.source
                    {
                        source.call_id = context.invocation_id.clone();
                    }
                }
                Some(context)
            } else {
                None
            };
            let resolution = if let Some(context) = &provider_context {
                let mut cancellation = request.cancellation.clone();
                futures_util::select_biased! {
                    reason = cancellation.cancelled().fuse() => {
                        context.cancellation.cancel();
                        return Err(Error::Interrupted(reason));
                    }
                    resolved = Box::pin(local.resolve_attempt(&selection, &saved, saved_binding.as_ref(), Some(context), antigravity_run)).fuse() => resolved,
                }
            } else {
                Box::pin(local.resolve_attempt(
                    &selection,
                    &saved,
                    saved_binding.as_ref(),
                    None,
                    antigravity_run,
                ))
                .await
            };
            drop(bound_acp);
            let (resolution, unavailable) = match resolution {
                Ok(resolution) => (Some(resolution), None),
                Err(failure) if failure.unavailable && next.is_some() => {
                    (None, Some(failure.error))
                }
                Err(failure) => return Err(failure.error),
            };
            let mut promoted = 0;
            let mut promoted_skills = Vec::new();
            if promoting {
                let voice_only = to_promote.iter().all(super::voice::owns_pending);
                let direct = matches!(
                    to_promote.as_slice(),
                    [input] if super::pending::edit_revision(input).is_some()
                );
                if !voice_only {
                    *request.cancellation.voice_turn().await = None;
                }
                'inputs: for mut input in to_promote {
                    if services
                        .store
                        .reject_retired_pending(&session.id, &input.id, services.clock.now())
                        .await?
                    {
                        continue;
                    }
                    let lifecycle = local
                        .read_session(&session.id, |store, id| {
                            Ok(skill::lifecycle_cues(&store.client.snapshot()?, id)?)
                        })
                        .await?;
                    let (prepared, mut trace) = loop {
                        let mut trace = super::activation::Trace::new();
                        let revision = super::pending::edit_revision(&input);
                        let resolution = Box::pin(local.resolve_requested_skills(
                            &session,
                            agent,
                            &ceiling,
                            std::slice::from_ref(&input),
                            &lifecycle,
                            &mut trace,
                        ))
                        .await;
                        if let Some(reason) = request.cancellation.reason() {
                            return Err(Error::Interrupted(reason));
                        }
                        let prepared = match resolution {
                            Ok(prepared) => prepared,
                            Err(failure) if revision.is_some() => {
                                let Some(current) =
                                    local.refresh_prepared_input(&session.id, &input).await?
                                else {
                                    continue 'inputs;
                                };
                                if super::pending::edit_revision(&current) == revision {
                                    return Err(failure);
                                }
                                input = current;
                                continue;
                            }
                            Err(failure) => return Err(failure),
                        };
                        match services
                            .store
                            .promote_input_with_cues(
                                &session.id,
                                &input.id,
                                services.clock.now(),
                                lifecycle.clone(),
                                prepared
                                    .iter()
                                    .filter(|(_, _, automatic)| !automatic)
                                    .map(|(info, _, _)| info.id.clone())
                                    .collect(),
                                Some((input.admitted_seq, revision)),
                            )
                            .await?
                        {
                            super::pending::Promotion::Promoted => {
                                promoted += 1;
                                if input.type_.as_str() == Some("user")
                                    && session.parent_id.is_none()
                                    && let Some(title) = &local.0.title
                                    && services
                                        .store
                                        .first_user_message_if_only(&session.id)?
                                        .is_some_and(|user| user.id.as_lossless() == &input.id)
                                {
                                    self.start_title(
                                        title.clone(),
                                        session.clone(),
                                        request.cancellation.clone(),
                                        refreshed.as_ref().map(|current| current.owner.clone()),
                                    );
                                }
                            }
                            super::pending::Promotion::Reconciled => promoted += 1,
                            super::pending::Promotion::Changed => {
                                let Some(current) =
                                    local.refresh_prepared_input(&session.id, &input).await?
                                else {
                                    continue 'inputs;
                                };
                                input = current;
                                continue;
                            }
                            super::pending::Promotion::Rejected
                            | super::pending::Promotion::Missing => continue 'inputs,
                        }
                        break (prepared, trace);
                    };
                    if voice_only || direct {
                        super::voice::promoted(&request, &input).await;
                    }
                    work_promoted |= !react::is_notice(&input);
                    woken = true;
                    only_notices &= react::is_wake_notice(&input);
                    promoted_input_ids.push(input.id.clone());
                    promoted_skills.extend(prepared.clone());
                    local
                        .activate_skills(&session, &assembly, prepared, Some(&mut trace))
                        .await?;
                    let identity = format!("skill:{}", input.id.as_str().unwrap_or_default());
                    let message = session_message::Id::new(input.id.clone()).ok();
                    let cue = super::activation::detect_cues(
                        &services.store,
                        &session.id,
                        &identity,
                        message.as_ref(),
                        &trace,
                        services.clock.now(),
                    )
                    .await?;
                    if !trace.items.is_empty() {
                        skill_traces.push((identity, cue, trace));
                    }
                    services
                        .store
                        .client
                        .submit(move |tx| skill::acknowledge_cues(tx, &lifecycle))?
                        .await?;
                    if let Ok(message) = session_message::Id::new(input.id.clone()) {
                        command_cues()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&(
                                session.id.clone(),
                                message,
                                input.admitted_seq,
                                input.time_created,
                            ));
                    }
                }
            }
            if scoped_steer && promoting && promoted == 0 && !force {
                continue;
            }
            if promoted > 0 {
                request_skills = promoted_skills;
                if work_promoted || !continuation {
                    step = 1;
                    recovery = false;
                    recovery_attempts = 0;
                    recovery_problem = None;
                    recovery_delay_ms = None;
                    answer_correction = None;
                    answer_corrected = false;
                }
                if local
                    .read_session(&session.id, |store, id| {
                        Ok(super::coordination_model::current(store, id)?)
                    })
                    .await?
                    != model_override
                {
                    continuation = true;
                    force = true;
                    continue;
                }
            }
            if let (Some(failure), Some(next)) = (&unavailable, &next) {
                let assistant = match restart.take() {
                    Some(restart) => restart.assistant,
                    None => {
                        self.start_step(local, &session.id, &agent.id, &selection)
                            .await?
                    }
                };
                route.fallback_metric = local
                    .reroute(Reroute {
                        session: &session.id,
                        agent: &agent.id,
                        assistant: &assistant,
                        from: &selection,
                        to: next,
                        failure,
                        abandoned: None,
                    })
                    .await?;
                route.tried.push(selection.clone());
                route.current = Some(next.clone());
                route.primary = Some(primary.clone());
                restart = Some(Restart {
                    assistant,
                    attempts: 0,
                    pending: None,
                    usage: AttemptUsage::default(),
                });
                force = true;
                continue;
            }
            let Some(Resolution {
                resolved,
                mut model,
                account_identity,
                connection,
                binding,
            }) = resolution
            else {
                unreachable!("an unresolved attempt either reroutes or fails")
            };
            if !restarting {
                if !promoting {
                    let lifecycle = local
                        .read_session(&session.id, |store, id| {
                            Ok(skill::lifecycle_cues(&store.client.snapshot()?, id)?)
                        })
                        .await?;
                    if !lifecycle.is_empty() {
                        let mut trace = super::activation::Trace::new();
                        let prepared = Box::pin(local.resolve_requested_skills(
                            &session,
                            agent,
                            &ceiling,
                            &[],
                            &lifecycle,
                            &mut trace,
                        ))
                        .await?;
                        local
                            .activate_skills(&session, &assembly, prepared, Some(&mut trace))
                            .await?;
                        let identity = lifecycle
                            .iter()
                            .map(|cue| cue.identity.as_str().unwrap_or_default())
                            .collect::<Vec<_>>()
                            .join(",");
                        let identity = format!("skill-lifecycle:{identity}");
                        let cue = super::activation::detect_cues(
                            &services.store,
                            &session.id,
                            &identity,
                            None,
                            &trace,
                            services.clock.now(),
                        )
                        .await?;
                        if !trace.items.is_empty() {
                            skill_traces.push((identity, cue, trace));
                        }
                        services
                            .store
                            .client
                            .submit(move |tx| skill::acknowledge_cues(tx, &lifecycle))?
                            .await?;
                    }
                }
                local
                    .activate_skills(&session, &assembly, request_skills.clone(), None)
                    .await?;
            }
            if std::mem::take(&mut reloading_compaction) || !restarting {
                local
                    .observe_context(
                        &session.id,
                        agent.steps.as_ref().map(|maximum| maximum.get() as u64),
                        step,
                        recovery,
                    )
                    .await?;
            }
            if let Some(daybreak) = &session.daybreak
                && resolved.info.provider_id.0 == "openai".into()
                && matches!(
                    model.route.id.as_str(),
                    ycoding_ai::openai_codex::ROUTE_ID
                        | ycoding_ai::openai_codex::WEBSOCKET_ROUTE_ID
                )
                && resolved
                    .info
                    .daybreak
                    .as_ref()
                    .is_some_and(|programs| programs.contains(daybreak))
            {
                let route = Arc::make_mut(&mut model.route);
                route.defaults.http.body = Some(crate::resources::catalog::merge_json(
                    route
                        .defaults
                        .http
                        .body
                        .as_ref()
                        .unwrap_or(&crate::resources::catalog::object(&[])),
                    &crate::resources::catalog::object(&[(
                        "access_programs",
                        crate::resources::catalog::object(&[(
                            "cyber",
                            JsonValue::String(daybreak.0.clone()),
                        )]),
                    )]),
                ));
            }
            let mut prepared = llm::Request::new(model);
            for (name, value) in agent.request.headers.iter() {
                let invalid = || {
                    error(
                        "agent.request",
                        "Selected agent request headers are invalid",
                    )
                };
                let name = name.to_utf8().map_err(|_| invalid())?;
                let JsonValue::String(value) = value else {
                    return Err(invalid());
                };
                let value = value.to_utf8().map_err(|_| invalid())?;
                prepared
                    .model
                    .defaults
                    .http
                    .headers
                    .retain(|key, _| !key.eq_ignore_ascii_case(&name));
                prepared.http.headers.insert(name, value);
            }
            let body = &agent.request.body.0;
            for (name, target) in [
                ("max_tokens", &mut prepared.generation.max_tokens),
                ("temperature", &mut prepared.generation.temperature),
                ("top_p", &mut prepared.generation.top_p),
                ("top_k", &mut prepared.generation.top_k),
                (
                    "frequency_penalty",
                    &mut prepared.generation.frequency_penalty,
                ),
                (
                    "presence_penalty",
                    &mut prepared.generation.presence_penalty,
                ),
                ("seed", &mut prepared.generation.seed),
            ] {
                if let Some(value) = body.get(&name.into()) {
                    let JsonValue::Number(value) = value else {
                        return Err(error(
                            "agent.request",
                            "Selected agent generation options are invalid",
                        ));
                    };
                    *target = Some(*value);
                }
            }
            if let Some(value) = body.get(&"stop".into()) {
                let JsonValue::Array(values) = value else {
                    return Err(error(
                        "agent.request",
                        "Selected agent stop sequences are invalid",
                    ));
                };
                prepared.generation.stop = Some(
                    values
                        .iter()
                        .map(|value| match value {
                            JsonValue::String(value) => Ok(value.clone()),
                            _ => Err(error(
                                "agent.request",
                                "Selected agent stop sequences are invalid",
                            )),
                        })
                        .collect::<Result<_, _>>()?,
                );
            }
            let mut overlay = ycoding_schema::JsonObject::new();
            for (name, value) in body.iter().filter(|(name, _)| {
                !matches!(
                    name.as_str(),
                    Some(
                        "max_tokens"
                            | "temperature"
                            | "top_p"
                            | "top_k"
                            | "frequency_penalty"
                            | "presence_penalty"
                            | "seed"
                            | "stop"
                    )
                )
            }) {
                overlay.insert(name.clone(), value.clone());
            }
            prepared.http.body = (!overlay.is_empty()).then_some(JsonValue::Object(overlay));
            if route.current.is_none() && model_override.is_none() && saved_binding != binding {
                publish(
                    &services.store,
                    &session.id,
                    None,
                    "session.profile.bound",
                    ObjectEncoder::new().optional("binding", &binding).finish(),
                    services.clock.now(),
                )
                .await?;
            }
            let updates = assembly.updates;
            let current_sources = assembly.current.clone();
            let restart_assistant = restart.as_ref().map(|active| active.assistant.clone());
            let resolve_skills = services.skill_resolver.is_some();
            let recall_enabled = local.0.recall.is_some();
            let unread_cap =
                context_pressure::hard_input_cap_tokens(&context_pressure::capabilities(
                    &resolved.info,
                    services.compaction.context_safety_margin_tokens,
                    services.compaction.output_reserve_tokens(None),
                ));
            let most_unread = match (read_whole, unread_cap) {
                (true, _) => i64::MAX,
                (false, cap) if cap <= 0 || cap == i64::MAX => UNKNOWN_WINDOW_HISTORY_TOKENS,
                (false, cap) => cap.saturating_mul(2),
            };
            let history = local
                .read_session(&session.id, move |store, id| {
                    let snapshot = store.client.snapshot()?;
                    let mut entries =
                        match super::model_history::select_within(&snapshot, id, most_unread)? {
                            Ok(entries) => entries,
                            Err(over) => return Ok(Err(over)),
                        };
                    entries.extend(updates);
                    entries.sort_by_key(|entry| entry.seq);
                    if let Some(active) = &restart_assistant {
                        entries.retain(|entry| {
                            message_id(&entry.message).as_ref() != Some(active.as_lossless())
                        });
                    }
                    let after = entries.last().map(|entry| entry.seq);
                    let sequences = entries
                        .iter()
                        .filter_map(|entry| Some((message_id(&entry.message)?, entry.seq)))
                        .collect::<BTreeMap<_, _>>();
                    let mut loaded = entries
                        .into_iter()
                        .map(|entry| entry.message)
                        .collect::<Vec<_>>();
                    let covered = snapshot
                        .get::<ycoding_store::session::ContextStateTable>(&super::key(
                            id.as_lossless(),
                        ))?
                        .filter(|state| state.status.as_str() == Some("active"))
                        .and_then(|state| state.covered_through_seq);
                    if covered.is_some() {
                        let instruction_keys = current_sources
                            .iter()
                            .filter_map(|(key, _)| {
                                instruction::Key::decode(&JsonValue::String(key.clone())).ok()
                            })
                            .collect::<Vec<_>>();
                        let statuses = store.skills_once_recovered(id, &instruction_keys)?;
                        let mut restored = Vec::new();
                        for status in &statuses {
                            let eligible = status.conflicts.is_empty()
                                && match &status.state {
                                    ycoding_schema::session_skill_status::State::Active => true,
                                    ycoding_schema::session_skill_status::State::Inactive {
                                        inactive_reason,
                                    } => inactive_reason.as_str() == Some("compacted"),
                                };
                            if !eligible
                                || loaded.iter().any(|existing| {
                                    matches!(
                                        existing,
                                        session_message::Info::Skill(current)
                                            if current.id == status.activation_message_id
                                                || current.skill == status.id
                                    )
                                })
                            {
                                continue;
                            }
                            let Some(row) = snapshot.get::<ycoding_store::session::MessageTable>(
                                &super::key(status.activation_message_id.as_lossless()),
                            )?
                            else {
                                continue;
                            };
                            if row.session_id != *id.as_lossless() {
                                continue;
                            }
                            let message = row.info()?;
                            let session_message::Info::Skill(item) = &message else {
                                continue;
                            };
                            if matches!(
                                ycoding_store::resources::get_kv(
                                    &snapshot,
                                    &skill::automatic_key(id, &item.id),
                                )?
                                .as_ref()
                                .map(|document| document.value()),
                                Some(JsonValue::Bool(_))
                            ) {
                                restored.push((row.seq, message));
                            }
                        }
                        restored.sort_by_key(|(seq, _)| *seq);
                        let restored = restored.into_iter().map(|(_, message)| message);
                        let insert_at = usize::from(
                            matches!(
                                loaded.first(),
                                Some(session_message::Info::Synthetic(message))
                                    if message
                                        .metadata
                                        .as_ref()
                                        .and_then(|meta| meta.get(&"compactionCheckpoint".into()))
                                        .is_some()
                            ) || matches!(
                                loaded.first(),
                                Some(session_message::Info::Compaction(_))
                            ),
                        );
                        loaded.splice(insert_at..insert_at, restored);
                    }
                    let mut skill_origins = BTreeMap::new();
                    let mut recall_selections = BTreeMap::new();
                    for message in &loaded {
                        match message {
                            session_message::Info::Skill(item) if resolve_skills => {
                                if let Some(JsonValue::Bool(automatic)) =
                                    ycoding_store::resources::get_kv(
                                        &snapshot,
                                        &skill::automatic_key(id, &item.id),
                                    )?
                                    .as_ref()
                                    .map(|document| document.value())
                                {
                                    skill_origins.insert(item.id.clone(), *automatic);
                                }
                            }
                            session_message::Info::User(_)
                            | session_message::Info::Assistant(_)
                            | session_message::Info::Synthetic(_)
                                if recall_enabled =>
                            {
                                if let Some(selection) = super::recall::replay::Selection::read(
                                    &snapshot,
                                    id,
                                    message.id(),
                                )? {
                                    recall_selections.insert(message.id().clone(), selection);
                                }
                            }
                            _ => {}
                        }
                    }
                    let mut notes = guidance::read(&snapshot, id)?;
                    notes.retain(&sequences, covered);
                    Ok(Ok((
                        after,
                        sequences,
                        loaded,
                        skill_origins,
                        recall_selections,
                        covered,
                        notes,
                    )))
                })
                .await?;
            let over = history.as_ref().err().copied();
            let Ok((
                after,
                sequences,
                mut loaded,
                skill_origins,
                mut recall_selections,
                covered,
                mut notes,
            )) = history
            else {
                let whole = over == Some(super::model_history::Over::Size) || read_whole;
                let route_id = prepared.model.route.id.clone();
                let cap = match unread_cap {
                    cap if cap <= 0 || cap == i64::MAX => UNKNOWN_WINDOW_HISTORY_TOKENS,
                    cap => cap,
                };
                if compaction_restarts < MAX_COMPACTION_RESTARTS
                    && Box::pin(local.compact_unread(
                        &session,
                        &selection,
                        &route_id,
                        cap,
                        step_guard.as_ref(),
                    ))
                    .await?
                {
                    compaction_restarts += 1;
                    reloading_compaction = true;
                    if overflow == Some(Overflow::Pending) {
                        overflow = Some(Overflow::Used);
                    }
                    force = true;
                    continue;
                }
                if !whole
                    && (route_id.contains("responses")
                        || context_pressure::Window::of(&route_id)
                            == context_pressure::Window::Downstream)
                {
                    read_whole = true;
                    force = true;
                    continue;
                }
                self.over_limit(
                    local,
                    OverLimit {
                        session: &session.id,
                        agent: &agent.id,
                        primary: &primary,
                        selection: &selection,
                        next: next.as_ref(),
                        failure: match whole {
                            true => compaction::history_size_error(),
                            false => compaction::budget_error(most_unread, cap),
                        },
                    },
                    &mut route,
                    &mut restart,
                )
                .await?;
                force = true;
                continue;
            };
            let history_had_skills = loaded
                .iter()
                .any(|message| matches!(message, session_message::Info::Skill(_)));
            let mut automatic_skill_ids = std::collections::BTreeSet::new();
            if history_had_skills && let Some(resolver) = &services.skill_resolver {
                let catalog = resolver.list().await.map_err(|_| {
                    error("skill.unavailable", "Session skills could not be listed")
                })?;
                let rules = super::instruction_assembly::tool_permissions(agent, &ceiling);
                let mut allowed = std::collections::BTreeSet::new();
                for item in loaded.iter().filter_map(|message| match message {
                    session_message::Info::Skill(item) => Some(item),
                    _ => None,
                }) {
                    let Some(info) = catalog.iter().find(|info| info.id == item.skill) else {
                        continue;
                    };
                    let directory = info
                        .location
                        .as_lossless()
                        .as_str()
                        .and_then(|path| std::path::Path::new(path).parent());
                    if directory.is_none()
                        || directory
                            != item
                                .directory
                                .as_ref()
                                .and_then(|directory| directory.as_str())
                                .map(std::path::Path::new)
                    {
                        continue;
                    }
                    if crate::tools::policy::evaluate(&"skill".into(), &item.skill, &rules)
                        .effect
                        .0
                        .as_str()
                        != Some("allow")
                    {
                        continue;
                    }
                    let Some(automatic) = skill_origins.get(&item.id).copied() else {
                        continue;
                    };
                    if automatic {
                        if info.autoinvoke != Some(true)
                            || !skill::in_scope(info, &session, services.configuration.as_deref())
                        {
                            continue;
                        }
                        let Some(metadata) = resolver.activation_metadata(info).await else {
                            continue;
                        };
                        if !skill::valid_automatic(&metadata) {
                            continue;
                        }
                    }
                    let current = resolver.instructions(info).await.map_err(|_| {
                        error(
                            "skill.unavailable",
                            "Skill instructions could not be loaded",
                        )
                    })?;
                    if current == item.text {
                        allowed.insert(item.id.clone());
                        if automatic {
                            automatic_skill_ids.insert(item.id.as_lossless().clone());
                        }
                    }
                }
                loaded.retain(|message| {
                    !matches!(message, session_message::Info::Skill(item) if !allowed.contains(&item.id))
                });
            } else if history_had_skills {
                loaded.retain(|message| !matches!(message, session_message::Info::Skill(_)));
            }
            if local.0.standalone.is_some() {
                super::standalone::check_history(&loaded)?;
            }
            if prepared.model.route.id == ycoding_ai::openai_codex::ROUTE_ID
                && let Some(user) = loaded.iter().rev().find_map(|message| match message {
                    session_message::Info::User(user) => Some(user),
                    _ => None,
                })
            {
                prepared
                    .current_input_ids
                    .push(user.id.as_lossless().clone());
            }
            let inputs = loaded
                .iter()
                .filter_map(|message| {
                    let session_message::Info::User(user) = message else {
                        return None;
                    };
                    if user.time.consumed.is_some() {
                        return None;
                    }
                    Some(user.id.clone())
                })
                .collect::<Vec<_>>();
            let permissions = super::instruction_assembly::tool_permissions(agent, &ceiling);
            let materialized = Arc::new(services.tools.materialize_for_provider(
                &permissions,
                prepared.model.route.protocol.uses_mcp_tools(),
            ));
            if !matches!(
                prepared.model.route.id.as_str(),
                ycoding_ai::openai_codex::ROUTE_ID | ycoding_ai::openai_codex::WEBSOCKET_ROUTE_ID
            ) {
                prepared.http.headers.extend(
                    helper::session_headers(
                        &session.id,
                        &session.project_id,
                        session.parent_id.as_ref(),
                        account_identity.as_deref(),
                    )
                    .into_iter()
                    .filter(|(name, _)| {
                        matches!(name.as_str(), "x-ycoding-session" | "x-session-id")
                    }),
                );
            }
            let standalone_paths = local.0.standalone.as_ref().and_then(|_| {
                services.configuration.as_ref().map(|configuration| {
                    super::generate::SystemPromptPaths {
                        configuration: configuration.roots().config.clone(),
                        repository: None,
                    }
                })
            });
            // Claude Code subscription plan limits require the `claude_code`
            // system prompt preset with YCoding's agent role, instructions, and
            // downstream behavioral contract appended; overriding the entire
            // system prompt with a third-party coding-agent prompt triggers
            // Anthropic's extra-usage third-party gate.
            let is_claude_agent = prepared.model.route.id.as_str() == "claude-agent";
            prepared.system = if is_claude_agent {
                agent
                    .system
                    .as_ref()
                    .filter(|system| !system.is_empty())
                    .map(|system| {
                        crate::instructions::join(
                            &["# Agent role (from YCoding)".into(), system.clone()],
                            "\n",
                        )
                    })
                    .into_iter()
                    .chain(Some(assembly.initial).filter(|initial| !initial.is_empty()))
                    .map(Into::into)
                    .collect()
            } else {
                super::generate::system_with_paths(
                    agent,
                    &services.models.catalog(),
                    &selection,
                    &saved,
                    assembly.initial,
                    local
                        .0
                        .instructions
                        .as_ref()
                        .and_then(|context| context.system_prompt_paths.as_ref())
                        .or(standalone_paths.as_ref()),
                )
                .map_err(|failure| error("prompt.unavailable", &failure.to_string()))?
            };
            if agent::is_selectable(agent) {
                prepared.system.push(include_str!("composition.md").into());
            }
            let metadata_key = prepared
                .model
                .route
                .provider_metadata_key
                .clone()
                .unwrap_or_else(|| prepared.model.provider.0.to_utf8().unwrap_or_default());
            let direct_responses = prepared.model.provider.0.as_str() == Some("openai")
                && continuation::is_responses_route(&prepared.model.route.id);
            let efficiency = prompt_cache::Settings::read(services.configuration.as_deref());
            if direct_responses {
                prepared.provider_options = Some(with_openai(
                    ObjectEncoder::new()
                        .field("openai", &JsonObject::new())
                        .finish(),
                    &[("store", JsonValue::Bool(efficiency.responses_stored))],
                ));
            }
            if is_claude_agent {
                with_provider_field(
                    &mut prepared.provider_options,
                    "claudeAgent",
                    "systemPromptMode",
                    JsonValue::String("preset".into()),
                );
            }
            let account = account_identity.clone();
            let provider = prepared.model.provider.0.clone();
            let model = text(&selection.id);
            let replay_state = stateless(&prepared);
            let project_scope = ceiling
                .project
                .zip(local.0.instructions.as_ref())
                .filter(|(project, context)| {
                    local.0.standalone.is_none()
                        && !services
                            .analysis
                            .as_ref()
                            .is_some_and(|analysis| analysis.contains(&session.id))
                        && (session.parent_id.is_none()
                            || project.role == crate::coordination::Role::Supervisor)
                        && project_context::permitted(context, &session, agent)
                })
                .map(|(project, context)| (project, context.coordination.clone()));
            if project_reprepare.is_some() && project_scope.is_none() {
                let failure = project_context::changed();
                self.fail_restarted(local, &session.id, &mut restart, &failure)
                    .await;
                return Err(failure);
            }
            let project_session = session.clone();
            let project_agent = agent.clone();
            let project_expected = project_reprepare.clone();
            let assistants = super::provider_request::assistants(&loaded);
            let read = local
                .read_session(&session.id, move |store, id| {
                    let project = match project_scope {
                        Some((role, coordination)) => project_context::Package::load(
                            &coordination,
                            store,
                            id,
                            &project_session,
                            &project_agent,
                            role,
                            project_expected.as_ref(),
                        )?,
                        None => None,
                    };
                    let accounts = match &account {
                        Some(digest) => store.provider_accounts(id, digest, &assistants)?,
                        None => Default::default(),
                    };
                    let states = if replay_state {
                        store.provider_states(id, &provider, &model, &accounts)?
                    } else {
                        Default::default()
                    };
                    Ok((accounts, states, project))
                })
                .await;
            let (accounts, states, mut project) = match read {
                Ok(value) => value,
                Err(failure) => {
                    self.fail_restarted(local, &session.id, &mut restart, &failure)
                        .await;
                    return Err(failure);
                }
            };
            let replay = messages::Replay {
                model: selection.clone(),
                metadata_key: metadata_key.clone(),
                accounts,
                states,
                cache_shared_context: prompt_cache::shared_context_marker_support(
                    &prepared.model.provider.0,
                    &prepared.model.route.id,
                    prepared.model.id.as_str().unwrap_or_default(),
                    efficiency.openai_mode,
                    &prepared.model.route.endpoint.base_url,
                ),
            };
            let descriptions =
                if super::image_analyzer::is_multimodal(Some(&resolved.info.capabilities)) {
                    None
                } else if let Some(analyzer) = &services.image_analyzer {
                    let mut image_session = session.clone();
                    image_session.model = Some(selection.clone());
                    Box::pin(analyzer.descriptions_for_history(
                        &loaded,
                        &services.attachments,
                        &image_session,
                        Some(&resolved.info.capabilities),
                        &code_mode::Cancellation::default(),
                    ))
                    .await
                    .map_err(|_| error("image.analysis", "Image analysis cancelled"))?
                } else {
                    let collected = super::image_analyzer::collect(&loaded, &services.attachments);
                    let reason = if services
                        .configuration
                        .as_ref()
                        .and_then(|config| config.latest("image_analyzer"))
                        .is_none()
                    {
                        "image analyzer not configured"
                    } else {
                        "vision analyzer unavailable"
                    };
                    let descriptions = collected
                        .inputs
                        .iter()
                        .map(|input| {
                            (
                                input.file.digest.clone(),
                                super::image_analyzer::failure_block(&input.file, reason),
                            )
                        })
                        .collect::<BTreeMap<_, _>>();
                    let tools = collected
                        .tool_uris
                        .into_iter()
                        .filter_map(|(uri, digest)| {
                            descriptions
                                .get(&digest)
                                .map(|description| (uri, description.clone()))
                        })
                        .collect();
                    Some(super::image_analyzer::Descriptions {
                        attachments: descriptions,
                        tools,
                    })
                };
            let mut lowered = loaded
                .iter()
                .map(|message| {
                    messages::convert(
                        std::slice::from_ref(message),
                        &services.attachments,
                        &replay,
                        descriptions.as_ref(),
                    )
                })
                .collect::<Vec<_>>();
            prepared.messages = lowered.iter().flatten().cloned().collect();
            let mut recall_slots = BTreeMap::new();
            let mut new_recall = None;
            let mut unprocessed = None;
            let mut notice = None;
            let mut searched = std::collections::BTreeSet::new();
            if local.0.recall.is_some() {
                notice = loaded
                    .iter()
                    .rev()
                    .take_while(|message| {
                        !matches!(
                            message,
                            session_message::Info::User(_) | session_message::Info::Assistant(_)
                        )
                    })
                    .find_map(|message| match message {
                        session_message::Info::Synthetic(item)
                            if item.metadata.as_ref().is_none_or(|meta| {
                                meta.get(&"compactionCheckpoint".into()).is_none()
                            }) =>
                        {
                            Some(item.id.clone())
                        }
                        _ => None,
                    })
                    .filter(|id| {
                        !recall_selections.contains_key(id)
                            && sequences.get(id.as_lossless()).is_some_and(|sequence| {
                                covered.is_none_or(|covered| covered < *sequence)
                            })
                    });
                unprocessed = loaded
                    .iter()
                    .rev()
                    .find_map(|message| {
                        let session_message::Info::Assistant(assistant) = message else {
                            return None;
                        };
                        let tools = assistant
                            .content
                            .iter()
                            .filter_map(|part| match part {
                                session_message::AssistantContent::Tool(tool)
                                    if matches!(
                                        tool.state,
                                        session_message::ToolState::Completed(_)
                                            | session_message::ToolState::Error(_)
                                    ) =>
                                {
                                    Some(tool.as_ref())
                                }
                                _ => None,
                            })
                            .collect::<Vec<_>>();
                        (!tools.is_empty()).then_some((assistant.id.clone(), tools))
                    })
                    .filter(|(id, _)| {
                        !recall_selections.contains_key(id)
                            && sequences.get(id.as_lossless()).is_some_and(|sequence| {
                                covered.is_none_or(|covered| covered < *sequence)
                            })
                    })
                    .map(|(id, tools)| {
                        let agent = agent.id.to_utf8().unwrap_or_default();
                        let events = tools
                            .into_iter()
                            .filter_map(|tool| {
                                crate::resources::recall::event::Event::from_tool(
                                    &session.id,
                                    &agent,
                                    tool,
                                )
                            })
                            .collect::<Vec<_>>();
                        (id, events)
                    })
                    .filter(|(_, events)| !events.is_empty());
                let mut slots = Vec::new();
                let mut offset = 0;
                let offsets = loaded
                    .iter()
                    .zip(&lowered)
                    .filter_map(|(message, group)| {
                        offset += group.len();
                        Some((*sequences.get(&message_id(message)?)?, offset))
                    })
                    .collect::<Vec<_>>();
                let mut users = 0;
                for (message, consumed) in loaded.iter().rev().filter_map(|message| match message {
                    session_message::Info::User(user) => Some((&user.id, Some(user.time.consumed))),
                    session_message::Info::Assistant(assistant) => Some((&assistant.id, None)),
                    session_message::Info::Synthetic(item) => Some((&item.id, None)),
                    _ => None,
                }) {
                    users += usize::from(consumed.is_some());
                    let latest = consumed.is_some() && users == 1;
                    let Some(sequence) = sequences.get(message.as_lossless()) else {
                        continue;
                    };
                    let slot = recall_selections.remove(message);
                    if let Some(selection) = slot {
                        if covered.is_some_and(|covered| covered >= *sequence) {
                            continue;
                        }
                        searched.extend(selection.searched.clone());
                        if selection.is_empty() {
                            continue;
                        }
                        let index = offsets
                            [..offsets.partition_point(|(seq, _)| *seq <= selection.after)]
                            .last()
                            .map_or(0, |(_, offset)| *offset);
                        let id: ycoding_schema::LosslessString = format!(
                            "recall-slot:{}",
                            ycoding_schema::stringify_json(&ycoding_schema::DomainEncode::encode(
                                message
                            ))
                        )
                        .into();
                        recall_slots
                            .insert(id.clone(), (selection, latest.then(|| message.clone())));
                        slots.push((index.min(prepared.messages.len()), *sequence, id));
                    } else if latest && consumed == Some(None) {
                        new_recall = Some(message.clone());
                    }
                }
                slots.sort_by_key(|(index, sequence, _)| (*index, *sequence));
                for (index, _, id) in slots.into_iter().rev() {
                    let mut marker = llm::Message::context("");
                    marker.id = Some(id);
                    marker.volatile = true;
                    prepared.messages.insert(index, marker);
                }
            }
            if let Some(delay) = recovery_delay_ms.take() {
                let (wake_tx, wake_rx) = async_channel::bounded::<()>(1);
                let wake_sub = services
                    .events
                    .subscribe_durable_only(
                        crate::event_feed::Scope::Session(session.id.clone()),
                        None,
                        move || {
                            let _ = wake_tx.try_send(());
                        },
                    )
                    .ok();
                let mut steered = local
                    .read_session(&session.id, |store, id| {
                        Ok(store.pending_list(id)?.iter().any(|pending| {
                            pending
                                .delivery
                                .as_ref()
                                .and_then(|delivery| delivery.as_str())
                                == Some("steer")
                        }))
                    })
                    .await?;
                if !steered {
                    let mut cancellation = request.cancellation.clone();
                    let wake_fut = async {
                        loop {
                            if wake_rx.recv().await.is_err() {
                                futures_util::future::pending::<()>().await;
                            }
                            if local
                                .read_session(&session.id, |store, id| {
                                    Ok(store.pending_list(id)?.iter().any(|pending| {
                                        pending
                                            .delivery
                                            .as_ref()
                                            .and_then(|delivery| delivery.as_str())
                                            == Some("steer")
                                    }))
                                })
                                .await
                                .unwrap_or(false)
                            {
                                break;
                            }
                        }
                    };
                    futures_util::select! {
                        () = services.clock.sleep(delay).fuse() => {}
                        () = wake_fut.fuse() => {
                            steered = true;
                        }
                        reason = cancellation.cancelled().fuse() => {
                            return Err(Error::Interrupted(reason));
                        }
                    }
                }
                drop(wake_sub);
                if steered {
                    recovery = false;
                    recovery_attempts = 0;
                    recovery_problem = None;
                    recovery_delay_ms = None;
                    answer_correction = None;
                    answer_corrected = false;
                    drop(step_guard.take());
                    continue;
                }
            }
            let text_only = answer_correction
                .as_ref()
                .is_some_and(|correction| !correction.tools)
                || (recovery && recovery_attempts >= unfinished_ending::MAX_RECOVERY_ATTEMPTS)
                || agent
                    .steps
                    .as_ref()
                    .is_some_and(|maximum| step >= maximum.get() as u64);
            let omit_tools = text_only
                && recovery
                && recovery_problem == Some(unfinished_ending::Problem::ToolCallDuringRecovery);
            prepared.tools = if omit_tools {
                Vec::new()
            } else {
                materialized.definitions.clone()
            };
            if let Some(tools) = services
                .session_tools
                .as_ref()
                .filter(|_| !prepared.tools.is_empty())
            {
                let context = Context {
                    session_id: session.id.clone(),
                    agent: agent.id.clone(),
                    source: ycoding_schema::tool_invocation::Source::Assistant(
                        ycoding_schema::tool_invocation::AssistantSource {
                            message_id: match inputs.last() {
                                Some(message) => message.clone(),
                                None => {
                                    session_message::Id::from_event(&projector::random_event_id()?)
                                }
                            },
                            call_id: "session.tools".into(),
                        },
                    ),
                    invocation_id: "session.tools".into(),
                    current: None,
                    invocation_settled: None,
                    history: Default::default(),
                    attribution: Attribution::Unset,
                    progress: None,
                    cancellation: Default::default(),
                };
                tools.decorate(&context, &mut prepared.tools).map_err(|_| {
                    error("session.tools", "Session tool definitions are unavailable")
                })?;
            }
            if text_only {
                prepared.tool_choice = Some(llm::ToolChoice::None);
            }
            let mut hook_origins = Vec::new();
            if !services.extensions.is_empty() {
                let context = Context {
                    session_id: session.id.clone(),
                    agent: agent.id.clone(),
                    source: ycoding_schema::tool_invocation::Source::Assistant(
                        ycoding_schema::tool_invocation::AssistantSource {
                            message_id: match inputs.last() {
                                Some(message) => message.clone(),
                                None => {
                                    session_message::Id::from_event(&projector::random_event_id()?)
                                }
                            },
                            call_id: "session.context".into(),
                        },
                    ),
                    invocation_id: "session.context".into(),
                    current: None,
                    invocation_settled: None,
                    history: Default::default(),
                    attribution: Attribution::Unset,
                    progress: None,
                    cancellation: code_mode::Cancellation::default(),
                };
                (prepared, hook_origins) = crate::extension::context::prepare_ordered(
                    &prepared,
                    &selection,
                    Some(&prepared.model.route.id),
                    &context,
                    &services
                        .extensions
                        .iter()
                        .map(Arc::as_ref)
                        .collect::<Vec<_>>(),
                )
                .await
                .map_err(|error_| error("extension.context", &error_.to_string()))?;
            }
            prompt_cache::canonical_tools(&mut prepared.tools);
            if let Some(analysis) = &services.analysis {
                analysis.restrict(&session.id, &mut prepared)?;
            }
            if text_only {
                if omit_tools {
                    prepared.tools.clear();
                }
                prepared.tool_choice = Some(llm::ToolChoice::None);
            }
            if !recovery
                && !text_only
                && local.0.standalone.is_none()
                && !services
                    .analysis
                    .as_ref()
                    .is_some_and(|analysis| analysis.contains(&session.id))
                && let Some(after) = after
                && !notes.instructions.contains_key(&after)
                && let Some(instruction) =
                    match failure::instruction(&loaded, &session.id, local.decisions()).await {
                        Some(instruction) => Some(instruction.to_owned()),
                        None => {
                            planning::instruction(
                                &loaded,
                                &session.id,
                                local.decisions(),
                                descriptions
                                    .as_ref()
                                    .map(|descriptions| &descriptions.attachments),
                            )
                            .await
                        }
                    }
            {
                notes.instructions.insert(after, instruction);
                notes.changed = true;
            }
            let correction = recovery.then(|| match &answer_correction {
                Some(correction) => correction.text.as_ref(),
                None => {
                    unfinished_ending::recovery_instruction(recovery_attempts, recovery_problem)
                }
            });
            let mut additions = if analysis {
                Vec::new()
            } else {
                notes.additions(after.unwrap_or(0), hook_origins, &mut prepared, correction)
            };
            let reserved_output =
                services
                    .compaction
                    .output_reserve_tokens(prepared.generation.max_tokens.filter(|_| {
                        !cache_diagnostics::subscription_context(&prepared.model.route.id)
                    }));
            let limited_output = prepared.generation.max_tokens.is_none();
            prepared.generation.max_tokens = prepared
                .generation
                .max_tokens
                .or(prepared.model.unset_output_tokens());
            let context_window =
                context_pressure::effective_input_window(&resolved.info, reserved_output);
            let input_limit =
                context_pressure::hard_input_cap_tokens(&context_pressure::capabilities(
                    &resolved.info,
                    services.compaction.context_safety_margin_tokens,
                    reserved_output,
                ));
            if let Some(package) = &mut project {
                let reserve = additions
                    .iter()
                    .map(|(_, message)| super::recall::message_tokens(message) as i64)
                    .sum();
                additions.extend(package.additions(
                    &prepared,
                    after.unwrap_or(0),
                    covered,
                    &sequences,
                    input_limit.saturating_sub(reserve),
                ));
            }
            if !analysis {
                additions.extend(notes.recoveries(&prepared));
                guidance::insert(&mut prepared, additions, &sequences, |id| {
                    recall_slots.get(id).map(|(selection, _)| selection.after)
                });
            }
            let mut local_skills = std::collections::BTreeSet::new();
            if session.parent_id.is_some() && (!recall_slots.is_empty() || new_recall.is_some()) {
                let visible = prepared
                    .messages
                    .iter()
                    .filter_map(|message| message.id.as_ref())
                    .collect::<std::collections::BTreeSet<_>>();
                let results = prepared
                    .messages
                    .iter()
                    .flat_map(|message| &message.content)
                    .filter_map(|part| match part {
                        llm::Part::ToolResult(result) => Some(&result.id),
                        _ => None,
                    })
                    .collect();
                local_skills.extend(loaded.iter().filter_map(|message| match message {
                    session_message::Info::Skill(item)
                        if visible.contains(item.id.as_lossless()) =>
                    {
                        Some(item.skill.clone())
                    }
                    _ => None,
                }));
                local_skills.extend(super::skill_status::delivered_tools(&loaded, &results));
            }
            let replay_opportunity = !recall_slots.is_empty();
            let memory_present = prepared
                .tools
                .iter()
                .any(|tool| tool.name.as_str() == Some("memory"));
            let memory_tool = memory_present && prepared.tool_choice != Some(llm::ToolChoice::None);
            let lessons = local
                .0
                .harness
                .get()
                .and_then(|hooks| hooks.lessons.clone());
            if memory_tool
                && !analysis
                && !recovery
                && promoted_input_ids.len() == 1
                && let Some(user) = loaded.iter().rev().find_map(|item| match item {
                    session_message::Info::User(user)
                        if user.id.as_lossless() == &promoted_input_ids[0] =>
                    {
                        Some(user)
                    }
                    _ => None,
                })
            {
                Box::pin(success::admit(self, &session, &agent.id, &selection, user)).await;
            }
            let replay_lessons = recall_slots
                .values()
                .any(|(selection, _)| selection.has_lessons());
            let inspection = new_recall
                .as_ref()
                .filter(|_| analysis)
                .and_then(|input| services.analysis.as_ref()?.inspected(input))
                .filter(|input| input.session == session.id);
            let lesson_source = match (&local.0.recall, &lessons) {
                (Some(recall), Some(lessons)) if analysis => match inspection.as_ref() {
                    Some(read) => {
                        super::recall::lessons::Source::inspected(
                            recall,
                            services,
                            &session,
                            read.clone(),
                            lessons.clone(),
                        )
                        .await
                    }
                    None => None,
                },
                (Some(recall), Some(lessons))
                    if (memory_present && replay_lessons)
                        || (memory_tool && unprocessed.is_some()) =>
                {
                    super::recall::lessons::Source::open(
                        recall,
                        &services.store,
                        services.configuration.as_ref(),
                        &session,
                        &agent.id,
                        lessons.clone(),
                    )
                    .await
                }
                _ => None,
            };
            let mut plan = ContextPlan::new(lesson_source);
            let mut shown_lessons = std::collections::BTreeSet::new();
            let mut replayed_blocks = BTreeMap::new();
            if let Some(recall) = &local.0.recall
                && !recall_slots.is_empty()
            {
                let delegation = super::recall::Delegation {
                    store: &services.store,
                    child: &session,
                    agent: &agent.id,
                    resolver: services.skill_resolver.as_deref(),
                    local_skills: &local_skills,
                    configuration: services.configuration.as_deref(),
                    input_limit,
                    automatic_budget: 0,
                    memory_budget: 0,
                };
                let mut restorations = BTreeMap::new();
                for (index, message) in prepared.messages.iter().enumerate() {
                    if let Some((selection, latest)) =
                        message.id.as_ref().and_then(|id| recall_slots.remove(id))
                    {
                        restorations.insert(
                            index,
                            (
                                selection.resolve(recall, &delegation, memory_present).await,
                                latest,
                            ),
                        );
                    }
                }
                for (index, message) in std::mem::take(&mut prepared.messages)
                    .into_iter()
                    .enumerate()
                {
                    let Some((selection, latest)) = restorations.remove(&index) else {
                        prepared.messages.push(message);
                        continue;
                    };
                    let restored = if plan.source().is_some() {
                        selection
                            .restore_scoped(recall, &delegation, plan.source(), &mut shown_lessons)
                            .await
                    } else {
                        selection.restore(recall, &delegation).await
                    };
                    plan.dropped(restored.dropped);
                    if restored.invalidated
                        && let Some(prompt) = latest
                    {
                        new_recall = Some(prompt);
                        continue;
                    }
                    for mut block in restored.blocks {
                        plan.replay(&mut block);
                        replayed_blocks.insert(prepared.messages.len(), block.memories);
                        prepared.messages.push(block.message);
                    }
                }
            }
            let last_assistant = prepared
                .messages
                .iter()
                .rposition(|message| message.role == llm::Role::Assistant);
            for (index, message) in prepared.messages.iter_mut().enumerate() {
                if message.context_slot.is_some() {
                    continue;
                }
                let kind = if message
                    .id
                    .as_ref()
                    .is_some_and(|id| automatic_skill_ids.contains(id))
                {
                    ContextKind::Skill
                } else if message.context_only {
                    ContextKind::Other
                } else {
                    continue;
                };
                plan.message(
                    message,
                    kind,
                    last_assistant.is_some_and(|last| index < last),
                );
            }
            let (automatic_budget, omitted, recall_context) = super::recall::fit_context(
                &mut prepared,
                &automatic_skill_ids,
                &mut replayed_blocks,
                input_limit,
                &mut plan,
            );
            let replayed = plan.replayed();
            let mut reserved = plan.reserved_context();
            let replayed_memories = replayed_blocks.into_values().flatten().collect::<Vec<_>>();
            if !omitted.is_empty() {
                let keep = |message: &session_message::Info| !matches!(message, session_message::Info::Skill(item) if omitted.contains(item.id.as_lossless()));
                let mut entries = loaded.iter();
                lowered
                    .retain(|_| keep(entries.next().expect("one lowered group per history entry")));
                loaded.retain(keep);
            }
            let mut automatic_budget = recall_context.memory_budget(
                &prepared,
                input_limit.saturating_sub(reserved),
                automatic_budget,
            );
            let mut event_memories = Vec::new();
            if !replayed_memories.is_empty()
                && let Some(recall) = &local.0.recall
                && let Some(reply) = loaded.iter().rev().find_map(|message| match message {
                    session_message::Info::Assistant(assistant) => Some(assistant),
                    _ => None,
                })
            {
                let text = reply
                    .content
                    .iter()
                    .filter_map(|part| match part {
                        session_message::AssistantContent::Text(text) => text.text.to_utf8().ok(),
                        session_message::AssistantContent::Tool(tool) => match &tool.state {
                            session_message::ToolState::Completed(state) => {
                                Some(ycoding_schema::stringify_json(&JsonValue::Object(
                                    state.input.clone(),
                                )))
                            }
                            _ => None,
                        },
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let ids = replayed_memories.iter().map(|(id, _)| id.clone()).collect();
                recall.note_use(ids, text).await;
            }
            if analysis {
                notice = None;
                unprocessed = new_recall.take().and_then(|input| {
                    let paths = inspection?.paths;
                    let event = crate::resources::recall::event::Event {
                        session: session.id.clone(),
                        agent: super::analysis::AGENT.into(),
                        call: input.as_lossless().as_str()?.to_owned(),
                        tool: "read".into(),
                        kind: crate::resources::recall::event::Kind::FileRead,
                        paths,
                        failure: None,
                    };
                    Some((input, vec![event]))
                });
                shown_lessons.clear();
            }
            let mut event_record = None;
            let mut event_tokens = 0;
            let mut recalled_events = false;
            if let (Some(recall), Some((assistant, events)), Some(after)) =
                (&local.0.recall, unprocessed, after)
            {
                let started = std::time::Instant::now();
                let event_budget = automatic_budget.min(super::recall::MEMORY_TOKEN_LIMIT);
                let mut appended = recall
                    .append_scoped(
                        &session.id,
                        &agent.id,
                        &mut prepared,
                        super::recall::Step {
                            events: &events,
                            budget: event_budget,
                            delivered: replayed_memories.clone(),
                            lessons: lessons.as_deref(),
                            shown: plan.seen(),
                        },
                        plan.source(),
                    )
                    .await;
                recalled_events = appended.injected;
                plan.appended(&mut prepared, &mut appended, ContextKind::Memory);
                reserved = plan.reserved_context();
                let opportunity = appended.opportunity;
                event_tokens = appended.context_tokens;
                automatic_budget = automatic_budget.saturating_sub(appended.context_tokens);
                let items = std::mem::take(&mut appended.items);
                event_memories.extend(
                    items
                        .iter()
                        .filter(|item| {
                            item.stage == recall_schema::Stage::Injected
                                && !item
                                    .source
                                    .id
                                    .as_str()
                                    .is_some_and(|id| id.starts_with("harness:"))
                        })
                        .map(|item| {
                            (
                                item.id.to_utf8().unwrap_or_default(),
                                item.source.revision.to_utf8().unwrap_or_default(),
                            )
                        }),
                );
                let now = services.clock.now();
                let mut recordings = Vec::new();
                if !items.is_empty() || analysis {
                    let (kind, subject) = match events.iter().find(|event| event.failure.is_some())
                    {
                        Some(event) => (recall_schema::CueKind::ToolError, event.tool.clone()),
                        None => (
                            recall_schema::CueKind::Path,
                            events
                                .iter()
                                .flat_map(|event| &event.paths)
                                .next()
                                .cloned()
                                .unwrap_or_default(),
                        ),
                    };
                    let identity = format!(
                        "event:{}",
                        assistant.as_lossless().as_str().unwrap_or_default()
                    );
                    let cue = if recalled_events {
                        Some(
                            super::activation::detect(
                                &services.store,
                                super::activation::Cue {
                                    session: &session.id,
                                    kind,
                                    subject: Some(&subject),
                                    message: Some(&assistant),
                                    identity: &identity,
                                },
                                now,
                            )
                            .await?,
                        )
                    } else {
                        None
                    };
                    recordings.push(super::activation::recorded(
                        super::activation::Recording {
                            session: &session.id,
                            identity: &identity,
                            trigger: recall_schema::Trigger::Cue,
                            cue: cue.as_deref(),
                            items,
                            elapsed_ms: started.elapsed().as_millis() as i64,
                            budget: Some(event_budget),
                            abstention: (analysis && lessons.is_none())
                                .then_some(recall_schema::Abstention::Offline),
                        },
                        now,
                    )?);
                }
                let selection =
                    super::recall::replay::Selection::capture(&session, after, &mut [appended]);
                event_record = Some((assistant, selection, recordings, now, opportunity));
            }
            let mut notice_record = None;
            let mut recalled_notice = false;
            if let (Some(recall), Some(notice), None, Some(after)) =
                (&local.0.recall, notice, &new_recall, after)
            {
                let started = std::time::Instant::now();
                let user = local
                    .read_session(&session.id, |store, id| {
                        Ok(super::history::latest_user(&store.client.snapshot()?, id)?)
                    })
                    .await?;
                let text = user.and_then(|user| {
                    super::shared_context::task_text(&user.text, user.metadata.as_ref())
                        .to_utf8()
                        .ok()
                });
                if let Some(text) = text {
                    let mut delivered = replayed_memories.clone();
                    delivered.extend(event_memories.iter().cloned());
                    let mut appended = recall
                        .append_again(
                            &session.id,
                            &agent.id,
                            &mut prepared,
                            super::recall::Again {
                                history: &loaded,
                                text,
                                window: super::recall::Window {
                                    input_limit: input_limit.saturating_sub(reserved),
                                    automatic_budget,
                                },
                                delivered: &delivered,
                                searched: &searched,
                            },
                        )
                        .await;
                    recalled_notice = appended.injected;
                    plan.appended(&mut prepared, &mut appended, ContextKind::Notice);
                    let opportunity = appended.opportunity;
                    let mut items = std::mem::take(&mut appended.items);
                    items
                        .retain(|item| item.rejection != Some(recall_schema::Rejection::Duplicate));
                    let now = services.clock.now();
                    let mut recordings = Vec::new();
                    if !items.is_empty() || appended.abstention.is_some() {
                        let identity = format!(
                            "notice:{}",
                            notice.as_lossless().as_str().unwrap_or_default()
                        );
                        let cue = if recalled_notice {
                            Some(
                                super::activation::detect(
                                    &services.store,
                                    super::activation::Cue {
                                        session: &session.id,
                                        kind: recall_schema::CueKind::Lifecycle,
                                        subject: Some("run without a new message"),
                                        message: None,
                                        identity: &identity,
                                    },
                                    now,
                                )
                                .await?,
                            )
                        } else {
                            None
                        };
                        recordings.push(super::activation::recorded(
                            super::activation::Recording {
                                session: &session.id,
                                identity: &identity,
                                trigger: recall_schema::Trigger::Prompt,
                                cue: cue.as_deref(),
                                items,
                                elapsed_ms: started.elapsed().as_millis() as i64,
                                budget: Some(appended.budget.unwrap_or(automatic_budget)),
                                abstention: appended.abstention,
                            },
                            now,
                        )?);
                    }
                    if appended.searched.is_some() {
                        let selection = super::recall::replay::Selection::capture(
                            &session,
                            after,
                            &mut [appended],
                        );
                        notice_record = Some((notice, selection, recordings, now, opportunity));
                    }
                }
            }
            let mut recall_record = None;
            let newly_recalled = match (&local.0.recall, new_recall, after) {
                (Some(recall), Some(user), Some(after)) => {
                    let started = std::time::Instant::now();
                    let mut automatic_remaining = automatic_budget;
                    let mut delivered = replayed_memories.clone();
                    delivered.append(&mut event_memories);
                    let mut delegated = if session.parent_id.is_some()
                        && !loaded.iter().any(|message| {
                            matches!(
                                message,
                                session_message::Info::Assistant(assistant)
                                    if assistant.time.completed.is_some()
                            )
                        }) {
                        let mut delegated = recall
                            .restore_delegation(
                                &mut prepared,
                                super::recall::Delegation {
                                    store: &services.store,
                                    child: &session,
                                    agent: &agent.id,
                                    resolver: services.skill_resolver.as_deref(),
                                    local_skills: &local_skills,
                                    configuration: services.configuration.as_deref(),
                                    input_limit: input_limit.saturating_sub(reserved),
                                    automatic_budget: super::recall::AUTOMATIC_TOKEN_LIMIT
                                        .saturating_sub(
                                            recall_context.automatic_skill
                                                + recall_context.replay
                                                + event_tokens,
                                        ),
                                    memory_budget: automatic_remaining
                                        .min(super::recall::MEMORY_TOKEN_LIMIT),
                                },
                            )
                            .await?;
                        plan.appended(&mut prepared, &mut delegated, ContextKind::Delegation);
                        if delegated.injected {
                            delivered.extend(
                                delegated
                                    .items
                                    .iter()
                                    .filter(|item| {
                                        item.kind == recall_schema::Kind::Memory
                                            && item.stage == recall_schema::Stage::Restored
                                    })
                                    .map(|item| {
                                        (
                                            item.id.to_utf8().unwrap_or_default(),
                                            item.source.revision.to_utf8().unwrap_or_default(),
                                        )
                                    }),
                            );
                        }
                        automatic_remaining =
                            automatic_remaining.saturating_sub(delegated.context_tokens);
                        delegated
                    } else {
                        super::recall::Appended::none()
                    };
                    let mut appended = recall
                        .append(
                            &session.id,
                            &agent.id,
                            &loaded,
                            &mut prepared,
                            super::recall::Window {
                                input_limit: input_limit.saturating_sub(reserved),
                                automatic_budget: automatic_remaining,
                            },
                            &delivered,
                        )
                        .await;
                    plan.appended(&mut prepared, &mut appended, ContextKind::Memory);
                    let opportunity = appended.opportunity;
                    for item in &mut appended.items {
                        if item.rejection == Some(recall_schema::Rejection::Duplicate)
                            && replayed_memories.iter().any(|(id, revision)| {
                                item.id.as_str() == Some(id.as_str())
                                    && item.source.revision.as_str() == Some(revision.as_str())
                            })
                        {
                            item.stage = recall_schema::Stage::Restored;
                            item.rejection = None;
                        }
                    }
                    let now = services.clock.now();
                    let mut recordings = Vec::new();
                    for (identity, trigger, items, abstention) in [
                        (
                            "delegation".to_owned(),
                            recall_schema::Trigger::Delegation,
                            std::mem::take(&mut delegated.items),
                            None,
                        ),
                        (
                            format!("memory:{}", user.as_lossless().as_str().unwrap_or_default()),
                            recall_schema::Trigger::Prompt,
                            std::mem::take(&mut appended.items),
                            appended.abstention,
                        ),
                    ] {
                        if items.is_empty() && abstention.is_none() {
                            continue;
                        }
                        recordings.push(super::activation::recorded(
                            super::activation::Recording {
                                session: &session.id,
                                identity: &identity,
                                trigger,
                                cue: None,
                                items,
                                elapsed_ms: started.elapsed().as_millis() as i64,
                                budget: if trigger == recall_schema::Trigger::Delegation {
                                    delegated.budget.or(Some(automatic_budget))
                                } else {
                                    appended.budget.or(Some(automatic_remaining))
                                },
                                abstention,
                            },
                            now,
                        )?);
                    }
                    let recalled = delegated.injected || appended.injected;
                    let selection = super::recall::replay::Selection::capture(
                        &session,
                        after,
                        &mut [delegated, appended],
                    );
                    recall_record = Some((user, selection, recordings, now, opportunity));
                    recalled
                }
                _ => false,
            };
            let recalled = newly_recalled || replayed || recalled_events || recalled_notice;
            let input_cap =
                context_pressure::hard_input_cap_tokens(&context_pressure::Capabilities {
                    context_window_tokens: context_window,
                    max_output_tokens: prepared
                        .generation
                        .max_tokens
                        .map_or(resolved.info.limit.output.get(), |tokens| tokens as i64),
                    context_safety_margin_tokens: services.compaction.context_safety_margin_tokens,
                });
            if uses_antigravity_cli {
                prepared.history_anchor_id = loaded
                    .iter()
                    .find(|message| super::model_history::is_checkpoint(message))
                    .map(|message| message.id().as_lossless().clone())
                    .or_else(|| {
                        loaded.iter().find_map(|message| match message {
                            session_message::Info::User(user)
                                if messages::meaningful(&user.text) =>
                            {
                                Some(user.id.as_lossless().clone())
                            }
                            _ => None,
                        })
                    });
            }
            let measured;
            {
                let downstream = match &active_acp {
                    Some(run) => {
                        let current = if promoted_input_ids.is_empty() {
                            &current_input_ids
                        } else {
                            &promoted_input_ids
                        };
                        let current = if provider_context.is_some() {
                            resolve_provider_current_input_ids(
                                current,
                                &inputs,
                                &loaded,
                                &prepared.messages,
                            )
                        } else {
                            prepared.current_input_ids.clone()
                        };
                        run.lock().await.downstream(&prepared, &current).await
                    }
                    None => None,
                };
                let gate = Box::pin(local.ensure_within_limit(compaction::GateInput {
                    agent: &agent.id,
                    session: &session,
                    selection: &selection,
                    context_window,
                    request: &prepared,
                    reserved_context: reserved,
                    history: &loaded,
                    output_limit: resolved.info.limit.output.get(),
                    force: overflow == Some(Overflow::Pending),
                    fallback: route.current.is_some(),
                    downstream,
                    guard: step_guard.as_ref(),
                }))
                .await;
                let gate = match gate {
                    Ok(gate) => gate,
                    Err(error) => {
                        plan.unsent(LessonTransport::Rejected).await;
                        return Err(error);
                    }
                };
                measured = match gate {
                    compaction::Gate::Proceed(measured) => {
                        if limited_output && let Ok((limit, _)) = measured.output_limit(&prepared) {
                            prepared.generation.max_tokens = limit;
                        }
                        measured
                    }
                    compaction::Gate::Restart if compaction_restarts < MAX_COMPACTION_RESTARTS => {
                        plan.unsent(LessonTransport::Superseded).await;
                        compaction_restarts += 1;
                        reloading_compaction = true;
                        if overflow == Some(Overflow::Pending) {
                            overflow = Some(Overflow::Used);
                        }
                        force = true;
                        continue;
                    }
                    compaction::Gate::Restart | compaction::Gate::Exceeded(_) => {
                        plan.unsent(LessonTransport::Rejected).await;
                        let failure = match gate {
                            compaction::Gate::Exceeded(failure) => failure,
                            _ => error(
                                "context.limit",
                                "Session context exceeds the model input limit after repeated compaction restarts",
                            ),
                        };
                        self.over_limit(
                            local,
                            OverLimit {
                                session: &session.id,
                                agent: &agent.id,
                                primary: &primary,
                                selection: &selection,
                                next: next.as_ref(),
                                failure,
                            },
                            &mut route,
                            &mut restart,
                        )
                        .await?;
                        force = true;
                        continue;
                    }
                };
            }
            if overflow == Some(Overflow::Pending) {
                overflow = Some(Overflow::Used);
            }
            if let Some(package) = &project {
                match package.fence().check(local, &session.id).await? {
                    project_context::Check::Current => {}
                    project_context::Check::Refresh => {
                        plan.unsent(LessonTransport::Superseded).await;
                        if project_reprepares < MAX_PROJECT_REPREPARES {
                            project_reprepares += 1;
                            project_reprepare = Some(package.fence().clone());
                            force = true;
                            continue;
                        }
                        let failure = project_context::changed();
                        self.fail_restarted(local, &session.id, &mut restart, &failure)
                            .await;
                        return Err(failure);
                    }
                    project_context::Check::Rejected => {
                        plan.unsent(LessonTransport::Rejected).await;
                        let failure = project_context::changed();
                        self.fail_restarted(local, &session.id, &mut restart, &failure)
                            .await;
                        return Err(failure);
                    }
                }
            }
            let project = match project {
                Some(package) => {
                    package
                        .record(&services.store, &session.id, services.clock.now())
                        .await?
                }
                None => None,
            };
            guidance::write(&services.store, &session.id, &notes, services.clock.now()).await?;
            for (user, selection, recordings, now, opportunity) in event_record
                .into_iter()
                .chain(notice_record)
                .chain(recall_record)
            {
                super::activation::record_recall_selection(
                    &services.store,
                    session.id.clone(),
                    user,
                    selection,
                    recordings,
                    now,
                )
                .await?;
                if let Some(opportunity) = opportunity {
                    opportunity.record();
                }
            }
            if !skill_traces.is_empty() {
                let visible: BTreeMap<_, _> = prepared
                    .messages
                    .iter()
                    .filter_map(|message| Some((message.id.as_ref()?, message)))
                    .collect();
                for (identity, cue, mut trace) in skill_traces.drain(..) {
                    trace.resolve_delivery(&visible, &automatic_skill_ids, &omitted);
                    super::activation::publish(
                        &services.store,
                        &session.id,
                        &identity,
                        cue.as_deref(),
                        trace,
                        services.clock.now(),
                    )
                    .await?;
                }
            }
            let begin = provider_request::Begin {
                session: session.id.clone(),
                model: selection.clone(),
                route_id: prepared.model.route.id.clone(),
                connection_identity_digest: account_identity.clone(),
                prompt_cache_key: prompt_cache::namespace(&prompt_cache::Namespace {
                    scope: None,
                    project_id: text(&session.project_id),
                    directory: text(&session.location.directory),
                    workspace_id: session.location.workspace_id.as_ref().map(text),
                    provider_id: text(&selection.provider_id),
                    model_id: text(&selection.id),
                    account_identity_digest: account_identity.as_deref(),
                }),
                system_digest: prompt_cache::system_digest(&prepared.system),
                tool_digest: prompt_cache::tool_digest(&prepared.tools),
            };
            let project_id = text(&session.project_id);
            let provider_id = text(&selection.provider_id);
            let session_text = session.id.as_lossless().clone();
            let mut cache = prompt_cache::provider_options(&prompt_cache::OptionsInput {
                route_id: &prepared.model.route.id,
                api_model_id: prepared.model.id.as_str().unwrap_or_default(),
                session_id: &session_text,
                project_id: &project_id,
                provider_id: &provider_id,
                baseline_key: &begin.prompt_cache_key,
                endpoint_base_url: Some(&prepared.model.route.endpoint.base_url),
                interactive: session.parent_id.is_none(),
                settings: &efficiency,
            });
            let mut openai_options = vec![];
            if direct_responses {
                openai_options.push(("store", JsonValue::Bool(efficiency.responses_stored)));
            }
            prepared.provider_options =
                Some(with_openai(cache.provider_options.clone(), &openai_options));
            if let Some(policy) = cache.cache.clone() {
                prepared.cache = policy;
            }
            let authority = if direct_responses {
                let authority = services.store.continuation_authority(&session.id).await?;
                (authority.generation, authority.context_revision)
            } else {
                (0, 0)
            };
            let owner = session.id.clone();
            let effort_selection = selection.clone();
            let effort_account = account_identity.clone();
            let effort_cache_key = begin.prompt_cache_key.clone();
            let effort_saved = saved.clone();
            let effort_connection = connection.clone();
            let persistent_inserted = super::persistent::Mode::of(&resolved.info)
                .map(|mode| {
                    super::persistent::apply(
                        &mut prepared,
                        &mode,
                        super::persistent::selected(&selection),
                        &loaded,
                    )
                })
                .unwrap_or_default();
            let (mut prepared, effort_updates) = local
                .off_reactor(move |local| {
                    let updates = super::effort::prepare(
                        &local.0.services.store.client.snapshot()?,
                        &owner,
                        &effort_selection,
                        effort_account.as_deref(),
                        &effort_cache_key,
                        &mut prepared,
                        |historical| {
                            let resolved = model::resolve_catalog(
                                &local.0.services.models.catalog(),
                                historical,
                                &effort_saved,
                                effort_connection.as_ref(),
                            )
                            .ok()?;
                            model::from_catalog_model(&resolved.info, None).ok()
                        },
                    )?;
                    Ok((prepared, updates))
                })
                .await?;
            // Keep the reconstructed effort baseline when family keys or continuation options are added.
            cache.provider_options = prepared.provider_options.clone().unwrap_or(JsonValue::Null);
            let eligible = direct_responses
                && !recalled
                && project.is_none()
                && !history_had_skills
                && route.current.is_none()
                && account_identity.is_some()
                && efficiency.responses_stored
                && efficiency.responses_continuation
                && !stateless(&prepared)
                && !recovery
                && !services
                    .analysis
                    .as_ref()
                    .is_some_and(|analysis| analysis.contains(&session.id));
            let fingerprint = continuation::Fingerprint {
                session: session_text.clone(),
                context_revision: authority.1,
                continuation_generation: authority.0,
                provider: prepared.model.provider.0.to_utf8().unwrap_or_default(),
                route_id: prepared.model.route.id.clone(),
                model_id: text(&selection.id).to_utf8().unwrap_or_default(),
                variant: selection
                    .variant
                    .as_ref()
                    .map(|variant| text(variant).to_utf8().unwrap_or_default()),
                connection_identity_digest: connection_identity_digest(
                    &resolved.info,
                    &selection,
                    &prepared.model.route.id,
                    &prepared.model.route.endpoint.base_url,
                    account_identity.as_deref(),
                    connection.as_ref(),
                ),
                represented_through_message_id: loaded.last().and_then(message_id),
                represented_message_count: loaded.len() as i64,
                prompt_cache_key: begin.prompt_cache_key.clone(),
                instructions_digest: continuation::instructions_digest(
                    &prepared.system,
                    &prepared
                        .messages
                        .iter()
                        .filter(|message| message.role == llm::Role::System)
                        .collect::<Vec<_>>(),
                ),
                tools_digest: begin.tool_digest.clone(),
                options_digest: continuation::options_digest(&prepared),
                volatile_context_digest: if eligible {
                    continuation::volatile_digest(&prepared.messages)
                } else {
                    String::new()
                },
            };
            if efficiency.family_experiment
                && replay.cache_shared_context
                && let Some(shared) = loaded
                    .iter()
                    .find_map(|message| match message {
                        session_message::Info::User(user) => Some(super::shared_context::split(
                            &user.text,
                            user.metadata.as_ref(),
                        )),
                        _ => None,
                    })
                    .flatten()
                && let Some(account) = account_identity.as_deref()
                && let Some(root) = services.store.root_id_of(session.id.as_lossless())?
                && let Some(key) =
                    prompt_cache::family_experiment_key(&prompt_cache::FamilyExperiment {
                        root_session_id: &root,
                        baseline_key: &begin.prompt_cache_key,
                        account_identity_digest: account,
                        api_model_id: prepared.model.id.as_str().unwrap_or_default(),
                        variant: selection.variant.as_ref().map(text).as_ref(),
                        route_id: &prepared.model.route.id,
                        connection_identity_digest: &fingerprint.connection_identity_digest,
                        semantic_options_digest: &fingerprint.options_digest,
                        snapshot_digest: &shared.digest,
                    })
            {
                cache.wire_key = key.clone();
                cache.provider_options = with_openai(
                    cache.provider_options,
                    &[("promptCacheKey", JsonValue::String(key.into()))],
                );
                prepared.provider_options =
                    Some(with_openai(cache.provider_options.clone(), &openai_options));
            }
            let mut start = 0;
            let state = if eligible {
                services.store.select_continuation_at(
                    &fingerprint,
                    &loaded.iter().filter_map(message_id).collect::<Vec<_>>(),
                    |count| {
                        let session_message::Info::Assistant(assistant) = loaded.get(count)? else {
                            return None;
                        };
                        let lower = lowered.iter().take(count).map(Vec::len).sum::<usize>();
                        let minimum =
                            effort_updates.input_start(persistent_inserted.input_start(lower));
                        let index = prepared
                            .messages
                            .iter()
                            .enumerate()
                            .skip(minimum)
                            .find_map(|(index, message)| {
                                (message.role == llm::Role::Assistant
                                    && message.id.as_ref() == Some(assistant.id.as_lossless()))
                                .then_some(index)
                            })?;
                        start = index + 1;
                        Some(continuation::volatile_digest(&prepared.messages[..index]))
                    },
                )?
            } else {
                None
            };
            if let Some(state) = &state {
                openai_options.push((
                    "previousResponseId",
                    JsonValue::String(state.response_id.clone()),
                ));
                openai_options.push(("continuationInputStart", JsonValue::Number(start as f64)));
                prepared.provider_options =
                    Some(with_openai(cache.provider_options, &openai_options));
            }
            if matches!(
                prepared.model.route.id.as_str(),
                "openai-codex-websocket-responses" | "openai-responses-websocket"
            ) {
                let ws_meta = ObjectEncoder::new()
                    .field("sessionKey", cache.wire_key.as_str())
                    .field(
                        "fingerprint",
                        fingerprint.connection_identity_digest.as_str(),
                    )
                    .field("messageBoundary", &(prepared.messages.len() as f64))
                    .field("fullReplay", &(recovery || recalled || project.is_some()))
                    .finish();
                with_provider_field(
                    &mut prepared.provider_options,
                    "openai",
                    "responsesWebSocket",
                    ws_meta,
                );
            }
            if is_claude_agent {
                with_provider_field(
                    &mut prepared.provider_options,
                    "claudeAgent",
                    "systemPromptMode",
                    JsonValue::String("preset".into()),
                );
            }
            let continuation_plan = ContinuationPlan {
                fingerprint,
                eligible,
                used: state.is_some(),
            };
            let resumed = restart.take();
            let assistant = match &resumed {
                Some(restart) => restart.assistant.clone(),
                None => match &provider_context {
                    Some(context) => context
                        .assistant()
                        .expect("provider context is assistant-owned")
                        .message_id
                        .clone(),
                    None => session_message::Id::from_event(&projector::random_event_id()?),
                },
            };
            prepared.caller = Some(llm::Caller {
                session_id: session.id.as_lossless().clone(),
                agent: agent.id.clone(),
                message_id: assistant.as_lossless().clone(),
            });
            let async_shells = if ycoding_ai::anthropic::async_shell(&prepared) {
                let shells = match &local.0.shell_jobs {
                    Some(jobs) => react::AsyncShells::restore(
                        &mut prepared.messages,
                        &loaded,
                        jobs,
                        &session.id,
                    ),
                    None => react::AsyncShells::default(),
                };
                shells
                    .record_lost(&services.store, &session.id, services.clock.now())
                    .await?;
                Some(shells)
            } else {
                None
            };
            if !promoted_input_ids.is_empty() {
                current_input_ids = std::mem::take(&mut promoted_input_ids);
            }
            if provider_context.is_some() {
                current_input_ids = resolve_provider_current_input_ids(
                    &current_input_ids,
                    &inputs,
                    &loaded,
                    &prepared.messages,
                );
                prepared.current_input_ids = current_input_ids.clone();
            }
            let tracked = Tracked {
                pending: match resumed.as_ref().and_then(|restart| restart.pending.clone()) {
                    Some(pending) => pending,
                    None => services.store.begin_provider_request(&begin).await?,
                },
                begin,
                continuation: continuation_plan,
                project,
            };
            prepared.id = Some(tracked.pending.id.as_lossless().clone());
            let mut work = Work::new(
                assistant.clone(),
                Attribution::explicit(tracked.pending.usage_anchor.clone()),
                resumed.as_ref().map_or(0, |restart| restart.attempts),
                tracked.continuation.used,
                text_only,
                if resumed.is_some() {
                    services
                        .store
                        .message(&assistant)?
                        .and_then(|(_, message)| match message {
                            session_message::Info::Assistant(assistant) => {
                                assistant.snapshot.and_then(|snapshot| snapshot.start)
                            }
                            _ => None,
                        })
                } else {
                    capture_snapshot(services).await
                },
            );
            work.async_shells = async_shells;
            work.exposure = Exposure::new(plan);
            work.measured = Some(measured);
            work.fallback_model = route.current.clone();
            work.prior_route_usage = prior_route_usage;
            work.model_fallback = Mutex::new(route.fallback_metric.map(|metric| (metric, false)));
            work.abandoned_usage = Mutex::new(
                resumed
                    .as_ref()
                    .map_or_else(AttemptUsage::default, |restart| restart.usage),
            );
            let work = Arc::new(work);
            self.0
                .active
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(session.id.clone(), work.clone());
            if resumed.is_none() {
                publish(
                    &services.store,
                    &session.id,
                    Some(&assistant),
                    "session.step.started",
                    ObjectEncoder::new()
                        .field("agent", &agent.id)
                        .field("model", &selection)
                        .optional("snapshot", &work.start_snapshot)
                        .finish(),
                    services.clock.now(),
                )
                .await?;
            }
            *work
                .recording
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(Recording {
                tracked: tracked.clone(),
                agent: agent.id.clone(),
                costs: resolved.info.cost.clone(),
                route_id: prepared.model.route.id.clone(),
                api_model_id: prepared.model.id.as_str().unwrap_or_default().to_owned(),
            });
            let mut publisher = publisher::Publisher::new(
                services.store.clone(),
                services.events.clone(),
                services.location.clone(),
                session.id.clone(),
                assistant.clone(),
                metadata_key.clone(),
                work.queue.clone(),
            )
            .with_live_draft(work.live_draft.clone());
            publisher.traffic.literal = traffic::requested_example(&loaded);
            publisher.reject_local_tools = text_only;
            publisher.scoped_context =
                tracked.project.is_some() || (session.parent_id.is_some() && recalled);
            if replay_opportunity {
                use ycoding_store::analytics::operations::recall::Opportunity;

                if replayed {
                    Opportunity::ReplayDelivered.record();
                } else {
                    Opportunity::ReplayDropped.record();
                }
            }
            let mut publisher = Arc::new(publisher);
            let result = Box::pin(local.attempt(
                &prepared,
                &mut publisher,
                &inputs,
                materialized,
                &agent.id,
                &work,
            ))
            .await;
            let mut publisher =
                Arc::into_inner(publisher).expect("provider attempt has released its publisher");
            let tools = local.join_tools(&work).await;
            let result = result.and_then(|end| tools.map(|()| end));
            let result = result.and_then(|end| {
                if matches!(end, AttemptEnd::RefreshProject) {
                    return Ok(end);
                }
                match publisher.settlement.as_ref().map(|finish| finish.reason) {
                    Some(llm::FinishReason::ContentFilter) => Err(error(
                        "provider.content-filter",
                        "Response blocked by content policy",
                    )),
                    Some(llm::FinishReason::Error) => {
                        let failure = error(
                            "provider.invalid-output",
                            "Provider ended the response with an error",
                        );
                        if unfinished_ending::can_retry_stream(&prepared, &publisher) {
                            Ok(AttemptEnd::Unfinished(failure))
                        } else {
                            Err(failure)
                        }
                    }
                    _ if !publisher.continuation && publisher.has_unsettled_provider_tool() => {
                        Err(error(
                            "provider.invalid-output",
                            "Provider ended the response with an unsettled provider tool call",
                        ))
                    }
                    _ => Ok(end),
                }
            });
            let flushed = publisher.flush(services.clock.now()).await;
            let settled = publisher.settle().await;
            let result = result.and_then(|end| flushed.and(settled).map(|()| end));
            let result = match result {
                Ok(AttemptEnd::Unfinished(failure)) if analysis => Err(failure),
                Ok(AttemptEnd::Finished)
                    if analysis
                        && (!publisher.assistant_text
                            || publisher.continuation
                            || publisher.rejected_local_tool
                            || !publisher.settlement.as_ref().is_some_and(|finish| {
                                finish.reason == llm::FinishReason::Stop
                                    && !turn_open(finish, &metadata_key)
                            })) =>
                {
                    Err(error(
                        "provider.invalid-output",
                        "Meeting analysis ended without a complete answer. Check the private Session.",
                    ))
                }
                outcome => outcome,
            };
            let result = match (&work.async_shells, result) {
                (Some(shells), Ok(AttemptEnd::Finished)) if !publisher.waits.is_empty() => {
                    publisher
                        .answer_waits(shells, services.clock.as_ref())
                        .await
                        .map(|()| AttemptEnd::Finished)
                }
                (_, result) => result,
            };
            let served = usage::served_costs(
                &resolved.info.cost,
                &prepared,
                publisher.settlement.as_ref(),
                services.clock.now(),
            );
            if let Some(settlement) = publisher.settlement.as_ref() {
                let context = diagnostics::context(&prepared, settlement)
                    .0
                    .map(|value| value.get() as f64);
                let cost = settlement.usage.as_ref().and_then(|report| {
                    usage::estimated_cost_from_llm(
                        &served,
                        report,
                        &usage::tokens(Some(report)),
                        &prepared.model.route.id,
                        context,
                    )
                });
                diagnostics::record_provider_context(
                    &prepared,
                    settlement,
                    local.is_subscription_selection(&selection, &saved),
                    work.exposure.evidence(),
                    cost,
                );
                *work.usage.lock().unwrap_or_else(|error| error.into_inner()) = Some(
                    with_usage(
                        ObjectEncoder::new(),
                        settlement,
                        &served,
                        &prepared,
                        selection.provider_id.0.as_str().unwrap_or_default(),
                        &work,
                    )
                    .finish(),
                );
            }
            let mut observed_finish = publisher.settlement.as_ref().map(|finish| finish.reason);
            let mut correction = None;
            let mut invalid_answer = false;
            let mut superseded = false;
            let step_problem: Option<unfinished_ending::Problem>;
            let tool_input_exhausted: bool;
            let mut quiet = false;
            match result {
                Err(failure) => {
                    let mut failure = failure;
                    if !is_claude_cli
                        && work
                            .auth_rejected
                            .load(std::sync::atomic::Ordering::Relaxed)
                        && local.0.standalone.is_none()
                    {
                        match auth_refresh::recover(
                            services,
                            &selection,
                            connection.as_ref(),
                            &mut auth_refreshed,
                        )
                        .await
                        {
                            Some(auth_refresh::Recovery::Restart) => {
                                restart = Some(Restart {
                                    assistant: assistant.clone(),
                                    attempts: work
                                        .attempts
                                        .load(std::sync::atomic::Ordering::Relaxed),
                                    pending: Some(tracked.pending.clone()),
                                    usage: work.request_usage(
                                        None,
                                        &served,
                                        &prepared.model.route.id,
                                        None,
                                    ),
                                });
                                force = true;
                                continue;
                            }
                            Some(auth_refresh::Recovery::Reconnect(reconnect)) => {
                                failure = reconnect;
                            }
                            None => (),
                        }
                    }
                    let overflowed = work.overflow.load(std::sync::atomic::Ordering::Relaxed);
                    if overflowed
                        && overflow.is_none()
                        && input_cap < i64::MAX
                        && compaction_gate::can_reduce(&prepared, &loaded, input_cap)
                    {
                        overflow = Some(Overflow::Pending);
                        restart = Some(Restart {
                            assistant: assistant.clone(),
                            attempts: work.attempts.load(std::sync::atomic::Ordering::Relaxed),
                            pending: Some(tracked.pending.clone()),
                            usage: work.request_usage(
                                None,
                                &served,
                                &prepared.model.route.id,
                                None,
                            ),
                        });
                        force = true;
                        continue;
                    }
                    let mut next = next;
                    if work
                        .spend_limited
                        .load(std::sync::atomic::Ordering::Relaxed)
                    {
                        while let Some(candidate) = next.as_ref().filter(|candidate| {
                            candidate.provider_id == selection.provider_id
                                && (candidate.profile.is_none()
                                    || candidate.profile == selection.profile
                                    || connection.as_ref().is_some_and(|selected| {
                                        candidate
                                            .profile
                                            .as_ref()
                                            .is_some_and(|profile| &profile.0 == selected.label())
                                    }))
                        }) {
                            route.tried.push(candidate.clone());
                            next = local.next_fallback(&primary, &selection, &route.tried, &saved);
                        }
                    }
                    if work.reroutable.load(std::sync::atomic::Ordering::Relaxed)
                        && let Some(next) = &next
                    {
                        prior_route_usage = prior_route_usage.add(work.request_usage(
                            None,
                            &served,
                            &prepared.model.route.id,
                            None,
                        ));
                        route.fallback_metric = local
                            .reroute(Reroute {
                                session: &session.id,
                                agent: &agent.id,
                                assistant: &assistant,
                                from: &selection,
                                to: next,
                                failure: &failure,
                                abandoned: Some((&tracked, work.as_ref())),
                            })
                            .await?;
                        work.recording
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .take();
                        work.usage
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .take();
                        route.tried.push(selection.clone());
                        route.current = Some(next.clone());
                        route.primary = Some(primary.clone());
                        restart = Some(Restart {
                            assistant: assistant.clone(),
                            attempts: 0,
                            pending: None,
                            usage: AttemptUsage::default(),
                        });
                        force = true;
                        continue;
                    }
                    let failure = if overflowed && overflow == Some(Overflow::Used) {
                        error(
                            "context.limit",
                            "The provider still rejected the request for context overflow after one compaction rebase",
                        )
                    } else {
                        match failure {
                            Error::Runner(mut failure) if overflowed && input_cap == i64::MAX => {
                                failure.message = format!(
                                    "{}\nSet providers.{}.models.{}.limit.context so YCoding can compact before the provider refuses.",
                                    failure.message.to_utf8().unwrap_or_default(),
                                    selection.provider_id.0.as_str().unwrap_or_default(),
                                    selection.id.as_str().unwrap_or_default(),
                                )
                                .into();
                                Error::Runner(failure)
                            }
                            failure => failure,
                        }
                    };
                    local.fail(&session.id, &work, &failure).await?;
                    // Recording is best effort after a failed Step; the Step failure stays the cause.
                    let _ = local
                        .record_request(
                            &tracked,
                            &agent.id,
                            &work,
                            (
                                publisher.settlement.as_ref(),
                                super::generation_meter::Outcome::Failed,
                            ),
                            &served,
                            &prepared.model.route.id,
                            prepared.model.id.as_str().unwrap_or_default(),
                            publisher.settlement.as_ref().and_then(|settlement| {
                                diagnostics::context(&prepared, settlement)
                                    .0
                                    .map(|value| value.get() as f64)
                            }),
                        )
                        .await;
                    self.remove(&session.id);
                    return Err(failure);
                }
                Ok(AttemptEnd::RefreshProject) => {
                    if let Some(expected) = tracked.project.clone()
                        && project_reprepares < MAX_PROJECT_REPREPARES
                    {
                        project_reprepares += 1;
                        project_reprepare = Some(expected);
                        restart = Some(Restart {
                            assistant: assistant.clone(),
                            attempts: work.attempts.load(std::sync::atomic::Ordering::Relaxed),
                            pending: Some(tracked.pending.clone()),
                            usage: *work
                                .abandoned_usage
                                .lock()
                                .unwrap_or_else(|error| error.into_inner()),
                        });
                        force = true;
                        continue;
                    }
                    let failure = project_context::changed();
                    local.fail(&session.id, &work, &failure).await?;
                    if work.attempts.load(std::sync::atomic::Ordering::Relaxed) > 0 {
                        let _ = local
                            .record_request(
                                &tracked,
                                &agent.id,
                                &work,
                                (
                                    publisher.settlement.as_ref(),
                                    super::generation_meter::Outcome::Failed,
                                ),
                                &served,
                                &prepared.model.route.id,
                                prepared.model.id.as_str().unwrap_or_default(),
                                publisher.settlement.as_ref().and_then(|settlement| {
                                    diagnostics::context(&prepared, settlement)
                                        .0
                                        .map(|value| value.get() as f64)
                                }),
                            )
                            .await;
                    }
                    self.remove(&session.id);
                    return Err(failure);
                }
                Ok(end) => {
                    let settlement = publisher.settlement.as_ref();
                    let malformed = match end {
                        AttemptEnd::Unfinished(failure) => Some(failure),
                        AttemptEnd::Finished
                            if publisher.traffic.removed
                                && !publisher.assistant_text
                                && !publisher.has_tool_call() =>
                        {
                            Some(error(
                                "provider.invalid-output",
                                "The provider returned tool traffic instead of an answer.",
                            ))
                        }
                        AttemptEnd::Finished => None,
                        AttemptEnd::RefreshProject => unreachable!("handled above"),
                    };
                    let tool_without_call = observed_finish == Some(llm::FinishReason::ToolCalls)
                        && !publisher.continuation
                        && !publisher.has_tool_call()
                        && !publisher.rejected_local_tool;
                    if malformed.is_some() || tool_without_call {
                        observed_finish = Some(llm::FinishReason::Incomplete);
                    }
                    let unknown_tool = work.unknown_tool.load(std::sync::atomic::Ordering::Acquire);
                    let known_tool_call = work
                        .known_tool_call
                        .load(std::sync::atomic::Ordering::Acquire);
                    let only_malformed_tool =
                        publisher.tool_input_error && !publisher.has_tool_call();
                    let only_unknown_tool =
                        unknown_tool && !known_tool_call && !publisher.tool_input_error;
                    let only_bad_tool = only_malformed_tool
                        || only_unknown_tool
                        || (publisher.tool_input_error && unknown_tool && !known_tool_call);
                    step_problem = unfinished_ending::classify(
                        observed_finish,
                        publisher.assistant_text,
                        malformed.is_some(),
                        only_malformed_tool,
                        only_unknown_tool,
                        tool_without_call,
                        text_only && publisher.rejected_local_tool,
                    );
                    tool_input_exhausted = only_bad_tool
                        && recovery_attempts >= unfinished_ending::MAX_RECOVERY_ATTEMPTS;
                    if woken
                        && only_notices
                        && observed_finish == Some(llm::FinishReason::Stop)
                        && !publisher.assistant_text
                        && !publisher.continuation
                        && !publisher.rejected_local_tool
                        && !tool_input_exhausted
                        && !settlement
                            .is_some_and(|settlement| turn_open(settlement, &metadata_key))
                    {
                        let jobs = local.0.shell_jobs.clone();
                        quiet = local
                            .read_session(&session.id, move |store, id| {
                                Ok(react::work_running(
                                    &store.client.snapshot()?,
                                    jobs.as_ref(),
                                    id,
                                )?)
                            })
                            .await?;
                    }
                    let recovery_exhausted = !quiet
                        && ((recovery
                            && recovery_attempts >= unfinished_ending::MAX_RECOVERY_ATTEMPTS)
                            || tool_input_exhausted);
                    let mut failure = if recovery_exhausted && malformed.is_some() {
                        Some(error(
                            "provider.invalid-output",
                            unfinished_ending::exhausted_message(
                                unfinished_ending::Problem::MalformedOutput,
                            ),
                        ))
                    } else if tool_input_exhausted {
                        Some(error(
                            "provider.invalid-output",
                            unfinished_ending::exhausted_message(if publisher.tool_input_error {
                                unfinished_ending::Problem::MalformedToolCall
                            } else {
                                unfinished_ending::Problem::UnknownTool
                            }),
                        ))
                    } else {
                        malformed.or_else(|| {
                            unfinished_ending::step_error(
                                observed_finish,
                                publisher.assistant_text,
                                publisher.continuation,
                                recovery_exhausted,
                                publisher.rejected_local_tool,
                                step_problem,
                            )
                            .map(|message| error("provider.invalid-output", message))
                        })
                    };
                    if !analysis
                        && failure.is_none()
                        && observed_finish == Some(llm::FinishReason::Stop)
                        && publisher.assistant_text
                        && !publisher.continuation
                        && !publisher.rejected_local_tool
                        && !settlement.is_some_and(|finish| turn_open(finish, &metadata_key))
                        && local.0.standalone.is_none()
                        && let Some(plan) = answer::AnswerPlan::new(&loaded)
                    {
                        let directory = std::path::PathBuf::from(
                            session
                                .location
                                .directory
                                .as_lossless()
                                .to_utf8()
                                .unwrap_or_default(),
                        );
                        let target = assistant.clone();
                        let expected = session.clone();
                        let agent_id = agent.id.clone();
                        let assessment = local
                            .off_reactor(move |runner| {
                                let store = &runner.0.services.store;
                                let id = &expected.id;
                                if store.has_eligible_pending(id)? && store.pending_list(id)?.iter().any(|pending| {
                                    pending.type_.as_str() == Some("user")
                                        && pending.delivery.as_ref().and_then(|value| value.as_str()) == Some("steer")
                                }) {
                                    return Ok(None);
                                }
                                if !matches!(store.latest(id, "user")?, Some(session_message::Info::User(user)) if user.id == plan.request) {
                                    return Err(error("session.state", "The current request changed before answer verification"));
                                }
                                let Some((owner, session_message::Info::Assistant(draft))) =
                                    store.message(&target)?
                                else {
                                    return Err(error(
                                        "session.state",
                                        "The answer draft is unavailable",
                                    ));
                                };
                                if owner != *id {
                                    return Err(error(
                                        "session.state",
                                        "The answer draft belongs to another Session",
                                    ));
                                }
                                Ok(Some(answer::assessment(&plan, &draft, &directory, |file| {
                                    runner.may_verify_file(&expected, &agent_id, file)
                                })))
                            })
                            .await;
                        match assessment {
                            Err(cause) => failure = Some(cause),
                            Ok(None) => superseded = true,
                            Ok(Some(answer::AnswerAssessment::Accepted)) => {}
                            Ok(Some(issue)) if !answer_corrected && !text_only => {
                                correction = issue.correction()
                            }
                            Ok(Some(
                                answer::AnswerAssessment::MissingFile(_)
                                | answer::AnswerAssessment::UnverifiedFile(_),
                            )) => {
                                failure = Some(error(
                                    "provider.invalid-output",
                                    "The requested file is still missing or could not be verified after correction.",
                                ));
                            }
                            Ok(Some(answer::AnswerAssessment::Placeholder)) => {
                                failure = Some(error(
                                    "provider.invalid-output",
                                    "The model returned only punctuation instead of an answer after correction. Check the previous results before retrying.",
                                ))
                            }
                            Ok(Some(answer::AnswerAssessment::InvalidJson)) => {
                                failure = Some(error(
                                    "provider.invalid-output",
                                    "The reply was not one valid JSON value after correction.",
                                ))
                            }
                            Ok(Some(answer::AnswerAssessment::UnsupportedDelivery)) => {
                                failure = Some(error(
                                    "provider.invalid-output",
                                    "The reply still makes an unsupported delivery claim after correction.",
                                ))
                            }
                            Ok(Some(answer::AnswerAssessment::UnsupportedTestClaim(_))) => {
                                failure = Some(error(
                                    "provider.invalid-output",
                                    "The reply still claims that unverified or failed checks passed.",
                                ))
                            }
                        }
                        invalid_answer = failure.is_some();
                    }
                    if let Some(failure) = failure {
                        if publisher.rejected_local_tool
                            && observed_finish == Some(llm::FinishReason::Stop)
                        {
                            observed_finish = Some(llm::FinishReason::Incomplete);
                        }
                        local.fail(&session.id, &work, &failure).await?;
                        let _ = local
                            .record_request(
                                &tracked,
                                &agent.id,
                                &work,
                                (settlement, super::generation_meter::Outcome::Failed),
                                &served,
                                &prepared.model.route.id,
                                prepared.model.id.as_str().unwrap_or_default(),
                                settlement.and_then(|settlement| {
                                    diagnostics::context(&prepared, settlement)
                                        .0
                                        .map(|value| value.get() as f64)
                                }),
                            )
                            .await;
                        if analysis || (recovery && publisher.continuation) {
                            self.remove(&session.id);
                            return Err(failure);
                        }
                    } else if let Some(settlement) = settlement {
                        local
                            .fail_unsettled(
                                &session.id,
                                &work,
                                &ycoding_schema::session_error::Error {
                                    r#type: "tool.execution".into(),
                                    message: "Tool did not return a result".into(),
                                },
                            )
                            .await?;
                        let terminal = event(
                            &session.id,
                            Some(&assistant),
                            "session.step.ended",
                            with_usage(
                                local
                                    .snapshot_end(
                                        &work,
                                        ObjectEncoder::new().field(
                                            "finish",
                                            if superseded || correction.is_some() {
                                                "unknown"
                                            } else {
                                                finish(settlement.reason)
                                            },
                                        ),
                                    )
                                    .await,
                                settlement,
                                &served,
                                &prepared,
                                selection.provider_id.0.as_str().unwrap_or_default(),
                                &work,
                            )
                            .finish(),
                            services.clock.now(),
                        )?;
                        let refreshed_generation = *work
                            .continuation_generation
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        let continuation = (tracked.continuation.eligible
                            && !superseded
                            && correction.is_none()
                            && !publisher.traffic.removed)
                            .then(|| response_id(settlement, &metadata_key))
                            .flatten()
                            .map(|response_id| {
                                let mut fingerprint = tracked.continuation.fingerprint.clone();
                                if let Some(generation) = refreshed_generation {
                                    fingerprint.continuation_generation = generation;
                                }
                                continuation::State {
                                    fingerprint,
                                    response_id,
                                }
                            });
                        if let Err(failure) = services
                            .store
                            .publish_step_end(
                                terminal,
                                prepared.model.provider.0.clone(),
                                text(&selection.id),
                                std::mem::take(&mut publisher.captures),
                                continuation,
                            )
                            .await
                        {
                            let failure = Error::from(failure);
                            local.fail(&session.id, &work, &failure).await?;
                            self.remove(&session.id);
                            return Err(failure);
                        }
                        local
                            .record_request(
                                &tracked,
                                &agent.id,
                                &work,
                                (
                                    Some(settlement),
                                    super::generation_meter::Outcome::Completed,
                                ),
                                &served,
                                &prepared.model.route.id,
                                prepared.model.id.as_str().unwrap_or_default(),
                                diagnostics::context(&prepared, settlement)
                                    .0
                                    .map(|value| value.get() as f64),
                            )
                            .await?;
                        if local.0.standalone.is_none() {
                            match super::autonomy::Service::new(services.store.client.clone())
                                .resolve_failure(&session.id, None)
                                .await
                            {
                                Ok(_)
                                | Err(super::autonomy::Error::Store(
                                    ycoding_store::Error::DiskFull,
                                )) => {}
                                Err(cause) => {
                                    return Err(error("goal.state", &cause.to_string()));
                                }
                            }
                        }
                    }
                }
            }
            self.remove(&session.id);
            route.fallback_metric = None;
            prior_route_usage = AttemptUsage::default();
            compaction_restarts = 0;
            project_reprepare = None;
            project_reprepares = 0;
            step += 1;
            overflow = None;
            auth_refreshed = false;
            let mut verdict = react::evaluate(&react::Observation {
                finish: observed_finish,
                assistant_text: publisher.assistant_text,
                turn_open: publisher
                    .settlement
                    .as_ref()
                    .is_some_and(|settlement| turn_open(settlement, &metadata_key)),
                quiet,
                continuation: publisher.continuation,
                recovery_attempts,
            });
            answer_correction = correction;
            if answer_correction.is_some() {
                answer_corrected = true;
                verdict.decision = react::Decision::Recover;
                verdict.basis = react::Basis::Unsettled;
            } else if invalid_answer || superseded {
                verdict.basis = react::Basis::Unsettled;
            }
            let decision = verdict.decision;
            if local.0.standalone.is_none() {
                react::record(
                    &services.store,
                    react::Step {
                        session: &session.id,
                        number: step as i64 - 1,
                        verdict,
                        recovery,
                        recalled,
                    },
                    services.clock.now(),
                )
                .await?;
            }
            let unknown_tool = work.unknown_tool.load(std::sync::atomic::Ordering::Acquire);
            let known_tool_call = work
                .known_tool_call
                .load(std::sync::atomic::Ordering::Acquire);
            let only_bad_tool = (publisher.tool_input_error && !publisher.has_tool_call())
                || (unknown_tool && !known_tool_call);
            force = decision != react::Decision::Complete;
            recovery = decision == react::Decision::Recover;
            if recovery && answer_correction.is_none() {
                recovery_attempts = recovery_attempts.saturating_add(1);
                recovery_problem = step_problem;
                recovery_delay_ms = Some(unfinished_ending::backoff_ms(recovery_attempts));
            } else if verdict.basis == react::Basis::Answered
                || (verdict.basis == react::Basis::ToolResults
                    && publisher.has_tool_call()
                    && !publisher.tool_input_error
                    && !unknown_tool)
            {
                recovery_attempts = 0;
                recovery_problem = None;
                recovery_delay_ms = None;
            } else if verdict.basis == react::Basis::ToolResults && only_bad_tool {
                if tool_input_exhausted {
                    force = false;
                    recovery = false;
                    recovery_delay_ms = None;
                } else if recovery_attempts < unfinished_ending::MAX_RECOVERY_ATTEMPTS {
                    recovery = true;
                    recovery_attempts = recovery_attempts.saturating_add(1);
                    recovery_problem = Some(if publisher.tool_input_error {
                        unfinished_ending::Problem::MalformedToolCall
                    } else {
                        unfinished_ending::Problem::UnknownTool
                    });
                    recovery_delay_ms = Some(unfinished_ending::backoff_ms(recovery_attempts));
                }
            }
            continuation = force;
            if !continuation {
                super::voice::finish_turn(&request).await;
                let used = publisher
                    .settlement
                    .as_ref()
                    .and_then(|settlement| diagnostics::context(&prepared, settlement).0)
                    .map(|used| used.get());
                if route.current.is_none() && measured.due_after(used) {
                    local.compact_after_response(
                        compaction::Answered {
                            agent: agent.id.clone(),
                            session: session.clone(),
                            selection: selection.clone(),
                            request: prepared,
                        },
                        measured,
                        used,
                    );
                }
            }
            work_promoted = false;
            drop(step_guard.take());
        }
    }

    async fn fail_restarted(
        &self,
        local: &Local,
        session: &session::Id,
        restart: &mut Option<Restart>,
        failure: &Error,
    ) {
        let work = if restart.take().is_some() {
            self.0
                .active
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(session)
                .cloned()
        } else {
            None
        };
        if let Some(work) = work {
            let _ = local.fail_abandoned(session, &work, failure).await;
        }
        self.remove(session);
    }

    async fn attempt(
        &self,
        request: &llm::Request,
        publisher: &mut Arc<publisher::Publisher>,
        inputs: &[session_message::Id],
        tools: Arc<materialization::Materialization>,
        agent: &ycoding_schema::agent::Id,
        work: &Arc<Work>,
    ) -> Result<AttemptEnd, Error> {
        let mut consumption = Consumption {
            ids: inputs,
            observed: false,
        };
        let mut current = std::borrow::Cow::Borrowed(request);
        let mut attempt = work.attempts.load(std::sync::atomic::Ordering::Relaxed);
        let mut observed_output = false;
        let analysis = self
            .0
            .services
            .analysis
            .as_ref()
            .is_some_and(|analysis| analysis.contains(&publisher.session));
        loop {
            attempt += 1;
            let result = Box::pin(self.physical(
                &current,
                publisher,
                tools.clone(),
                agent,
                work,
                &mut consumption,
            ))
            .await;
            let unsent = match &result {
                Err(AttemptError::RefreshProject) => LessonTransport::Superseded,
                Err(AttemptError::Local(Error::Interrupted(_))) => LessonTransport::Aborted,
                _ => LessonTransport::Rejected,
            };
            work.settle_handoff(unsent).await;
            match result {
                Ok(()) => return Ok(AttemptEnd::Finished),
                Err(AttemptError::RefreshProject) => {
                    if !publisher.evidence
                        && !publisher.has_tool_call()
                        && !publisher.has_unsettled_provider_tool()
                    {
                        return Ok(AttemptEnd::RefreshProject);
                    }
                    return Err(project_context::changed());
                }
                Err(AttemptError::Local(error)) => {
                    if matches!(&error, Error::Runner(failure) if failure.r#type.as_str() == Some("provider.invalid-output"))
                        && unfinished_ending::can_retry_stream(&current, publisher)
                    {
                        return Ok(AttemptEnd::Unfinished(error));
                    }
                    return Err(error);
                }
                Err(AttemptError::Provider { failure, stream }) => {
                    if ycoding_ai::grok::is_route(&current.model.route.id) {
                        return Err(ai_error(failure));
                    }
                    if analysis
                        && (stream
                            || !matches!(
                                (failure.status, failure.transport_kind),
                                (Some(400 | 401 | 413 | 429), None)
                                    | (
                                        None,
                                        Some(
                                            "open"
                                                | "ECONNREFUSED"
                                                | "ENETUNREACH"
                                                | "EHOSTUNREACH"
                                        )
                                    )
                            ))
                    {
                        return Err(ai_error(failure));
                    }
                    if stream && failure.is_missing_terminal() {
                        if publisher.settlement.is_none()
                            && unfinished_ending::can_retry_stream(&current, publisher)
                        {
                            return Ok(AttemptEnd::Finished);
                        }
                        return Err(error("provider.invalid-output", &failure.message));
                    }
                    if stream
                        && failure.reason == provider_error::Reason::InvalidProviderOutput
                        && failure.should_retry != Some(false)
                        && unfinished_ending::can_retry_stream(&current, publisher)
                    {
                        return Ok(AttemptEnd::Unfinished(ai_error(failure)));
                    }
                    observed_output |= publisher.evidence;
                    if work.continuation_used
                        && !observed_output
                        && !work.fallback.load(std::sync::atomic::Ordering::Relaxed)
                        && stale_continuation(&failure)
                    {
                        work.fallback
                            .store(true, std::sync::atomic::Ordering::Relaxed);
                        let authority = self
                            .0
                            .services
                            .store
                            .clear_continuation(&publisher.session, self.0.services.clock.now())
                            .await?;
                        *work
                            .continuation_generation
                            .lock()
                            .unwrap_or_else(|error| error.into_inner()) =
                            Some(authority.generation);
                        current = std::borrow::Cow::Owned(without_continuation(&current));
                        self.account_abandoned_attempt(work);
                        attempt -= 1;
                        continue;
                    }
                    let interrupted_stream = stream
                        && matches!(
                            failure.reason,
                            provider_error::Reason::Transport
                                | provider_error::Reason::ProviderInternal
                        );
                    let downstream_route = matches!(
                        current.model.route.transport,
                        ycoding_ai::route::Transport::Language(_)
                    ) || matches!(
                        current.model.route.id.as_str(),
                        "antigravity-acp" | "claude-agent"
                    );
                    let replay_safe = !matches!(
                        failure.transport_kind,
                        Some("unknown-outcome" | "websocket-permanent")
                    ) && !(downstream_route
                        && (stream || failure.transport_kind == Some("read")));
                    let safe = replay_safe
                        && !publisher.has_unsettled_provider_tool()
                        && !publisher.has_tool_call()
                        && ((!stream && failure.transport_kind != Some("write"))
                            || (!downstream_route
                                && (current.tool_choice == Some(llm::ToolChoice::None)
                                    || current.tools.iter().all(|tool| tool.native.is_none()))));
                    if attempt >= 10
                        || !safe
                        || failure.should_retry == Some(false)
                        || (publisher.evidence && !interrupted_stream)
                        || !matches!(
                            failure.reason,
                            provider_error::Reason::RateLimit
                                | provider_error::Reason::ProviderInternal
                                | provider_error::Reason::Transport
                        )
                        || failure
                            .retry_after_ms
                            .is_some_and(|delay| delay > 120_000.0)
                    {
                        work.overflow.store(
                            failure.context_overflow
                                && !observed_output
                                && failure.transport_kind.is_none()
                                && rejected_before_effects(&current, publisher, stream),
                            std::sync::atomic::Ordering::Relaxed,
                        );
                        work.spend_limited.store(
                            matches!(
                                failure.code.as_deref(),
                                Some(
                                    "organization_spend_limit_exceeded"
                                        | "project_spend_limit_exceeded"
                                        | "api_key_spend_limit_exceeded"
                                        | "organization_usage_limit_exceeded"
                                )
                            ),
                            std::sync::atomic::Ordering::Relaxed,
                        );
                        work.reroutable.store(
                            safe && !observed_output && reroutable(&failure, attempt),
                            std::sync::atomic::Ordering::Relaxed,
                        );
                        work.auth_rejected.store(
                            !observed_output && auth_refresh::rejected(&failure),
                            std::sync::atomic::Ordering::Relaxed,
                        );
                        return Err(ai_error(failure));
                    }
                    self.account_abandoned_attempt(work);
                    Arc::get_mut(publisher)
                        .expect("publisher is exclusive between diagnostics")
                        .flush(self.0.services.clock.now())
                        .await?;
                    let exponential = (2000 * 2u64.pow(attempt - 1)).min(120_000);
                    let delay = failure
                        .retry_after_ms
                        .filter(|delay| delay.is_finite() && *delay >= 0.0)
                        .map_or(exponential, |delay| exponential.max(delay as u64));
                    let at = self.0.services.clock.now().saturating_add(delay as i64);
                    let Error::Runner(failure) = ai_error(failure) else {
                        unreachable!("provider errors map to Session errors")
                    };
                    publisher
                        .event(
                            "session.retry.scheduled",
                            ObjectEncoder::new()
                                .field("attempt", &((attempt + 1) as f64))
                                .field("at", &(at as f64))
                                .field("error", &failure)
                                .finish(),
                            self.0.services.clock.now(),
                        )
                        .await?;
                    work.timing
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .waiting = Some(std::time::Instant::now());
                    self.0.services.clock.sleep(delay).await;
                    let mut timing = work
                        .timing
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    if let Some(waiting) = timing.waiting.take() {
                        timing.retry_wait += waiting.elapsed();
                    }
                    drop(timing);
                    work.live_draft.clear();
                    let reject_local_tools = publisher.reject_local_tools;
                    let mut replacement = publisher::Publisher::new(
                        publisher.store.clone(),
                        self.0.services.events.clone(),
                        self.0.services.location.clone(),
                        publisher.session.clone(),
                        publisher.assistant.clone(),
                        publisher.metadata_key.clone(),
                        publisher.queue.clone(),
                    )
                    .with_live_draft(work.live_draft.clone());
                    replacement.traffic.literal = publisher.traffic.literal;
                    replacement.reject_local_tools = reject_local_tools;
                    replacement.scoped_context = publisher.scoped_context;
                    *publisher = Arc::new(replacement);
                }
            }
        }
    }

    async fn join_tools(&self, work: &Work) -> Outcome {
        let mut tasks = work.tasks.lock().await;
        let mut failure = None;
        while let Some(result) = tasks.join_next().await {
            match result {
                Ok(Ok(())) => {}
                Ok(Err(error)) => failure = Some(error),
                Err(_) => failure = Some(error("tool.execution", "Tool task panicked")),
            }
        }
        drop(tasks);
        work.progress_error
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
            .or(failure)
            .map_or(Ok(()), Err)
    }

    fn account_abandoned_attempt(&self, work: &Work) {
        if !work
            .active_charge
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        let recording = work
            .recording
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let (costs, route_id) = recording.as_ref().map_or((&[][..], ""), |recording| {
            (recording.costs.as_slice(), recording.route_id.as_str())
        });
        let report = work
            .latest_usage
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        let mut abandoned = work
            .abandoned_usage
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *abandoned = abandoned.add(
            report
                .as_ref()
                .map_or_else(AttemptUsage::missing, |report| {
                    AttemptUsage::reported(report, costs, route_id, None)
                }),
        );
    }

    async fn physical(
        &self,
        request: &llm::Request,
        publisher: &mut Arc<publisher::Publisher>,
        tools: Arc<materialization::Materialization>,
        agent: &ycoding_schema::agent::Id,
        work: &Arc<Work>,
        consumption: &mut Consumption<'_>,
    ) -> Result<(), AttemptError> {
        let services = &self.0.services;
        let handoff = work.exposure.begin(
            request,
            work.continuation_used && !work.fallback.load(std::sync::atomic::Ordering::Relaxed),
        );
        let (request_id, model, project) = work
            .recording
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .map(|recording| {
                (
                    recording.tracked.pending.id.clone(),
                    recording.tracked.begin.model.clone(),
                    recording.tracked.project.clone(),
                )
            })
            .ok_or_else(|| {
                AttemptError::Local(error("unknown", "Provider attempt has no request record"))
            })?;
        let grok = ycoding_ai::grok::is_route(&request.model.route.id);
        let seconds = services
            .configuration
            .as_ref()
            .map_or(600, |configuration| configuration.stall_timeout_seconds());
        let stall = if self.0.standalone.is_some() {
            None
        } else {
            stall::Stall::new(&services.store, &publisher.session, seconds).await?
        };
        if let Some(fence) = project {
            match fence
                .check(self, &publisher.session)
                .await
                .map_err(AttemptError::Local)?
            {
                project_context::Check::Current => {}
                project_context::Check::Refresh => return Err(AttemptError::RefreshProject),
                project_context::Check::Rejected => {
                    return Err(AttemptError::Local(project_context::changed()));
                }
            }
        }
        work.timing
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .ended = None;
        let waits = stall
            .as_ref()
            .map(|_| {
                stall::Requests::new(
                    &services.events,
                    services.store.client.clone(),
                    publisher.session.clone(),
                )
            })
            .transpose()?;
        let model_unit = format!(
            "model/{}/{}",
            model.provider_id.0.to_utf8().unwrap_or_default(),
            model.id.to_utf8().unwrap_or_default()
        );
        let clock = services.clock.clone();
        let attempt = work
            .attempts
            .load(std::sync::atomic::Ordering::Relaxed)
            .saturating_add(1);
        let trace = grok.then(|| {
            let id = request_id.as_lossless().as_str().unwrap_or_default();
            let digest = ring::digest::digest(&ring::digest::SHA256, id.as_bytes());
            GrokAttempt {
                started: std::time::Instant::now(),
                correlation: u64::from_be_bytes(digest.as_ref()[..8].try_into().unwrap()),
                attempt,
                handoff: handoff.clone(),
                transport: "opening",
                opened_ms: None,
                first_event_ms: None,
                first_progress_ms: None,
                first_text_ms: None,
                last_progress_ms: None,
                text_bytes: 0,
                events: 0,
                calls: 0,
                terminal: false,
                failure: None,
                status: None,
            }
        });
        let mut meter = services.generation.start(
            publisher.session.clone(),
            request_id,
            attempt,
            model,
            Arc::new(move || clock.nanos()),
        );
        meter.waiting(services.clock.nanos());
        *work.meter.lock().unwrap_or_else(|error| error.into_inner()) = Some(meter);
        let mut ended = EndOnExit {
            grok: trace,
            work: work.clone(),
            clock: services.clock.clone(),
            outcome: super::generation_meter::Outcome::Cancelled,
        };
        let result = async {
            let (limit, history_room) = match &work.measured {
                Some(measured) => measured.output_limit(request).map_err(AttemptError::opening)?,
                None => (request.generation.max_tokens, 0),
            };
            let fitted;
            let request = if limit == request.generation.max_tokens {
                request
            } else {
                let mut changed = request.clone();
                changed.generation.max_tokens = limit;
                fitted = changed;
                &fitted
            };
            let opening = Box::pin(services.executor.stream_observed(request, handoff.clone()));
            let mut async_shells = work.async_shells.clone();
            let started = std::time::Instant::now();
            let limits = GrokLimits::new(seconds);
            let mut progress = started;
            let provider_stalled = async || {
                if let Some(stall) = &stall {
                    stall.record("provider.stalled", &model_unit).await?;
                }
                if grok {
                    let sent = handoff.state().sends > 0;
                    tracing::warn!(route = %request.model.route.id, sent, elapsed_ms = started.elapsed().as_millis() as u64, "Grok attempt deadline reached");
                    let (message, kind) = if sent {
                        ("Grok did not finish before the deadline. The request may have reached the provider. Check the outcome before retrying.", "unknown-outcome")
                    } else {
                        ("Grok did not connect before the deadline. No request was sent. Check the connection and retry.", "open")
                    };
                    return Ok(ycoding_ai::Error::transport(message, kind));
                }
                Ok::<_, AttemptError>(ycoding_ai::Error::transport(format!("Provider stream stalled: no events for {seconds} seconds"), "read"))
            };
            let mut stream = match &stall {
                _ if grok => match crate::exec::timeout(limits.idle, opening).await {
                    Ok(result) => result.map_err(AttemptError::opening)?,
                    Err(_) => return Err(AttemptError::opening(provider_stalled().await?)),
                },
                Some(stall) => match stall::Activity::new(services.clock.clone()).watch(opening, stall.seconds.saturating_mul(1000), || std::future::ready(Ok(false)), None).await? { Some(result) => result.map_err(AttemptError::opening)?, None => return Err(AttemptError::opening(provider_stalled().await?)) },
                None => opening.await.map_err(AttemptError::opening)?,
            };
            if let Some(trace) = &mut ended.grok {
                trace.opened_ms = Some(trace.started.elapsed().as_millis() as u64);
                trace.transport = stream.transport_name();
            }
            loop {
                let remaining = limits.remaining(started.elapsed(), progress.elapsed());
                if grok && remaining.is_zero() {
                    return Err(AttemptError::Provider { failure: provider_stalled().await?, stream: true });
                }
                let next_event = async {
                    let mut next = std::pin::pin!(stream.next());
                    while let Some(delay) = publisher.pending_flush_delay_ms(services.clock.now()) {
                        if delay > 0 {
                            let sleep = std::pin::pin!(crate::exec::sleep(std::time::Duration::from_millis(delay)));
                            if let futures_util::future::Either::Left((event, _)) = futures_util::future::select(next.as_mut(), sleep).await {
                                return Ok::<_, AttemptError>(event);
                            }
                        }
                        Arc::get_mut(publisher)
                            .expect("publisher is exclusive between diagnostics")
                            .flush_due(services.clock.now())
                            .await
                            .map_err(AttemptError::Local)?;
                    }
                    Ok(next.await)
                };
                let event = match &stall {
                    _ if grok => match crate::exec::timeout(remaining, next_event).await {
                        Ok(result) => result?,
                        Err(_) => Err(provider_stalled().await?),
                    },
                    Some(stall) => match stall::Activity::new(services.clock.clone())
                        .watch(
                            next_event,
                            stall.seconds.saturating_mul(1000),
                            || std::future::ready(Ok(false)),
                            None,
                        )
                        .await?
                    {
                        Some(result) => result?,
                        None => Err(provider_stalled().await?),
                    },
                    None => next_event.await?,
                };
                let reported = match &event {
                    Ok(Some(llm::Event::StepFinish { finish, .. } | llm::Event::Finish(finish))) => finish.usage.clone(),
                    _ => None,
                }.or_else(|| stream.reported_usage());
                if let Some(reported) = reported {
                    *work.latest_usage.lock().unwrap_or_else(|error| error.into_inner()) = Some(reported);
                }
                let event = event.map_err(|failure| AttemptError::Provider {
                    failure,
                    stream: true,
                })?;
                let Some(event) = event else { break };
                if let Some(meter) = work
                    .meter
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .as_mut()
                {
                    meter.observe(&event, services.clock.nanos());
                }
                {
                    let mut timing = work
                        .timing
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    let output = match &event {
                        llm::Event::TextDelta(delta) | llm::Event::ReasoningDelta(delta) => {
                            !delta.text.is_empty()
                        }
                        llm::Event::ToolInputDelta { text, .. } => !text.is_empty(),
                        llm::Event::ToolCall(_) => true,
                        _ => false,
                    };
                    if let Some(trace) = &mut ended.grok {
                        trace.observe(&event, output);
                    }
                    if output {
                        if grok {
                            progress = std::time::Instant::now();
                        }
                        timing
                            .first_output
                            .get_or_insert_with(std::time::Instant::now);
                    }
                    if matches!(event, llm::Event::StepFinish { .. } | llm::Event::Finish(_)) {
                        timing.ended.get_or_insert_with(std::time::Instant::now);
                    }
                }
                if work.continuation_used
                    && !publisher.evidence
                    && let llm::Event::ProviderError {
                        message,
                        context_overflow: false,
                        ..
                    } = &event
                {
                    return Err(AttemptError::opening(ycoding_ai::Error::new(
                        provider_error::Reason::InvalidRequest,
                        message.to_utf8().unwrap_or_default(),
                    )));
                }
                let local_tool_event = match &event {
                    llm::Event::ToolInputStart(input) => input.provider_executed != Some(true),
                    llm::Event::ToolInputDelta { id, .. }
                    | llm::Event::ToolInputError { id, .. } => !publisher.provider_tool(id),
                    llm::Event::ToolInputEnd(input) => !publisher.provider_tool(&input.id),
                    llm::Event::ToolCall(call) => call.provider_executed != Some(true),
                    _ => false,
                };
                if work.text_only && !publisher.reject_local_tools && local_tool_event {
                    return Err(error(
                        "provider.invalid-output",
                        "Provider called a tool during a text-only step",
                    )
                    .into());
                }
                if !consumption.observed && !consumption.ids.is_empty() {
                    consumption.observed = true;
                    publisher
                        .enqueue_event(
                            None,
                            "session.input.consumed",
                            ObjectEncoder::new()
                                .field("inputIDs", &consumption.ids.to_vec())
                                .finish(),
                            services.clock.now(),
                        )
                        .await?;
                }
                if matches!(
                    event,
                    llm::Event::ProviderError {
                        context_overflow: true,
                        ..
                    }
                ) && !publisher.evidence
                    && rejected_before_effects(request, publisher, true)
                {
                    work.overflow
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
                let settled = matches!(event, llm::Event::StepFinish { .. });
                let output = Arc::get_mut(publisher).expect("publisher is exclusive between diagnostics");
                let call = Box::pin(output.push(event, services.clock.now())).await?;
                if let (Some(shells), Some(call)) = (&mut async_shells, &call) {
                    if shells.duplicate(call) {
                        output.enqueue("session.tool.failed", ObjectEncoder::new()
                            .field("callID", &call.id)
                            .field("executed", &false)
                            .field("error", &ycoding_schema::session_error::Error {
                                r#type: "tool.execution".into(),
                                message: "Duplicate call or background command; the work was not started again.".into(),
                            }).finish(), services.clock.now()).await?;
                        continue;
                    }
                    if call.name.as_str() == Some("wait") {
                        output.waits.push(call.clone());
                        continue;
                    }
                }
                if settled {
                    let (request, work, publisher) = (request.clone(), work.clone(), publisher.clone());
                    let local = self.clone();
                    crate::exec::spawn_read_blocking(move || local.publish_diagnostics(&request, &publisher, &work))
                        .await.map_err(|_| Error::from(ycoding_store::Error::Closed))??;
                }
                if let Some(call) = call {
                    if request.tools.is_empty() {
                        return Err(error(
                            "provider.invalid-output",
                            "Provider called a tool while tools were disabled",
                        )
                        .into());
                    }
                    publisher.settle().await?;
                    let tools = tools.clone();
                    let store = services.store.clone();
                    let clock = services.clock.clone();
                    let session = publisher.session.clone();
                    let assistant = publisher.assistant.clone();
                    let cancellation = work.cancellation.clone();
                    let stall = stall.clone();
                    let waits = waits.clone();
                    let agent = agent.clone();
                    let progress_work = work.clone();
                    let attribution = work.attribution.clone();
                    let progress_events = self.0.services.events.clone();
                    let progress_location = self.0.services.location.clone();
                    let shell_jobs = self.0.shell_jobs.clone().filter(|_| async_shells.is_some() && react::background_shell(&call));
                    work.tasks.lock().await.spawn(async move {
                        let activity = stall::Activity::new(clock.clone());
                        let progress_activity = activity.clone();
                        let call_cancellation = code_mode::Cancellation::default();
                        let _cancel_on_drop = stall::CancelOnDrop(call_cancellation.clone());
                        let progress_session = session.clone();
                        let progress_assistant = assistant.clone();
                        let progress_call = call.id.clone();
                        let progress_callback_work = progress_work.clone();
                        let invocations = (call.name.as_str() == Some("execute")).then(|| {
                            Arc::new(publisher::Invocations::new(
                                store.clone(),
                                session.clone(),
                                assistant.clone(),
                                call.id.clone(),
                            ))
                        });
                        let invocation_settled = invocations.as_ref().map(|invocations| {
                            let invocations = invocations.clone();
                            let clock = clock.clone();
                            Arc::new(move |invocation| {
                                let invocations = invocations.clone();
                                let now = clock.now();
                                Box::pin(async move {
                                    invocations.settle(invocation, now).await.map_err(|_| {
                                        "Unable to persist nested tool settlement".to_owned()
                                    })
                                })
                                    as crate::tools::context::InvocationFuture
                            }) as crate::tools::context::InvocationSink
                        });
                        let context = Context {
                            session_id: session.clone(),
                            agent,
                            source: ycoding_schema::tool_invocation::Source::Assistant(
                                ycoding_schema::tool_invocation::AssistantSource {
                                    message_id: assistant.clone(),
                                    call_id: call.id.clone(),
                                },
                            ),
                            invocation_id: call.id.clone(),
                            current: None,
                            invocation_settled,
                            history: crate::session::history::Access::for_step(history_room),
                            attribution,
                            cancellation: call_cancellation.clone(),
                            progress: Some(Arc::new(move |progress: Progress| {
                                let events = progress_events.clone();
                                let location = progress_location.clone();
                                let session = progress_session.clone();
                                let assistant = progress_assistant.clone();
                                let call = progress_call.clone();
                                let work = progress_callback_work.clone();
                                let activity = progress_activity.clone();
                                Box::pin(async move {
                                    activity.touch();
                                    if let Err(failure) = events.emit(
                                        crate::event_feed::Data::SessionToolProgress(Box::new(
                                            crate::event_feed::ephemeral::ToolProgress {
                                                session_id: session,
                                                assistant_message_id: assistant,
                                                call_id: call,
                                                structured: progress.structured,
                                                content: progress.content,
                                            },
                                        )),
                                        Some(location),
                                    ) {
                                        *work
                                            .progress_error
                                            .lock()
                                            .unwrap_or_else(|error| error.into_inner()) =
                                            Some(error("event.progress", &failure));
                                    }
                                })
                            })),
                        };
                        let mut measurement = ToolMeasurement::new();
                        let continuity_read = project_context::is_read(&call);
                        let invocation = tools
                            .invoke(
                                call.name.as_str().ok_or_else(|| {
                                    progress_work
                                        .unknown_tool
                                        .store(true, std::sync::atomic::Ordering::Release);
                                    error("tool.unknown", "Tool name is not UTF-8")
                                })?,
                                call.input,
                                context,
                            );
                        let result = match &stall {
                            Some(stall) => {
                                let wake = waits.as_ref().map(|waits| waits.lock().unwrap_or_else(|error| error.into_inner()).wake.clone());
                                let result = futures_util::select! {
                                    result = activity.watch(invocation, stall.seconds.saturating_mul(1000), || { let waits = waits.clone(); async move { match &waits { Some(waits) => stall::Requests::waiting(waits).await, None => Ok(false) } } }, wake.as_deref()).fuse() => result?,
                                    () = cancellation.cancelled().fuse() => return Err(Error::Interrupted(super::run_coordinator::InterruptReason::User)),
                                };
                                match result {
                                    Some(result) => result,
                                    None => {
                                        measurement.outcome = Some(ycoding_store::analytics::operations::Outcome::Timeout);
                                        drop(measurement);
                                        call_cancellation.cancel();
                                        let name = call.name.to_utf8().unwrap_or_default();
                                        stall.record("tool.stalled", &format!("tool/{name}")).await?;
                                        return publish(&store, &session, Some(&assistant), "session.tool.failed", ObjectEncoder::new().field("callID", &call.id).field("executed", &false).field("error", &ycoding_schema::session_error::Error { r#type: "tool.stalled".into(), message: format!("Tool {name} stopped after {} seconds without progress; its effects are unknown. Inspect the current state before retrying it.", stall.seconds).into() }).finish(), clock.now()).await;
                                    }
                                }
                            }
                            None => futures_util::select! { result = invocation.fuse() => result, () = cancellation.cancelled().fuse() => return Err(Error::Interrupted(super::run_coordinator::InterruptReason::User)), },
                        };
                        measurement.outcome = Some(match &result {
                            Ok(settlement) if settlement.error.is_none() && settlement.output.is_some() => ycoding_store::analytics::operations::Outcome::Ok,
                            Err(materialization::Error::Execution(crate::tools::registry::Failure::Cancelled)) => ycoding_store::analytics::operations::Outcome::Cancelled,
                            _ => ycoding_store::analytics::operations::Outcome::Failed,
                        });
                        drop(measurement);
                        match result {
                            Ok(settlement) => {
                                if let Some(failure) = settlement.error {
                                    if failure.r#type.as_str() == Some("tool.unknown") {
                                        progress_work
                                            .unknown_tool
                                            .store(true, std::sync::atomic::Ordering::Release);
                                    } else {
                                        progress_work
                                            .known_tool_call
                                            .store(true, std::sync::atomic::Ordering::Release);
                                    }
                                    return publish(
                                        &store,
                                        &session,
                                        Some(&assistant),
                                        "session.tool.failed",
                                        ObjectEncoder::new()
                                            .field("callID", &call.id)
                                            .field("executed", &false)
                                            .field("error", &failure)
                                            .finish(),
                                        clock.now(),
                                    )
                                    .await;
                                }
                                let mut output = settlement.output.ok_or_else(|| {
                                    error("tool.execution", "Tool result has no output")
                                })?;
                                progress_work
                                    .known_tool_call
                                    .store(true, std::sync::atomic::Ordering::Release);
                                let result = if continuity_read {
                                    let JsonValue::Object(fields) = &output.structured else {
                                        return Err(error("project.context", "Invalid Project continuity response"));
                                    };
                                    output = project_context::read_receipt(fields);
                                    Some(output.result().to_json())
                                } else {
                                    invocations.is_none().then(|| settlement.result.to_json())
                                };
                                let structured = match output.structured {
                                    JsonValue::Object(structured) => structured,
                                    value => {
                                        let mut wrapped = ycoding_schema::JsonObject::new();
                                        wrapped.insert("value".into(), value);
                                        wrapped
                                    }
                                };
                                let structured = match invocations {
                                    Some(invocations) => {
                                        invocations.finish(structured, clock.now()).await?
                                    }
                                    None => structured,
                                };
                                let result_state = shell_jobs.as_ref().and_then(|jobs| react::shell_state(jobs, &session, &call.id, &structured));
                                let success = ObjectEncoder::new()
                                    .field("callID", &call.id)
                                    .field("executed", &false)
                                    .field("structured", &structured)
                                    .field("content", &output.content)
                                    .optional("result", &result)
                                    .optional("resultState", &result_state)
                                    .finish();
                                if store.client.low_on_space()
                                    && ycoding_schema::stringify_json(&success).len()
                                        > LOW_SPACE_RESULT_BYTES
                                {
                                    return publish(
                                        &store,
                                        &session,
                                        Some(&assistant),
                                        "session.tool.failed",
                                        ObjectEncoder::new()
                                            .field("callID", &call.id)
                                            .field("executed", &false)
                                            .field(
                                                "error",
                                                &ycoding_schema::session_error::Error {
                                                    r#type: "tool.execution".into(),
                                                    message: UNSAVED_RESULT.into(),
                                                },
                                            )
                                            .finish(),
                                        clock.now(),
                                    )
                                    .await;
                                }
                                publish(
                                    &store,
                                    &session,
                                    Some(&assistant),
                                    "session.tool.success",
                                    success,
                                    clock.now(),
                                )
                                .await?;
                                if let Some(stall) = &stall { stall.resolve(call.name.as_str()).await?; }
                                Ok(())
                            }
                            Err(materialization::Error::Execution(
                                crate::tools::registry::Failure::Cancelled,
                            )) => Err(Error::Interrupted(
                                super::run_coordinator::InterruptReason::User,
                            )),
                            Err(materialization::Error::Execution(failure)) => {
                                publish(
                                    &store,
                                    &session,
                                    Some(&assistant),
                                    "session.tool.failed",
                                    ObjectEncoder::new()
                                        .field("callID", &call.id)
                                        .field("executed", &false)
                                        .field(
                                            "error",
                                            &ycoding_schema::session_error::Error {
                                                r#type: "tool.execution".into(),
                                                message: format!("{failure:?}").into(),
                                            },
                                        )
                                        .finish(),
                                    clock.now(),
                                )
                                .await
                            }
                            Err(materialization::Error::Storage(_)) => {
                                Err(error("unknown", "Tool output storage failed"))
                            }
                        }
                    });
                }
            }
            Ok(())
        }
        .await;
        if let Some(trace) = &mut ended.grok
            && let Err(AttemptError::Provider { failure, .. }) = &result
        {
            trace.failure = Some(failure.reason);
            trace.status = failure.status;
        }
        ended.outcome = if result.is_ok() {
            super::generation_meter::Outcome::Completed
        } else {
            super::generation_meter::Outcome::Failed
        };
        result
    }

    fn timing(&self, work: &Work, usage: Option<&llm::Usage>) -> Result<Option<JsonValue>, Error> {
        let mut timing = match usage::timing(usage) {
            Some(JsonValue::Object(fields)) => fields,
            _ => ycoding_schema::JsonObject::new(),
        };
        if let Some(JsonValue::Object(generation)) = work
            .meter
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .and_then(super::generation_meter::Meter::timing)
        {
            for (name, value) in generation.iter() {
                timing.insert(name.clone(), value.clone());
            }
        }
        if self.0.services.store.telemetry_enabled()? {
            let state = work
                .timing
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let now = std::time::Instant::now();
            let millis =
                |duration: std::time::Duration| JsonValue::Number(duration.as_millis() as f64);
            if let Some(first) = state.first_output {
                timing.insert(
                    "firstOutputMs".into(),
                    millis(first.duration_since(state.started)),
                );
            }
            timing.insert(
                "totalMs".into(),
                millis(state.ended.unwrap_or(now).duration_since(state.started)),
            );
            timing.insert(
                "retryWaitMs".into(),
                millis(
                    state.retry_wait
                        + state
                            .waiting
                            .map_or(std::time::Duration::ZERO, |waiting| waiting.elapsed()),
                ),
            );
        }
        let populated = timing.iter().next().is_some();
        Ok(populated.then_some(JsonValue::Object(timing)))
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_request(
        &self,
        tracked: &Tracked,
        agent: &ycoding_schema::agent::Id,
        work: &Arc<Work>,
        (settlement, outcome): (Option<&llm::Finish>, super::generation_meter::Outcome),
        costs: &[ycoding_schema::model::Cost],
        route_id: &str,
        api_model_id: &str,
        context_used: Option<f64>,
    ) -> Outcome {
        let services = &self.0.services;
        let usage = settlement.and_then(|settlement| settlement.usage.as_ref());
        let timing_work = work.clone();
        let timing_usage = usage.cloned();
        let timing = self
            .off_reactor(move |local| local.timing(&timing_work, timing_usage.as_ref()))
            .await?;
        let totals = work.request_usage(usage, costs, route_id, context_used);
        let tokens = totals.tokens();
        let reported = settlement.map(|_| {
            cache_diagnostics::reported(
                route_id,
                tracked
                    .begin
                    .model
                    .provider_id
                    .0
                    .as_str()
                    .unwrap_or_default(),
                usage,
            )
        });
        let cache_read = totals.counts[3];
        let eligible = usage.and_then(|usage| usage.input_tokens);
        let below_minimum = cache_read == 0.0
            && totals.read_reported
            && eligible.is_some_and(|input| {
                input.is_finite()
                    && input >= 0.0
                    && ycoding_ai::cache::profile(api_model_id)
                        .is_some_and(|profile| input < profile.minimum_tokens as f64)
            });
        let invalidation = {
            if settlement.is_none() {
                "provider-not-reported"
            } else if work.fallback.load(std::sync::atomic::Ordering::Relaxed) {
                "retry-fallback"
            } else if tracked.pending.default_invalidation == "compaction-reset" {
                "compaction-reset"
            } else if matches!(
                tracked.pending.default_invalidation,
                "system-prefix-changed"
                    | "tool-prefix-changed"
                    | "model-switched"
                    | "model-variant-switched"
                    | "prefix-changed"
            ) {
                tracked.pending.default_invalidation
            } else if tracked.pending.instruction_reset {
                "prefix-changed"
            } else if totals.read_reported && cache_read > 0.0 {
                "stable-hit"
            } else if reported
                .as_ref()
                .is_some_and(|reported| reported.mechanism == "none")
            {
                "cache-disabled"
            } else if !totals.read_reported {
                "provider-not-reported"
            } else if below_minimum
                && tracked.pending.default_invalidation == "provider-not-reported"
            {
                "below-minimum"
            } else {
                tracked.pending.default_invalidation
            }
        };
        let fields = provider_request::recorded_fields(
            &tracked.begin,
            &tracked
                .pending
                .clone()
                .with_context(work.exposure.evidence())
                .with_usage(totals),
            &provider_request::Completion {
                outcome,
                source: "step",
                agent,
                invalidation,
                continuation: if work.fallback.load(std::sync::atomic::Ordering::Relaxed) {
                    "fallback"
                } else if tracked.continuation.used {
                    "continued"
                } else {
                    "full"
                },
                attempts: work.attempts.load(std::sync::atomic::Ordering::Relaxed),
                cache_read_reported: settlement.map(|_| totals.read_reported),
                cache_write_reported: settlement.map(|_| totals.write_reported),
                timing,
                usage_reported: work.attempts.load(std::sync::atomic::Ordering::Relaxed) > 0
                    && totals.usage_reported,
                cost: totals.cost,
                tokens: &tokens,
                time: services.clock.now(),
            },
        )?;
        publish(
            &services.store,
            &tracked.begin.session,
            Some(&work.assistant),
            "session.provider.request.recorded",
            fields,
            services.clock.now(),
        )
        .await?;
        work.settle_model_fallback(outcome);
        Ok(())
    }

    fn is_subscription_selection(
        &self,
        selection: &ycoding_schema::model::Ref,
        saved: &[credential::Info],
    ) -> bool {
        let catalog = self.0.services.models.catalog();
        if selection.provider_id.0.as_str() == Some("antigravity")
            || catalog.uses_antigravity_cli(selection)
        {
            return true;
        }
        let integration = catalog
            .provider(&selection.provider_id)
            .and_then(|provider| provider.integration_id.as_ref().map(|id| id.as_lossless()))
            .unwrap_or(&selection.provider_id.0);
        if integration.as_str() == Some(crate::resources::auth::grok::INTEGRATION) {
            return true;
        }
        let matched_secret = |integration_id: &str| -> Option<ycoding_schema::credential::Value> {
            let relevant = saved
                .iter()
                .filter(|row| row.integration_id().as_str() == Some(integration_id))
                .collect::<Vec<_>>();
            let chosen = match selection.profile.as_ref() {
                Some(profile) => relevant.into_iter().find(|row| row.label() == &profile.0),
                None => relevant
                    .iter()
                    .find(|row| row.active())
                    .copied()
                    .or_else(|| relevant.last().copied()),
            };
            chosen.and_then(|row| row.secret().domain().ok())
        };
        if integration.as_str() == Some("openai")
            && matches!(
                matched_secret("openai"),
                Some(ycoding_schema::credential::Value::OAuth(oauth))
                    if matches!(
                        oauth.method_id.as_lossless().as_str(),
                        Some("chatgpt-browser" | "chatgpt-headless")
                    )
            )
        {
            return true;
        }
        if integration.as_str() == Some(crate::resources::auth::claude::PROVIDER_ID) {
            if let Some(secret) = matched_secret(crate::resources::auth::claude::PROVIDER_ID)
                && crate::resources::auth::claude::credential_source(&secret).is_some()
            {
                return true;
            }
            if catalog
                .get(
                    &selection.provider_id,
                    &selection.id,
                    selection.profile.as_ref(),
                    saved,
                )
                .is_some_and(|model| {
                    model.package.as_ref().and_then(LosslessString::as_str)
                        == Some(crate::resources::auth::claude::sdk::PACKAGE)
                })
            {
                return true;
            }
        }
        false
    }

    fn next_fallback(
        &self,
        primary: &ycoding_schema::model::Ref,
        attempted: &ycoding_schema::model::Ref,
        tried: &[ycoding_schema::model::Ref],
        saved: &[credential::Info],
    ) -> Option<ycoding_schema::model::Ref> {
        if self.0.standalone.is_some()
            || [primary, attempted].iter().any(|selection| {
                selection.provider_id.0.as_str() == Some(crate::resources::auth::grok::INTEGRATION)
            })
        {
            return None;
        }
        let chain = fallback_chain(self.0.services.configuration.as_ref()?, primary);
        let primary_subscription = self.is_subscription_selection(primary, saved);
        chain.into_iter().find(|candidate| {
            candidate != attempted
                && candidate.provider_id.0.as_str()
                    != Some(crate::resources::auth::grok::INTEGRATION)
                && !tried.contains(candidate)
                && (!primary_subscription || self.is_subscription_selection(candidate, saved))
        })
    }

    async fn start_step(
        &self,
        local: &Local,
        id: &session::Id,
        agent: &ycoding_schema::agent::Id,
        model: &ycoding_schema::model::Ref,
    ) -> Result<session_message::Id, Error> {
        let services = &local.0.services;
        let assistant = session_message::Id::from_event(&projector::random_event_id()?);
        let work = Arc::new(Work::new(
            assistant.clone(),
            Attribution::Unset,
            0,
            false,
            false,
            capture_snapshot(services).await,
        ));
        self.0
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(id.clone(), work.clone());
        publish(
            &services.store,
            id,
            Some(&assistant),
            "session.step.started",
            ObjectEncoder::new()
                .field("agent", agent)
                .field("model", model)
                .optional("snapshot", &work.start_snapshot)
                .finish(),
            services.clock.now(),
        )
        .await?;
        Ok(assistant)
    }

    /// Moves a request that does not fit on to the next fallback model, or ends its step with the
    /// reason. The input stays in the Session either way.
    async fn over_limit(
        &self,
        local: &Local,
        input: OverLimit<'_>,
        route: &mut Route,
        restart: &mut Option<Restart>,
    ) -> Result<(), Error> {
        if route.current.is_some()
            && let Some(next) = input.next
        {
            let assistant = match restart.take() {
                Some(restart) => restart.assistant,
                None => {
                    self.start_step(local, input.session, input.agent, input.selection)
                        .await?
                }
            };
            route.fallback_metric = local
                .reroute(Reroute {
                    session: input.session,
                    agent: input.agent,
                    assistant: &assistant,
                    from: input.selection,
                    to: next,
                    failure: &input.failure,
                    abandoned: None,
                })
                .await?;
            route.tried.push(input.selection.clone());
            route.current = Some(next.clone());
            route.primary = Some(input.primary.clone());
            *restart = Some(Restart {
                assistant,
                attempts: 0,
                pending: None,
                usage: AttemptUsage::default(),
            });
            return Ok(());
        }
        if restart.take().is_none() {
            self.start_step(local, input.session, input.agent, input.selection)
                .await?;
        }
        let work = self
            .0
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(input.session)
            .cloned();
        if let Some(work) = work {
            local
                .fail_abandoned(input.session, &work, &input.failure)
                .await?;
        }
        self.remove(input.session);
        Err(input.failure)
    }

    pub fn decisions(&self) -> Option<&DecisionEngine> {
        self.0.recall.as_ref()?.ranking.as_ref()
    }

    async fn reroute(&self, input: Reroute<'_>) -> Result<Option<Metric>, Error> {
        let services = &self.0.services;
        if let Some(engine) = self.decisions() {
            engine.needed(
                input.session,
                workflows::CHILD_MODEL,
                &workflows::model_name(input.to),
            );
        }
        let now = services.clock.now();
        let failure = match input.failure {
            Error::Runner(error) => error.clone(),
            failure => ycoding_schema::session_error::Error {
                r#type: "unknown".into(),
                message: failure.to_string().into(),
            },
        };
        let abandoned = match input.abandoned {
            Some((tracked, work)) => {
                let (costs, route_id) = work
                    .recording
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .as_ref()
                    .map(|recording| (recording.costs.clone(), recording.route_id.clone()))
                    .unwrap_or_default();
                let totals = work.request_usage(None, &costs, &route_id, None);
                let begin = provider_request::Begin {
                    connection_identity_digest: None,
                    ..tracked.begin.clone()
                };
                Some(event(
                    input.session,
                    Some(input.assistant),
                    "session.provider.request.recorded",
                    provider_request::recorded_fields(
                        &begin,
                        &tracked
                            .pending
                            .clone()
                            .with_context(work.exposure.evidence())
                            .with_usage(totals),
                        &provider_request::Completion {
                            outcome: super::generation_meter::Outcome::Failed,
                            source: "step",
                            agent: input.agent,
                            invalidation: "retry-fallback",
                            continuation: "fallback",
                            attempts: work.attempts.load(std::sync::atomic::Ordering::Relaxed),
                            cache_read_reported: Some(totals.read_reported),
                            cache_write_reported: Some(totals.write_reported),
                            timing: None,
                            usage_reported: totals.usage_reported,
                            cost: totals.cost,
                            tokens: &totals.tokens(),
                            time: now,
                        },
                    )?,
                    now,
                )?)
            }
            None => None,
        };
        let rerouted = event(
            input.session,
            Some(input.assistant),
            "session.step.rerouted",
            ObjectEncoder::new()
                .field("model", input.to)
                .field("error", &failure)
                .finish(),
            now,
        )?;
        let incident = crate::model_incident::record::FallbackInput {
            session_id: input.session.clone(),
            agent: input.agent.clone(),
            from: input.from.clone(),
            to: input.to.clone(),
            category: failure.r#type.clone(),
            time: now,
        };
        let metric = if failure.r#type.as_str() == Some("provider.quota") {
            Metric::QuotaModelFallback
        } else {
            Metric::ModelFallback
        };
        let id: ycoding_schema::model_incident::Id =
            crate::tools::policy::state::decode_id("inc_", 0);
        let recorded = services
            .store
            .client
            .submit(move |tx| {
                if let Some(abandoned) = &abandoned {
                    projector::append(tx, abandoned)?;
                }
                projector::append(tx, &rerouted)?;
                crate::model_incident::record::fallback(tx, &id, &incident)
            })?
            .await?;
        if let Some((_, work)) = input.abandoned {
            work.settle_model_fallback(super::generation_meter::Outcome::Failed);
        }
        Ok(recorded.then_some(metric))
    }

    fn remove(&self, id: &session::Id) {
        self.0
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(id);
    }

    async fn fail_abandoned(&self, id: &session::Id, work: &Arc<Work>, failure: &Error) -> Outcome {
        let failed = self.fail(id, work, failure).await;
        let recording = work
            .recording
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(recording) = recording {
            let outcome = if matches!(failure, Error::Interrupted(_)) {
                super::generation_meter::Outcome::Cancelled
            } else {
                super::generation_meter::Outcome::Failed
            };
            let recorded = self
                .record_request(
                    &recording.tracked,
                    &recording.agent,
                    work,
                    (None, outcome),
                    &recording.costs,
                    &recording.route_id,
                    &recording.api_model_id,
                    None,
                )
                .await;
            if recorded.is_err() {
                tracing::warn!(reason = "abandoned-request", "Provider accounting gap");
            }
        }
        failed
    }

    async fn fail(&self, id: &session::Id, work: &Work, failure: &Error) -> Outcome {
        let services = &self.0.services;
        let assistant_id = work.assistant.clone();
        let Some((_, session_message::Info::Assistant(assistant))) = self
            .off_reactor(move |local| Ok(local.0.services.store.message(&assistant_id)?))
            .await?
        else {
            return Ok(());
        };
        if assistant.time.completed.is_some() {
            return Ok(());
        }
        let failure = match failure {
            Error::Runner(error) => error.clone(),
            Error::Interrupted(_) => ycoding_schema::session_error::Error {
                r#type: "aborted".into(),
                message: "Step interrupted".into(),
            },
            _ => ycoding_schema::session_error::Error {
                r#type: "unknown".into(),
                message: failure.to_string().into(),
            },
        };
        if failure.r#type.as_str() == Some(crate::session::run_coordinator::DISK_FULL)
            && let Some(reason) = failure.message.as_str()
        {
            work.live_draft.show_unsaved(format!("\n\n{reason}").into());
        }
        publisher::flush_live_draft(
            &services.store,
            &services.events,
            &services.location,
            id,
            &work.assistant,
            &work.live_draft,
            services.clock.now(),
        )
        .await?;
        self.fail_unsettled(id, work, &failure).await?;
        let mut fields = self
            .snapshot_end(work, ObjectEncoder::new().field("error", &failure))
            .await
            .finish();
        let settled = work
            .usage
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        let totals = settled.or_else(|| {
            let recording = work
                .recording
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let (costs, route_id) = recording.as_ref().map_or((&[][..], ""), |recording| {
                (recording.costs.as_slice(), recording.route_id.as_str())
            });
            let totals = work
                .prior_route_usage
                .add(work.request_usage(None, costs, route_id, None));
            (totals.cost.is_some() || totals.counts != [0.0; 5])
                .then(|| totals.fields(ObjectEncoder::new()).finish())
        });
        if let (JsonValue::Object(fields), Some(JsonValue::Object(usage))) = (&mut fields, totals) {
            for (key, value) in usage.iter() {
                fields.insert(key.clone(), value.clone());
            }
        }
        publish(
            &services.store,
            id,
            Some(&work.assistant),
            "session.step.failed",
            fields,
            services.clock.now(),
        )
        .await
    }

    async fn report_space_wait<T>(&self, id: &session::Id, turn: impl Future<Output = T>) -> T {
        let client = &self.0.services.store.client;
        let mut turn = std::pin::pin!(turn);
        let mut shown = false;
        let mut location = None;
        loop {
            let tick = std::pin::pin!(crate::exec::sleep(SPACE_NOTICE_TICK));
            let done = match futures_util::future::select(turn.as_mut(), tick).await {
                futures_util::future::Either::Left((done, _)) => Some(done),
                futures_util::future::Either::Right(_) => None,
            };
            let waiting = done.is_none() && client.waiting_for_space();
            if waiting || shown {
                if location.is_none() {
                    location = self
                        .0
                        .services
                        .store
                        .get_async(id)
                        .await
                        .ok()
                        .flatten()
                        .map(|info| info.location);
                }
                shown = waiting;
                let status = if waiting {
                    session_status_event::Info::Retry(Box::new(session_status_event::RetryInfo {
                        attempt: compaction::non_negative(0),
                        message: WAITING_FOR_SPACE.into(),
                        action: None,
                        next: compaction::non_negative(self.0.services.clock.now()),
                    }))
                } else {
                    session_status_event::Info::Busy
                };
                let data = crate::event_feed::Data::SessionStatus(Box::new(
                    session_status_event::StatusData {
                        session_id: id.clone(),
                        status,
                    },
                ));
                if let Err(cause) = self.0.services.events.emit(data, location.clone()) {
                    tracing::warn!(error = %cause, "Failed to publish the wait for disk space");
                }
            }
            if let Some(done) = done {
                return done;
            }
        }
    }

    async fn record_unstarted_ending(
        &self,
        id: &session::Id,
        failure: &ycoding_schema::session_error::Error,
    ) -> Outcome {
        let services = &self.0.services;
        let session = id.clone();
        let (last, previous) = self
            .off_reactor(move |local| {
                let store = &local.0.services.store;
                Ok((
                    store.recent(&session, 1)?.pop(),
                    store.latest(&session, "assistant")?,
                ))
            })
            .await?;
        if let Some(session_message::Info::Assistant(last)) = &last
            && last.error.as_ref().is_some_and(|said| said == failure)
        {
            return Ok(());
        }
        let (agent, model) = match previous {
            Some(session_message::Info::Assistant(previous)) => (previous.agent, previous.model),
            _ => {
                let session = id.clone();
                let Some((info, saved)) = self
                    .off_reactor(move |local| {
                        let services = &local.0.services;
                        let saved = services
                            .credentials
                            .all()
                            .map_err(|_| error("provider.auth", "Credentials could not be read"))?;
                        Ok(services.store.get(&session)?.map(|info| (info, saved)))
                    })
                    .await?
                else {
                    return Ok(());
                };
                let agents = services.agents.snapshot();
                let agent = agents.resolve(info.agent.as_ref());
                let Some(chosen) = agent.map(|agent| agent.id.clone()).or(info.agent.clone())
                else {
                    return Ok(());
                };
                let Some(model) = info
                    .model
                    .clone()
                    .or_else(|| agent.and_then(|agent| agent.model.clone()))
                    .or_else(|| services.models.catalog().default_selection(&saved))
                else {
                    return Ok(());
                };
                (chosen, model)
            }
        };
        let assistant = session_message::Id::from_event(&projector::random_event_id()?);
        let now = services.clock.now();
        let step = [
            event(
                id,
                Some(&assistant),
                "session.step.started",
                ObjectEncoder::new()
                    .field("agent", &agent)
                    .field("model", &model)
                    .finish(),
                now,
            )?,
            event(
                id,
                Some(&assistant),
                "session.step.failed",
                ObjectEncoder::new().field("error", failure).finish(),
                now,
            )?,
        ];
        projector::closing_write(&services.store.client, move |tx| {
            for event in &step {
                projector::append(tx, event)?;
            }
            Ok(())
        })
        .await?;
        Ok(())
    }

    async fn snapshot_end(&self, work: &Work, fields: ObjectEncoder) -> ObjectEncoder {
        let (snapshot, files, unavailable) = match self.0.services.snapshots.clone() {
            Some(snapshots) => {
                let start = work.start_snapshot.clone();
                crate::exec::spawn_blocking(move || {
                    let end = snapshots.capture();
                    let files = start
                        .as_ref()
                        .zip(end.as_ref())
                        .and_then(|(from, to)| snapshots.files(from, to).ok());
                    let unavailable = (start.is_none() || end.is_none())
                        .then(|| snapshots.unavailable())
                        .flatten()
                        .map(LosslessString::from);
                    (end, files, unavailable)
                })
                .await
                .unwrap_or_default()
            }
            None => (None, None, None),
        };
        fields
            .optional("snapshot", &snapshot)
            .optional("files", &files)
            .optional("snapshotUnavailable", &unavailable)
    }

    async fn observe_context(
        &self,
        id: &session::Id,
        limit: Option<u64>,
        step: u64,
        recovery: bool,
    ) -> Outcome {
        let services = &self.0.services;
        let observed = self
            .read_session(id, |store, id| Ok(store.observation_state(id)?))
            .await?;
        let (state, team) = if services
            .analysis
            .as_ref()
            .is_some_and(|analysis| analysis.contains(id))
        {
            (None, None)
        } else {
            let shells = if let Some(jobs) = &self.0.shell_jobs {
                let sessions =
                    crate::session::index::once_recovered(|| services.store.index_snapshot())
                        .await?;
                Some(jobs.shell_observation(|owner| {
                    owner == id
                        || sessions.root_id_of(owner.as_lossless()) == Some(id.as_lossless())
                }))
            } else {
                None
            };
            let owner = id.clone();
            let state = self
                .off_reactor(move |local| {
                    live_state::load_with_shell_jobs(
                        &local.0.services.store.client,
                        &owner,
                        || {
                            local
                                .0
                                .services
                                .guardrails
                                .snapshot(&owner)
                                .map(|snapshot| live_state::Source {
                                    sequence: snapshot.sequence,
                                    digest: snapshot.digest,
                                })
                        },
                        shells.as_ref(),
                    )
                    .map_err(|_| error("session.state", "Session state could not be loaded"))
                })
                .await?;
            let text = state.model_text();
            let team = match state.team_view {
                Some(view) => Some(view.text),
                None if observed.has(history::Source::TeamView) => Some(
                    orchestration::render_team_observation(&[], orchestration::TEAM_VIEW_BYTES)
                        .text,
                ),
                None => None,
            };
            (Some(text), team)
        };
        let step_limit = if recovery {
            None
        } else if limit.is_some_and(|limit| step >= limit) {
            Some(max_steps::PROMPT)
        } else if observed.has(history::Source::StepLimit) {
            Some(max_steps::RESET_PROMPT)
        } else {
            None
        };
        let observations = [
            (history::Source::SessionState, state),
            (history::Source::TeamView, team),
            (history::Source::StepLimit, step_limit.map(str::to_owned)),
        ];
        for (source, text) in observations {
            let Some(text) = text.filter(|text| {
                observed
                    .text(source)
                    .and_then(|latest| latest.to_utf8().ok())
                    .as_deref()
                    != Some(text.as_str())
            }) else {
                continue;
            };
            publish(
                &services.store,
                id,
                None,
                "session.context.observed",
                ObjectEncoder::new()
                    .field("source", source.as_str())
                    .field("text", text.as_str())
                    .finish(),
                services.clock.now(),
            )
            .await?;
        }
        Ok(())
    }
    async fn fail_unsettled(
        &self,
        id: &session::Id,
        work: &Work,
        failure: &ycoding_schema::session_error::Error,
    ) -> Outcome {
        let services = &self.0.services;
        let assistant_id = work.assistant.clone();
        let Some((_, session_message::Info::Assistant(assistant))) = self
            .off_reactor(move |local| Ok(local.0.services.store.message(&assistant_id)?))
            .await?
        else {
            return Ok(());
        };
        for part in &assistant.content {
            if let session_message::AssistantContent::Tool(tool) = part
                && matches!(
                    tool.state,
                    session_message::ToolState::Streaming(_)
                        | session_message::ToolState::Running(_)
                )
            {
                publish(
                    &services.store,
                    id,
                    Some(&work.assistant),
                    "session.tool.failed",
                    ObjectEncoder::new()
                        .field("callID", &tool.id)
                        .field("executed", &(tool.executed == Some(true)))
                        .field("error", failure)
                        .finish(),
                    services.clock.now(),
                )
                .await?;
            }
        }
        Ok(())
    }
    fn cleanup(&self, id: session::Id, outcome: Outcome) -> RunFuture {
        let local = self.clone();
        Box::pin(async move {
            let failed = outcome.is_err();
            let lifecycle = local.remove_harness_run(&id);
            let abandoned = failed
                || local
                    .0
                    .active
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .contains_key(&id);
            let acp = local.release_acp_run(&id, abandoned);
            let cancel_acp = async {
                if let Some(run) = acp {
                    run.lock().await.cancel().await;
                }
            };
            let cancel_claude = async {
                if abandoned
                    && let Some(sdk) = local
                        .0
                        .services
                        .claude
                        .as_ref()
                        .and_then(|host| host.accounts.sdk())
                {
                    sdk.cancel(id.as_lossless()).await;
                }
            };
            let cleanup = async {
                let work = local
                    .0
                    .active
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(&id);
                if let Some(work) = work {
                    work.cancellation.cancel();
                    work.settle_handoff(LessonTransport::Aborted).await;
                    let mut tasks = work.tasks.lock().await;
                    tasks.abort_all();
                    let mut failure = outcome.clone().err().unwrap_or_else(|| {
                        error("aborted", "Step ownership ended before settlement")
                    });
                    while let Some(result) = tasks.join_next().await {
                        match result {
                            Ok(Err(error)) if !matches!(error, Error::Interrupted(_)) => {
                                failure = error
                            }
                            Err(error_) if !error_.is_cancelled() => failure = Error::Panicked,
                            _ => {}
                        }
                    }
                    drop(tasks);
                    if let Err(error) = work.queue.settle().await
                        && !failed
                    {
                        failure = error;
                    }
                    local.fail_abandoned(&id, &work, &failure).await?;
                }
                Ok(())
            };
            let (cleanup, (), ()) = futures_util::join!(cleanup, cancel_acp, cancel_claude);
            let title = local.settle_title(&id, failed).await;
            let cleaned = cleanup.and(title);
            let recorded = match lifecycle {
                Some(lifecycle) => {
                    local
                        .finish_harness_run(&id, &lifecycle, &outcome.and(cleaned.clone()))
                        .await
                }
                None => Ok(()),
            };
            cleaned.and(recorded)
        })
    }
}

impl Local {
    /// Take ownership of the Session's ACP run for one drain, closing parked runs that
    /// exceeded the idle period or the parked-connection cap.
    fn claim_acp_run(&self, id: &session::Id) -> ActiveAcpRun {
        let mut slots = self
            .0
            .active_acp
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let run = slots.entry(id.clone()).or_insert_with(|| AcpSlot {
            run: Arc::new(maitake_sync::Mutex::new(antigravity::Run::default())),
            idle_since: None,
        });
        run.idle_since = None;
        let run = run.run.clone();
        let mut parked = slots
            .iter()
            .filter_map(|(id, slot)| slot.idle_since.map(|since| (since, id.clone())))
            .collect::<Vec<_>>();
        parked.sort();
        let excess = parked.len().saturating_sub(ACP_PARKED);
        let evicted = parked
            .into_iter()
            .enumerate()
            .filter(|(index, (since, _))| *index < excess || since.elapsed() >= ACP_IDLE)
            .filter_map(|(_, (_, id))| slots.remove(&id))
            .collect::<Vec<_>>();
        drop(slots);
        if !evicted.is_empty() {
            crate::exec::spawn(async move {
                for slot in evicted {
                    slot.run.lock().await.cancel().await;
                }
            })
            .detach();
        }
        run
    }

    /// End a drain's ownership of the ACP run: a settled drain parks it for the next turn,
    /// while a failed or interrupted drain returns it to be closed.
    fn release_acp_run(&self, id: &session::Id, abandoned: bool) -> Option<ActiveAcpRun> {
        let mut slots = self
            .0
            .active_acp
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if abandoned {
            return slots.remove(id).map(|slot| slot.run);
        }
        if let Some(slot) = slots.get_mut(id) {
            slot.idle_since = Some(std::time::Instant::now());
        }
        None
    }

    pub async fn shutdown(&self) {
        *self.harness_marks() = Default::default();
        let slots = {
            let mut active = self
                .0
                .active_acp
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            std::mem::take(&mut *active)
        };
        for (_, slot) in slots {
            slot.run.lock().await.cancel().await;
        }
    }

    pub async fn prune_idle_acp(&self) {
        self.harness_marks().prune();
        let evicted = {
            let mut slots = self
                .0
                .active_acp
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let expired = slots
                .iter()
                .filter_map(|(id, slot)| {
                    slot.idle_since
                        .filter(|since| since.elapsed() >= ACP_IDLE)
                        .map(|_| id.clone())
                })
                .collect::<Vec<_>>();
            expired
                .into_iter()
                .filter_map(|id| slots.remove(&id))
                .collect::<Vec<_>>()
        };
        for slot in evicted {
            slot.run.lock().await.cancel().await;
        }
        if let Some(host) = &self.0.services.claude {
            host.accounts.prune_idle().await;
        }
    }

    pub async fn retire_session(&self, id: &session::Id) {
        self.harness_marks().take(id);
        self.0.services.store.pipeline.checked.take(id);
        let acp = self.release_acp_run(id, true);
        let cancel_acp = async {
            if let Some(run) = acp {
                run.lock().await.cancel().await;
            }
        };
        let cancel_claude = async {
            if let Some(sdk) = self
                .0
                .services
                .claude
                .as_ref()
                .and_then(|host| host.accounts.sdk())
            {
                sdk.cancel(id.as_lossless()).await;
            }
        };
        futures_util::join!(cancel_acp, cancel_claude);
    }
}

impl execution::Runner for Local {
    fn prepare_input(&self, input: session_pending::Message) -> execution::PrepareInputFuture<'_> {
        let resolver = self.0.services.skill_resolver.clone();
        let standalone = self.0.standalone.clone();
        Box::pin(async move {
            if let Some(state) = standalone {
                self.off_reactor(move |_| state.assert_current()).await?;
                if let session_pending::Message::User(user) = &input
                    && user
                        .data
                        .files
                        .as_ref()
                        .is_some_and(|files| !files.is_empty())
                {
                    return Err(error(
                        "scope.unavailable",
                        "Attachments are unavailable in standalone scope",
                    ));
                }
                return Ok(input);
            }
            let session_pending::Message::User(mut user) = input else {
                return Ok(input);
            };
            let Some(resolver) = resolver else {
                return Ok(session_pending::Message::User(user));
            };
            let catalog = resolver
                .list()
                .await
                .map_err(|_| error("skill.unavailable", "Session skills could not be listed"))?;
            let available = catalog
                .iter()
                .map(|skill| skill.id.clone())
                .collect::<Vec<_>>();
            let mentioned = skill::mentions(
                &super::shared_context::task_text(&user.data.text, user.data.metadata.as_ref()),
                &available,
            );
            if mentioned.is_empty() {
                return Ok(session_pending::Message::User(user));
            }
            let selected = skill::selected(user.data.metadata.as_ref());
            let additions = mentioned
                .iter()
                .filter(|id| !selected.contains(id))
                .filter_map(|id| catalog.iter().find(|candidate| &candidate.id == id))
                .map(|skill| {
                    ObjectEncoder::new()
                        .field("id", &skill.id)
                        .field("name", &skill.name)
                        .optional(
                            "textMention",
                            &(user.delivery == ycoding_schema::session_delivery::Delivery::Queue)
                                .then_some(true),
                        )
                        .finish()
                })
                .filter_map(|value| match value {
                    JsonValue::Object(object) => Some(JsonValue::Object(object)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            if additions.is_empty() {
                return Ok(session_pending::Message::User(user));
            }
            let metadata = user.data.metadata.get_or_insert_with(JsonObject::new);
            let skills = match metadata.get(&"skills".into()) {
                Some(JsonValue::Array(skills)) => skills.clone(),
                _ => Vec::new(),
            };
            let mut skills = skills;
            skills.extend(additions);
            metadata.insert("skills".into(), JsonValue::Array(skills));
            Ok(session_pending::Message::User(user))
        })
    }
    fn drain(&self, request: DrainRequest) -> RunFuture {
        let local = self.clone();
        Box::pin(async move {
            let id = request.session_id.clone();
            let turn = async {
                let outcome = local.run(request).await;
                let unstarted = match &outcome {
                    Err(Error::Runner(failure))
                        if matches!(
                            failure.r#type.as_str(),
                            Some(
                                crate::session::run_coordinator::DISK_FULL
                                    | crate::session::run_coordinator::FORK_COPYING
                                    | AGENT_NOT_FOUND
                            )
                        ) =>
                    {
                        Some(failure.clone())
                    }
                    _ => None,
                };
                if let Some(failure) = unstarted
                    && let Err(cause) = local.record_unstarted_ending(&id, &failure).await
                {
                    tracing::error!(error = %cause, "Failed to record why the turn ended");
                }
                outcome
            };
            let outcome = local.report_space_wait(&id, turn).await;
            if outcome.is_ok() {
                local.wait_title(&id).await;
            }
            outcome
        })
    }
    fn settled(&self, id: session::Id, outcome: Outcome) -> RunFuture {
        self.cleanup(id, outcome)
    }
}
impl Drain for Local {
    fn drain(&self, request: DrainRequest) -> RunFuture {
        execution::Runner::drain(self, request)
    }
    fn settled(&self, id: session::Id, outcome: Outcome) -> RunFuture {
        self.cleanup(id, outcome)
    }
}

fn model_resolution_error(
    selection: &ycoding_schema::model::Ref,
    cause: model::Error,
    package: Option<&LosslessString>,
) -> Error {
    let identity = crate::instructions::join(
        &[selection.provider_id.0.clone(), selection.id.clone()],
        "/",
    );
    let (kind, message) = match cause {
        model::Error::ProviderRetired => (
            "model.unsupported",
            crate::instructions::join(
                &[
                    ycoding_schema::provider::RETIRED_DIAGNOSTIC.into(),
                    identity,
                ],
                ": ",
            ),
        ),
        model::Error::ModelUnavailable => (
            "model.unavailable",
            crate::instructions::join(&["Model unavailable: ".into(), identity], ""),
        ),
        model::Error::VariantUnavailable => (
            "model.variant",
            crate::instructions::join(
                &[
                    "Variant unavailable for ".into(),
                    identity,
                    ": ".into(),
                    selection
                        .variant
                        .as_ref()
                        .expect("variant failure requires a selected variant")
                        .clone(),
                ],
                "",
            ),
        ),
        model::Error::UnsupportedPackage => (
            "model.unsupported",
            crate::instructions::join(
                &[
                    "Unsupported package for ".into(),
                    identity,
                    ": ".into(),
                    package.cloned().unwrap_or_else(|| "unknown".into()),
                ],
                "",
            ),
        ),
        model::Error::ClaudeCliUnavailable => (
            "model.unsupported",
            crate::resources::auth::claude::CLI_REQUIRED.into(),
        ),
        model::Error::ProfileUnavailable => (
            "model.profile",
            match selection.profile.as_ref() {
                Some(profile) => crate::instructions::join(
                    &[
                        "Profile unavailable for ".into(),
                        selection.provider_id.0.clone(),
                        ": ".into(),
                        profile.0.clone(),
                        ". Select the profile again.".into(),
                    ],
                    "",
                ),
                None => crate::instructions::join(
                    &[
                        "The active profile is unavailable for ".into(),
                        identity,
                        ". Select a compatible profile or model.".into(),
                    ],
                    "",
                ),
            },
        ),
        model::Error::InvalidSettings => (
            "model.unavailable",
            "Selected model route is unavailable".into(),
        ),
    };
    Error::Runner(ycoding_schema::session_error::Error {
        r#type: kind.into(),
        message,
    })
}

pub(crate) fn error(kind: &str, message: &str) -> Error {
    Error::Runner(ycoding_schema::session_error::Error {
        r#type: kind.into(),
        message: message.into(),
    })
}
fn ai_error(error_: ycoding_ai::Error) -> Error {
    let request_id = error_
        .http
        .as_deref()
        .and_then(|http| http.request_id.as_deref())
        .filter(|id| !id.trim().is_empty());
    tracing::warn!(
        reason = ?error_.reason,
        status = ?error_.status,
        code = ?error_.code,
        request_id = ?request_id,
        "Provider step failure"
    );
    let kind = match error_.reason {
        provider_error::Reason::Authentication => "provider.auth",
        provider_error::Reason::RateLimit => "provider.rate-limit",
        provider_error::Reason::QuotaExceeded => "provider.quota",
        provider_error::Reason::Transport => "provider.transport",
        provider_error::Reason::ProviderInternal => "provider.internal",
        provider_error::Reason::InvalidProviderOutput => "provider.invalid-output",
        provider_error::Reason::ContentPolicy => "provider.content-filter",
        provider_error::Reason::Interrupted => "provider.interrupted",
        provider_error::Reason::UnknownProvider => "provider.unknown",
        _ => "provider.invalid-request",
    };
    let base = if !error_.message.trim().is_empty() {
        error_.message.as_str()
    } else {
        match error_.reason {
            provider_error::Reason::Authentication => "Provider authentication failed",
            provider_error::Reason::RateLimit => "Provider rate limit reached",
            provider_error::Reason::QuotaExceeded => "Provider quota exhausted",
            provider_error::Reason::InvalidProviderOutput => {
                "Provider returned an invalid response"
            }
            _ => error_.message.as_str(),
        }
    };
    let mut details = Vec::new();
    if let Some(status) = error_.status {
        let code_text = status.to_string();
        if !base.contains(&code_text) {
            details.push(format!("HTTP {status}"));
        }
    }
    if let Some(code) = error_
        .code
        .as_deref()
        .filter(|code| !code.trim().is_empty())
        && !base.contains(code)
    {
        details.push(format!("code: {code}"));
    }
    if let Some(id) = request_id
        && !base.contains(id)
    {
        details.push(format!("request_id: {id}"));
    }
    let message = if details.is_empty() {
        base.to_owned()
    } else {
        format!("{base} ({})", details.join(", "))
    };
    error(kind, &message)
}
pub(crate) async fn publish(
    store: &Service,
    id: &session::Id,
    assistant: Option<&session_message::Id>,
    kind: &str,
    fields: JsonValue,
    now: i64,
) -> Outcome {
    store
        .publish(event(id, assistant, kind, fields, now)?)
        .await?;
    Ok(())
}

fn cue_match(
    session: &session::Info,
    inputs: &[ycoding_store::session::Pending],
    lifecycle: &[skill::LifecycleCue],
    metadata: &JsonObject,
) -> Option<(RecallReason, recall_schema::CueKind, Option<String>)> {
    if let Some(cue) = lifecycle
        .iter()
        .find(|cue| skill::triggered(metadata, cue.event, None))
    {
        let kind = match cue.event {
            "session.compacted" => recall_schema::CueKind::Compaction,
            "session.recovered" => recall_schema::CueKind::Recovery,
            _ => recall_schema::CueKind::Lifecycle,
        };
        return Some((RecallReason::Event, kind, Some(cue.event.to_string())));
    }
    let directory = std::path::Path::new(
        session
            .location
            .directory
            .as_lossless()
            .as_str()
            .unwrap_or_default(),
    );
    for input in inputs
        .iter()
        .filter(|input| input.type_.as_str() == Some("user"))
    {
        let Ok(message) = session_message::Id::new(input.id.clone()) else {
            continue;
        };
        let cues = command_cues().lock().unwrap_or_else(|e| e.into_inner());
        let cue = cues.get(&(
            session.id.clone(),
            message,
            input.admitted_seq,
            input.time_created,
        ));
        let command = cue.and_then(|cue| cue.command.as_ref());
        let words = command.map(|cue| cue.0.as_slice());
        if let Some(path) = cue.and_then(|cue| {
            cue.paths
                .iter()
                .filter_map(|path| path.relative(directory))
                .find(|path| skill::path_triggered(metadata, path))
        }) {
            return Some((RecallReason::Path, recall_schema::CueKind::Path, Some(path)));
        }
        if command.is_some() && skill::triggered(metadata, "command.invoked", words) {
            return Some((
                RecallReason::Command,
                recall_schema::CueKind::Command,
                words.map(|words| words.join(" ")),
            ));
        }
        if skill::triggered(metadata, "session.input.promoted", words) {
            return Some((
                RecallReason::Event,
                recall_schema::CueKind::Lifecycle,
                Some("session.input.promoted".to_string()),
            ));
        }
    }
    None
}
fn event(
    id: &session::Id,
    assistant: Option<&session_message::Id>,
    kind: &str,
    fields: JsonValue,
    now: i64,
) -> Result<ycoding_store::session::NewEvent, Error> {
    let JsonValue::Object(fields) = fields else {
        return Err(error("unknown", "Session event fields must be an object"));
    };
    let JsonValue::Object(mut data) = ObjectEncoder::new()
        .field("sessionID", id)
        .optional("assistantMessageID", &assistant.cloned())
        .finish()
    else {
        unreachable!("event data encodes an object")
    };
    for (key, value) in fields.iter() {
        data.insert(key.clone(), value.clone());
    }
    Ok(ycoding_store::session::NewEvent {
        id: projector::random_event_id()?.as_lossless().clone(),
        aggregate_id: id.as_lossless().clone(),
        created: now,
        type_: if kind == "session.provider.request.recorded" {
            if fields.get(&"measurementVersion".into()).is_some() {
                "session.provider.request.recorded.3".into()
            } else {
                "session.provider.request.recorded.2".into()
            }
        } else {
            format!("{kind}.1").into()
        },
        data: JsonValue::Object(data),
    })
}
fn finish(reason: llm::FinishReason) -> &'static str {
    match reason {
        llm::FinishReason::Stop => "stop",
        llm::FinishReason::Length => "length",
        llm::FinishReason::ToolCalls => "tool-calls",
        llm::FinishReason::ContentFilter => "content-filter",
        llm::FinishReason::Error | llm::FinishReason::Incomplete => "error",
        llm::FinishReason::Unknown => "unknown",
    }
}

fn with_usage(
    encoder: ObjectEncoder,
    settlement: &llm::Finish,
    costs: &[ycoding_schema::model::Cost],
    request: &llm::Request,
    provider: &str,
    work: &Work,
) -> ObjectEncoder {
    let (used, limit) = diagnostics::context(request, settlement);
    let totals = work.prior_route_usage.add(work.request_usage(
        settlement.usage.as_ref(),
        costs,
        &request.model.route.id,
        used.map(|value| value.get() as f64),
    ));
    let provider_cache =
        diagnostics::provider_cache(request, provider, settlement, totals, used, limit);
    totals
        .fields(encoder)
        .optional("contextLimit", &limit)
        .optional("contextUsed", &used)
        .optional("contextBreakdown", &work.context_breakdown.get().cloned())
        .field("providerCache", &provider_cache)
}

fn text<T: ycoding_schema::DomainEncode>(value: &T) -> ycoding_schema::LosslessString {
    match value.encode() {
        JsonValue::String(text) => text,
        _ => unreachable!("identifier encodes a string"),
    }
}
fn account_identity_digest(
    connection: Option<&credential::Info>,
    info: &ycoding_schema::model::Info,
    integration: &ycoding_schema::LosslessString,
) -> Option<String> {
    if let Some(connection) = connection {
        return Some(prompt_cache::sha256(&ycoding_schema::stringify_json(
            &ObjectEncoder::new()
                .field("integrationID", connection.integration_id())
                .field("credentialID", connection.id())
                .field(
                    "accountGeneration",
                    &(connection.account_generation() as f64),
                )
                .finish(),
        )));
    }
    let settings = info.settings.as_ref().map(|settings| &settings.0)?;
    let key = settings
        .get(&"apiKey".into())
        .and_then(|value| match value {
            JsonValue::String(key) if key.as_str() != Some("") => Some(value.clone()),
            _ => None,
        })?;
    Some(prompt_cache::sha256(&ycoding_schema::stringify_json(
        &ObjectEncoder::new()
            .field("namespace", "captured-auth/v1")
            .field("providerID", &info.provider_id)
            .field("integrationID", integration)
            .field(
                "material",
                &ObjectEncoder::new()
                    .field("type", "key")
                    .field("value", &key)
                    .finish(),
            )
            .optional(
                "organization",
                &settings.get(&"organization".into()).cloned(),
            )
            .optional("project", &settings.get(&"project".into()).cloned())
            .finish(),
    )))
}
fn message_id(message: &session_message::Info) -> Option<ycoding_schema::LosslessString> {
    Some(message.id().as_lossless().clone())
}
fn stateless(request: &llm::Request) -> bool {
    let Some(JsonValue::Object(options)) = request.resolved().provider_options else {
        return false;
    };
    matches!(
        options.get(&"openai".into()),
        Some(JsonValue::Object(provider))
            if provider.get(&"store".into()) == Some(&JsonValue::Bool(false))
    )
}

pub(crate) fn with_provider_field(
    target: &mut Option<JsonValue>,
    namespace: &str,
    key: &str,
    value: JsonValue,
) {
    let mut root = match target.take() {
        Some(JsonValue::Object(map)) => map,
        _ => ycoding_schema::JsonObject::new(),
    };
    let mut entry = match root.get(&namespace.into()) {
        Some(JsonValue::Object(map)) => map.clone(),
        _ => ycoding_schema::JsonObject::new(),
    };
    entry.insert(key.into(), value);
    root.insert(namespace.into(), JsonValue::Object(entry));
    *target = Some(JsonValue::Object(root));
}

fn with_openai(options: JsonValue, entries: &[(&str, JsonValue)]) -> JsonValue {
    let JsonValue::Object(fields) = options else {
        return options;
    };
    let mut result = ycoding_schema::JsonObject::new();
    for (name, value) in fields.iter() {
        let value = match (name.as_str(), value) {
            (Some("openai"), JsonValue::Object(openai)) => {
                let mut openai = openai.clone();
                for (key, entry) in entries {
                    openai.insert((*key).into(), entry.clone());
                }
                JsonValue::Object(openai)
            }
            _ => value.clone(),
        };
        result.insert(name.clone(), value);
    }
    JsonValue::Object(result)
}
fn response_id(settlement: &llm::Finish, key: &str) -> Option<ycoding_schema::LosslessString> {
    let JsonValue::Object(metadata) = settlement.provider_metadata.as_ref()? else {
        return None;
    };
    let JsonValue::Object(state) = metadata.get(&key.into())? else {
        return None;
    };
    match state.get(&"responseId".into())? {
        JsonValue::String(id) if id.as_str().is_some_and(|id| !id.is_empty()) => Some(id.clone()),
        _ => None,
    }
}
fn turn_open(settlement: &llm::Finish, key: &str) -> bool {
    let Some(JsonValue::Object(metadata)) = settlement.provider_metadata.as_ref() else {
        return false;
    };
    let Some(JsonValue::Object(state)) = metadata.get(&key.into()) else {
        return false;
    };
    state.get(&"endTurn".into()) == Some(&JsonValue::Bool(false))
}

fn connection_identity_digest(
    info: &ycoding_schema::model::Info,
    selection: &ycoding_schema::model::Ref,
    route_id: &str,
    base_url: &str,
    account_identity: Option<&str>,
    connection: Option<&credential::Info>,
) -> String {
    let setting = |name: &str| {
        info.settings
            .as_ref()
            .and_then(|settings| settings.0.get(&name.into()))
            .and_then(|value| match value {
                JsonValue::String(text) => Some(text.clone()),
                _ => None,
            })
    };
    let normalized = |url: &str| url.trim_end_matches('/').to_string();
    prompt_cache::sha256(&ycoding_schema::stringify_json(
        &ObjectEncoder::new()
            .field("provider", &info.provider_id)
            .field("model", &info.id)
            .field("apiModel", &info.model_id)
            .optional("variant", &selection.variant)
            .optional(
                "accountIdentityDigest",
                &account_identity.map(ycoding_schema::LosslessString::from),
            )
            .field("route", route_id)
            .field("endpoint", normalized(base_url).as_str())
            .optional("organization", &setting("organization"))
            .optional("project", &setting("project"))
            .optional(
                "connection",
                &connection.map(|connection| {
                    ObjectEncoder::new()
                        .field("type", "credential")
                        .field("integrationID", connection.integration_id())
                        .field("id", connection.id())
                        .field(
                            "accountGeneration",
                            &(connection.account_generation() as f64),
                        )
                        .field("generation", &(connection.generation() as f64))
                        .finish()
                }),
            )
            .field(
                "catalog",
                &ObjectEncoder::new()
                    .optional("package", &info.package)
                    .optional(
                        "baseURL",
                        &setting("baseURL")
                            .and_then(|url| url.to_utf8().ok())
                            .map(|url| {
                                ycoding_schema::LosslessString::from(normalized(&url).as_str())
                            }),
                    )
                    .finish(),
            )
            .finish(),
    ))
}
fn reroutable(failure: &ycoding_ai::Error, attempt: u32) -> bool {
    let beyond_ceiling = failure
        .retry_after_ms
        .is_some_and(|delay| delay > 120_000.0);
    !failure.context_overflow
        && match failure.reason {
            provider_error::Reason::QuotaExceeded => true,
            provider_error::Reason::RateLimit | provider_error::Reason::ProviderInternal => {
                attempt == 10 || beyond_ceiling
            }
            provider_error::Reason::Transport => attempt == 10 && !beyond_ceiling,
            _ => false,
        }
}

pub(crate) fn fallback_chain(
    configuration: &Configuration,
    primary: &ycoding_schema::model::Ref,
) -> Vec<ycoding_schema::model::Ref> {
    let Some(JsonValue::Object(chains)) = configuration.latest("model_fallbacks") else {
        return Vec::new();
    };
    let name = crate::instructions::join(&[primary.provider_id.0.clone(), primary.id.clone()], "/");
    match chains.get(&name) {
        Some(JsonValue::Array(entries)) => entries.iter().filter_map(fallback_entry).collect(),
        _ => Vec::new(),
    }
}

fn fallback_entry(value: &JsonValue) -> Option<ycoding_schema::model::Ref> {
    let JsonValue::Object(entry) = value else {
        return None;
    };
    ycoding_schema::model::Ref::decode(
        &ObjectEncoder::new()
            .field("providerID", entry.get(&"providerID".into())?)
            .field("id", entry.get(&"model".into())?)
            .optional("variant", &entry.get(&"variant".into()).cloned())
            .optional("profile", &entry.get(&"profile".into()).cloned())
            .finish(),
    )
    .ok()
}

fn rejected_before_effects(
    request: &llm::Request,
    publisher: &publisher::Publisher,
    stream: bool,
) -> bool {
    let downstream = matches!(
        request.model.route.transport,
        ycoding_ai::route::Transport::Language(_)
    ) || cache_diagnostics::subscription_context(&request.model.route.id);
    !(stream && downstream)
        && !publisher.has_tool_call()
        && !publisher.has_unsettled_provider_tool()
}

fn stale_continuation(failure: &ycoding_ai::Error) -> bool {
    let message = failure.message.to_lowercase();
    let code = failure
        .code
        .as_deref()
        .map(str::to_lowercase)
        .unwrap_or_default();
    let previous = message.contains("previous_response")
        || message.contains("previous response")
        || code.contains("previous_response");
    (previous
        && [
            "invalid",
            "expired",
            "not found",
            "not_found",
            "unknown",
            "missing",
        ]
        .iter()
        .any(|word| message.contains(word) || code.contains(word)))
        || (failure.reason == provider_error::Reason::InvalidRequest
            && !failure.context_overflow
            && (message.contains("invalid_prompt") || code == "invalid_prompt"))
}
fn without_continuation(request: &llm::Request) -> llm::Request {
    let mut request = request.clone();
    if let Some(JsonValue::Object(fields)) = &request.provider_options {
        let mut options = ycoding_schema::JsonObject::new();
        for (name, value) in fields.iter() {
            let value = match (name.as_str(), value) {
                (Some("openai"), JsonValue::Object(openai)) => {
                    let mut openai_options = ycoding_schema::JsonObject::new();
                    for (key, entry) in openai.iter().filter(|(key, _)| {
                        !matches!(
                            key.as_str(),
                            Some("previousResponseId" | "continuationInputStart")
                        )
                    }) {
                        if key.as_str() == Some("responsesWebSocket")
                            && let JsonValue::Object(ws) = entry
                        {
                            let mut ws = ws.clone();
                            ws.insert("fullReplay".into(), JsonValue::Bool(true));
                            openai_options.insert(key.clone(), JsonValue::Object(ws));
                        } else {
                            openai_options.insert(key.clone(), entry.clone());
                        }
                    }
                    JsonValue::Object(openai_options)
                }
                _ => value.clone(),
            };
            options.insert(name.clone(), value);
        }
        request.provider_options = Some(JsonValue::Object(options));
    }
    request
}

fn resolve_provider_current_input_ids(
    current_input_ids: &[ycoding_schema::LosslessString],
    unconsumed_user_ids: &[session_message::Id],
    loaded: &[session_message::Info],
    messages: &[llm::Message],
) -> Vec<ycoding_schema::LosslessString> {
    let visible_users: std::collections::BTreeSet<&ycoding_schema::LosslessString> = messages
        .iter()
        .filter(|message| message.role == llm::Role::User)
        .filter_map(|message| message.id.as_ref())
        .collect();
    let retained: Vec<_> = current_input_ids
        .iter()
        .filter(|id| visible_users.contains(id))
        .cloned()
        .collect();
    if !retained.is_empty() {
        return retained;
    }
    let unconsumed: Vec<_> = unconsumed_user_ids
        .iter()
        .map(session_message::Id::as_lossless)
        .filter(|id| visible_users.contains(id))
        .cloned()
        .collect();
    if !unconsumed.is_empty() {
        return unconsumed;
    }
    if let Some(id) = loaded.iter().rev().find_map(|message| match message {
        session_message::Info::User(user) if visible_users.contains(user.id.as_lossless()) => {
            Some(user.id.as_lossless().clone())
        }
        _ => None,
    }) {
        return vec![id];
    }
    if let Some(checkpoint) = loaded.iter().rev().find(|message| {
        super::model_history::is_checkpoint(message)
            && visible_users.contains(message.id().as_lossless())
    }) {
        return vec![checkpoint.id().as_lossless().clone()];
    }
    if let Some(id) = loaded.iter().rev().find_map(|message| {
        if matches!(message, session_message::Info::Skill(_)) {
            return None;
        }
        let id = message_id(message)?;
        visible_users.contains(&id).then_some(id)
    }) {
        return vec![id];
    }
    messages
        .iter()
        .rev()
        .filter(|message| message.role == llm::Role::User)
        .find_map(|message| message.id.clone())
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::ai_error;
    use ycoding_ai::provider_error::{Error, Reason};

    #[test]
    fn grok_wait_limits_apply_even_without_a_goal() {
        use std::time::Duration;
        let limits = super::GrokLimits::new(600);
        assert_eq!(limits.profile, Duration::from_secs(45));
        assert_eq!(limits.idle, Duration::from_secs(90));
        let short = super::GrokLimits::new(8);
        assert_eq!(short.profile, Duration::from_secs(8));
        assert_eq!(short.idle, Duration::from_secs(8));
        let remaining =
            |total, idle| short.remaining(Duration::from_secs(total), Duration::from_secs(idle));
        assert_eq!(remaining(31, 1), Duration::from_secs(1));
        assert!(remaining(32, 0).is_zero());
        assert!(remaining(9, 8).is_zero());
        assert_eq!(super::GrokLimits::new(u64::MAX).idle, limits.idle);
    }

    #[test]
    fn subscription_context_uses_only_the_matching_route_sample() {
        use ycoding_ai::llm::{Finish, FinishReason, Request, Usage};
        use ycoding_ai::route::Route;
        use ycoding_schema::parse_json;

        let metadata = parse_json(
            r#"{"claude":{"context":{"used":0}},"antigravity":{"context":{"used":15,"size":80}}}"#,
        )
        .unwrap();
        for (id, used, limit) in [("claude-agent", 0, 100), ("antigravity-acp", 15, 80)] {
            let mut route = Route::openai_responses();
            route.id = id.into();
            let mut model = route.model("fixture");
            model.defaults.context_limit = Some(100.0);
            let request = Request::new(model);
            let mut finish = Finish {
                reason: FinishReason::Stop,
                usage: Some(Usage {
                    total_tokens: Some(1000.0),
                    ..Default::default()
                }),
                provider_metadata: Some(metadata.clone()),
            };
            let counts = |finish: &Finish| {
                let (used, size) = super::diagnostics::context(&request, finish);
                (used.map(|value| value.get()), size.map(|value| value.get()))
            };
            assert_eq!(counts(&finish), (Some(used), Some(limit)));
            finish.provider_metadata = None;
            assert_eq!(counts(&finish), (None, Some(100)));
        }
    }

    #[test]
    fn provider_failure_categories_distinguish_unknown_errors_from_invalid_requests_and_output() {
        for (reason, expected) in [
            (Reason::InvalidRequest, "provider.invalid-request"),
            (Reason::InvalidProviderOutput, "provider.invalid-output"),
            (Reason::UnknownProvider, "provider.unknown"),
        ] {
            let super::Error::Runner(actual) =
                ai_error(Error::new(reason, "Synthetic provider failure"))
            else {
                panic!("provider failure must become a runner error");
            };
            assert_eq!(actual.r#type.as_str(), Some(expected), "{reason:?}");
            assert_eq!(actual.message.as_str(), Some("Synthetic provider failure"));
        }
    }

    #[test]
    fn ai_error_preserves_safe_diagnostics_and_falls_back_when_empty() {
        for (reason, expected_kind, fallback) in [
            (
                Reason::Authentication,
                "provider.auth",
                "Provider authentication failed",
            ),
            (
                Reason::RateLimit,
                "provider.rate-limit",
                "Provider rate limit reached",
            ),
            (
                Reason::QuotaExceeded,
                "provider.quota",
                "Provider quota exhausted",
            ),
            (
                Reason::InvalidProviderOutput,
                "provider.invalid-output",
                "Provider returned an invalid response",
            ),
        ] {
            let mut detailed = Error::new(reason, "Upstream account suspended");
            detailed.status = Some(429);
            detailed.code = Some("rate_limit_exceeded".into());
            detailed.http = Some(Box::new(ycoding_ai::provider_error::HttpContext {
                method: "POST".into(),
                url: "https://example.invalid/v1".into(),
                request_headers: Default::default(),
                status: Some(429),
                response_headers: Default::default(),
                body: None,
                body_truncated: false,
                request_id: Some("req_diag_42".into()),
                rate_limit: None,
            }));
            let super::Error::Runner(actual) = ai_error(detailed) else {
                panic!("expected runner error");
            };
            assert_eq!(actual.r#type.as_str(), Some(expected_kind));
            let text = actual.message.to_utf8().unwrap();
            assert!(text.contains("Upstream account suspended"), "{text}");
            assert!(text.contains("HTTP 429"), "{text}");
            assert!(text.contains("code: rate_limit_exceeded"), "{text}");
            assert!(text.contains("request_id: req_diag_42"), "{text}");

            let super::Error::Runner(empty) = ai_error(Error::new(reason, "   ")) else {
                panic!("expected runner error");
            };
            assert_eq!(empty.message.as_str(), Some(fallback));
        }
    }

    #[test]
    fn stale_continuation_matches_codes_and_missing_responses() {
        let mut by_code = Error::new(Reason::InvalidRequest, "Bad request");
        by_code.code = Some("previous_response_not_found".into());
        assert!(super::stale_continuation(&by_code));

        let mut missing_code = Error::new(Reason::InvalidRequest, "Bad request");
        missing_code.code = Some("previous_response_missing".into());
        assert!(super::stale_continuation(&missing_code));

        let missing_message = Error::new(
            Reason::InvalidRequest,
            "previous_response_id is missing on server",
        );
        assert!(super::stale_continuation(&missing_message));
    }

    #[test]
    fn attempt_usage_marks_combined_cost_incomplete_when_nonzero_attempt_is_unpriced() {
        use ycoding_schema::{DomainDecode, model, parse_json};

        let costs = vec![
            model::Cost::decode(
                &parse_json(r#"{"input":1,"output":2,"cache":{"read":0,"write":0}}"#).unwrap(),
            )
            .unwrap(),
        ];
        let report = ycoding_ai::llm::Usage {
            non_cached_input_tokens: Some(100.0),
            output_tokens: Some(50.0),
            ..Default::default()
        };
        let priced = super::AttemptUsage::reported(&report, &costs, "openai-responses", None);
        let unpriced = super::AttemptUsage::reported(&report, &[], "openai-responses", None);
        let combined = unpriced.add(priced);
        assert!(priced.cost.is_some());
        assert_eq!(unpriced.cost, None);
        assert_eq!(combined.cost, None);
        assert_eq!(combined.counts[0], 200.0);
    }

    #[test]
    fn websocket_fields_are_excluded_from_the_options_digest() {
        let mut base = ycoding_ai::llm::Request::new(
            ycoding_ai::route::Route::openai_responses().model("gpt-5.6"),
        );
        base.provider_options =
            Some(ycoding_schema::parse_json(r#"{"openai":{"store":false}}"#).unwrap());
        let mut with_ws = base.clone();
        with_ws.provider_options = Some(
            ycoding_schema::parse_json(
                r#"{"openai":{"store":false,"responsesWebSocket":{"sessionKey":"k","fingerprint":"f","messageBoundary":3,"fullReplay":false}}}"#,
            )
            .unwrap(),
        );
        assert_eq!(
            super::continuation::options_digest(&base),
            super::continuation::options_digest(&with_ws)
        );
    }

    #[test]
    fn provider_current_input_ids_survive_consumed_resumes_and_compaction_with_skills() {
        use super::resolve_provider_current_input_ids;
        use ycoding_ai::llm;
        use ycoding_schema::{DomainDecode, parse_json, session_message};

        let user_msg = |id: &str, consumed: Option<u64>| {
            let time = match consumed {
                Some(consumed) => format!(r#"{{"created":1,"consumed":{consumed}}}"#),
                None => r#"{"created":1}"#.to_owned(),
            };
            session_message::Info::decode(
                &parse_json(&format!(
                    r#"{{"type":"user","id":"{id}","text":"hello","time":{time}}}"#
                ))
                .unwrap(),
            )
            .unwrap()
        };
        let skill_msg = |id: &str| {
            session_message::Info::decode(
                &parse_json(&format!(
                    r#"{{"type":"skill","id":"{id}","skill":"rust-developer","name":"Rust Developer","text":"skill body","time":{{"created":2}}}}"#
                ))
                .unwrap(),
            )
            .unwrap()
        };
        let checkpoint_msg = |id: &str| {
            session_message::Info::decode(
                &parse_json(&format!(
                    r#"{{"type":"synthetic","id":"{id}","text":"<conversation-checkpoint>summary</conversation-checkpoint>","metadata":{{"compactionCheckpoint":{{}}}},"time":{{"created":1}}}}"#
                ))
                .unwrap(),
            )
            .unwrap()
        };
        let llm_user = |id: &str| {
            let mut message = llm::Message::user("body");
            message.id = Some(id.into());
            message
        };

        let resumed_loaded = vec![
            user_msg("msg_old", Some(2)),
            user_msg("msg_active", Some(3)),
        ];
        let resumed_messages = vec![llm_user("msg_old"), llm_user("msg_active")];
        assert_eq!(
            resolve_provider_current_input_ids(&[], &[], &resumed_loaded, &resumed_messages),
            vec!["msg_active".into()]
        );

        let compacted_loaded = vec![
            checkpoint_msg("msg_compaction_abc"),
            skill_msg("msg_skill_1"),
            session_message::Info::decode(&parse_json(r#"{"type":"synthetic","id":"msg_observation","text":"Tool shell: completed.","time":{"created":3}}"#).unwrap()).unwrap(),
        ];
        let compacted_messages = vec![
            llm_user("msg_compaction_abc"),
            llm_user("msg_skill_1"),
            llm_user("msg_observation"),
            llm::Message::new(llm::Role::Tool, vec![]),
        ];
        assert_eq!(
            resolve_provider_current_input_ids(
                &["msg_compacted_away".into()],
                &[],
                &compacted_loaded,
                &compacted_messages,
            ),
            vec!["msg_compaction_abc".into()]
        );

        let follow_up_loaded = vec![
            checkpoint_msg("msg_compaction_abc"),
            skill_msg("msg_skill_1"),
            user_msg("msg_new", None),
            skill_msg("msg_skill_2"),
        ];
        let follow_up_messages = vec![
            llm_user("msg_compaction_abc"),
            llm_user("msg_skill_1"),
            llm_user("msg_new"),
            llm_user("msg_skill_2"),
        ];
        assert_eq!(
            resolve_provider_current_input_ids(
                &["msg_new".into()],
                &[],
                &follow_up_loaded,
                &follow_up_messages,
            ),
            vec!["msg_new".into()]
        );
    }
}
