use super::{Local, error, helper::StreamInput};
use crate::session::{
    cache_diagnostics,
    compaction::{self, Input, LiveState},
    compaction_execution::{self, ManifestFuture},
    compaction_gate, compaction_job,
    compaction_policy::Resolved,
    compaction_summary::{Generate, SUMMARY_TEMPLATE},
    context_pressure::{self, Capabilities, Level},
    live_state, model_history, projector, prompt_cache,
    run_coordinator::Error,
    usage_attribution::Attribution,
};
use crate::tools::policy::helper::{CompactionScope, Role};
use std::{future::Future, ops::Bound, pin::Pin};
use ycoding_ai::llm;
use ycoding_schema::{
    DomainEncode, JsonValue, ObjectEncoder, model, session, session_compaction, session_event,
    session_message,
};
use ycoding_store::{
    IndexOrder,
    session::{ContextStateTable, Job, MessageTable, NewEvent, RevisionTable},
};

#[derive(Clone)]
pub(super) struct Helper {
    pub model: llm::Model,
    pub selection: model::Ref,
    pub costs: Vec<model::Cost>,
    pub account_identity: Option<String>,
    pub context_window: i64,
    pub binding: Option<session_event::ProfileBinding>,
}

pub(super) enum Gate {
    Proceed,
    Restart,
    Exceeded(Error),
}

pub(super) struct GateInput<'a> {
    pub agent: &'a ycoding_schema::agent::Id,
    pub session: &'a session::Info,
    pub selection: &'a model::Ref,
    pub context_window: i64,
    pub request: &'a llm::Request,
    pub history: &'a [session_message::Info],
    pub output_limit: i64,
    pub force: bool,
    pub fallback: bool,
    pub downstream: Option<context_pressure::Downstream>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct CompactionBudget {
    pub context_window: i64,
    pub token_ratio: f64,
    pub overhead_tokens: i64,
}

impl Default for CompactionBudget {
    fn default() -> Self {
        Self {
            context_window: 0,
            token_ratio: 1.0,
            overhead_tokens: 0,
        }
    }
}

struct InputSample {
    pressure: i64,
    token_ratio: f64,
    overhead_tokens: i64,
}

struct MandatoryBudget {
    force: bool,
    context_window: i64,
    cap: i64,
    target: i64,
    estimate: i64,
    pressure: i64,
    revision: i64,
}

impl Local {
    fn compaction_advisor(&self) -> Option<&crate::tools::builtin::conversation_compact::Advisor> {
        self.0
            .services
            .session_tools
            .as_ref()
            .map(|tools| tools.conversation_compact.as_ref())
            .or(self.0.advisory.as_deref())
    }

    pub(super) async fn ensure_within_limit(&self, input: GateInput<'_>) -> Result<Gate, Error> {
        let lock = self.ingress_lock(crate::instructions::join(
            &["compact:".into(), input.session.id.as_lossless().clone()],
            "",
        ));
        let _guard = lock.lock().await;
        let services = &self.0.services;
        let policy = &services.compaction;
        let capabilities = Capabilities {
            context_window_tokens: input.context_window,
            max_output_tokens: input
                .request
                .generation
                .max_tokens
                .map_or(input.output_limit, |tokens| tokens as i64),
            context_safety_margin_tokens: policy.context_safety_margin_tokens,
        };
        let estimate = compaction_gate::estimated_provider_input_tokens(input.request);
        let overhead_tokens = context_pressure::estimated_overhead_tokens(
            &input.request.system,
            &input.request.tools,
        );
        let (sample, capabilities) =
            match context_pressure::Window::of(&input.request.model.route.id) {
                context_pressure::Window::Downstream => {
                    let (pressure, capabilities) = context_pressure::downstream_budget(
                        capabilities,
                        estimate,
                        input.downstream,
                    );
                    (
                        InputSample {
                            pressure,
                            token_ratio: 1.0,
                            overhead_tokens,
                        },
                        capabilities,
                    )
                }
                context_pressure::Window::Request => (
                    self.latest_provider_input_sample(&input, estimate, overhead_tokens)
                        .await?,
                    capabilities,
                ),
            };
        let pressure = sample.pressure;
        let compaction_budget = CompactionBudget {
            context_window: capabilities.context_window_tokens,
            token_ratio: sample.token_ratio,
            overhead_tokens: sample.overhead_tokens,
        };
        let cap = context_pressure::hard_input_cap_tokens(&capabilities);
        if cap <= 0 {
            return Ok(Gate::Exceeded(budget_error(0, cap)));
        }
        let blocked = || {
            Ok(if pressure < cap {
                Gate::Proceed
            } else {
                Gate::Exceeded(budget_error(pressure, cap))
            })
        };
        if !input.force && pressure < cap {
            if input.fallback {
                return Ok(Gate::Proceed);
            }
            if let Some(advisor) = self.compaction_advisor() {
                let level = context_pressure::level(&capabilities, policy, pressure);
                if matches!(level, Level::Consider | Level::Advised) {
                    let (revision, restored) = services
                        .store
                        .ensure_compaction_revision(&input.session.id, services.clock.now())
                        .await?;
                    if restored {
                        return Ok(Gate::Restart);
                    }
                    let owner = input.session.id.clone();
                    let history = input.history.to_vec();
                    if let Some((boundary, seq)) = self
                        .off_reactor(move |local| local.advisory_boundary(&owner, &history))
                        .await?
                    {
                        let trigger = if level == Level::Consider {
                            session_compaction::Trigger::Consider
                        } else {
                            session_compaction::Trigger::Advised
                        };
                        let target = compaction_gate::target_input_tokens(
                            capabilities.context_window_tokens,
                            policy,
                        )
                        .min(cap)
                        .max(1);
                        let make_admission =
                            |trigger: session_compaction::Trigger, observed: i64| {
                                compaction_job::AdmitInput {
                                    id: None,
                                    session: input.session.id.clone(),
                                    trigger,
                                    requested_through_message: boundary.clone(),
                                    requested_through_seq: seq,
                                    base_context_revision: revision,
                                    target_max_input_tokens: target,
                                    config_digest:
                                        crate::session::compaction_policy::admission_digest(policy),
                                    pressure: Some(session_compaction::Pressure {
                                        estimated_input_tokens: non_negative(observed),
                                        safe_input_tokens: non_negative(cap),
                                    }),
                                }
                            };
                        if !services
                            .store
                            .compaction_has_unchanged_deterministic_failure(make_admission(
                                trigger, pressure,
                            ))
                            .await?
                        {
                            let admitted = advisor
                                .observe(
                                    crate::tools::builtin::conversation_compact::Context {
                                        session: &input.session.id,
                                        agent: input.agent,
                                        capabilities: Some(capabilities),
                                        request: input.request,
                                        observed_input_tokens: Some(pressure),
                                    },
                                    |trigger, observed| Ok(make_admission(trigger, observed)),
                                )
                                .await;
                            match admitted {
                                Ok(Some(job)) => {
                                    let settled =
                                        self.settle(&input, &job, compaction_budget).await?;
                                    if settled.status.as_str() == Some("ended") {
                                        return Ok(Gate::Restart);
                                    }
                                    advisor.reset_failed(&input.session.id, trigger);
                                }
                                Ok(None) => {}
                                Err(compaction_job::CompactionError::Store(failure)) => {
                                    return Err(failure.into());
                                }
                                Err(_) => {
                                    tracing::warn!("Advisory compaction admission is unavailable")
                                }
                            }
                        }
                    }
                } else {
                    let _ = advisor
                        .observe(
                            crate::tools::builtin::conversation_compact::Context {
                                session: &input.session.id,
                                agent: input.agent,
                                capabilities: Some(capabilities),
                                request: input.request,
                                observed_input_tokens: Some(pressure),
                            },
                            |_, _| {
                                Err(compaction_job::CompactionError::Conflict {
                                    id: None,
                                    message: "Normal pressure does not admit compaction".into(),
                                })
                            },
                        )
                        .await;
                }
            }
            return Ok(Gate::Proceed);
        }
        if input.fallback && !input.force {
            return Ok(Gate::Exceeded(budget_error(pressure, cap)));
        }
        if let Some(advisor) = self.compaction_advisor() {
            advisor.record_mandatory(&input.session.id);
        }
        let (revision, restored) = services
            .store
            .ensure_compaction_revision(&input.session.id, services.clock.now())
            .await?;
        if restored {
            return Ok(Gate::Restart);
        }
        let pending = services.store.compaction_pending(&input.session.id).await?;
        if let Some(existing) = pending.first() {
            let _ = self.settle(&input, existing, compaction_budget).await?;
            return Ok(Gate::Restart);
        }
        let target =
            compaction_gate::target_input_tokens(capabilities.context_window_tokens, policy)
                .min(cap)
                .max(1);
        let owner = input.session.id.clone();
        let history = input.history.to_vec();
        let request = input.request.clone();
        let force = input.force;
        let context_window = capabilities.context_window_tokens;
        let boundaries = self
            .off_reactor(move |local| {
                local.mandatory_boundaries(
                    &owner,
                    &history,
                    &request,
                    MandatoryBudget {
                        cap,
                        target,
                        estimate,
                        pressure,
                        revision,
                        force,
                        context_window,
                    },
                )
            })
            .await?;
        if boundaries.is_empty() {
            return blocked();
        }
        let admission = |(boundary, seq): &(session_message::Id, i64)| compaction_job::AdmitInput {
            id: None,
            session: input.session.id.clone(),
            trigger: session_compaction::Trigger::Mandatory,
            requested_through_message: boundary.clone(),
            requested_through_seq: *seq,
            base_context_revision: revision,
            target_max_input_tokens: target,
            config_digest: crate::session::compaction_policy::admission_digest(policy),
            pressure: Some(session_compaction::Pressure {
                estimated_input_tokens: non_negative(pressure),
                safe_input_tokens: non_negative(cap),
            }),
        };
        let now = services.clock.now();
        let mut boundary = None;
        for candidate in boundaries {
            if !services
                .store
                .compaction_has_unchanged_deterministic_failure(admission(&candidate))
                .await?
            {
                boundary = Some(candidate);
                break;
            }
        }
        let Some(boundary) = boundary else {
            return blocked();
        };
        let admitted = match services
            .store
            .compaction_admit(admission(&boundary), now)
            .await
        {
            Ok(job) => job,
            Err(compaction_job::CompactionError::Store(failure)) => return Err(failure.into()),
            Err(failure) => return Err(error("compaction.admission", &failure.to_string())),
        };
        let settled = self.settle(&input, &admitted, compaction_budget).await?;
        let retryable = match settled.status.as_str() {
            Some("failed") => matches!(
                settled.error_code.as_ref().and_then(|code| code.as_str()),
                Some("context_limit_unresolved" | "invalid_manifest")
            ),
            _ => true,
        };
        if !retryable {
            return Ok(Gate::Exceeded(budget_error(pressure, cap)));
        }
        Ok(Gate::Restart)
    }

    async fn latest_provider_input_sample(
        &self,
        input: &GateInput<'_>,
        estimate: i64,
        overhead_tokens: i64,
    ) -> Result<InputSample, Error> {
        let fallback = InputSample {
            pressure: estimate,
            token_ratio: 1.0,
            overhead_tokens,
        };
        let raw_estimate = context_pressure::estimated_input_tokens(context_pressure::Usage {
            system: &input.request.system,
            tools: &input.request.tools,
            messages: &input.request.messages,
        });
        let pruned = estimate < raw_estimate;
        let Some(assistant) = input
            .history
            .iter()
            .rev()
            .find_map(|message| match message {
                session_message::Info::Assistant(assistant)
                    if assistant.time.completed.is_some()
                        && assistant.error.is_none()
                        && (assistant.tokens.is_some()
                            || assistant
                                .diagnostics
                                .as_ref()
                                .and_then(|diagnostics| diagnostics.context_used)
                                .is_some()) =>
                {
                    Some(assistant.as_ref())
                }
                _ => None,
            })
        else {
            return Ok(fallback);
        };
        let message = assistant.id.clone();
        let covered = self
            .read_session(&input.session.id, move |store, owner| {
                let snapshot = store.client.snapshot()?;
                let Some(row) =
                    snapshot.get::<MessageTable>(&crate::session::key(message.as_lossless()))?
                else {
                    return Ok(false);
                };
                Ok(compaction_floor(&snapshot, owner)?.is_none_or(|floor| row.seq > floor))
            })
            .await?;
        if !covered {
            return Ok(fallback);
        }
        let is_subscription =
            cache_diagnostics::subscription_context(&input.request.model.route.id)
                || cache_diagnostics::requires_context_sample(
                    assistant.model.provider_id.0.as_str().unwrap_or_default(),
                    assistant
                        .diagnostics
                        .as_ref()
                        .and_then(|diagnostics| diagnostics.provider_cache.as_ref())
                        .and_then(|cache| cache.mechanism.0.as_str()),
                );
        let context_used = assistant
            .diagnostics
            .as_ref()
            .and_then(|diagnostics| diagnostics.context_used)
            .map(|used| used.get());
        let provider_input = if is_subscription {
            context_used
        } else {
            let (input_sum, output_sum) = assistant.tokens.as_ref().map_or((0, 0), |tokens| {
                let input_sum = (tokens.input.get().max(0.0)
                    + tokens.cache.read.get().max(0.0)
                    + tokens.cache.write.get().max(0.0))
                .round() as i64;
                let output_sum =
                    (tokens.output.get().max(0.0) + tokens.reasoning.get().max(0.0)).round() as i64;
                (input_sum, output_sum)
            });
            if input_sum > 0 {
                Some(context_used.map_or(input_sum, |used| input_sum.min(used)))
            } else if let Some(used) = context_used {
                let derived = (used - output_sum).max(0);
                (derived > 0).then_some(derived)
            } else {
                None
            }
        };
        let Some(provider_input) = provider_input.filter(|value| *value > 0) else {
            return Ok(fallback);
        };
        if pruned {
            let resolved = input.request.resolved();
            let kept = ycoding_ai::openai_responses::prune_messages(&resolved);
            let present = kept
                .iter()
                .any(|message| message.id.as_ref() == Some(assistant.id.as_lossless()));
            if !present {
                return Ok(fallback);
            }
        }
        let estimate_before = input
            .request
            .messages
            .iter()
            .position(|message| message.id.as_ref() == Some(assistant.id.as_lossless()))
            .map(|index| {
                let prefix = llm::Request {
                    messages: input.request.messages[..index].to_vec(),
                    ..input.request.clone()
                };
                compaction_gate::estimated_provider_input_tokens(&prefix)
            });
        let token_ratio = context_pressure::provider_token_ratio(
            context_pressure::Window::Request,
            Some(provider_input),
            estimate_before,
        );
        Ok(InputSample {
            pressure: context_pressure::calibrated_input_pressure(
                context_pressure::Window::Request,
                estimate,
                Some(provider_input),
                estimate_before,
            ),
            token_ratio,
            overhead_tokens,
        })
    }

    fn advisory_boundary(
        &self,
        owner: &session::Id,
        history: &[session_message::Info],
    ) -> Result<Option<(session_message::Id, i64)>, Error> {
        let last_user = history
            .iter()
            .rposition(|message| matches!(message, session_message::Info::User(_)));
        let current_user = last_user.filter(|index| {
            let later = &history[index + 1..];
            !later.iter().any(|message| matches!(message, session_message::Info::Assistant(assistant) if assistant.time.completed.is_some()))
                || later.iter().any(|message| matches!(message, session_message::Info::Assistant(assistant) if assistant.time.completed.is_none()))
        });
        let snapshot = self.0.services.store.client.snapshot()?;
        let active_summary_seq = match snapshot
            .get::<ContextStateTable>(&crate::session::key(owner.as_lossless()))?
            .filter(|state| state.status.as_str() == Some("active"))
        {
            Some(state) => model_history::prepared_summary(&snapshot, owner, &state)?
                .map(|summary| summary.sequence),
            None => None,
        };
        let mut latest = None;
        for (index, message) in history.iter().enumerate() {
            if Some(index) == current_user
                || matches!(message, session_message::Info::Assistant(assistant) if assistant.time.completed.is_none())
            {
                break;
            }
            if let session_message::Info::User(user) = message
                && user.time.consumed.is_none()
                && self.0.services.store.pending(&user.id)?.is_some()
            {
                break;
            }
            if matches!(
                message,
                session_message::Info::Compaction(
                    session_message::Compaction::Failed(_)
                        | session_message::Compaction::FailedV1(_)
                        | session_message::Compaction::Pending(_)
                        | session_message::Compaction::Running(_)
                        | session_message::Compaction::RunningV1(_)
                )
            ) || matches!(
                message,
                session_message::Info::Shell(shell) if shell.time.completed.is_none()
            ) {
                continue;
            }
            let JsonValue::Object(encoded) = message.encode() else {
                continue;
            };
            let Some(JsonValue::String(id)) = encoded.get(&"id".into()) else {
                continue;
            };
            let Some(row) = snapshot.get::<MessageTable>(&crate::session::key(id))? else {
                continue;
            };
            if active_summary_seq.is_some_and(|summary_seq| row.seq <= summary_seq) {
                continue;
            }
            let id = session_message::Id::new(row.id.to_utf8().unwrap_or_default())
                .map_err(|_| error("unknown", "Stored message identity is invalid"))?;
            latest = Some((id, row.seq));
        }
        Ok(latest)
    }

    fn mandatory_boundaries(
        &self,
        owner: &session::Id,
        history: &[session_message::Info],
        request: &llm::Request,
        budget: MandatoryBudget,
    ) -> Result<Vec<(session_message::Id, i64)>, Error> {
        let last_user = history
            .iter()
            .rposition(|message| matches!(message, session_message::Info::User(_)));
        let (has_completed_after_last_user, has_unfinished_after_last_user) =
            last_user.map_or((false, false), |index| {
                let later = &history[index + 1..];
                (
                    later.iter().any(|message| {
                        matches!(
                            message,
                            session_message::Info::Assistant(assistant)
                                if assistant.time.completed.is_some()
                        )
                    }),
                    later.iter().any(|message| {
                        matches!(
                            message,
                            session_message::Info::Assistant(assistant)
                                if assistant.time.completed.is_none()
                        )
                    }),
                )
            });
        let current_user =
            last_user.filter(|_| !has_completed_after_last_user || has_unfinished_after_last_user);
        let snapshot = self.0.services.store.client.snapshot()?;
        let active_state = snapshot
            .get::<ContextStateTable>(&crate::session::key(owner.as_lossless()))?
            .filter(|state| state.status.as_str() == Some("active"));
        let active_summary_seq = match active_state.as_ref() {
            Some(state) => model_history::prepared_summary(&snapshot, owner, state)?
                .map(|summary| summary.sequence),
            None => None,
        };
        struct CollectedBoundaries {
            candidates: Vec<(usize, (session_message::Id, i64))>,
            failed: Vec<(ycoding_schema::LosslessString, i64)>,
        }
        let collect_candidates = |stop_at: Option<usize>| -> Result<CollectedBoundaries, Error> {
            let mut candidates = Vec::new();
            let mut failed = Vec::new();
            for (index, message) in history.iter().enumerate() {
                if Some(index) == stop_at
                    || matches!(
                        message,
                        session_message::Info::Assistant(assistant)
                            if assistant.time.completed.is_none()
                    )
                {
                    break;
                }
                if let session_message::Info::User(user) = message
                    && user.time.consumed.is_none()
                    && self.0.services.store.pending(&user.id)?.is_some()
                {
                    break;
                }
                if let session_message::Info::Compaction(session_message::Compaction::Failed(
                    marker,
                )) = message
                {
                    if let Some(job) = self.0.services.store.compaction_job(&marker.job_id)?
                        && job.base_context_revision == budget.revision
                        && job.trigger.as_str()
                            == Some(session_compaction::Trigger::Mandatory.as_str())
                        && matches!(
                            marker.code,
                            session_compaction::FailureCode::ContextLimitUnresolved
                                | session_compaction::FailureCode::InvalidManifest
                        )
                    {
                        failed.push((job.requested_through_message_id, job.requested_through_seq));
                    }
                    continue;
                }
                if matches!(
                    message,
                    session_message::Info::Compaction(
                        session_message::Compaction::FailedV1(_)
                            | session_message::Compaction::Pending(_)
                            | session_message::Compaction::Running(_)
                            | session_message::Compaction::RunningV1(_)
                            | session_message::Compaction::Completed(_)
                    )
                ) || matches!(
                    message,
                    session_message::Info::Shell(shell) if shell.time.completed.is_none()
                ) {
                    continue;
                }
                let JsonValue::Object(encoded) = message.encode() else {
                    continue;
                };
                let Some(JsonValue::String(id)) = encoded.get(&"id".into()) else {
                    continue;
                };
                let Some(row) = snapshot.get::<MessageTable>(&crate::session::key(id))? else {
                    continue;
                };
                if active_summary_seq.is_some_and(|summary_seq| row.seq <= summary_seq) {
                    continue;
                }
                let id = session_message::Id::new(row.id.to_utf8().unwrap_or_default())
                    .map_err(|_| error("unknown", "Stored message identity is invalid"))?;
                candidates.push((index, (id, row.seq)));
            }
            Ok(CollectedBoundaries { candidates, failed })
        };
        let CollectedBoundaries {
            mut candidates,
            mut failed,
        } = collect_candidates(current_user)?;
        if candidates.is_empty()
            && current_user.is_some()
            && has_completed_after_last_user
            && has_unfinished_after_last_user
        {
            let collected = collect_candidates(None)?;
            candidates = collected.candidates;
            failed = collected.failed;
        }
        if candidates.is_empty() {
            if let Some(anchor) = model_history::checkpoint_source(&snapshot, owner)? {
                return Ok(vec![(
                    anchor.covered_through.message_id,
                    anchor.covered_through.seq.get(),
                )]);
            }
            if let Some(state) = active_state
                && let (Some(boundary_id), Some(boundary_seq)) = (
                    state.covered_through_message_id.as_ref(),
                    state.covered_through_seq,
                )
            {
                let boundary = session_message::Id::new(boundary_id.to_utf8().unwrap_or_default())
                    .map_err(|_| error("unknown", "Stored message identity is invalid"))?;
                return Ok(vec![(boundary, boundary_seq)]);
            }
            return Ok(Vec::new());
        }
        let effective_pressure = if budget.force {
            budget.pressure.max(budget.context_window)
        } else {
            budget.pressure
        };
        if !budget.force
            && candidates.last().is_some_and(|(index, _)| {
                compaction_gate::reduced_provider_input_tokens(request, history, index + 1)
                    .is_some_and(|retained| {
                        compaction_gate::scaled_remaining_tokens(
                            budget.estimate,
                            retained,
                            effective_pressure,
                        ) >= budget.cap
                    })
            })
        {
            return Ok(Vec::new());
        }
        let goal = if effective_pressure > budget.estimate {
            budget.target.min(budget.cap)
        } else {
            budget.cap
        };
        let mut lower = 0;
        let mut upper = candidates.len();
        while lower < upper {
            let middle = (lower + upper) / 2;
            let fits = compaction_gate::reduced_provider_input_tokens(
                request,
                history,
                candidates[middle].0 + 1,
            )
            .is_some_and(|reduced| {
                compaction_gate::scaled_remaining_tokens(
                    budget.estimate,
                    reduced,
                    effective_pressure,
                ) < goal
            });
            if fits {
                upper = middle;
            } else {
                lower = middle + 1;
            }
        }
        let mut start = lower.min(candidates.len() - 1);
        while start + 1 < candidates.len()
            && !matches!(
                history[candidates[start + 1].0],
                session_message::Info::User(_)
            )
        {
            start += 1;
        }
        let mut boundaries = candidates[start..]
            .iter()
            .chain(
                candidates[..if lower == candidates.len() { start } else { 0 }]
                    .iter()
                    .rev(),
            )
            .map(|(_, boundary)| boundary.clone())
            .collect::<Vec<_>>();
        boundaries.sort_by_key(|(id, seq)| {
            failed
                .iter()
                .any(|(failed_id, failed_seq)| failed_id == id.as_lossless() && failed_seq == seq)
        });
        Ok(boundaries)
    }

    async fn settle(
        &self,
        input: &GateInput<'_>,
        job: &Job,
        budget: CompactionBudget,
    ) -> Result<Job, Error> {
        match self
            .run_compaction(input.session, input.selection, job, Some(budget))
            .await
        {
            Ok(settled) => Ok(settled),
            Err(compaction_job::CompactionError::Store(failure)) => Err(failure.into()),
            Err(failure) => Err(error("compaction.execution", &failure.to_string())),
        }
    }

    pub(super) async fn run_compaction(
        &self,
        owner: &session::Info,
        selection: &model::Ref,
        job: &Job,
        budget: Option<CompactionBudget>,
    ) -> Result<Job, compaction_job::CompactionError> {
        let runner = self.clone();
        let owner = owner.clone();
        let selection = selection.clone();
        let job = job.clone();
        let budget = budget.unwrap_or_default();
        let (tx, rx) = futures_channel::oneshot::channel();
        crate::exec::spawn(async move {
            let outcome = async move {
                let lock = runner.ingress_lock(crate::instructions::join(
                    &["compact-worker:".into(), owner.id.as_lossless().clone()],
                    "",
                ));
                let _guard = lock.lock().await;
                let id = compaction_execution::job_id(&job.id)?;
                let store = &runner.0.services.store;
                if let Some(settled) = store.compaction_job(&id)?
                    && matches!(settled.status.as_str(), Some("ended" | "failed"))
                {
                    return Ok(settled);
                }
                let started = std::time::Instant::now();
                let result =
                    Box::pin(runner.execute_compaction(&owner, &selection, &job, &id, budget))
                        .await;
                ycoding_store::analytics::operations::record(
                    ycoding_store::analytics::operations::Metric::CompactionMicros,
                    started.elapsed().as_micros().min(u64::MAX as u128) as u64,
                    if result
                        .as_ref()
                        .is_ok_and(|job| job.status.as_str() == Some("ended"))
                    {
                        ycoding_store::analytics::operations::Outcome::Ok
                    } else {
                        ycoding_store::analytics::operations::Outcome::Failed
                    },
                );
                let settled = result?;
                if settled.status.as_str() == Some("ended") {
                    store
                        .clear_continuation(&owner.id, runner.0.services.clock.now())
                        .await?;
                    if let Some(sdk) = runner
                        .0
                        .services
                        .claude
                        .as_ref()
                        .and_then(|host| host.accounts.sdk())
                    {
                        sdk.cancel(owner.id.as_lossless()).await;
                    }
                }
                Ok(settled)
            }
            .await;
            let _ = tx.send(outcome);
        })
        .detach();
        rx.await.map_err(|_| ycoding_store::Error::Domain {
            kind: "compaction.worker",
            message: "Compaction worker stopped before settlement",
        })?
    }

    async fn execute_compaction(
        &self,
        owner: &session::Info,
        selection: &model::Ref,
        job: &Job,
        id: &session_compaction::Id,
        budget: CompactionBudget,
    ) -> Result<Job, compaction_job::CompactionError> {
        let services = &self.0.services;
        let attribution = Attribution::explicit(
            job.usage_anchor
                .as_ref()
                .and_then(|anchor| anchor.domain().ok()),
        );
        let _activity = crate::session::usage_activity::contribute(
            &services.store.client,
            owner.id.clone(),
            attribution.anchor().cloned(),
        );
        let helper = Box::pin(self.resolve_helper(owner, selection)).await;
        let helper_session = match &helper {
            Some(helper) => Some(Box::pin(self.helper_session(owner, helper, job)).await?),
            None => None,
        };
        let resolved = helper.as_ref().zip(helper_session.as_ref());
        let generate =
            |prompt: String| -> Pin<Box<dyn Future<Output = Option<String>> + Send + '_>> {
                let attribution = attribution.clone();
                Box::pin(async move {
                    let (helper, session) = resolved?;
                    Box::pin(self.helper_request(helper, session, prompt, attribution)).await
                })
            };
        let generate: Generate<'_> = &generate;
        let policy: &Resolved = &services.compaction;
        let client = services.store.client.clone();
        let guardrails = services.guardrails.clone();
        let live: compaction::LoadLiveState = std::sync::Arc::new(move |id: &session::Id| {
            live_state::load(&client, id, || {
                guardrails.snapshot(id).map(|snapshot| live_state::Source {
                    sequence: snapshot.sequence,
                    digest: snapshot.digest,
                })
            })
            .map(|state| LiveState {
                required_texts: vec![state.model_text()],
                protected_state: live_state::protected_state(&state.sources),
            })
            .map_err(|_| session_compaction::FailureCode::MigrationFailed)
        });
        let builder = |job: Job| -> ManifestFuture<'_> {
            let live = live.clone();
            Box::pin(async move {
                compaction::manifest(Input {
                    store: &services.store,
                    job: &job,
                    policy,
                    helper_context_window: resolved.map(|(helper, _)| helper.context_window),
                    context_window: budget.context_window,
                    token_ratio: budget.token_ratio,
                    overhead_tokens: budget.overhead_tokens,
                    generate: resolved.map(|_| generate),
                    live_state: live,
                })
                .await
            })
        };
        compaction_execution::run(&services.store, &*services.clock, id, &builder).await
    }

    async fn resolve_helper(
        &self,
        owner: &session::Info,
        selection: &model::Ref,
    ) -> Option<Helper> {
        let services = &self.0.services;
        let agents = services.agents.snapshot();
        let scope = if owner.parent_id.is_some() {
            CompactionScope::Subagent
        } else {
            CompactionScope::Main
        };
        let pinned = agents
            .get(&"compaction".into())
            .and_then(|compaction| compaction.model.as_ref());
        let selected = services
            .helpers
            .select(Role::Compaction, scope, pinned, owner.model.as_ref())
            .unwrap_or(selection);
        let saved = self
            .off_reactor(|local| {
                local
                    .0
                    .services
                    .credentials
                    .all()
                    .map_err(|_| error("provider.auth", "Credentials could not be read"))
            })
            .await
            .ok()?;
        let binding = if self.0.standalone.is_some()
            && owner.model.as_ref().is_some_and(|model| {
                model.provider_id == selected.provider_id && model.profile == selected.profile
            }) {
            self.read_session(&owner.id, |store, id| Ok(store.profile_binding(id)?))
                .await
                .ok()?
        } else {
            None
        };
        let resolution = self
            .resolve_model(selected, &saved, binding.as_ref())
            .await
            .ok()?;
        Some(Helper {
            model: resolution.model,
            selection: selected.clone(),
            costs: resolution.resolved.info.cost.clone(),
            account_identity: resolution.account_identity,
            context_window: context_pressure::effective_input_window(&resolution.resolved.info),
            binding: resolution.binding,
        })
    }

    async fn helper_session(
        &self,
        owner: &session::Info,
        helper: &Helper,
        job: &Job,
    ) -> Result<session::Id, compaction_job::CompactionError> {
        let services = &self.0.services;
        let digest = prompt_cache::sha256(&job.id.to_utf8().unwrap_or_default());
        let id = session::Id::new(format!("ses_compaction_{}", &digest[..24])).map_err(|_| {
            compaction_job::CompactionError::Conflict {
                id: Some(job.id.clone()),
                message: "Compaction helper Session identity is invalid".into(),
            }
        })?;
        let now = services.clock.now();
        services
            .store
            .create(NewEvent {
                id: projector::random_event_id()?.as_lossless().clone(),
                aggregate_id: id.as_lossless().clone(),
                created: now,
                type_: "session.created.2".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", &id)
                    .field("projectID", &owner.project_id)
                    .field("scope", &owner.scope)
                    .field("location", &owner.location)
                    .optional("subpath", &owner.subpath)
                    .field(
                        "title",
                        format!("Compaction {}", job.id.to_utf8().unwrap_or_default()).as_str(),
                    )
                    .field("created", &(now as f64))
                    .field("parentID", &owner.id)
                    .field("agent", "compaction")
                    .field("model", &helper.selection)
                    .optional("permissionCeiling", &owner.permission_ceiling)
                    .finish(),
            })
            .await?;
        if let Some(binding) = &helper.binding {
            services
                .store
                .publish(NewEvent {
                    id: projector::random_event_id()?.as_lossless().clone(),
                    aggregate_id: id.as_lossless().clone(),
                    created: now,
                    type_: "session.profile.bound.1".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", &id)
                        .field("binding", binding)
                        .finish(),
                })
                .await?;
        }
        Ok(id)
    }

    async fn helper_request(
        &self,
        helper: &Helper,
        session: &session::Id,
        prompt: String,
        attribution: Attribution,
    ) -> Option<String> {
        let policy = &self.0.services.compaction;
        let mut request = llm::Request::new(helper.model.clone());
        request.system = vec![SUMMARY_TEMPLATE.into()];
        request.messages = vec![llm::Message::user(prompt.as_str())];
        request.generation.max_tokens = match (
            request.model.defaults.output_limit,
            policy.max_output_tokens,
        ) {
            (Some(limit), max) if max > 0 => Some(limit.min(max as f64)),
            (None, max) if max > 0 => Some(max as f64),
            (limit, _) => limit,
        };
        let capabilities = Capabilities {
            context_window_tokens: helper.context_window,
            max_output_tokens: request.generation.max_tokens.unwrap_or(0.0) as i64,
            context_safety_margin_tokens: policy.context_safety_margin_tokens,
        };
        let available = context_pressure::hard_input_cap_tokens(&capabilities)
            - policy.reserved_output_tokens.max(0);
        if compaction_gate::estimated_provider_input_tokens(&request) >= available {
            return None;
        }
        let mut bounded = helper.clone();
        bounded.model.defaults.output_limit = request.generation.max_tokens;
        let streamed = Box::pin(self.stream_helper(StreamInput {
            helper: &bounded,
            session,
            source: "compaction",
            agent: &"compaction".into(),
            permissions: &[],
            system: SUMMARY_TEMPLATE,
            prompt,
            cancellation: None,
            character_limit: None,
            require_stop: true,
            attribution,
        }))
        .await?;
        (!streamed.failed && !streamed.text.trim().is_empty()).then_some(streamed.text)
    }

    pub(super) fn latest_complete_boundary(
        &self,
        id: &session::Id,
    ) -> Result<Option<(session_message::Id, i64)>, Error> {
        self.complete_boundary(id, Bound::Unbounded)
    }

    fn complete_boundary(
        &self,
        id: &session::Id,
        upper: Bound<i64>,
    ) -> Result<Option<(session_message::Id, i64)>, Error> {
        let snapshot = self.0.services.store.client.snapshot()?;
        let mut after = None;
        loop {
            let page = ycoding_store::session::messages(
                &snapshot,
                id.as_lossless(),
                Bound::Unbounded,
                upper,
                IndexOrder::Descending,
                after.as_ref(),
                128,
            )?;
            let Some(last) = page.last() else {
                return Ok(None);
            };
            after = Some(last.cursor.clone());
            if let Some(row) = page.iter().find(|row| complete(&row.record)) {
                let message = session_message::Id::new(row.record.id.to_utf8().unwrap_or_default())
                    .map_err(|_| error("unknown", "Stored message identity is invalid"))?;
                return Ok(Some((message, row.record.seq)));
            }
        }
    }
}

fn complete(row: &ycoding_store::session::Message) -> bool {
    let time = |key: &str| {
        let JsonValue::Object(data) = &row.data else {
            return false;
        };
        matches!(
            data.get(&"time".into()),
            Some(JsonValue::Object(time)) if matches!(time.get(&key.into()), Some(JsonValue::Number(_)))
        )
    };
    match row.type_.as_str() {
        Some("user") => time("consumed"),
        Some("assistant" | "shell") => time("completed"),
        Some("compaction") => matches!(
            &row.data,
            JsonValue::Object(data) if matches!(
                data.get(&"status".into()),
                Some(JsonValue::String(status)) if status.as_str() == Some("completed")
            )
        ),
        _ => true,
    }
}

fn max_seq(current: Option<i64>, value: i64) -> Option<i64> {
    Some(current.map_or(value, |existing| existing.max(value)))
}

fn compaction_floor(
    snapshot: &ycoding_store::Snapshot,
    session_id: &session::Id,
) -> Result<Option<i64>, Error> {
    let mut floor = None;
    if let Some(state) = snapshot
        .get::<ContextStateTable>(&crate::session::key(session_id.as_lossless()))?
        .filter(|state| state.status.as_str() == Some("active"))
    {
        if let Some(covered) = state.covered_through_seq {
            floor = max_seq(floor, covered);
        }
        let revision_key = ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(session_id.as_lossless()),
            ycoding_store::KeyPart::I64(state.revision),
        ]);
        if let Some(activation) = snapshot
            .get::<RevisionTable>(&revision_key)?
            .and_then(|revision| revision.activation_sequence)
        {
            floor = max_seq(floor, activation);
        }
    }
    let prefix = ycoding_store::tuple_key(&[
        ycoding_store::KeyPart::String(session_id.as_lossless()),
        ycoding_store::KeyPart::String(&"compaction".into()),
    ]);
    let mut after = None;
    loop {
        let rows = snapshot.index_range_each::<MessageTable>(
            "session_message_session_type_seq_idx",
            ycoding_store::IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: after.as_ref(),
                limit: 16,
            },
        )?;
        if let Some(row) = rows.iter().filter_map(|(_, row)| row.as_ref().ok()).find(|row| {
            matches!(
                &row.data,
                JsonValue::Object(data)
                    if data.get(&"status".into()) == Some(&JsonValue::String("completed".into()))
            )
        }) {
            floor = max_seq(floor, row.seq);
            break;
        }
        if rows.is_empty() {
            break;
        }
        after = rows.last().map(|(cursor, _)| cursor.clone());
    }
    Ok(floor)
}

fn budget_error(pressure: i64, cap: i64) -> Error {
    error(
        "context.limit",
        &format!("The request exceeds the input budget of {pressure}/{cap} tokens"),
    )
}

pub(super) fn non_negative(value: i64) -> ycoding_schema::schema::NonNegativeInt {
    ycoding_schema::schema::NonNegativeInt::new(value.max(0))
        .expect("clamped value is non-negative")
}
