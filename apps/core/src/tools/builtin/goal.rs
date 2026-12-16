use super::{
    native::definition,
    session_action::{authorize_control, decode, invalid, output},
};
use crate::{
    session::autonomy::{self, GoalStatus, State},
    tools::{
        context::{Context, policy::LeafPolicy},
        registry::{Failure, Tool, ToolFuture},
    },
};
use std::sync::Arc;
use ycoding_ai::llm::ToolDefinition;
use ycoding_schema::{JsonValue, LosslessString, ObjectEncoder};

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
                "update" => &["status"],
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
            let request = if action == "set" {
                let objective: LosslessString = input.field("text").map_err(invalid)?;
                let objective = objective
                    .as_str()
                    .filter(|text| {
                        !text
                            .trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
                            .is_empty()
                    })
                    .ok_or_else(|| Failure::message("Goal text must be nonblank"))?;
                let budget: Option<ycoding_schema::schema::PositiveInt> =
                    input.optional("maxNoProgress").map_err(invalid)?;
                Some((objective.to_owned(), budget.map(|value| value.get() as u64)))
            } else {
                None
            };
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
            let rework_target = if action == "rework" {
                let service = self.autonomy.clone();
                let id = context.session_id.clone();
                let (owner, target) = crate::exec::spawn_read_blocking(move || {
                    let owner = service
                        .goal_owner(&id)
                        .map_err(failure)?
                        .ok_or_else(|| Failure::message("No active goal to record rework"))?;
                    let target = service.snapshot(&owner).map_err(failure)?;
                    Ok::<_, Failure>((owner, target))
                })
                .await
                .map_err(|_| Failure::Defect("Goal owner unavailable".into()))??;
                Some((owner, target))
            } else {
                None
            };
            let _reservation = match reservation {
                Some(read) => read,
                None => authorize_control(&self.policy, &context, "goal", action, &value).await?,
            };
            if action == "set" && existing.is_some_and(autonomy::Goal::is_active) {
                return Err(Failure::message(
                    "An active goal is set. Inspect it with get; only /goal or the UI can replace it.",
                ));
            }
            if action == "set"
                && before
                    .goal_request
                    .as_ref()
                    .is_some_and(|request| request.status.in_flight())
            {
                return Err(Failure::message(
                    "A user goal request is pending. Do not set another goal.",
                ));
            }
            let stop = async || {
                let applied = self
                    .autonomy
                    .stop_goal_if_current(
                        &context.session_id,
                        revision,
                        context.cancellation.clone(),
                    )
                    .await
                    .map_err(failure)?;
                applied_state(applied, &context)
            };
            let (returned_action, state, message) = match action {
                "set" => {
                    let (objective, budget) = request.expect("validated set request");
                    let applied = self
                        .autonomy
                        .create_goal_unless_busy(
                            &context.session_id,
                            revision,
                            objective,
                            budget,
                            context.cancellation.clone(),
                        )
                        .await
                        .map_err(failure)?;
                    let state = applied_state(applied, &context)?;
                    let goal = state.goal.as_ref().expect("created goal");
                    let message = format!(
                        "Active goal (iteration 0, noProgress 0/{}): {}",
                        goal.max_no_progress,
                        text(&goal.text)
                    );
                    (action, state, message)
                }
                "get" => {
                    let message = match existing {
                        None if before
                            .goal_request
                            .as_ref()
                            .is_some_and(|request| request.status.in_flight()) =>
                        {
                            "A user goal request is pending. Do not set another goal.".to_owned()
                        }
                        None => "No active goal. Goal is off.".to_owned(),
                        Some(goal) if goal.is_active() => format!(
                            "Active goal (iteration {}, noProgress {}/{}): {}",
                            goal.iteration,
                            goal.no_progress,
                            goal.max_no_progress,
                            text(&goal.text)
                        ),
                        Some(goal) => {
                            format!("Goal is {}: {}", goal.status.as_str(), text(&goal.text))
                        }
                    };
                    (action, before, message)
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
                    let (owner, target) = rework_target.expect("checked rework owner");
                    let unit = text(unit.as_ref().expect("validated unit"));
                    if owner == context.session_id && target.sequence != revision {
                        return Err(Failure::message(
                            "Goal changed; inspect it before recording rework",
                        ));
                    }
                    if !opened
                        && !target
                            .state
                            .goal
                            .as_ref()
                            .and_then(|goal| goal.rework_open.as_ref())
                            .is_some_and(|open| {
                                open.iter()
                                    .any(|item| item.unit.as_str() == Some(unit.as_str()))
                            })
                    {
                        return Err(Failure::message(format!("No open rework for {unit}")));
                    }
                    let state = self
                        .autonomy
                        .rework_if_current(
                            &owner,
                            Some((target.sequence, context.cancellation.clone())),
                            unit.clone(),
                            reason
                                .as_ref()
                                .or(evidence.as_ref())
                                .map(text)
                                .unwrap_or_default(),
                            opened,
                        )
                        .await
                        .map_err(failure)?;
                    let state = applied_state(state, &context)?;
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
                "update" => {
                    let goal = existing.ok_or_else(|| {
                        Failure::message("No existing goal to update. Use set only for an explicit user request.")
                    })?;
                    match status.as_ref().and_then(LosslessString::as_str) {
                        Some("completed") => {
                            let state = self.complete(&context, revision, goal).await?;
                            (
                                action,
                                state,
                                format!("Goal marked completed: {}", text(&goal.text)),
                            )
                        }
                        Some("stopped") => (
                            action,
                            stop().await?,
                            "Goal stopped and removed from sidebar.".into(),
                        ),
                        Some("active") if goal.status != GoalStatus::Active => {
                            return Err(Failure::message(
                                "Do not resume a goal with this tool. Resume through /goal.",
                            ));
                        }
                        _ => {
                            let message = format!(
                                "Goal unchanged: {} (status {})",
                                text(&goal.text),
                                goal.status.as_str()
                            );
                            (action, before, message)
                        }
                    }
                }
                _ => (
                    "stop",
                    stop().await?,
                    "Goal stopped and removed from sidebar.".into(),
                ),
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
                    .field("message", message.as_str())
                    .finish(),
                message,
            ))
        })
    }
}

impl Goal {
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
