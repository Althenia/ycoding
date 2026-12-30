use super::{
    native::definition,
    session_action::{decode, invalid, output, permit},
    subagent_control::failure,
};
use crate::{
    job::{self, Jobs},
    resources::{
        agent,
        config::Configuration,
        decision::{engine::DecisionEngine, workflows},
        domain_state::DomainState,
    },
    session::{
        execution,
        orchestration::{self, Preflight},
        run_coordinator::{Outcome, RunFuture},
        store,
    },
    tools::{
        context::{Context, Progress, policy::LeafPolicy},
        registry::{Failure, Tool, ToolFuture},
    },
};
use futures_util::FutureExt;
use std::{sync::Arc, time::Duration};
use ycoding_ai::llm::ToolDefinition;
use ycoding_schema::coordination::SubagentRequestBlockedReason;
use ycoding_schema::{
    JsonValue, LosslessString, ObjectDecoder, ObjectEncoder, Presence, model, schema::PositiveInt,
    session, session_message,
};

pub const MAX_TIMEOUT_MS: u64 = 86_400_000;
pub const PROGRESS_PROMPT: &str = "Report current status, blockers, and ETA.";
pub const NO_TEXT: &str = "Subagent completed without a text response.";

fn child_timeout(fields: &ObjectDecoder<'_>) -> Result<Option<u64>, Failure> {
    match fields.presence::<PositiveInt>("timeout").map_err(invalid)? {
        Presence::Absent | Presence::Null => Ok(None),
        Presence::Value(timeout) if timeout.get() as u64 <= MAX_TIMEOUT_MS => {
            Ok(Some(timeout.get() as u64))
        }
        Presence::Value(_) => Err(Failure::message("Invalid subagent launch input")),
    }
}

pub trait Execution: Send + Sync {
    fn resume(&self, id: session::Id) -> RunFuture;
    fn interrupt(&self, id: session::Id) -> RunFuture;
    fn request_interrupt(&self, id: &session::Id) -> Outcome;
    fn active(&self) -> Vec<session::Id>;
}
impl Execution for &'static execution::Execution {
    fn resume(&self, id: session::Id) -> RunFuture {
        let service = *self;
        Box::pin(async move { service.resume(&id).await })
    }
    fn interrupt(&self, id: session::Id) -> RunFuture {
        let service = *self;
        Box::pin(async move { service.interrupt(&id).await })
    }
    fn request_interrupt(&self, id: &session::Id) -> Outcome {
        execution::Execution::request_interrupt(self, id)
    }
    fn active(&self) -> Vec<session::Id> {
        execution::Execution::active(self)
    }
}
pub struct Subagent {
    pub store: store::Service,
    pub orchestration: Arc<orchestration::Service>,
    pub preflight: Preflight,
    pub execution: Arc<dyn Execution>,
    pub policy: Arc<LeafPolicy>,
    pub jobs: Jobs,
    pub agents: DomainState<agent::Service>,
    pub config: Arc<Configuration>,
    pub collator: Arc<crate::tools::code_mode::Collation>,
    pub decisions: Option<DecisionEngine>,
}
impl Subagent {
    fn watch_model(&self, child: &ycoding_schema::session::Id, task: &str, model: &model::Ref) {
        let Some(engine) = self.decisions.clone() else {
            return;
        };
        let mut models = vec![model.clone()];
        for candidate in crate::session::runner::fallback_chain(&self.config, model) {
            if !models.contains(&candidate) {
                models.push(candidate);
            }
        }
        let models = models
            .iter()
            .filter_map(|model| {
                Some(workflows::ModelCandidate {
                    name: workflows::model_name(model),
                    facts: self.preflight.model_facts(model)?,
                })
            })
            .collect::<Vec<_>>();
        if models.len() < 2 || models[0].name != workflows::model_name(model) {
            return;
        }
        let (child, task) = (child.clone(), task.chars().take(2_000).collect::<String>());
        crate::exec::spawn(async move {
            workflows::watch_child_model(&engine, &child, &task, &models).await;
        })
        .detach();
    }
    pub fn available_agents(
        &self,
        context: &Context,
    ) -> Result<Vec<ycoding_schema::agent::Info>, Failure> {
        let agents = self.agents.snapshot();
        let mut available = agents
            .list()
            .into_iter()
            .filter(|agent| agent.mode.as_str() != Some("primary") && !agent.hidden)
            .filter_map(|agent| {
                match self.policy.permissions.evaluate_effective(
                    &context.session_id,
                    Some(&context.agent),
                    &"subagent".into(),
                    &agent.id,
                ) {
                    Ok(crate::tools::policy::Effect::Deny) => None,
                    Ok(_) => Some(Ok(agent.clone())),
                    Err(error) => Some(Err(Failure::message(format!("{error:?}")))),
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        available.sort_by(|left, right| {
            (self.collator)(
                &left.id.code_units().collect::<Vec<_>>(),
                &right.id.code_units().collect::<Vec<_>>(),
            )
        });
        Ok(available)
    }
    async fn refuse(&self, context: &Context, agent: &str, error: orchestration::Error) -> Failure {
        let blocked = match &error {
            orchestration::Error::Blocked(blocked) => Some(blocked.clone()),
            orchestration::Error::DepthLimit(_) => Some(orchestration::Blocked {
                reason: SubagentRequestBlockedReason::ConcurrencyCeiling,
                message: error.to_string(),
            }),
            _ => None,
        };
        if let Some(blocked) = blocked
            && !context.cancellation.is_cancelled()
        {
            let (message, _) = context.source.identity();
            let message_id = message.to_utf8().unwrap_or_default();
            let call_id = context.invocation_id().to_utf8().unwrap_or_default();
            let _ = self
                .orchestration
                .record_blocked(
                    &context.session_id,
                    &orchestration::BlockedRequest {
                        agent,
                        message_id: &message_id,
                        call_id: &call_id,
                    },
                    &blocked,
                )
                .await;
        }
        failure(error)
    }
    pub fn description_for(&self, context: &Context) -> Result<LosslessString, Failure> {
        let base = self.definition("subagent").description;
        let agents = self.available_agents(context)?;
        if agents.is_empty() {
            return Ok(base);
        }
        Ok(format!(
            "{}\n\nAvailable subagents:\n{}",
            base.to_utf8().unwrap_or_default(),
            agents
                .iter()
                .map(|agent| format!(
                    "- {}: {}",
                    agent.id.to_utf8().unwrap_or_default(),
                    agent
                        .description
                        .as_ref()
                        .map(|description| description.to_utf8().unwrap_or_default())
                        .unwrap_or_else(|| {
                            "This subagent should only be called when explicitly requested.".into()
                        })
                ))
                .collect::<Vec<_>>()
                .join("\n")
        )
        .into())
    }
}
impl Tool for Subagent {
    fn external_support(&self) -> crate::tools::registry::ExternalSupport {
        crate::tools::registry::ExternalSupport::Session
    }
    fn definition(&self, name: &str) -> ToolDefinition {
        definition(name, include_str!("subagent.tool.json"))
    }
    fn permission(&self) -> Option<&str> {
        None
    }
    fn settle(&self, input: JsonValue, context: Context) -> ToolFuture<'_> {
        Box::pin(async move {
            let JsonValue::Object(raw) = &input else {
                return Err(Failure::message("Invalid subagent launch input"));
            };
            if raw.iter().any(|(key, _)| {
                !matches!(
                    key.as_str(),
                    Some(
                        "agent"
                            | "description"
                            | "prompt"
                            | "background"
                            | "model"
                            | "timeout"
                            | "shared_context"
                    )
                )
            }) {
                return Err(Failure::message("Invalid subagent launch input"));
            }
            let fields = decode(&input)?;
            let agent: LosslessString = fields.field("agent").map_err(invalid)?;
            let description: LosslessString = fields.field("description").map_err(invalid)?;
            let prompt: LosslessString = fields.field("prompt").map_err(invalid)?;
            let _: Option<bool> = fields.optional("background").map_err(invalid)?;
            let selected_model: Option<model::Ref> = fields.optional("model").map_err(invalid)?;
            let shared_context = raw
                .get(&"shared_context".into())
                .map(crate::session::shared_context::Selection::decode)
                .transpose()
                .map_err(Failure::message)?;
            if let Some(JsonValue::Object(model)) = raw.get(&"model".into())
                && model.iter().any(|(key, _)| {
                    !matches!(
                        key.as_str(),
                        Some("id" | "providerID" | "variant" | "profile")
                    )
                })
            {
                return Err(Failure::message("Invalid subagent launch input"));
            }
            let timeout = child_timeout(&fields)?;
            if description.code_units().count() > 4096
                || prompt.code_units().count() > 65536
                || description.to_utf8().unwrap_or_default().len() > 4096
                || prompt.to_utf8().unwrap_or_default().len() > 65536
            {
                return Err(Failure::message("Invalid subagent launch input"));
            }
            if context.cancellation.is_cancelled() {
                return Err(Failure::Cancelled);
            }
            let limit = match self.config.latest("experimental") {
                Some(JsonValue::Object(value)) => value
                    .get(&"subagent_depth".into())
                    .and_then(|value| {
                        if let JsonValue::Number(number) = value {
                            Some(*number as usize)
                        } else {
                            None
                        }
                    })
                    .unwrap_or(1),
                _ => 1,
            };
            let requested = agent.to_utf8().unwrap_or_default();
            if self
                .orchestration
                .depth(&context.session_id)
                .map_err(failure)?
                >= limit
            {
                return Err(self
                    .refuse(
                        &context,
                        &requested,
                        orchestration::Blocked::error(
                            SubagentRequestBlockedReason::ConcurrencyCeiling,
                            format!(
                                "Subagent depth limit reached ({limit}). Increase \"experimental.subagent_depth\" to allow nested subagents."
                            ),
                        ),
                    )
                    .await);
            }
            if let Err(error) = self.orchestration.check_launch_gate(&context.session_id) {
                return Err(self.refuse(&context, &requested, error).await);
            }
            let prepared = match self
                .preflight
                .prepare(
                    &context.session_id,
                    &orchestration::PreflightRequest {
                        agent: agent.clone(),
                        model: selected_model.clone(),
                        caller: Some(context.agent.clone()),
                    },
                )
                .await
            {
                Ok(prepared) => prepared,
                Err(error) => return Err(self.refuse(&context, &requested, error).await),
            };
            let target = prepared.agent.to_utf8().unwrap_or_default();
            let denied = format!("Subagent denied: {target}");
            if let Err(failure) =
                permit(&self.policy, &context, "subagent", &target, true, &denied).await
            {
                if matches!(failure, Failure::Cancelled | Failure::Defect(_)) {
                    return Err(failure);
                }
                return Err(self
                    .refuse(
                        &context,
                        &requested,
                        orchestration::Blocked::error(
                            SubagentRequestBlockedReason::PermissionDenied,
                            denied,
                        ),
                    )
                    .await);
            }
            if context.cancellation.is_cancelled() {
                return Err(Failure::Cancelled);
            }
            let open_model = (selected_model.is_none()
                && self
                    .agents
                    .snapshot()
                    .resolve(Some(&prepared.agent))
                    .is_some_and(|agent| agent.model.is_none()))
            .then(|| prepared.model.clone());
            let task = prompt.to_utf8().unwrap_or_default();
            let launched = self
                .orchestration
                .launch_attributed_with_context(
                    orchestration::LaunchInput {
                        parent_id: context.session_id.clone(),
                        source: context.source.clone(),
                        invocation_id: context.invocation_id().clone(),
                        description: description.to_utf8().unwrap_or_default(),
                        prompt: task.clone(),
                        depth_limit: limit,
                        prepared,
                        guardrails: self.policy.guardrails.clone(),
                    },
                    &context.cancellation,
                    &context.attribution,
                    shared_context.as_ref(),
                )
                .await;
            let child = match launched {
                Ok(child) => child,
                Err(error) => return Err(self.refuse(&context, &requested, error).await),
            };
            if context.cancellation.is_cancelled() {
                self.orchestration
                    .cancel(&context.session_id, &child.session_id)
                    .await
                    .map_err(failure)?;
                return Err(Failure::Cancelled);
            }
            if let Some(model) = &open_model {
                self.watch_model(&child.session_id, &task, model);
            }
            let JsonValue::Object(structured) = ObjectEncoder::new()
                .field("sessionID", &child.session_id)
                .field("status", "running")
                .finish()
            else {
                unreachable!()
            };
            context
                .report(Progress {
                    structured,
                    content: vec![],
                })
                .await;
            if context.cancellation.is_cancelled() {
                self.orchestration
                    .cancel(&context.session_id, &child.session_id)
                    .await
                    .map_err(failure)?;
                return Err(Failure::Cancelled);
            }
            let store = self.store.clone();
            let orchestration = self.orchestration.clone();
            let execution = self.execution.clone();
            let id = child.session_id.clone();
            let parent = context.session_id.clone();
            let attribution = context.attribution.clone();
            let job_id = id.as_lossless().to_utf8().unwrap_or_default();
            let jobs = self.jobs.clone();
            let started = self.jobs.start(job::StartInput {id: Some(job_id.clone()), kind: "subagent".into(), title: Some(description.to_utf8().unwrap_or_default()), metadata: Some(serde_json::Map::new()), run: Box::pin(async move {
                let mut guard = RunningChild {execution: execution.clone(), orchestration: orchestration.clone(), id: id.clone(), armed: true};
                let interrupted = std::sync::atomic::AtomicBool::new(false);
                let run = async {
                    let progress = async {
                        loop {
                            crate::exec::sleep(Duration::from_secs(600)).await;
                            let message = session_message::Id::new(crate::platform::identifier("msg_").map_err(|error| error.to_string())?).map_err(|error| error.to_string())?;
                            orchestration.send_attributed(&parent, &id, &message, PROGRESS_PROMPT, "steer", &attribution).await.map_err(|error| error.to_string())?;
                        }
                    };
                    futures_util::select! {
                        result = execution.resume(id.clone()).fuse() => result.map_err(|error| {if matches!(error, crate::session::run_coordinator::Error::Interrupted(_)) {interrupted.store(true, std::sync::atomic::Ordering::Relaxed);} error.to_string()}),
                        result = progress.fuse() => result,
                    }?;
                    let completed = id.clone();
                    let recent = crate::exec::spawn_read_blocking(move || store.recent(&completed, 20))
                        .await.map_err(|_| "Subagent result read interrupted".to_owned())?
                        .map_err(|error| error.to_string())?;
                    let errored = recent.iter().rev().find_map(|message| match message { session_message::Info::Assistant(assistant) => Some(assistant), _ => None }).and_then(|assistant| assistant.error.as_ref());
                    let latest = match errored {
                        Some(error) => error.message.to_utf8().unwrap_or_default(),
                        None => recent.into_iter().rev().find_map(|message| match message { session_message::Info::Assistant(assistant) if assistant.time.completed.is_some() && assistant.error.is_none() => Some(crate::session::helper_generation::assistant_text(&assistant.content)), _ => None }).filter(|text| !text.is_empty()).unwrap_or_else(|| NO_TEXT.into()),
                    };
                    orchestration.settle(&id, orchestration::Settlement::Completed {excerpt: Some(latest.chars().take(16384).collect())}).await.map_err(|error| error.to_string())?;
                    Ok::<_, String>(latest)
                };
                let outcome = match timeout {
                    None => run.await,
                    Some(ms) => crate::exec::timeout(Duration::from_millis(ms), run)
                        .await
                        .unwrap_or_else(|_| Err(format!("Subagent timed out after {ms} ms."))),
                };
                if interrupted.load(std::sync::atomic::Ordering::Relaxed) {
                    guard.armed = false;
                    jobs.mark_cancelled(id.as_lossless().as_str().unwrap_or_default());
                    return outcome;
                }
                if let Err(error) = &outcome {
                    let _ = execution.interrupt(id.clone()).await;
                    orchestration.settle(&id, orchestration::Settlement::Failed {error: error.clone(), excerpt: Some(error.chars().take(16384).collect())}).await.map_err(|error| error.to_string())?;
                }
                guard.armed = false;
                outcome
            })});
            if let Err(error) = started {
                let _ = self.execution.interrupt(child.session_id.clone()).await;
                self.orchestration
                    .settle(
                        &child.session_id,
                        orchestration::Settlement::Failed {
                            error: error.to_string(),
                            excerpt: Some(error.to_string()),
                        },
                    )
                    .await
                    .map_err(failure)?;
                return Err(Failure::message(error.to_string()));
            }
            self.jobs
                .background(&job_id)
                .ok_or_else(|| Failure::message("Job not found"))?;
            let text = format!(
                "Subagent launched (id: {job_id}). Act on completion and failure notifications, verify and relay results, recover stalled or failed direct children through native controls, and start ready work immediately. Do not busy-poll status or wait with sleep or no-op commands. Do not mention the launch or any running, completed, failed, or total status unless explicitly requested."
            );
            Ok(output(
                ObjectEncoder::new()
                    .field("sessionID", &child.session_id)
                    .field("status", "running")
                    .field("output", text.as_str())
                    .finish(),
                text,
            ))
        })
    }
}
struct RunningChild {
    execution: Arc<dyn Execution>,
    orchestration: Arc<orchestration::Service>,
    id: session::Id,
    armed: bool,
}
impl Drop for RunningChild {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.execution.request_interrupt(&self.id);
        }
        self.orchestration.release_reservation(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_schema::parse_json;

    #[test]
    fn only_an_explicit_child_timeout_arms_a_timer() {
        for (json, expected) in [
            ("{}", None),
            (r#"{"timeout":null}"#, None),
            (r#"{"timeout":1}"#, Some(1)),
            (r#"{"timeout":3600000}"#, Some(3_600_000)),
            (r#"{"timeout":86400000}"#, Some(86_400_000)),
        ] {
            let input = parse_json(json).unwrap();
            assert_eq!(child_timeout(&decode(&input).unwrap()).unwrap(), expected);
        }
    }
}
