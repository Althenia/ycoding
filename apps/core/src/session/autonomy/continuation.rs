use super::{FailureCause, Goal, GoalSupervision, GoalWait, InterventionKind, Service, State};
use crate::{
    process::guardrails::is_whitespace,
    session::{
        helper_generation::units,
        key,
        pending::{Admitted, Request},
        projector::random_event_id,
        prompt_cache::{canonical_json, sha256},
        store,
    },
};
use std::{collections::BTreeSet, future::Future, ops::Bound, pin::Pin};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, ObjectEncoder, parse_json, session,
    session_error, session_message, session_pending,
};
use ycoding_store::{IndexOrder, IndexQuery, KeyPart, session::TaskTable, tuple_key};

const ACTIVE_TASKS: [&str; 5] = [
    "starting",
    "running",
    "waiting",
    "supervising",
    "cancelling",
];

const SUPPRESSED_REASON: &str = "Repeated intervention on unchanged evidence; waiting for new user input, tool outcome, or state change.";
const DEFAULT_WAIT_REASON: &str = "Waiting for new user input, tool outcome, or state change.";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SteerDecision {
    pub kind: InterventionKind,
    pub focus: Option<String>,
    pub text: String,
}

impl SteerDecision {
    pub fn new(
        kind: InterventionKind,
        focus: Option<String>,
        text: impl Into<String>,
    ) -> Option<Self> {
        let text = normalize_whitespace(&text.into());
        if text.is_empty() {
            return None;
        }
        let focus = focus
            .map(|value| normalize_whitespace(&value))
            .filter(|value| !is_empty_focus(value))
            .map(|value| bound_string(&value, 200));
        Some(Self { kind, focus, text })
    }

    pub fn continue_with(text: impl Into<String>) -> Option<Self> {
        Self::new(InterventionKind::Continue, None, text)
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = strip_code_fence(raw.trim());
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with('{')
            && trimmed.ends_with('}')
            && let Ok(JsonValue::Object(_)) = parse_json(trimmed)
        {
            return parse_json_decision(trimmed);
        }
        if trimmed
            .lines()
            .find(|line| !line.trim().is_empty())
            .and_then(|line| strip_header(line, "KIND"))
            .is_some()
        {
            return parse_structured_decision(trimmed);
        }
        Self::continue_with(trimmed)
    }
}

pub struct SteerRequest {
    pub session_id: session::Id,
    pub goal: Goal,
    pub latest_assistant_text: Option<String>,
}

pub type SteerFuture<'a> = Pin<Box<dyn Future<Output = Option<SteerDecision>> + Send + 'a>>;

pub trait Steer: Send + Sync {
    fn steer(&self, request: SteerRequest) -> SteerFuture<'_>;
}

#[derive(Debug)]
pub enum Error {
    Autonomy(super::Error),
    Store(ycoding_store::Error),
}

impl From<super::Error> for Error {
    fn from(error: super::Error) -> Self {
        Self::Autonomy(error)
    }
}

impl From<ycoding_store::Error> for Error {
    fn from(error: ycoding_store::Error) -> Self {
        Self::Store(error)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Autonomy(error) => write!(formatter, "{error}"),
            Self::Store(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for Error {}

pub async fn continue_goal(
    autonomy: &Service,
    sessions: &store::Service,
    steer: &dyn Steer,
    session_id: &session::Id,
    latest_assistant_text: Option<String>,
    active_shell: bool,
) -> Result<Option<Admitted>, Error> {
    let Some(prepared) = prepare_continuation(
        autonomy,
        sessions,
        steer,
        session_id,
        latest_assistant_text,
        active_shell,
    )
    .await?
    else {
        return Ok(None);
    };
    prepared.admit(sessions, session_id).await
}

pub(crate) struct PreparedContinuation {
    revision: i64,
    generation: Option<u64>,
    goal: Goal,
    intervention: InterventionKind,
    focus: Option<String>,
    text: String,
    supervision: Option<GoalSupervision>,
    recovery: Option<(String, String)>,
    restart: Option<String>,
}

const RESTART_STEER: &str = "The service restarted before this goal iteration finished. Inspect the current state, including interrupted tool calls whose effects are unknown, then continue the unfinished work toward the goal without repeating completed work.";

pub async fn continue_after_restart(
    autonomy: &Service,
    sessions: &store::Service,
    steer: &dyn Steer,
    session_id: &session::Id,
    cause: &str,
) -> Result<Option<Admitted>, Error> {
    let snapshot = autonomy.snapshot(session_id)?;
    let Some(goal) = snapshot.state.goal.clone().filter(Goal::is_active) else {
        return Ok(None);
    };
    let generation = snapshot.state.goal_request.as_ref().map(|r| r.generation);
    let id = input_id(&restart_identity(session_id, cause), generation)?;
    if let Some(pending) = sessions.pending(&id)? {
        return Ok(Some(Admitted {
            pending,
            fresh: false,
            wake: true,
        }));
    }
    if sessions
        .client
        .snapshot()?
        .get::<ycoding_store::session::MessageTable>(&crate::session::key(id.as_lossless()))?
        .is_some()
    {
        return Ok(None);
    }
    let text = steer
        .steer(SteerRequest {
            session_id: session_id.clone(),
            goal: goal.clone(),
            latest_assistant_text: None,
        })
        .await
        .map(|decision| decision.text)
        .unwrap_or_else(|| RESTART_STEER.into());
    PreparedContinuation {
        revision: snapshot.sequence,
        generation,
        goal,
        intervention: InterventionKind::Continue,
        focus: None,
        text,
        supervision: None,
        recovery: None,
        restart: Some(cause.into()),
    }
    .admit(sessions, session_id)
    .await
}

fn restart_identity(session_id: &session::Id, cause: &str) -> String {
    format!(
        "{}\0restart\0{cause}",
        session_id.as_lossless().as_str().unwrap_or_default()
    )
}

fn input_id(identity: &str, generation: Option<u64>) -> Result<session_message::Id, Error> {
    let identity = generation.map_or_else(
        || identity.to_owned(),
        |n| format!("{identity}\0generation\0{n}"),
    );
    session_message::Id::new(format!("msg_goal_{}", &sha256(&identity)[..24]))
        .map_err(|error| Error::Store(ycoding_store::Error::Record(Box::new(error))))
}

pub(crate) async fn prepare_continuation(
    autonomy: &Service,
    sessions: &store::Service,
    steer: &dyn Steer,
    session_id: &session::Id,
    latest_assistant_text: Option<String>,
    active_shell: bool,
) -> Result<Option<PreparedContinuation>, Error> {
    let snapshot = autonomy.snapshot(session_id)?;
    let Some(goal) = snapshot.state.goal.clone().filter(Goal::is_active) else {
        return Ok(None);
    };
    let Some(session) = sessions.get(session_id)? else {
        return Ok(None);
    };
    let wait = if has_active_child(sessions, session_id)? {
        Some(GoalWait::Child)
    } else if crate::session::review_fold::family_open(
        &sessions.client.snapshot()?,
        session_id.as_lossless(),
    )?
    .0 > 0
    {
        Some(GoalWait::Review)
    } else if active_shell {
        Some(GoalWait::Shell)
    } else {
        None
    };
    if let Some(wait) = wait {
        autonomy
            .record_wait(session_id, snapshot.sequence, wait)
            .await?;
        return Ok(None);
    }
    let current_condition = progress_condition(sessions, &session, &snapshot.state)?;
    if goal
        .supervision
        .as_ref()
        .and_then(|supervision| supervision.suppressed_condition.as_ref())
        .and_then(LosslessString::as_str)
        == Some(current_condition.as_str())
    {
        return Ok(None);
    }
    let Some(decision) = steer
        .steer(SteerRequest {
            session_id: session_id.clone(),
            goal: goal.clone(),
            latest_assistant_text,
        })
        .await
    else {
        return Ok(None);
    };
    let prev = goal.supervision.as_ref();
    if decision.kind == InterventionKind::Wait {
        let suppressed = GoalSupervision {
            last_kind: prev.and_then(|s| s.last_kind),
            last_focus: prev.and_then(|s| s.last_focus.clone()),
            last_directive: prev.and_then(|s| s.last_directive.clone()),
            last_condition: prev.and_then(|s| s.last_condition.clone()),
            repeat_count: prev.map_or(0, |s| s.repeat_count),
            suppressed_condition: Some(current_condition.into()),
            suppressed_reason: Some(GoalSupervision::bound_text(&decision.text, 400)),
        };
        autonomy
            .record_suppressed(session_id, snapshot.sequence, suppressed)
            .await?;
        return Ok(None);
    }
    let normalized_directive = GoalSupervision::bound_text(&decision.text, 400);
    let focus_key = match decision
        .focus
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(focus) => GoalSupervision::bound_text(&focus.to_lowercase(), 200),
        None => LosslessString::from(format!(
            "{}:{}",
            decision.kind.as_str(),
            &sha256(&decision.text.to_lowercase())[..16]
        )),
    };
    let same_condition = prev
        .and_then(|s| s.last_condition.as_ref())
        .and_then(LosslessString::as_str)
        == Some(current_condition.as_str());
    let same_target = prev.is_some_and(|s| {
        s.last_focus.as_ref() == Some(&focus_key)
            || s.last_directive.as_ref() == Some(&normalized_directive)
            || s.last_kind == Some(decision.kind)
    });
    let repeat_count = if same_condition && same_target {
        prev.map_or(0, |s| s.repeat_count) + 1
    } else if same_condition {
        prev.map_or(0, |s| s.repeat_count)
    } else {
        0
    };
    if same_condition && repeat_count >= 2 {
        let suppressed = GoalSupervision {
            last_kind: prev.and_then(|s| s.last_kind).or(Some(decision.kind)),
            last_focus: prev.and_then(|s| s.last_focus.clone()).or(Some(focus_key)),
            last_directive: prev
                .and_then(|s| s.last_directive.clone())
                .or(Some(normalized_directive)),
            last_condition: Some(current_condition.as_str().into()),
            repeat_count,
            suppressed_condition: Some(current_condition.into()),
            suppressed_reason: Some(SUPPRESSED_REASON.into()),
        };
        autonomy
            .record_suppressed(session_id, snapshot.sequence, suppressed)
            .await?;
        return Ok(None);
    }
    let next_supervision = GoalSupervision {
        last_kind: Some(decision.kind),
        last_focus: Some(focus_key),
        last_directive: Some(normalized_directive),
        last_condition: Some(current_condition.into()),
        repeat_count,
        suppressed_condition: None,
        suppressed_reason: None,
    };
    let Some(goal) = snapshot
        .state
        .advance_with_supervision(next_supervision.clone())
        .and_then(|next| next.goal)
    else {
        return Ok(None);
    };
    Ok(Some(PreparedContinuation {
        revision: snapshot.sequence,
        generation: snapshot.state.goal_request.map(|r| r.generation),
        goal,
        intervention: decision.kind,
        focus: decision.focus,
        text: decision.text,
        supervision: Some(next_supervision),
        recovery: None,
        restart: None,
    }))
}

pub(crate) async fn prepare_failure(
    autonomy: &Service,
    sessions: &store::Service,
    steer: &dyn Steer,
    session_id: &session::Id,
    error: &session_error::Error,
    latest_assistant_text: Option<String>,
) -> Result<Option<PreparedContinuation>, Error> {
    let snapshot = autonomy.snapshot(session_id)?;
    if !snapshot.state.goal.as_ref().is_some_and(Goal::is_active) {
        return Ok(None);
    }
    let Some(session) = sessions.get(session_id)? else {
        return Ok(None);
    };
    let assistant = match sessions.latest(session_id, "assistant")? {
        Some(session_message::Info::Assistant(assistant)) => Some(assistant),
        _ => None,
    };
    let class = error.r#type.to_utf8().unwrap_or_default();
    let unit = if class.starts_with("tool.") {
        assistant
            .as_ref()
            .and_then(|assistant| {
                assistant.content.iter().rev().find_map(|part| match part {
                    session_message::AssistantContent::Tool(tool)
                        if matches!(tool.state, session_message::ToolState::Error(_)) =>
                    {
                        Some(format!("tool/{}", tool.name.to_utf8().unwrap_or_default()))
                    }
                    _ => None,
                })
            })
            .unwrap_or_else(|| "tool".into())
    } else {
        assistant
            .as_ref()
            .map(|assistant| &assistant.model)
            .or(session.model.as_ref())
            .map(|model| {
                format!(
                    "model/{}/{}",
                    model.provider_id.0.to_utf8().unwrap_or_default(),
                    model.id.to_utf8().unwrap_or_default()
                )
            })
            .unwrap_or_else(|| "session".into())
    };
    let fingerprint = format!("{class}:{unit}");
    let condition = failure_condition(sessions, &session, &snapshot.state)?;
    let recorded = autonomy
        .record_failure(
            session_id,
            snapshot.sequence,
            FailureCause {
                fingerprint: fingerprint.as_str().into(),
                class: class.as_str().into(),
                unit: unit.as_str().into(),
            },
            condition.clone(),
        )
        .await?;
    let Some(goal) = recorded.state.goal.filter(|goal| {
        recorded.applied
            && goal
                .failure
                .as_ref()
                .is_some_and(|failure| failure.recovering)
    }) else {
        return Ok(None);
    };
    let fallback = format!(
        "Recover from the failed step ({class} on {unit}): inspect the current state, then resume the unfinished work toward the goal with an approach that avoids the same failure."
    );
    let text = steer
        .steer(SteerRequest {
            session_id: session_id.clone(),
            goal: goal.clone(),
            latest_assistant_text,
        })
        .await
        .map(|decision| decision.text)
        .unwrap_or(fallback);
    Ok(Some(PreparedContinuation {
        revision: recorded.revision,
        generation: recorded.state.goal_request.map(|r| r.generation),
        goal,
        intervention: InterventionKind::Continue,
        focus: None,
        text,
        supervision: None,
        recovery: Some((fingerprint, condition)),
        restart: None,
    }))
}

fn latest_non_goal_input_seq(
    sessions: &store::Service,
    session: &session::Info,
) -> Result<i64, Error> {
    let snapshot = sessions.client.snapshot()?;
    let prefix = key(session.id.as_lossless());
    let mut after = None;
    loop {
        let page = snapshot.index_range::<ycoding_store::session::AdmissionReceiptTable>(
            "session_admission_receipt_session_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        if page.is_empty() {
            return Ok(0);
        }
        if let Some(event) = page.iter().find(|event| {
            !event
                .record
                .id
                .as_str()
                .is_some_and(|id| id.starts_with("msg_goal_"))
        }) {
            return Ok(event.record.admitted_seq);
        }
        after = page.last().map(|event| event.cursor.clone());
    }
}

fn failure_condition(
    sessions: &store::Service,
    session: &session::Info,
    state: &State,
) -> Result<String, Error> {
    let input = latest_non_goal_input_seq(sessions, session)?;
    Ok(sha256(&canonical_json(
        &ObjectEncoder::new()
            .field("input", &(input as f64))
            .field(
                "agent",
                &session
                    .agent
                    .as_ref()
                    .map_or(JsonValue::Null, DomainEncode::encode),
            )
            .field(
                "model",
                &session
                    .model
                    .as_ref()
                    .map_or(JsonValue::Null, DomainEncode::encode),
            )
            .field(
                "decisions",
                &ObjectEncoder::new()
                    .field("permissions", state.permissions.as_str())
                    .field("guardrails", state.guardrails.as_str())
                    .field("answers", state.answers.as_str())
                    .finish(),
            )
            .field("defer", &state.defer)
            .finish(),
    )))
}

fn is_mutating_tool(name: &str) -> bool {
    matches!(
        name,
        "edit"
            | "write"
            | "patch"
            | "apply_patch"
            | "worktree"
            | "subagent"
            | "subagent_control"
            | "skill"
            | "memory"
            | "goal"
            | "interaction"
    )
}

fn tool_output_digest(
    content: &[ycoding_schema::llm::ToolContent],
    structured: &ycoding_schema::JsonObject,
    error: Option<&session_error::Error>,
) -> String {
    let text = content
        .iter()
        .filter_map(|item| match item {
            ycoding_schema::llm::ToolContent::Text(part) => part.text.to_utf8().ok(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let bounded_text = bound_string(&text, 2_000);
    let mut encoder = ObjectEncoder::new()
        .field("content", bounded_text.as_str())
        .field("structured", &JsonValue::Object(structured.clone()));
    if let Some(error) = error {
        encoder = encoder
            .field("errorType", &error.r#type)
            .field("errorMessage", &error.message);
    }
    sha256(&canonical_json(&encoder.finish()))
}

fn progress_condition(
    sessions: &store::Service,
    session: &session::Info,
    state: &State,
) -> Result<String, Error> {
    let input = latest_non_goal_input_seq(sessions, session)?;
    let recent = sessions.recent(&session.id, 40)?;
    let mut mutating = Vec::new();
    let mut readonly = BTreeSet::new();
    for message in &recent {
        match message {
            session_message::Info::Assistant(assistant) => {
                let msg_id = assistant.id.as_lossless().to_utf8().unwrap_or_default();
                for part in &assistant.content {
                    let session_message::AssistantContent::Tool(tool) = part else {
                        continue;
                    };
                    let name = tool.name.to_utf8().unwrap_or_default();
                    let call_id = tool.id.to_utf8().unwrap_or_default();
                    let status = match &tool.state {
                        session_message::ToolState::Streaming(_) => "streaming",
                        session_message::ToolState::Running(_) => "running",
                        session_message::ToolState::Completed(_) => "completed",
                        session_message::ToolState::Error(_) => "error",
                    };
                    if is_mutating_tool(&name) {
                        mutating.push(JsonValue::String(
                            format!("{msg_id}:{call_id}:{name}:{status}").into(),
                        ));
                    } else {
                        let (input_digest, output_digest) = match &tool.state {
                            session_message::ToolState::Streaming(state) => (
                                sha256(&state.input.to_utf8().unwrap_or_default()),
                                String::new(),
                            ),
                            session_message::ToolState::Running(state) => (
                                sha256(&canonical_json(&JsonValue::Object(state.input.clone()))),
                                tool_output_digest(&state.content, &state.structured, None),
                            ),
                            session_message::ToolState::Completed(state) => (
                                sha256(&canonical_json(&JsonValue::Object(state.input.clone()))),
                                tool_output_digest(&state.content, &state.structured, None),
                            ),
                            session_message::ToolState::Error(state) => (
                                sha256(&canonical_json(&JsonValue::Object(state.input.clone()))),
                                tool_output_digest(
                                    &state.content,
                                    &state.structured,
                                    Some(&state.error),
                                ),
                            ),
                        };
                        readonly.insert(format!("{name}:{status}:{input_digest}:{output_digest}"));
                    }
                }
            }
            session_message::Info::Shell(shell) => {
                let status = ycoding_schema::stringify_json(&shell.status.encode());
                let command = sha256(&shell.command.to_utf8().unwrap_or_default());
                let output = sha256(&canonical_json(
                    &ObjectEncoder::new()
                        .optional("exit", &shell.exit)
                        .optional("output", &shell.output)
                        .finish(),
                ));
                readonly.insert(format!("shell_msg:{status}:{command}:{output}"));
            }
            _ => {}
        }
    }
    let goal_progress = state.goal.as_ref().map(|goal| {
        ObjectEncoder::new()
            .field("noProgress", &(goal.no_progress as f64))
            .optional("rework", &goal.rework.map(|count| count as f64))
            .optional("reworkOpen", &goal.rework_open)
            .optional("failure", &goal.failure)
            .finish()
    });
    Ok(sha256(&canonical_json(
        &ObjectEncoder::new()
            .field("input", &(input as f64))
            .field(
                "agent",
                &session
                    .agent
                    .as_ref()
                    .map_or(JsonValue::Null, DomainEncode::encode),
            )
            .field(
                "model",
                &session
                    .model
                    .as_ref()
                    .map_or(JsonValue::Null, DomainEncode::encode),
            )
            .field(
                "decisions",
                &ObjectEncoder::new()
                    .field("permissions", state.permissions.as_str())
                    .field("guardrails", state.guardrails.as_str())
                    .field("answers", state.answers.as_str())
                    .finish(),
            )
            .field("defer", &state.defer)
            .field("execution", state.execution_mode().as_str())
            .optional("goal", &goal_progress)
            .field("mutating", &JsonValue::Array(mutating))
            .field(
                "readonly",
                &JsonValue::Array(
                    readonly
                        .into_iter()
                        .map(|entry| JsonValue::String(entry.into()))
                        .collect(),
                ),
            )
            .finish(),
    )))
}

impl PreparedContinuation {
    pub(crate) async fn admit(
        self,
        sessions: &store::Service,
        session_id: &session::Id,
    ) -> Result<Option<Admitted>, Error> {
        let identity = match (&self.recovery, &self.restart) {
            (Some((fingerprint, condition)), _) => format!(
                "{}\0recover\0{fingerprint}\0{condition}",
                session_id.as_lossless().as_str().unwrap_or_default()
            ),
            (None, Some(cause)) => restart_identity(session_id, cause),
            (None, None) => format!(
                "{}\0{}",
                session_id.as_lossless().as_str().unwrap_or_default(),
                self.goal.iteration
            ),
        };
        let id = input_id(&identity, self.generation)?;
        let input = session_pending::Message::decode(
            &ObjectEncoder::new()
                .field("type", "synthetic")
                .field(
                    "data",
                    &ObjectEncoder::new()
                        .field("text", self.text.as_str())
                        .field(
                            "description",
                            match (&self.recovery, &self.restart) {
                                (Some(_), _) => "Goal · recovery",
                                (None, Some(_)) => "Goal · restart",
                                (None, None) => self.intervention.label(),
                            },
                        )
                        .field(
                            "metadata",
                            &ObjectEncoder::new()
                                .field(
                                    "autonomy",
                                    &match &self.recovery {
                                        Some((fingerprint, _)) => ObjectEncoder::new()
                                            .field("goal", &true)
                                            .field("recovery", fingerprint.as_str())
                                            .finish(),
                                        None => ObjectEncoder::new()
                                            .field("goal", &true)
                                            .field("iteration", &(self.goal.iteration as f64))
                                            .optional(
                                                "intervention",
                                                &self.restart.is_none().then(|| {
                                                    LosslessString::from(self.intervention.as_str())
                                                }),
                                            )
                                            .optional(
                                                "focus",
                                                &self
                                                    .restart
                                                    .is_none()
                                                    .then(|| {
                                                        self.focus
                                                            .as_deref()
                                                            .map(LosslessString::from)
                                                    })
                                                    .flatten(),
                                            )
                                            .optional(
                                                "restart",
                                                &self.restart.is_some().then_some(true),
                                            )
                                            .finish(),
                                    },
                                )
                                .finish(),
                        )
                        .finish(),
                )
                .field("delivery", "steer")
                .finish(),
        )
        .map_err(|error| ycoding_store::Error::Record(Box::new(error)))?;
        let request = Request {
            id,
            session_id: session_id.clone(),
            input,
            event_id: random_event_id()?,
            created: chrono::Utc::now().timestamp_millis(),
        };
        // A stop, replacement or restart can intervene while a steer is generated
        // or the finishing runner settles. Fence admission in the inbox transaction.
        let _inbox = super::inbox(&sessions.client, session_id).await;
        let supervision = self.supervision;
        let admitted = sessions
            .client
            .submit(move |tx| {
                let Some(row) = tx.get::<ycoding_store::session::SessionTable>(
                    &crate::session::key(request.session_id.as_lossless()),
                )?
                else {
                    return Ok(None);
                };
                if row.autonomy_revision != self.revision {
                    return Ok(None);
                }
                let state = State::read(row.autonomy.as_ref());
                if self.recovery.is_none() && self.restart.is_none() {
                    let Some(next) = (match supervision {
                        Some(supervision) => state.advance_with_supervision(supervision),
                        None => state.advance(),
                    }) else {
                        return Ok(None);
                    };
                    super::service::publish_state(tx, &row, &next, request.created, false)?;
                }
                let (pending, fresh) = crate::session::pending::admit_in(tx, &request, &None)?;
                Ok(Some(Admitted {
                    pending,
                    fresh,
                    wake: row.revert.is_none(),
                }))
            })?
            .await?;
        if admitted.is_some() {
            Service::new(sessions.client.clone())
                .notify_tree(session_id)
                .await?;
        }
        Ok(admitted)
    }
}

fn has_active_child(sessions: &store::Service, parent: &session::Id) -> Result<bool, Error> {
    let snapshot = sessions.client.snapshot()?;
    for state in ACTIVE_TASKS {
        let prefix = tuple_key(&[
            KeyPart::String(parent.as_lossless()),
            KeyPart::String(&state.into()),
        ]);
        if !snapshot
            .index_range::<TaskTable>(
                "session_task_parent_state_updated_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: None,
                    limit: 1,
                },
            )?
            .is_empty()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn normalize_whitespace(text: &str) -> String {
    units(text)
        .split(|unit| is_whitespace(*unit))
        .filter(|part| !part.is_empty())
        .map(String::from_utf16_lossy)
        .collect::<Vec<_>>()
        .join(" ")
}

fn bound_string(text: &str, max_units: usize) -> String {
    let bounded: Vec<u16> = text.encode_utf16().take(max_units).collect();
    String::from_utf16_lossy(&bounded)
}

fn is_empty_focus(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("(none)")
        || trimmed == "-"
}

fn strip_code_fence(text: &str) -> &str {
    let Some(rest) = text.strip_prefix("```") else {
        return text;
    };
    let Some((_, body)) = rest.split_once('\n') else {
        return text;
    };
    body.trim_end().strip_suffix("```").map_or(text, str::trim)
}

fn parse_json_decision(text: &str) -> Option<SteerDecision> {
    let JsonValue::Object(object) = parse_json(text).ok()? else {
        return None;
    };
    let string_field = |key: &str| match object.get(&key.into()) {
        Some(JsonValue::String(value)) => value.to_utf8().ok(),
        _ => None,
    };
    let kind = match string_field("kind") {
        Some(raw_kind) => InterventionKind::parse(&raw_kind)?,
        None => InterventionKind::Continue,
    };
    let focus = string_field("focus");
    let directive = string_field("directive").or_else(|| string_field("text"));
    let directive = match (kind, directive) {
        (InterventionKind::Wait, None) => Some(
            focus
                .as_deref()
                .filter(|value| !is_empty_focus(value))
                .unwrap_or(DEFAULT_WAIT_REASON)
                .to_owned(),
        ),
        (InterventionKind::Wait, Some(text)) if normalize_whitespace(&text).is_empty() => Some(
            focus
                .as_deref()
                .filter(|value| !is_empty_focus(value))
                .unwrap_or(DEFAULT_WAIT_REASON)
                .to_owned(),
        ),
        (_, text) => text,
    }?;
    SteerDecision::new(kind, focus, directive)
}

fn strip_header<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let trimmed = line.trim_start();
    let (prefix, rest) = trimmed.split_once(':')?;
    prefix
        .trim()
        .eq_ignore_ascii_case(key)
        .then_some(rest.trim())
}

fn parse_structured_decision(text: &str) -> Option<SteerDecision> {
    let mut kind = None;
    let mut focus = None;
    let mut directive_parts = Vec::new();
    let mut in_directive = false;

    for line in text.lines() {
        if !in_directive && let Some(value) = strip_header(line, "KIND") {
            kind = Some(InterventionKind::parse(value)?);
            continue;
        }
        if kind.is_none() {
            if line.trim().is_empty() {
                continue;
            }
            return None;
        }
        if !in_directive && let Some(value) = strip_header(line, "FOCUS") {
            if !is_empty_focus(value) {
                focus = Some(value.to_owned());
            }
            continue;
        }
        if !in_directive && let Some(value) = strip_header(line, "DIRECTIVE") {
            in_directive = true;
            if !value.is_empty() {
                directive_parts.push(value.to_owned());
            }
            continue;
        }
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            directive_parts.push(trimmed.to_owned());
        }
    }

    let kind = kind?;
    let directive = directive_parts.join(" ");
    let directive = if kind == InterventionKind::Wait && normalize_whitespace(&directive).is_empty()
    {
        focus
            .as_deref()
            .filter(|value| !is_empty_focus(value))
            .unwrap_or(DEFAULT_WAIT_REASON)
            .to_owned()
    } else {
        directive
    };
    SteerDecision::new(kind, focus, directive)
}
