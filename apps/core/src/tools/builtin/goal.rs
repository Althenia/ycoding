use super::{
    native::definition,
    session_action::{authorize_control, decode, invalid, output},
};
use crate::{
    session::{
        autonomy::{self, GoalStatus, State},
        pending,
        prompt_cache::sha256,
    },
    tools::{
        context::{Context, policy::LeafPolicy},
        registry::{Failure, Tool, ToolFuture},
    },
};
use std::sync::Arc;
use ycoding_ai::llm::ToolDefinition;
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, ObjectEncoder, session_message, session_pending,
};

const PENDING: &str = "A /goal request from the user is still pending for this Session. The goal cannot be set, changed, stopped or cleared until that request is settled; try again after it is.";

enum Edit {
    Set {
        objective: String,
        budget: Option<u64>,
    },
    Update {
        objective: Option<String>,
        budget: Option<u64>,
        resume: bool,
    },
    Stop,
    Clear,
}

struct Planned {
    next: Option<State>,
    replaced: Option<(&'static str, autonomy::Goal)>,
    message: String,
}

pub struct Goal {
    pub autonomy: autonomy::Service,
    pub sessions: crate::session::store::Service,
    pub policy: Arc<LeafPolicy>,
}
impl Tool for Goal {
    fn external_support(&self) -> crate::tools::registry::ExternalSupport {
        crate::tools::registry::ExternalSupport::Unsupported
    }
    fn definition(&self, name: &str) -> ToolDefinition {
        definition(name, include_str!("goal.tool.json"))
    }
    fn permission(&self) -> Option<&str> {
        Some("goal")
    }
    fn settle(&self, value: JsonValue, context: Context) -> ToolFuture<'_> {
        Box::pin(async move {
            let input = decode(&value)?;
            let action = input
                .tag(
                    "action",
                    &[
                        "get", "set", "update", "report", "rework", "complete", "stop", "clear",
                    ],
                )
                .map_err(invalid)?;
            let status: Option<LosslessString> = input.optional("status").map_err(invalid)?;
            let unit: Option<LosslessString> = input.optional("unit").map_err(invalid)?;
            let reason: Option<LosslessString> = input.optional("reason").map_err(invalid)?;
            let rework_state: Option<LosslessString> = input.optional("state").map_err(invalid)?;
            let evidence: Option<LosslessString> = input.optional("evidence").map_err(invalid)?;
            for (name, value, max) in [
                ("unit", &unit, 120),
                ("reason", &reason, 300),
                ("evidence", &evidence, 300),
            ] {
                if value.as_ref().is_some_and(|value| {
                    value.code_units().count() > max
                        || !value
                            .code_units()
                            .any(|unit| !crate::process::guardrails::is_whitespace(unit))
                }) {
                    return Err(Failure::message(format!("Invalid tool input: {name}")));
                }
            }
            if rework_state
                .as_ref()
                .is_some_and(|state| !matches!(state.as_str(), Some("opened" | "resolved")))
            {
                return Err(Failure::message("Invalid tool input: state"));
            }
            if status.as_ref().is_some_and(|status| {
                !matches!(status.as_str(), Some("active" | "completed" | "stopped"))
            }) {
                return Err(Failure::message("Invalid tool input: status"));
            }
            let action = action.as_str().unwrap_or_default();
            let fields: &[&str] = match action {
                "set" => &["text", "maxNoProgress"],
                "update" => &["status", "text", "maxNoProgress"],
                "rework" => &["unit", "reason", "state", "evidence"],
                _ => &[],
            };
            if let JsonValue::Object(object) = &value
                && object.iter().any(|(key, _)| {
                    !key.as_str()
                        .is_some_and(|name| name == "action" || fields.contains(&name))
                })
            {
                return Err(Failure::message("Unexpected goal field for this action"));
            }
            if context.cancellation.is_cancelled() {
                return Err(Failure::Cancelled);
            }
            let objective: Option<LosslessString> = input.optional("text").map_err(invalid)?;
            if action == "set" && objective.is_none() {
                return Err(Failure::message("Goal text must be nonblank"));
            }
            let objective = objective
                .map(|objective| {
                    objective
                        .as_str()
                        .map(|text| {
                            text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
                                .trim()
                                .to_owned()
                        })
                        .filter(|text| !text.is_empty())
                        .ok_or_else(|| Failure::message("Goal text must be nonblank"))
                })
                .transpose()?;
            let budget: Option<ycoding_schema::schema::PositiveInt> =
                input.optional("maxNoProgress").map_err(invalid)?;
            let budget = budget.map(|value| value.get() as u64);
            let wanted = status.as_ref().and_then(LosslessString::as_str);
            let edits = objective.is_some() || budget.is_some();
            if action == "update" && edits && matches!(wanted, Some("completed" | "stopped")) {
                return Err(Failure::message(
                    "Change the goal or end it, not both: send text and maxNoProgress without status completed or stopped",
                ));
            }
            let reservation = if action == "get" {
                Some(authorize_control(&self.policy, &context, "goal", action, &value).await?)
            } else {
                None
            };
            let service = self.autonomy.clone();
            let id = context.session_id.clone();
            let snapshot = crate::exec::spawn_read_blocking(move || service.snapshot(&id))
                .await
                .map_err(|_| Failure::Defect("Goal read unavailable".into()))?
                .map_err(failure)?;
            let revision = snapshot.sequence;
            let before = snapshot.state;
            let existing = before.goal.as_ref();
            let id = context.session_id.clone();
            let sessions = self.sessions.clone();
            let parent = crate::exec::spawn_read_blocking(move || sessions.get(&id))
                .await
                .map_err(|_| Failure::Defect("Session read unavailable".into()))?
                .map_err(|error| Failure::Defect(error.to_string()))?
                .ok_or_else(|| Failure::message("Session not found"))?
                .parent_id;
            let inherited = match &parent {
                Some(parent) if matches!(action, "get" | "rework") => {
                    let service = self.autonomy.clone();
                    let parent = parent.clone();
                    crate::exec::spawn_read_blocking(move || {
                        let Some(owner) = service.goal_owner(&parent).map_err(failure)? else {
                            return Ok(None);
                        };
                        let target = service.snapshot(&owner).map_err(failure)?;
                        Ok::<_, Failure>(Some((owner, target)))
                    })
                    .await
                    .map_err(|_| Failure::Defect("Goal owner unavailable".into()))??
                }
                _ => None,
            };
            let _reservation = match reservation {
                Some(read) => read,
                None => authorize_control(&self.policy, &context, "goal", action, &value).await?,
            };
            let mut owner = None;
            let (returned_action, state, message) = match action {
                "set" | "stop" | "clear" => {
                    let change = match action {
                        "set" => Edit::Set {
                            objective: objective.expect("validated objective"),
                            budget,
                        },
                        "stop" => Edit::Stop,
                        _ => Edit::Clear,
                    };
                    let (state, message) = self.edit(&context, revision, &before, change).await?;
                    (action, state, message)
                }
                "get" => {
                    let pending = before.request_in_flight();
                    let mut message = match existing {
                        None if pending => PENDING.to_owned(),
                        None => "No active goal. Goal is off.".to_owned(),
                        Some(goal) => describe(goal),
                    };
                    let mut shown = before.clone();
                    if parent.is_some() {
                        match inherited {
                            Some((id, target)) if existing.is_none() => {
                                let goal = target.state.goal.as_ref().expect("owned goal");
                                let id = text(id.as_lossless());
                                message = format!(
                                    "This Session has no goal of its own. The goal of parent Session {id} covers its work: {}",
                                    describe(goal)
                                );
                                owner = Some(id);
                                shown = target.state;
                            }
                            _ if existing.is_some() => {
                                message = format!("This Session's own goal. {message}");
                            }
                            _ => {}
                        }
                    }
                    (action, shown, message)
                }
                "report" => {
                    if !existing.is_some_and(autonomy::Goal::is_active) {
                        return Err(Failure::message("No active goal to report"));
                    }
                    let (open, fence) = self.reviews(&context).await?;
                    if open > 0 {
                        let message = format!(
                            "Not counted: {open} item(s) in this Session family remain in review."
                        );
                        (action, before, message)
                    } else {
                        let state = self
                            .settle_checked(&context, revision, fence, State::report)
                            .await?;
                        let goal = state
                            .goal
                            .as_ref()
                            .ok_or_else(|| Failure::Defect("Goal report lost goal".into()))?;
                        let message = format!(
                            "Goal no-progress attempt {}/{} reported; status {}.",
                            goal.no_progress,
                            goal.max_no_progress,
                            goal.status.as_str()
                        );
                        (action, state, message)
                    }
                }
                "rework" => {
                    let opened =
                        rework_state.as_ref().and_then(LosslessString::as_str) == Some("opened");
                    if unit.is_none() || rework_state.is_none() || (opened && reason.is_none()) {
                        return Err(Failure::message(
                            "Rework requires unit, state, and a reason when opened",
                        ));
                    }
                    if !opened && evidence.is_none() {
                        return Err(Failure::message(
                            "Resolved rework requires evidence naming the check that now passes",
                        ));
                    }
                    let mut targets = Vec::new();
                    if existing.is_some_and(autonomy::Goal::is_active) {
                        targets.push((context.session_id.clone(), revision, before.clone()));
                    }
                    if let Some((id, target)) = inherited {
                        targets.push((id, target.sequence, target.state));
                    }
                    if targets.is_empty() {
                        return Err(Failure::message("No active goal to record rework"));
                    }
                    let unit = text(unit.as_ref().expect("validated unit"));
                    if !opened {
                        targets.retain(|(_, _, state)| {
                            state
                                .goal
                                .as_ref()
                                .and_then(|goal| goal.rework_open.as_ref())
                                .is_some_and(|open| {
                                    open.iter()
                                        .any(|item| item.unit.as_str() == Some(unit.as_str()))
                                })
                        });
                        if targets.is_empty() {
                            return Err(Failure::message(format!("No open rework for {unit}")));
                        }
                    }
                    let detail = reason
                        .as_ref()
                        .or(evidence.as_ref())
                        .map(text)
                        .unwrap_or_default();
                    let mut recorded = None;
                    for (id, sequence, _) in targets {
                        let applied = self
                            .autonomy
                            .rework_if_current(
                                &id,
                                Some((sequence, context.cancellation.clone())),
                                unit.clone(),
                                detail.clone(),
                                opened,
                            )
                            .await
                            .map_err(failure)?;
                        let state = applied_state(applied, &context)?;
                        recorded.get_or_insert(state);
                    }
                    let state = recorded.expect("rework target");
                    let message = if opened {
                        format!(
                            "Rework opened for {unit}; rework count {}. Fix it, re-run the check, then resolve it with evidence.",
                            state
                                .goal
                                .as_ref()
                                .and_then(|goal| goal.rework)
                                .unwrap_or(0)
                        )
                    } else {
                        format!(
                            "Rework resolved for {unit}: {}",
                            evidence.as_ref().map(text).unwrap_or_default()
                        )
                    };
                    (action, state, message)
                }
                "complete" => {
                    if !existing.is_some_and(autonomy::Goal::is_active) {
                        return Err(Failure::message("No active goal to complete"));
                    }
                    let state = self
                        .complete(&context, revision, existing.expect("active goal"))
                        .await?;
                    let message = format!(
                        "Goal completed: {}. It will disappear from sidebar.",
                        text(
                            &state
                                .goal
                                .as_ref()
                                .ok_or_else(|| Failure::Defect("Goal completion lost goal".into()))?
                                .text
                        )
                    );
                    (action, state, message)
                }
                _ => {
                    if edits || wanted == Some("active") {
                        let change = Edit::Update {
                            objective,
                            budget,
                            resume: wanted == Some("active"),
                        };
                        let (state, message) =
                            self.edit(&context, revision, &before, change).await?;
                        ("update", state, message)
                    } else if wanted == Some("stopped") {
                        let (state, message) =
                            self.edit(&context, revision, &before, Edit::Stop).await?;
                        ("update", state, message)
                    } else {
                        let goal = existing.ok_or_else(|| {
                            Failure::message(
                                "No existing goal to update. Use set with the objective in text.",
                            )
                        })?;
                        if wanted == Some("completed") {
                            let state = self.complete(&context, revision, goal).await?;
                            (
                                "update",
                                state,
                                format!("Goal marked completed: {}", text(&goal.text)),
                            )
                        } else {
                            let message = format!(
                                "Goal unchanged: {} (status {})",
                                text(&goal.text),
                                goal.status.as_str()
                            );
                            ("update", before, message)
                        }
                    }
                }
            };
            let encoded = state.encode();
            let goal = match &encoded {
                JsonValue::Object(object) => object.get(&"goal".into()).cloned(),
                _ => None,
            };
            Ok(output(
                ObjectEncoder::new()
                    .field("action", returned_action)
                    .optional("goal", &goal)
                    .optional(
                        "owner",
                        &owner.map(|id: String| LosslessString::from(id.as_str())),
                    )
                    .field("message", message.as_str())
                    .finish(),
                message,
            ))
        })
    }
}

impl Goal {
    async fn edit(
        &self,
        context: &Context,
        revision: i64,
        before: &State,
        change: Edit,
    ) -> Result<(State, String), Failure> {
        if before.request_in_flight() {
            return Err(Failure::message(PENDING));
        }
        let Planned {
            next,
            replaced,
            message,
        } = plan(before, change);
        let Some(next) = next else {
            return Ok((before.clone(), message));
        };
        let notice = replaced
            .map(|(kind, goal)| notice(&context.session_id, revision, kind, &goal))
            .transpose()?;
        let applied = self
            .autonomy
            .edit_goal_if_current(
                &context.session_id,
                revision,
                notice,
                context.cancellation.clone(),
                next,
            )
            .await
            .map_err(failure)?;
        Ok((applied_state(applied, context)?, message))
    }

    async fn reviews(
        &self,
        context: &Context,
    ) -> Result<(usize, crate::session::review_fold::Fence), Failure> {
        let client = self.sessions.client.clone();
        let id = context.session_id.clone();
        crate::exec::spawn_read_blocking(move || {
            crate::session::review_fold::family_open(&client.snapshot()?, id.as_lossless())
        })
        .await
        .map_err(|_| Failure::Defect("Review read unavailable".into()))?
        .map_err(|error| Failure::Defect(error.to_string()))
    }

    async fn settle_checked(
        &self,
        context: &Context,
        revision: i64,
        fence: crate::session::review_fold::Fence,
        transition: fn(&State) -> Option<State>,
    ) -> Result<State, Failure> {
        let applied = self
            .autonomy
            .settle_goal_if_current(
                &context.session_id,
                revision,
                fence,
                context.cancellation.clone(),
                transition,
            )
            .await
            .map_err(failure)?;
        applied_state(applied, context)
    }

    async fn complete(
        &self,
        context: &Context,
        revision: i64,
        goal: &autonomy::Goal,
    ) -> Result<State, Failure> {
        if !goal.is_active() {
            return Err(Failure::message("No active goal to complete"));
        }
        let (open, fence) = self.reviews(context).await?;
        let rejection = match &goal.failure {
            Some(failure) => {
                let unit = text(&failure.unit);
                let clears = match unit.strip_prefix("tool/") {
                    Some(tool) => {
                        format!("a successful {tool} call in this Session or a clean iteration")
                    }
                    None => "a successful model step in this Session or a clean iteration".into(),
                };
                Some((
                    format!(
                        "Goal cannot complete: failure {} (class {}, unit {}) stopped this Session's own iteration and is unresolved.",
                        text(&failure.fingerprint),
                        text(&failure.class),
                        unit
                    ),
                    format!(
                        "{} occurrence{}. It clears after {clears}.",
                        failure.count,
                        if failure.count == 1 { "" } else { "s" }
                    ),
                ))
            }
            None => {
                let client = self.sessions.client.clone();
                let id = context.session_id.clone();
                let goal = goal.clone();
                crate::exec::spawn_read_blocking(move || {
                    Self::verification_rejection(&client, &id, &goal)
                })
                .await
                .map_err(|_| Failure::Defect("Goal verification unavailable".into()))??
            }
        };
        let Some((reason, detail)) = rejection else {
            if open > 0 {
                return Err(Failure::message(
                    "Goal cannot complete while family reviews remain open",
                ));
            }
            return self
                .settle_checked(context, revision, fence, State::complete)
                .await;
        };
        let client = self.sessions.client.clone();
        let id = context.session_id.clone();
        let previous = reason.clone();
        let repeated = crate::exec::spawn_read_blocking(move || {
            autonomy::verification::repeats_rejection(&client, &id, &previous)
        })
        .await
        .map_err(|_| Failure::Defect("Goal rejection history unavailable".into()))?
        .map_err(|error| Failure::Defect(error.to_string()))?;
        let budget = if repeated && open == 0 {
            let state = self
                .settle_checked(context, revision, fence, State::report)
                .await?;
            let goal = state
                .goal
                .as_ref()
                .ok_or_else(|| Failure::Defect("Goal report lost goal".into()))?;
            format!(
                "No new work since the identical previous rejection: no-progress attempt {}/{} charged{}.",
                goal.no_progress,
                goal.max_no_progress,
                if goal.status == GoalStatus::Exhausted {
                    "; the goal is exhausted"
                } else {
                    ""
                }
            )
        } else if open > 0 {
            "No-progress charges are paused while family reviews remain open.".into()
        } else {
            "Without an open family review, calling complete again with no new tool call, check run, edit or descendant work since this rejection uses one no-progress attempt.".into()
        };
        Err(Failure::message(format!("{reason}\n{detail}\n{budget}")))
    }

    fn verification_rejection(
        client: &ycoding_store::Client,
        id: &ycoding_schema::session::Id,
        goal: &autonomy::Goal,
    ) -> Result<Option<(String, String)>, Failure> {
        if let Some(open) = goal.rework_open.as_deref().filter(|open| !open.is_empty()) {
            return Ok(Some((
                format!(
                    "Goal cannot complete: open rework {} is unresolved.",
                    open.iter()
                        .map(|item| text(&item.unit))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                "Resolve each unit with goal rework state resolved and evidence after its check passes.".into(),
            )));
        }
        let defect = |error: ycoding_store::Error| Failure::Defect(error.to_string());
        if let Some(rejection) = autonomy::verification::check_rejection(
            client,
            id,
            &text(goal.raw_text.as_ref().unwrap_or(&goal.text)),
        )
        .map_err(defect)?
        {
            return Ok(Some(rejection));
        }
        autonomy::verification::change_rejection(client, id).map_err(defect)
    }
}
fn plan(before: &State, change: Edit) -> Planned {
    let unchanged = |message: String| Planned {
        next: None,
        replaced: None,
        message,
    };
    let existing = before.goal.as_ref();
    match change {
        Edit::Set { objective, budget } => match existing {
            Some(goal) if goal.is_active() && same_objective(goal, &objective) => {
                revise(before, goal, None, budget, false)
            }
            _ => {
                let goal = autonomy::accepted(before.replace_goal(autonomy::Goal {
                    set_by_session: true,
                    ..autonomy::Goal::new(&objective, None, budget)
                }));
                let created = goal.goal.as_ref().expect("created goal");
                Planned {
                    message: format!(
                        "Active goal (iteration 0, noProgress 0/{}): {}",
                        created.max_no_progress,
                        text(&created.text)
                    ),
                    replaced: existing
                        .filter(|old| !same_objective(old, &objective))
                        .map(|old| ("replaced", old.clone())),
                    next: Some(goal),
                }
            }
        },
        Edit::Update {
            objective,
            budget,
            resume,
        } => match (existing, objective) {
            (Some(goal), objective) => revise(before, goal, objective, budget, resume),
            (None, Some(objective)) => plan(before, Edit::Set { objective, budget }),
            (None, None) => {
                unchanged("No goal to change. Use set with the objective in text.".into())
            }
        },
        Edit::Stop => match existing {
            None => unchanged("No goal to stop.".into()),
            Some(goal) if goal.status == GoalStatus::Stopped => {
                unchanged("Goal already stopped.".into())
            }
            Some(_) => Planned {
                next: Some(before.stop_goal()),
                replaced: None,
                message: "Goal stopped and removed from sidebar.".into(),
            },
        },
        Edit::Clear => match existing {
            None => unchanged("No goal to clear.".into()),
            Some(goal) => Planned {
                next: Some(State {
                    goal: None,
                    ..before.clone()
                }),
                replaced: Some(("cleared", goal.clone())),
                message: format!("Goal cleared: {}", text(&goal.text)),
            },
        },
    }
}

fn revise(
    before: &State,
    goal: &autonomy::Goal,
    objective: Option<String>,
    budget: Option<u64>,
    resume: bool,
) -> Planned {
    let mut state = if resume && !goal.is_active() {
        autonomy::accepted(before.resume_goal().expect("existing goal"))
    } else {
        before.clone()
    };
    let mut next = state.goal.clone().expect("existing goal");
    if resume && !goal.is_active() {
        next.set_by_session = true;
    }
    let mut replaced = None;
    if let Some(objective) = objective.filter(|objective| !same_objective(goal, objective)) {
        let previous = text(goal.raw_text.as_ref().unwrap_or(&goal.text));
        let named = autonomy::verification::required_checks(&objective);
        let kept = autonomy::verification::required_checks(&previous)
            .into_iter()
            .filter(|check| !named.contains(check))
            .map(|check| format!("`{check}`"))
            .collect::<Vec<_>>();
        next.raw_text = Some(if kept.is_empty() {
            objective.as_str().into()
        } else {
            format!("{objective}\nStill required: {}", kept.join(", ")).into()
        });
        if !next.set_by_session && next.user_text.is_none() {
            next.user_text = Some(goal.text.clone());
        }
        next.text = objective.into();
        next.supervision = None;
        next.last_progress_digest = None;
        replaced = Some(("updated", goal.clone()));
    }
    if let Some(budget) = budget {
        next.max_no_progress = budget;
    }
    state.goal = Some(next.clone());
    let message = format!("Goal updated. {}", describe(&next));
    if state == *before {
        return Planned {
            next: None,
            replaced: None,
            message: format!("Goal unchanged. {}", describe(goal)),
        };
    }
    Planned {
        next: Some(state),
        replaced,
        message,
    }
}

fn same_objective(goal: &autonomy::Goal, objective: &str) -> bool {
    goal.text.as_str() == Some(objective)
        || goal.raw_text.as_ref().and_then(LosslessString::as_str) == Some(objective)
}

fn describe(goal: &autonomy::Goal) -> String {
    if goal.is_active() {
        format!(
            "Active goal (iteration {}, noProgress {}/{}): {}",
            goal.iteration,
            goal.no_progress,
            goal.max_no_progress,
            text(&goal.text)
        )
    } else {
        format!("Goal is {}: {}", goal.status.as_str(), text(&goal.text))
    }
}

fn notice(
    session: &ycoding_schema::session::Id,
    revision: i64,
    kind: &str,
    goal: &autonomy::Goal,
) -> Result<pending::Request, Failure> {
    let defect = |error: String| Failure::Defect(error);
    let identity = sha256(&format!("{}\0{revision}", text(session.as_lossless())));
    let body = format!(
        "This Session {kind} its goal. The previous goal no longer applies as written (status {}, iteration {}, noProgress {}/{}): {}",
        goal.status.as_str(),
        goal.iteration,
        goal.no_progress,
        goal.max_no_progress,
        text(&goal.text)
    );
    let input = session_pending::Message::decode(
        &ObjectEncoder::new()
            .field("type", "synthetic")
            .field(
                "data",
                &ObjectEncoder::new()
                    .field("text", body.as_str())
                    .field("description", format!("Goal · {kind}").as_str())
                    .field(
                        "metadata",
                        &ObjectEncoder::new()
                            .field(
                                "autonomy",
                                &ObjectEncoder::new().field("goal", &true).finish(),
                            )
                            .finish(),
                    )
                    .finish(),
            )
            .field("delivery", "steer")
            .finish(),
    )
    .map_err(|error| defect(error.to_string()))?;
    Ok(pending::Request {
        id: session_message::Id::new(format!("msg_goal_change_{}", &identity[..24]))
            .map_err(|error| defect(error.to_string()))?,
        session_id: session.clone(),
        input,
        event_id: crate::session::projector::random_event_id()
            .map_err(|error| defect(error.to_string()))?,
        created: chrono::Utc::now().timestamp_millis(),
    })
}

fn applied_state(applied: autonomy::Applied, context: &Context) -> Result<State, Failure> {
    if applied.applied {
        Ok(applied.state)
    } else if context.cancellation.is_cancelled() {
        Err(Failure::Cancelled)
    } else {
        Err(Failure::message(
            "Goal not changed. Check the current root Session, Goal and reviews before proceeding.",
        ))
    }
}
fn text(value: &LosslessString) -> String {
    String::from_utf16_lossy(&value.code_units().collect::<Vec<_>>())
}
fn failure(error: autonomy::Error) -> Failure {
    match error {
        autonomy::Error::NotFound(_) => Failure::message("Session not found"),
        _ => Failure::Defect(error.to_string()),
    }
}
