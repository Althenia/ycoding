use super::{
    autonomy::{self, InterventionKind, SteerDecision, SteerFuture, SteerRequest},
    helper_generation::{Generate, Request, assistant_text, tail, trim, units},
    store,
};
use crate::{
    process::guardrails::is_whitespace,
    resources::{
        agent,
        decision::{engine::DecisionEngine, workflows},
        domain_state::DomainState,
    },
    tools::{code_mode::Cancellation, policy::helper::Role},
};
use std::{string::FromUtf16Error, sync::Arc};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, location, parse_json, permission, session,
    session_message,
};

pub fn agent() -> ycoding_schema::agent::Info {
    let mut info = agent::empty("goal".into());
    info.name = "Goal".into();
    info.mode = "primary".into();
    info.hidden = true;
    info.system = Some(agent::prompts::GOAL.into());
    info.permissions = vec![
        permission::Rule::decode(
            &parse_json(r#"{"action":"*","resource":"*","effect":"deny"}"#)
                .expect("static permission rule"),
        )
        .expect("static permission rule decodes"),
    ];
    info
}

#[derive(Clone)]
pub struct Environment {
    pub location: location::Ref,
    pub agents: DomainState<agent::Service>,
    pub generate: Arc<dyn Generate>,
    pub decisions: Option<DecisionEngine>,
}

pub type Provider = Arc<dyn Fn(&location::Ref) -> Option<Environment> + Send + Sync>;

type SessionProvider =
    dyn Fn(&session::Info) -> Option<(Environment, Arc<dyn Send + Sync>)> + Send + Sync;

pub struct Service {
    store: store::Service,
    provider: Arc<SessionProvider>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    ModelUnavailable,
    CalculationFailed,
    Interrupted,
}

impl Service {
    pub fn new(store: store::Service, provider: Provider) -> Self {
        Self::for_session(store, move |info| {
            Some((provider(&info.location)?, Arc::new(())))
        })
    }

    pub fn for_session(
        store: store::Service,
        provider: impl Fn(&session::Info) -> Option<(Environment, Arc<dyn Send + Sync>)>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            store,
            provider: Arc::new(provider),
        }
    }

    pub async fn synthesize(
        &self,
        session: &session::Info,
        text: &str,
        cancellation: &Cancellation,
    ) -> Result<String, Error> {
        self.generate(
            session,
            format!("Goal synthesis request:\n{text}"),
            cancellation,
        )
        .await
    }

    pub async fn start(
        &self,
        session: &session::Info,
        goal: &autonomy::Goal,
        cancellation: &Cancellation,
    ) -> Result<SteerDecision, Error> {
        self.steer_request(
            session,
            SteerRequest {
                session_id: session.id.clone(),
                goal: goal.clone(),
                latest_assistant_text: None,
            },
            "start",
            cancellation,
        )
        .await
    }

    async fn steer_request(
        &self,
        session: &session::Info,
        request: SteerRequest,
        phase: &str,
        cancellation: &Cancellation,
    ) -> Result<SteerDecision, Error> {
        let latest = match request.latest_assistant_text {
            Some(text) => Some(text),
            None => match self
                .store
                .latest(&request.session_id, "assistant")
                .map_err(|_| Error::CalculationFailed)?
            {
                Some(session_message::Info::Assistant(assistant)) => {
                    Some(assistant_text(&assistant.content))
                }
                _ => None,
            },
        };
        let latest = latest.map(|text| tail(&trim(&text), 2_000));
        let effective = autonomy::Service::new(self.store.client.clone())
            .effective(&session.id)
            .map_err(|_| Error::CalculationFailed)?;
        let answers = effective.answers;
        let answers_label = match answers {
            autonomy::DecisionMode::Auto => "enabled",
            autonomy::DecisionMode::ApproveForMe => {
                "approve_for_me (reviewer evaluates and escalates to the user on risk or uncertainty)"
            }
            autonomy::DecisionMode::Manual => "disabled",
        };
        let recent = self
            .store
            .recent(&session.id, 40)
            .map_err(|_| Error::CalculationFailed)?;
        let checked = autonomy::verification::verification(&recent);
        let tool_outcomes = summarize_tool_outcomes(&recent);
        let clarification = latest_user_clarification(&recent, request.goal.accepted);
        let description = request.goal.describe();
        let mut lines = vec![
            "Goal steer request:".to_owned(),
            format!(
                "Active goal: {}",
                request
                    .goal
                    .text
                    .to_utf8()
                    .map_err(|_| Error::CalculationFailed)?
            ),
            format!("Phase: {phase}"),
            format!("Current iteration: {}", request.goal.iteration),
            description,
            checked.to_owned(),
        ];
        if let Some(outcomes) = tool_outcomes {
            lines.push(format!("Recent tool outcomes:\n{outcomes}"));
        }
        if let Some(clarification) = clarification {
            lines.push(format!(
                "Latest user clarification (supersedes prior assumptions and steers): {clarification}"
            ));
        }
        if request
            .goal
            .supervision
            .as_ref()
            .is_some_and(|supervision| supervision.repeat_count >= 1)
        {
            lines.push(
                "Escalation: The prior intervention repeated without changing evidence. Challenge unsupported assumptions, change strategy, or return KIND: wait rather than repeating the same directive."
                    .to_owned(),
            );
        }
        if effective.deferred {
            lines.push("Defer is on. Leave pending decisions to the user in Review; do not retry, answer or assume approval. Direct only independent work. If none remains, return KIND: wait.".to_owned());
        }
        lines.push(format!("Automatic answering: {answers_label}"));
        lines.push(format!(
            "Latest assistant response: {}",
            latest
                .as_deref()
                .filter(|text| !text.is_empty())
                .unwrap_or("(none)")
        ));
        lines.push(
            "Evaluate current evidence against the active goal and respond with:\nKIND: continue|verify|challenge_assumption|change_strategy|realign|correct|reconcile|wait\nFOCUS: <short target or issue>\nDIRECTIVE: <1-2 concise imperative sentences targeting only what changes next>\nDo not repeat the full active goal (the working agent already sees it). Prioritize explicit user requirements and clarifications over working-agent assumptions and prior Goal interventions. Use reconcile when tool effects are unknown or timed out, and wait if no permitted action can advance without new input or state change."
                .to_owned(),
        );
        let raw = self
            .generate_raw(session, lines.join("\n"), cancellation)
            .await?;
        SteerDecision::parse(&raw).ok_or(Error::CalculationFailed)
    }

    async fn generate(
        &self,
        session: &session::Info,
        request: String,
        cancellation: &Cancellation,
    ) -> Result<String, Error> {
        let output = self.generate_raw(session, request, cancellation).await?;
        let text = units(&output)
            .split(|unit| is_whitespace(*unit))
            .filter(|part| !part.is_empty())
            .map(String::from_utf16_lossy)
            .collect::<Vec<_>>()
            .join(" ");
        (!text.is_empty())
            .then_some(text)
            .ok_or(Error::CalculationFailed)
    }

    async fn generate_raw(
        &self,
        session: &session::Info,
        request: String,
        cancellation: &Cancellation,
    ) -> Result<String, Error> {
        if cancellation.is_cancelled() {
            return Err(Error::Interrupted);
        }
        let provider = self.provider.clone();
        let target = session.clone();
        let (environment, _lease) = crate::exec::spawn_blocking(move || provider(&target))
            .await
            .map_err(|_| Error::Interrupted)?
            .ok_or(Error::ModelUnavailable)?;
        if environment.location != session.location {
            return Err(Error::ModelUnavailable);
        }
        let agents = environment.agents.snapshot();
        let agent = agents.get(&"goal".into()).ok_or(Error::ModelUnavailable)?;
        if !environment.generate.resolves(session, Role::Goal, agent) {
            return Err(Error::ModelUnavailable);
        }
        let context = self
            .store
            .recent(&session.id, 12)
            .map_err(|_| Error::CalculationFailed)?
            .into_iter()
            .map(context_message)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Error::CalculationFailed)?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n");
        let context = tail(&context, 6_000);
        let prompt = format!(
            "Recent conversation context:\n{}\n\n{request}",
            if context.is_empty() {
                "(none)"
            } else {
                &context
            },
        );
        let attribution =
            super::usage_attribution::entry(&self.store.client, session.id.as_lossless())
                .await
                .map_err(|_| Error::CalculationFailed)?;
        let _activity = super::usage_activity::contribute(
            &self.store.client,
            session.id.clone(),
            attribution.anchor().cloned(),
        );
        let output = environment
            .generate
            .generate(Request {
                session,
                role: Role::Goal,
                source: "goal",
                agent,
                user: prompt,
                character_limit: usize::MAX,
                cancellation,
                attribution,
            })
            .await;
        if cancellation.is_cancelled() {
            return Err(Error::Interrupted);
        }
        let output = output.ok_or(Error::CalculationFailed)?;
        let trimmed = trim(&output);
        (!trimmed.is_empty())
            .then_some(trimmed)
            .ok_or(Error::CalculationFailed)
    }
}

impl autonomy::Steer for Service {
    fn steer(&self, request: SteerRequest) -> SteerFuture<'_> {
        Box::pin(async move {
            let session = self.store.get(&request.session_id).ok()??;
            let phase = if request
                .goal
                .failure
                .as_ref()
                .is_some_and(|failure| failure.recovering)
            {
                "recover"
            } else {
                "continue"
            };
            self.steer_request(&session, request, phase, &Cancellation::default())
                .await
                .ok()
        })
    }

    fn unstick(&self, request: SteerRequest) -> SteerFuture<'_> {
        Box::pin(async move {
            let session = self.store.get(&request.session_id).ok()??;
            let (environment, _held) = (self.provider)(&session)?;
            let recent = self.store.recent(&session.id, 40).ok()?;
            let next = workflows::next_for_stalled_goal(
                environment.decisions.as_ref()?,
                &session.id,
                &request.goal.describe(),
                &summarize_tool_outcomes(&recent)?,
            )
            .await?;
            let (kind, text) = match next.as_str() {
                "investigate" => (InterventionKind::ChallengeAssumption, INVESTIGATE),
                "replan" => (InterventionKind::ChangeStrategy, REPLAN),
                _ => return None,
            };
            SteerDecision::new(kind, None, text)
        })
    }
}

const INVESTIGATE: &str = "The last attempts left the evidence unchanged. Before another attempt, read the actual state the work depends on, name the assumption it disproves and act on that finding.";
const REPLAN: &str = "The last attempts left the evidence unchanged. Do not repeat them. Choose a different approach to the unfinished part of the goal and carry out its first step now.";

fn is_goal_synthetic(message: &session_message::Synthetic) -> bool {
    if message
        .id
        .as_lossless()
        .as_str()
        .is_some_and(|id| id.starts_with("msg_goal_"))
    {
        return true;
    }
    matches!(
        message
            .metadata
            .as_ref()
            .and_then(|meta| meta.get(&"autonomy".into())),
        Some(JsonValue::Object(autonomy))
            if autonomy.get(&"goal".into()) == Some(&JsonValue::Bool(true))
    )
}

fn summarize_tool_outcomes(messages: &[session_message::Info]) -> Option<String> {
    let mut entries = Vec::new();
    for message in messages {
        match message {
            session_message::Info::Assistant(assistant) => {
                for part in &assistant.content {
                    let session_message::AssistantContent::Tool(tool) = part else {
                        continue;
                    };
                    let name = tool.name.to_utf8().unwrap_or_default();
                    let line = match &tool.state {
                        session_message::ToolState::Completed(state) => {
                            let exit = match state.structured.get(&"exit".into()) {
                                Some(JsonValue::Number(code)) => {
                                    format!(" (exit {})", *code as i64)
                                }
                                _ => String::new(),
                            };
                            format!("- {name}: completed{exit}")
                        }
                        session_message::ToolState::Error(state) => {
                            let kind = state.error.r#type.to_utf8().unwrap_or_default();
                            let msg = bound_excerpt(
                                &state.error.message.to_utf8().unwrap_or_default(),
                                120,
                            );
                            format!(
                                "- {name}: error ({kind}: {msg}) [requires reconciliation before retry]"
                            )
                        }
                        session_message::ToolState::Running(_) => {
                            format!(
                                "- {name}: running/unknown-effect [requires reconciliation before retry]"
                            )
                        }
                        session_message::ToolState::Streaming(_) => {
                            format!(
                                "- {name}: incomplete/streaming [requires reconciliation before retry]"
                            )
                        }
                    };
                    entries.push(line);
                }
            }
            session_message::Info::Shell(shell) => {
                let status = ycoding_schema::stringify_json(&shell.status.encode());
                let exit = shell
                    .exit
                    .map(|code| format!(" exit {}", code as i64))
                    .unwrap_or_default();
                let flag = if shell.exit.is_some_and(|code| code != 0.0) {
                    " [requires reconciliation before retry]"
                } else {
                    ""
                };
                entries.push(format!("- shell: {status}{exit}{flag}"));
            }
            _ => {}
        }
    }
    if entries.is_empty() {
        return None;
    }
    let start = entries.len().saturating_sub(12);
    let summary = entries[start..].join("\n");
    Some(tail(&summary, 1_200))
}

fn latest_user_clarification(
    messages: &[session_message::Info],
    accepted: Option<u64>,
) -> Option<String> {
    let accepted = accepted?;
    messages.iter().rev().find_map(|message| {
        let session_message::Info::User(user) = message else {
            return None;
        };
        if (user.time.created.epoch_millis().max(0) as u64) < accepted {
            return None;
        }
        let text = user.text.to_utf8().ok()?;
        let trimmed = trim(&text);
        (!trimmed.is_empty()).then(|| tail(&trimmed, 600))
    })
}

fn bound_excerpt(text: &str, max_units: usize) -> String {
    let collapsed = units(text)
        .split(|unit| is_whitespace(*unit))
        .filter(|part| !part.is_empty())
        .map(String::from_utf16_lossy)
        .collect::<Vec<_>>()
        .join(" ");
    let bounded: Vec<u16> = collapsed.encode_utf16().take(max_units).collect();
    String::from_utf16_lossy(&bounded)
}

fn context_message(message: session_message::Info) -> Result<Option<String>, FromUtf16Error> {
    Ok(match message {
        session_message::Info::User(user) => Some(format!("User: {}", user.text.to_utf8()?)),
        session_message::Info::Assistant(assistant) => Some(format!(
            "Assistant: {}",
            assistant
                .content
                .into_iter()
                .map(|part| match part {
                    session_message::AssistantContent::Text(text) => text.text.to_utf8().map(Some),
                    session_message::AssistantContent::Reasoning(reasoning) =>
                        reasoning.text.to_utf8().map(Some),
                    session_message::AssistantContent::Tool(tool)
                        if tool.name.as_str() == Some("question") =>
                    {
                        let session_message::ToolState::Completed(state) = tool.state else {
                            return Ok(None);
                        };
                        let questions = ycoding_schema::ObjectEncoder::new()
                            .optional("questions", &state.input.get(&"questions".into()).cloned())
                            .finish();
                        let answers = ycoding_schema::ObjectEncoder::new()
                            .optional("answers", &state.structured.get(&"answers".into()).cloned())
                            .finish();
                        Ok(Some(format!(
                            "Question details (bounded): {}\nQuestion tool result: {}",
                            bounded_json(&questions),
                            bounded_json(&answers)
                        )))
                    }
                    _ => Ok(None),
                })
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("\n")
        )),
        session_message::Info::System(message) => {
            Some(format!("Context: {}", message.text.to_utf8()?))
        }
        session_message::Info::Synthetic(message) => {
            if is_goal_synthetic(&message) {
                let label = message
                    .description
                    .as_ref()
                    .and_then(|value| value.to_utf8().ok())
                    .filter(|value| !value.trim().is_empty())
                    .unwrap_or_else(|| "Goal · steer".to_owned());
                Some(format!(
                    "Prior Goal intervention ({label}): {}",
                    message.text.to_utf8()?
                ))
            } else {
                Some(format!(
                    "Synthetic observation: {}",
                    message.text.to_utf8()?
                ))
            }
        }
        session_message::Info::Skill(message) => {
            Some(format!("Context: {}", message.text.to_utf8()?))
        }
        _ => None,
    })
}

fn bounded_json(value: &ycoding_schema::JsonValue) -> String {
    let text = ycoding_schema::stringify_json(value);
    String::from_utf16_lossy(&text.encode_utf16().take(1_000).collect::<Vec<_>>())
}

#[cfg(test)]
mod context_tests {
    use super::*;

    #[test]
    fn completed_question_context_is_bounded_and_carries_no_answer_provenance() {
        let tool = |name: &str, automatic: bool| {
            serde_json::json!({
                "type":"tool", "id":format!("call_{name}"), "name":name,
                "time":{"created":1,"completed":2},
                "state":{"status":"completed","input":{"questions":[{"question":"Bounded choice","details":"x".repeat(2000)}]},"structured":{"answers":[["Continue independently"]],"automatic":automatic,"secret":"UNRELATED_STRUCTURED_PAYLOAD"},"content":[]}
            })
        };
        for automatic in [false, true] {
            let value = serde_json::json!({"type":"assistant","id":"msg_question","agent":"build","model":{"providerID":"openai","id":"test"},"time":{"created":1,"completed":2},"content":[tool("question",automatic),tool("shell",true)]});
            let message =
                session_message::Info::decode(&parse_json(&value.to_string()).unwrap()).unwrap();
            let context = context_message(message).unwrap().unwrap();
            assert!(context.contains("Question tool result: "));
            assert!(!context.contains("automatic"));
            assert!(!context.contains("source unreported"));
            assert!(context.contains("Continue independently"));
            assert!(!context.contains("UNRELATED_STRUCTURED_PAYLOAD"));
            assert!(!context.contains("User has answered"));
            assert!(context.encode_utf16().count() < 1200);
        }
        let synthetic = session_message::Info::decode(&parse_json(r#"{"type":"synthetic","id":"msg_synthetic","text":"Follow-up context","time":{"created":1}}"#).unwrap()).unwrap();
        assert_eq!(
            context_message(synthetic).unwrap().unwrap(),
            "Synthetic observation: Follow-up context"
        );
        let goal_synthetic = session_message::Info::decode(&parse_json(r#"{"type":"synthetic","id":"msg_goal_abc","description":"Goal · Realign","text":"Use the worktree.","metadata":{"autonomy":{"goal":true,"iteration":2,"intervention":"realign"}},"time":{"created":2}}"#).unwrap()).unwrap();
        assert_eq!(
            context_message(goal_synthetic).unwrap().unwrap(),
            "Prior Goal intervention (Goal · Realign): Use the worktree."
        );
    }
}
