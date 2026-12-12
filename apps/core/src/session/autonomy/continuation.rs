use super::{FailureCause, Goal, GoalWait, Service, State};
use crate::session::{
    key,
    pending::{Admitted, Request},
    projector::random_event_id,
    prompt_cache::{canonical_json, sha256},
    store,
};
use std::{future::Future, ops::Bound, pin::Pin};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, ObjectEncoder, session, session_error, session_message,
    session_pending,
};
use ycoding_store::{IndexOrder, IndexQuery, KeyPart, session::TaskTable, tuple_key};

const ACTIVE_TASKS: [&str; 5] = [
    "starting",
    "running",
    "waiting",
    "supervising",
    "cancelling",
];

pub struct SteerRequest {
    pub session_id: session::Id,
    pub goal: Goal,
    pub latest_assistant_text: Option<String>,
}

pub type SteerFuture<'a> = Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>>;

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
    text: String,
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
        .unwrap_or_else(|| RESTART_STEER.into());
    PreparedContinuation {
        revision: snapshot.sequence,
        generation,
        goal,
        text,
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
    if sessions.get(session_id)?.is_none() {
        return Ok(None);
    }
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
    let Some(text) = steer
        .steer(SteerRequest {
            session_id: session_id.clone(),
            goal,
            latest_assistant_text,
        })
        .await
    else {
        return Ok(None);
    };
    let Some(goal) = snapshot.state.advance().and_then(|next| next.goal) else {
        return Ok(None);
    };
    Ok(Some(PreparedContinuation {
        revision: snapshot.sequence,
        generation: snapshot.state.goal_request.map(|r| r.generation),
        goal,
        text,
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
        .unwrap_or(fallback);
    Ok(Some(PreparedContinuation {
        revision: recorded.revision,
        generation: recorded.state.goal_request.map(|r| r.generation),
        goal,
        text,
        recovery: Some((fingerprint, condition)),
        restart: None,
    }))
}

fn failure_condition(
    sessions: &store::Service,
    session: &session::Info,
    state: &State,
) -> Result<String, Error> {
    let snapshot = sessions.client.snapshot()?;
    let prefix = key(session.id.as_lossless());
    let mut after = None;
    let mut input = 0;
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
            break;
        }
        if let Some(event) = page.iter().find(|event| {
            !event
                .record
                .id
                .as_str()
                .is_some_and(|id| id.starts_with("msg_goal_"))
        }) {
            input = event.record.admitted_seq;
            break;
        }
        after = page.last().map(|event| event.cursor.clone());
    }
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
                                (None, None) => "Goal · steer",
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
                    let Some(next) = state.advance() else {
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
