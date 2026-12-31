use super::{Local, error, helper::StreamInput};
use crate::resources::decision::workflows;
use crate::session::{
    cache_diagnostics,
    compaction::{self, Input, LiveState},
    compaction_execution::{self, ManifestFuture, Publication},
    compaction_gate::{self, Kind, Outline},
    compaction_job,
    compaction_policy::{self, Resolved},
    compaction_summary::{Choice, Generate, Rank, SUMMARY_TEMPLATE},
    context_pressure::{self, Capabilities},
    history, live_state, model_history, projector, prompt_cache,
    run_coordinator::Error,
    step_boundary::{self, Class, Guard},
    usage_attribution::Attribution,
};
use crate::tools::policy::helper::{CompactionScope, Role};
use std::{
    future::Future,
    ops::{Bound, ControlFlow},
    pin::Pin,
    sync::{Arc, Mutex, OnceLock},
};
use ycoding_ai::llm;
use ycoding_schema::{
    JsonValue, LosslessString, ObjectEncoder, model, session, session_compaction, session_event,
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

#[derive(Clone, Copy)]
pub(super) struct Measured {
    estimate: i64,
    pressure: i64,
    token_ratio: f64,
    cap: i64,
}

impl Measured {
    pub fn due_after(&self, used: Option<i64>) -> bool {
        self.cap < i64::MAX && context_pressure::compaction_due(self.cap, self.after(used))
    }

    fn after(&self, used: Option<i64>) -> i64 {
        self.pressure.max(used.unwrap_or(0))
    }

    /// The output limit `request` can be sent with now, everything added to it since the gate included.
    pub fn output_limit(
        &self,
        request: &llm::Request,
    ) -> Result<(Option<f64>, usize), ycoding_ai::Error> {
        let added = compaction_gate::estimated_provider_input_tokens(request) - self.estimate;
        let pressure = self
            .pressure
            .saturating_add(context_pressure::scale_tokens(added, self.token_ratio));
        if pressure < self.cap {
            let headroom = self.cap.saturating_sub(pressure).saturating_sub(1);
            let room = (headroom as f64 / self.token_ratio.max(1.0)) as usize;
            return Ok((request.fitted_output_tokens(pressure)?, room));
        }
        let mut failure = ycoding_ai::Error::new(
            ycoding_ai::provider_error::Reason::InvalidRequest,
            budget_message(pressure, self.cap),
        );
        failure.context_overflow = true;
        Err(failure)
    }
}

pub(super) enum Gate {
    Proceed(Measured),
    Restart,
    Exceeded(Error),
}

pub(super) struct GateInput<'a> {
    pub agent: &'a ycoding_schema::agent::Id,
    pub session: &'a session::Info,
    pub selection: &'a model::Ref,
    pub context_window: i64,
    pub request: &'a llm::Request,
    pub reserved_context: i64,
    pub history: &'a [session_message::Info],
    pub output_limit: i64,
    pub force: bool,
    pub fallback: bool,
    pub downstream: Option<context_pressure::Downstream>,
    pub guard: Option<&'a Guard>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct CompactionBudget {
    pub token_ratio: f64,
    pub overhead_tokens: i64,
}

impl Default for CompactionBudget {
    fn default() -> Self {
        Self {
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

struct Boundary {
    index: Option<usize>,
    message: session_message::Id,
    seq: i64,
}

struct Activation {
    guard: Option<Guard>,
    draft: Option<Arc<compaction::Draft>>,
    publication: Option<Publication>,
    route: String,
    place: Option<step_boundary::Place>,
    ready: Option<step_boundary::Place>,
}

struct Route {
    digest: String,
    cap: i64,
}

pub(super) struct Answered {
    pub agent: ycoding_schema::agent::Id,
    pub session: session::Info,
    pub selection: model::Ref,
    pub request: llm::Request,
}

/// What a step or its answer offers for compaction.
struct Work<'a> {
    session: &'a session::Info,
    selection: &'a model::Ref,
    request: &'a llm::Request,
    outline: Vec<Outline>,
    force: bool,
}

struct Limits {
    estimate: i64,
    pressure: i64,
    cap: i64,
    over: bool,
}

const MAX_BACKGROUND_FAILURES: usize = 3;
const SUMMARY_CHARACTERS: usize = 1024 * 1024;

impl Local {
    pub(super) async fn ensure_within_limit(&self, input: GateInput<'_>) -> Result<Gate, Error> {
        let services = &self.0.services;
        let capabilities = Capabilities {
            context_window_tokens: input.context_window,
            max_output_tokens: input
                .request
                .generation
                .max_tokens
                .map_or(input.output_limit, |tokens| tokens as i64),
            context_safety_margin_tokens: services.compaction.context_safety_margin_tokens,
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
        let pressure = sample
            .pressure
            .saturating_add(context_pressure::scale_tokens(
                input.reserved_context,
                sample.token_ratio,
            ));
        let cap = input_cap(input.request, &capabilities);
        if cap <= 0 {
            return Ok(Gate::Exceeded(no_room_error(input.request, cap)));
        }
        let measured = Measured {
            estimate,
            pressure,
            token_ratio: sample.token_ratio,
            cap,
        };
        let over = input.force || pressure >= cap;
        if input.fallback && !input.force {
            return Ok(if over {
                Gate::Exceeded(budget_error(pressure, cap))
            } else {
                Gate::Proceed(measured)
            });
        }
        if !over
            && (!context_pressure::compaction_due(cap, pressure)
                || input.agent.as_str() == Some("compaction"))
        {
            return Ok(Gate::Proceed(measured));
        }
        let steps = step_boundary::for_client(&services.store.client);
        let turn = match steps.compaction(&input.session.id) {
            Ok(turn) => turn,
            Err(running) if over => {
                running.join(input.guard.cloned()).await;
                return Ok(Gate::Restart);
            }
            Err(_) => return Ok(Gate::Proceed(measured)),
        };
        let place = if over {
            steps.place(Class::Step).await
        } else {
            match steps.free_place(Class::Background) {
                Some(place) => place,
                None => return Ok(Gate::Proceed(measured)),
            }
        };
        let (revision, restored) = services
            .store
            .ensure_compaction_revision(&input.session.id, services.clock.now())
            .await?;
        if restored {
            return Ok(Gate::Restart);
        }
        let limits = Limits {
            estimate,
            pressure,
            cap,
            over,
        };
        let work = Work {
            session: input.session,
            selection: input.selection,
            request: input.request,
            outline: input.history.iter().map(Outline::from).collect(),
            force: input.force,
        };
        let Some((job, joined)) = self.compaction_work(work, limits, revision).await? else {
            return Ok(if pressure < cap {
                Gate::Proceed(measured)
            } else {
                Gate::Exceeded(budget_error(pressure, cap))
            });
        };
        let settling = self.spawn_compaction(
            turn,
            place,
            input.session,
            input.selection,
            &job,
            CompactionBudget {
                token_ratio: sample.token_ratio,
                overhead_tokens: sample.overhead_tokens,
            },
            input.guard.filter(|_| over).cloned(),
        );
        if !over {
            return Ok(Gate::Proceed(measured));
        }
        let settled = match settled(settling).await {
            Ok(settled) => settled,
            Err(compaction_job::CompactionError::Store(failure)) => return Err(failure.into()),
            Err(failure) => return Err(error("compaction.execution", &failure.to_string())),
        };
        let final_failure = settled.status.as_str() == Some("failed")
            && !matches!(
                settled.error_code.as_ref().and_then(|code| code.as_str()),
                Some("context_limit_unresolved" | "invalid_manifest")
            );
        Ok(if final_failure && !joined {
            Gate::Exceeded(budget_error(pressure, cap))
        } else {
            Gate::Restart
        })
    }

    pub(super) fn compact_after_response(
        &self,
        answered: Answered,
        measured: Measured,
        used: Option<i64>,
    ) {
        if answered.agent.as_str() == Some("compaction") {
            return;
        }
        let steps = step_boundary::for_client(&self.0.services.store.client);
        let Ok(turn) = steps.compaction(&answered.session.id) else {
            return;
        };
        let Some(place) = steps.free_place(Class::Background) else {
            return;
        };
        let local = self.clone();
        crate::exec::spawn(async move {
            if let Err(failure) =
                Box::pin(local.start_after_response(turn, place, answered, measured, used)).await
            {
                tracing::warn!(%failure, "Compaction after the response was not started");
            }
        })
        .detach();
    }

    async fn start_after_response(
        &self,
        turn: step_boundary::Compaction,
        place: step_boundary::Place,
        answered: Answered,
        measured: Measured,
        used: Option<i64>,
    ) -> Result<(), Error> {
        let services = &self.0.services;
        let (revision, restored) = services
            .store
            .ensure_compaction_revision(&answered.session.id, services.clock.now())
            .await?;
        if restored {
            return Ok(());
        }
        let outline = self
            .read_session(&answered.session.id, |store, id| Ok(outline(store, id)?))
            .await?;
        let Some(outline) = outline else {
            return Ok(());
        };
        let limits = Limits {
            estimate: measured.estimate,
            pressure: measured.after(used),
            cap: measured.cap,
            over: false,
        };
        let work = Work {
            session: &answered.session,
            selection: &answered.selection,
            request: &answered.request,
            outline,
            force: false,
        };
        if let Some((job, _)) = self.compaction_work(work, limits, revision).await? {
            drop(self.spawn_compaction(
                turn,
                place,
                &answered.session,
                &answered.selection,
                &job,
                CompactionBudget {
                    token_ratio: measured.token_ratio,
                    overhead_tokens: context_pressure::estimated_overhead_tokens(
                        &answered.request.system,
                        &answered.request.tools,
                    ),
                },
                None,
            ));
        }
        Ok(())
    }

    async fn compaction_work(
        &self,
        input: Work<'_>,
        limits: Limits,
        revision: i64,
    ) -> Result<Option<(Job, bool)>, Error> {
        let digest = self.compaction_digest(&input);
        let target = compaction_gate::target_input_tokens(limits.cap);
        let joined = self
            .0
            .services
            .store
            .compaction_pending(&input.session.id)
            .await?
            .into_iter()
            .find(|job| {
                job.status.as_str() == Some("running")
                    || (job.base_context_revision == revision
                        && job.target_max_input_tokens == Some(target)
                        && job.config_digest.as_ref().and_then(|value| value.as_str())
                            == Some(digest.as_str()))
            });
        if let Some(job) = joined {
            return Ok(Some((job, true)));
        }
        Ok(self
            .admit_automatic(input, limits, revision)
            .await?
            .map(|job| (job, false)))
    }

    fn compaction_digest(&self, input: &Work<'_>) -> String {
        compaction_policy::job_digest(
            &self.0.services.compaction,
            input.selection,
            &input.request.model.route.id,
        )
    }

    async fn compaction_route(
        &self,
        session: &session::Info,
        selection: &model::Ref,
    ) -> Result<Route, Error> {
        let (session, selection) = (session.clone(), selection.clone());
        self.off_reactor(move |local| {
            let services = &local.0.services;
            let saved = services
                .credentials
                .all()
                .map_err(|_| error("provider.auth", "Credentials could not be read"))?;
            let catalog = services.models.catalog();
            let agents = services.agents.snapshot();
            let agent = agents.resolve(session.agent.as_ref());
            let selected = session
                .model
                .clone()
                .or_else(|| agent.and_then(|agent| agent.model.clone()))
                .or_else(|| catalog.default_selection(&saved));
            let binding = services.store.profile_binding(&session.id)?;
            let downstream = local.uses_antigravity_cli(&selection);
            let resolved = (!downstream)
                .then(|| {
                    local
                        .select_attempt(&selection, &saved, binding.as_ref())
                        .ok()
                })
                .flatten();
            let info = resolved.as_ref().map(|model| &model.resolved.info);
            let package = info.and_then(|info| info.package.clone());
            let route = if downstream {
                "antigravity-acp"
            } else if package.as_ref().and_then(LosslessString::as_str)
                == Some(crate::resources::auth::claude::sdk::PACKAGE)
            {
                "claude-agent"
            } else {
                ""
            };
            let cap = info.map_or(i64::MAX, |info| {
                context_pressure::hard_input_cap_tokens(&context_pressure::capabilities(
                    info,
                    services.compaction.context_safety_margin_tokens,
                    local.output_reserve(&session, route),
                ))
            });
            Ok(Route {
                digest: prompt_cache::sha256(&ycoding_schema::stringify_json(
                    &ObjectEncoder::new()
                        .field(
                            "policy",
                            compaction_policy::admission_digest(&services.compaction).as_str(),
                        )
                        .optional("selected", &selected)
                        .field("selection", &selection)
                        .optional("agent", &session.agent)
                        .optional("binding", &binding)
                        .field("route", route)
                        .optional("apiModel", &info.map(|info| info.model_id.clone()))
                        .optional("package", &package)
                        .optional(
                            "account",
                            &resolved
                                .as_ref()
                                .and_then(|model| model.account_identity.clone())
                                .map(|account| LosslessString::from(account.as_str())),
                        )
                        .field("cap", cap.to_string().as_str())
                        .finish(),
                )),
                cap,
            })
        })
        .await
    }

    async fn admit_automatic(
        &self,
        mut input: Work<'_>,
        limits: Limits,
        revision: i64,
    ) -> Result<Option<Job>, Error> {
        let services = &self.0.services;
        if !limits.over
            && services
                .store
                .compaction_failures(&input.session.id, revision)
                .await?
                .iter()
                .filter(|job| {
                    !matches!(
                        job.error_code.as_ref().and_then(|code| code.as_str()),
                        Some("superseded" | "cancelled")
                    )
                })
                .count()
                >= MAX_BACKGROUND_FAILURES
        {
            return Ok(None);
        }
        let owner = input.session.id.clone();
        let history = std::mem::take(&mut input.outline);
        let Some((boundary, history)) = self
            .off_reactor(move |local| {
                Ok(local
                    .compaction_boundary(&owner, &history)?
                    .map(|boundary| (boundary, history)))
            })
            .await?
        else {
            return Ok(None);
        };
        let reduced = boundary
            .index
            .and_then(|index| compaction_gate::reduced_request(input.request, &history, index + 1));
        let remaining = match reduced {
            Some(reduced) => {
                let reduced = self
                    .off_reactor(move |_| {
                        Ok(compaction_gate::estimated_provider_input_tokens(&reduced))
                    })
                    .await?;
                Some(compaction_gate::scaled_remaining_tokens(
                    limits.estimate,
                    reduced,
                    limits.pressure,
                ))
            }
            None => None,
        };
        let useful = match (limits.over, remaining) {
            (true, Some(remaining)) => input.force || remaining < limits.cap,
            (true, None) => true,
            (false, Some(remaining)) => limits.pressure - remaining >= limits.cap / 10,
            (false, None) => false,
        };
        if !useful {
            return Ok(None);
        }
        let admission = || compaction_job::AdmitInput {
            id: None,
            session: input.session.id.clone(),
            trigger: session_compaction::Trigger::Automatic,
            requested_through_message: boundary.message.clone(),
            requested_through_seq: boundary.seq,
            base_context_revision: revision,
            target_max_input_tokens: compaction_gate::target_input_tokens(limits.cap),
            config_digest: self.compaction_digest(&input),
            pressure: Some(session_compaction::Pressure {
                estimated_input_tokens: non_negative(limits.pressure),
                safe_input_tokens: non_negative(limits.cap),
            }),
        };
        if services
            .store
            .compaction_has_unchanged_deterministic_failure(admission())
            .await?
        {
            return Ok(None);
        }
        match services
            .store
            .compaction_admit(admission(), services.clock.now())
            .await
        {
            Ok(job) => Ok(Some(job)),
            Err(compaction_job::CompactionError::Store(failure)) => Err(failure.into()),
            Err(failure) if limits.over => Err(error("compaction.admission", &failure.to_string())),
            Err(failure) => {
                tracing::warn!(%failure, "Background compaction was not admitted");
                Ok(None)
            }
        }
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
                        && assistant.model == *input.selection
                        && measured_on(assistant, &input.request.model.route.id)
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
                let prefix = input
                    .request
                    .with_messages(input.request.messages[..index].to_vec());
                let measured_overhead = assistant
                    .diagnostics
                    .as_ref()
                    .and_then(|diagnostics| diagnostics.context_breakdown.as_ref())
                    .map_or(overhead_tokens, |breakdown| {
                        breakdown.system.get() + breakdown.tools.get()
                    });
                (compaction_gate::estimated_provider_input_tokens(&prefix) - overhead_tokens
                    + measured_overhead)
                    .max(0)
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

    fn compaction_boundary(
        &self,
        owner: &session::Id,
        history: &[Outline],
    ) -> Result<Option<Boundary>, Error> {
        let last_user = history
            .iter()
            .rposition(|message| matches!(message.kind, Kind::User { .. }));
        let first_open = last_user.map_or(0, |index| index + 1);
        let unfinished = |index: usize| match history[index].kind {
            Kind::Assistant { completed, working } => !completed || working && index >= first_open,
            _ => false,
        };
        let assistants = (first_open..history.len())
            .filter(|index| matches!(history[*index].kind, Kind::Assistant { .. }))
            .collect::<Vec<_>>();
        let answering = assistants.iter().any(|index| unfinished(*index));
        let answered = assistants.iter().any(|index| !unfinished(*index));
        let current = last_user.filter(|_| !answered || answering);
        let snapshot = self.0.services.store.client.snapshot()?;
        let active = snapshot
            .get::<ContextStateTable>(&crate::session::key(owner.as_lossless()))?
            .filter(|state| state.status.as_str() == Some("active"));
        let covered = match &active {
            Some(state) => model_history::prepared_summary(&snapshot, owner, state)?
                .map(|summary| summary.sequence),
            None => None,
        };
        let latest = |stop: Option<usize>| -> Result<Option<Boundary>, Error> {
            let mut end = history.len();
            for (index, message) in history.iter().enumerate() {
                let waiting = message.kind == Kind::User { consumed: false }
                    && self.0.services.store.pending(&message.id)?.is_some();
                if Some(index) == stop || waiting || unfinished(index) {
                    end = index;
                    break;
                }
            }
            for (index, message) in history[..end].iter().enumerate().rev() {
                if matches!(
                    message.kind,
                    Kind::Compaction | Kind::Shell { completed: false }
                ) {
                    continue;
                }
                let Some(row) =
                    snapshot.get::<MessageTable>(&crate::session::key(message.id.as_lossless()))?
                else {
                    continue;
                };
                if covered.is_some_and(|covered| row.seq <= covered) {
                    return Ok(None);
                }
                return Ok(Some(Boundary {
                    index: Some(index),
                    message: message.id.clone(),
                    seq: row.seq,
                }));
            }
            Ok(None)
        };
        if let Some(boundary) = latest(current)? {
            return Ok(Some(boundary));
        }
        if current.is_some()
            && answered
            && answering
            && let Some(boundary) = latest(None)?
        {
            return Ok(Some(boundary));
        }
        if let Some(anchor) = model_history::checkpoint_source(&snapshot, owner)? {
            return Ok(Some(Boundary {
                index: None,
                message: anchor.covered_through.message_id,
                seq: anchor.covered_through.seq.get(),
            }));
        }
        let Some((message, seq)) = active.and_then(|state| {
            state
                .covered_through_message_id
                .zip(state.covered_through_seq)
        }) else {
            return Ok(None);
        };
        Ok(Some(Boundary {
            index: None,
            message: session_message::Id::new(message.to_utf8().unwrap_or_default())
                .map_err(|_| error("unknown", "Stored message identity is invalid"))?,
            seq,
        }))
    }

    pub(super) async fn run_compaction(
        &self,
        owner: &session::Info,
        selection: &model::Ref,
        job: &Job,
        guard: Option<Guard>,
    ) -> Result<Job, compaction_job::CompactionError> {
        let id = compaction_execution::job_id(&job.id)?;
        let store = &self.0.services.store;
        let steps = step_boundary::for_client(&store.client);
        let class = match guard {
            Some(_) => Class::Step,
            None => Class::Requested,
        };
        loop {
            let place = steps.place(class).await;
            match steps.compaction(&owner.id) {
                Ok(turn) => {
                    return settled(self.spawn_compaction(
                        turn,
                        place,
                        owner,
                        selection,
                        job,
                        CompactionBudget::default(),
                        guard,
                    ))
                    .await;
                }
                Err(running) => {
                    drop(place);
                    running.join(guard.clone()).await;
                }
            }
            if let Some(settled) = store.compaction_job(&id)?
                && matches!(settled.status.as_str(), Some("ended" | "failed"))
            {
                return Ok(settled);
            }
        }
    }

    /// Makes room for a Session whose history is too long to be read for its next request. `false` when
    /// nothing finished can be summarised or the summary failed; the history stays as it is.
    pub(super) async fn compact_unread(
        &self,
        session: &session::Info,
        selection: &model::Ref,
        route: &str,
        cap: i64,
        guard: Option<&Guard>,
    ) -> Result<bool, Error> {
        let services = &self.0.services;
        let store = &services.store;
        let (revision, restored) = store
            .ensure_compaction_revision(&session.id, services.clock.now())
            .await?;
        if restored {
            return Ok(true);
        }
        let failed = |failure| match failure {
            compaction_job::CompactionError::Store(failure) => Error::from(failure),
            failure => error("compaction.execution", &failure.to_string()),
        };
        let active = store.compaction_pending(&session.id).await?;
        let job = match active.into_iter().next() {
            Some(job) => job,
            None => {
                let id = session.id.clone();
                let Some((message, seq)) = self
                    .off_reactor(move |local| {
                        if let Some(finished) = local.requested_boundary(&id)? {
                            return Ok(Some(finished));
                        }
                        let earlier = match outline(&local.0.services.store, &id)? {
                            Some(history) => local.compaction_boundary(&id, &history)?,
                            None => None,
                        };
                        Ok(earlier
                            .filter(|boundary| boundary.index.is_some())
                            .map(|boundary| (boundary.message, boundary.seq)))
                    })
                    .await?
                else {
                    return Ok(false);
                };
                let input = || compaction_job::AdmitInput {
                    id: None,
                    session: session.id.clone(),
                    trigger: session_compaction::Trigger::Automatic,
                    requested_through_message: message.clone(),
                    requested_through_seq: seq,
                    base_context_revision: revision,
                    target_max_input_tokens: compaction_gate::target_input_tokens(cap),
                    config_digest: compaction_policy::job_digest(
                        &services.compaction,
                        selection,
                        route,
                    ),
                    pressure: None,
                };
                if store
                    .compaction_has_unchanged_deterministic_failure(input())
                    .await?
                {
                    return Ok(false);
                }
                store
                    .compaction_admit(input(), services.clock.now())
                    .await
                    .map_err(failed)?
            }
        };
        let settled = self
            .run_compaction(session, selection, &job, guard.cloned())
            .await
            .map_err(failed)?;
        Ok(settled.status.as_str() == Some("ended"))
    }

    /// Settles a job that never started. A job that runs, ended or was replaced stays as it is.
    pub(super) async fn abandon_compaction(&self, job: &Job) {
        let services = &self.0.services;
        let Ok(id) = compaction_execution::job_id(&job.id) else {
            return;
        };
        if let Err(compaction_job::CompactionError::Store(failure)) = services
            .store
            .compaction_fail(compaction_job::FailInput {
                id,
                owner: None,
                code: session_compaction::FailureCode::Cancelled,
                now: services.clock.now(),
            })
            .await
        {
            tracing::warn!(%failure, "A compaction that could not start was not settled");
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_compaction(
        &self,
        turn: step_boundary::Compaction,
        place: step_boundary::Place,
        owner: &session::Info,
        selection: &model::Ref,
        job: &Job,
        budget: CompactionBudget,
        guard: Option<Guard>,
    ) -> Settling {
        let runner = self.clone();
        let owner = owner.clone();
        let selection = selection.clone();
        let job = job.clone();
        let (tx, rx) = futures_channel::oneshot::channel();
        crate::exec::spawn(async move {
            let started = std::time::Instant::now();
            let result = Box::pin(
                runner.execute_compaction(&turn, place, &owner, &selection, &job, budget, guard),
            )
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
            if let Err(failure) = &result {
                tracing::warn!(%failure, "Compaction ended without a settled job");
                runner.abandon_compaction(&job).await;
            }
            drop(turn);
            let _ = tx.send(result);
        })
        .detach();
        rx
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_compaction(
        &self,
        turn: &step_boundary::Compaction,
        place: step_boundary::Place,
        owner: &session::Info,
        selection: &model::Ref,
        job: &Job,
        budget: CompactionBudget,
        guard: Option<Guard>,
    ) -> Result<Job, compaction_job::CompactionError> {
        let services = &self.0.services;
        let id = &compaction_execution::job_id(&job.id)?;
        if let Some(settled) = services.store.compaction_job(id)?
            && matches!(settled.status.as_str(), Some("ended" | "failed"))
        {
            return Ok(settled);
        }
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
        let helper = Box::pin(self.resolve_helper(owner, selection))
            .await
            .filter(|helper| self.bounded_helper(helper, "").is_some());
        let helper = helper.as_ref();
        let helper_session = &OnceLock::new();
        let generate = |prompt: String,
                        deadline|
         -> Pin<Box<dyn Future<Output = Option<String>> + Send + '_>> {
            let attribution = attribution.clone();
            Box::pin(async move {
                let (helper, session) = helper.zip(helper_session.get())?;
                Box::pin(self.helper_request(helper, session, prompt, deadline, attribution)).await
            })
        };
        let generate: Generate<'_> = &generate;
        let rank =
            |choice: Choice| -> Pin<Box<dyn Future<Output = Option<Vec<usize>>> + Send + '_>> {
                Box::pin(async move {
                    workflows::rank_history(
                        self.decisions()?,
                        &owner.id,
                        &choice.objective,
                        &choice.groups,
                    )
                    .await
                })
            };
        let rank: Rank<'_> = &rank;
        let policy: &Resolved = &services.compaction;
        let client = services.store.client.clone();
        let guardrails = services.guardrails.clone();
        let live: compaction::LoadLiveState = Arc::new(move |id: &session::Id| {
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
        let manual = job.trigger.as_str() == Some("manual");
        let routed = |session: &session::Info| match &session.model {
            Some(model) if manual => model.clone(),
            _ => selection.clone(),
        };
        let route = self
            .compaction_route(owner, &routed(owner))
            .await
            .map_err(|failure| compaction_job::CompactionError::Conflict {
                id: Some(job.id.clone()),
                message: failure.to_string(),
            })?;
        let activation = Mutex::new(Activation {
            guard,
            draft: None,
            publication: None,
            route: route.digest,
            place: Some(place),
            ready: None,
        });
        let steps = step_boundary::for_client(&services.store.client);
        let held = || activation.lock().unwrap_or_else(|error| error.into_inner());
        let draft = async |job: &Job, live: compaction::LoadLiveState, helped: bool| {
            let helper = helper.filter(|_| helped);
            if let Some(helper) = helper
                && helper_session.get().is_none()
            {
                let session = Box::pin(self.helper_session(owner, helper, job)).await?;
                let _ = helper_session.set(session);
            }
            compaction::draft(Input {
                store: &services.store,
                job,
                policy,
                helper_input_tokens: helper.and_then(|helper| self.helper_input_tokens(helper)),
                token_ratio: budget.token_ratio,
                overhead_tokens: budget.overhead_tokens,
                generate: helper.map(|_| generate),
                rank: helper.map(|_| rank),
                live_state: live,
            })
            .await
            .map(Arc::new)
        };
        let builder = |mut job: Job| -> ManifestFuture<'_> {
            let live = live.clone();
            let (held, draft, routed, steps) = (&held, &draft, &routed, &steps);
            Box::pin(async move {
                let prepared = held().draft.clone();
                let mut prepared = match prepared {
                    Some(prepared) => prepared,
                    None => draft(&job, live.clone(), true).await?,
                };
                let waiting = held().guard.is_none();
                if waiting {
                    let _ = prepared.finish().await;
                    prepared.unload();
                    {
                        let mut held = held();
                        held.draft = Some(prepared.clone());
                        held.ready = steps.free_place(Class::Ready);
                        if held.ready.is_some() {
                            held.place = None;
                        }
                    }
                    let guard = turn.activation().await;
                    held().guard = Some(guard);
                    let placed = held().place.is_some();
                    if !placed {
                        let place = steps.place(Class::Activation).await;
                        let mut held = held();
                        held.place = Some(place);
                        held.ready = None;
                    }
                }
                let guardrails = services.guardrails.clone();
                let fence = self
                    .read_session(&owner.id, move |store, id| {
                        Ok(compaction::fence(
                            store,
                            id,
                            Arc::new(move |root| guardrails.sequence(root)),
                        )?)
                    })
                    .await
                    .map_err(|_| session_compaction::FailureCode::MigrationFailed)?;
                let current = self
                    .read_session(&owner.id, |store, id| Ok(store.get(id)?))
                    .await
                    .map_err(|_| session_compaction::FailureCode::MigrationFailed)?
                    .ok_or(session_compaction::FailureCode::Superseded)?;
                let route = self
                    .compaction_route(&current, &routed(&current))
                    .await
                    .map_err(|_| session_compaction::FailureCode::MigrationFailed)?;
                let changed = held().route != route.digest;
                if changed {
                    if !manual || route.cap <= 0 {
                        return Err(session_compaction::FailureCode::Superseded);
                    }
                    if route.cap < i64::MAX {
                        let target = compaction_gate::target_input_tokens(route.cap);
                        job.target_max_input_tokens =
                            Some(job.target_max_input_tokens.unwrap_or(target).min(target));
                    }
                    prepared = draft(&job, live.clone(), false).await?;
                    held().route = route.digest;
                }
                let basis = match prepared.current(&services.store).await? {
                    Some(basis) => basis,
                    None => {
                        prepared = draft(&job, live, false).await?;
                        prepared
                            .current(&services.store)
                            .await?
                            .ok_or(session_compaction::FailureCode::ProtectedStateChanged)?
                    }
                };
                {
                    let mut held = held();
                    held.draft = Some(prepared.clone());
                    held.publication = Some(Publication { basis, fence });
                }
                prepared.finish().await
            })
        };
        let settled = compaction_execution::run_checked(
            &services.store,
            &*services.clock,
            id,
            &builder,
            &|| held().publication.clone(),
        )
        .await?;
        let between_steps = held().guard.is_some();
        if between_steps
            && settled.status.as_str() == Some("ended")
            && let Some(sdk) = services
                .claude
                .as_ref()
                .and_then(|host| host.accounts.sdk())
        {
            sdk.cancel(owner.id.as_lossless()).await;
        }
        Ok(settled)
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
            context_window: context_pressure::effective_input_window(
                &resolution.resolved.info,
                services
                    .compaction
                    .output_reserve_tokens(Some(services.compaction.max_output_tokens as f64)),
            ),
            binding: resolution.binding,
        })
    }

    async fn helper_session(
        &self,
        owner: &session::Info,
        helper: &Helper,
        job: &Job,
    ) -> Result<session::Id, session_compaction::FailureCode> {
        let services = &self.0.services;
        let digest = prompt_cache::sha256(&job.id.to_utf8().unwrap_or_default());
        let unavailable = session_compaction::FailureCode::MigrationFailed;
        let id = session::Id::new(format!("ses_compaction_{}", &digest[..24]))
            .map_err(|_| unavailable)?;
        let now = services.clock.now();
        let created = NewEvent {
            id: projector::random_event_id()
                .map_err(|_| unavailable)?
                .as_lossless()
                .clone(),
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
        };
        services
            .store
            .compaction_helper(job, created, helper.binding.clone())
            .await
            .map_err(|_| unavailable)?
            .then_some(id)
            .ok_or(session_compaction::FailureCode::Superseded)
    }

    /// The helper with the configured output limit, when that limit and its window hold `prompt`.
    fn bounded_helper(&self, helper: &Helper, prompt: &str) -> Option<Helper> {
        let policy = &self.0.services.compaction;
        let mut bounded = helper.clone();
        if policy.max_output_tokens > 0 {
            bounded.model.cap_output(policy.max_output_tokens as f64);
        }
        let mut request = llm::Request::new(bounded.model.clone());
        request.system = vec![SUMMARY_TEMPLATE.into()];
        request.messages = vec![llm::Message::user(prompt)];
        request.generation.max_tokens = request.model.unset_output_tokens();
        let capabilities = Capabilities {
            context_window_tokens: helper.context_window,
            max_output_tokens: request.generation.max_tokens.unwrap_or(0.0) as i64,
            context_safety_margin_tokens: policy.context_safety_margin_tokens,
        };
        let input = compaction_gate::estimated_provider_input_tokens(&request);
        if input >= input_cap(&request, &capabilities) {
            return None;
        }
        request.fit_output(input).ok()?;
        Some(bounded)
    }

    /// What one helper request may hold next to room for its answer. `None` without a known window.
    fn helper_input_tokens(&self, helper: &Helper) -> Option<i64> {
        let bounded = self.bounded_helper(helper, "")?;
        let request = llm::Request::new(bounded.model.clone());
        let output = request.model.unset_output_tokens().unwrap_or(0.0) as i64;
        let capabilities = Capabilities {
            context_window_tokens: bounded.context_window,
            max_output_tokens: output,
            context_safety_margin_tokens: self.0.services.compaction.context_safety_margin_tokens,
        };
        let cap = input_cap(&request, &capabilities);
        (cap != i64::MAX).then(|| cap - output.min(cap / 5))
    }

    async fn helper_request(
        &self,
        helper: &Helper,
        session: &session::Id,
        prompt: String,
        deadline: std::time::Instant,
        attribution: Attribution,
    ) -> Option<String> {
        let bounded = self.bounded_helper(helper, &prompt)?;
        let policy = &self.0.services.compaction;
        let streamed = Box::pin(self.stream_helper(StreamInput {
            helper: &bounded,
            session,
            source: "compaction",
            agent: &"compaction".into(),
            system: SUMMARY_TEMPLATE,
            prompt,
            cancellation: None,
            deadline: Some(deadline),
            character_limit: Some(match policy.max_manifest_bytes {
                limit if limit > 0 => limit as usize,
                _ => SUMMARY_CHARACTERS,
            }),
            require_stop: true,
            attribution,
        }))
        .await?;
        (!streamed.failed && !streamed.text.trim().is_empty()).then_some(streamed.text)
    }

    /// The newest message a requested compaction may cover: the end of the last finished exchange, or
    /// what is finished of the present one when nothing came before it.
    pub(super) fn requested_boundary(
        &self,
        id: &session::Id,
    ) -> Result<Option<(session_message::Id, i64)>, Error> {
        let snapshot = self.0.services.store.client.snapshot()?;
        let covered = match snapshot
            .get::<ContextStateTable>(&crate::session::key(id.as_lossless()))?
            .filter(|state| state.status.as_str() == Some("active"))
        {
            Some(state) => model_history::prepared_summary(&snapshot, id, &state)?
                .map(|summary| summary.sequence),
            None => None,
        };
        let lower = covered.map_or(Bound::Unbounded, Bound::Excluded);
        let mut upper = Bound::Unbounded;
        let mut inside = None;
        loop {
            let mut walk = Walk {
                skip_exchange: false,
                candidate: None,
                finished: false,
                inside: inside.take(),
            };
            let mut last = None;
            history::visit(
                &snapshot,
                id.as_lossless(),
                lower,
                upper,
                IndexOrder::Descending,
                |row, message| {
                    last = Some(row.seq);
                    Ok(walk.step(&message, row.seq))
                },
            )?;
            if walk.finished {
                return Ok(walk.candidate);
            }
            inside = walk.inside;
            let Some(last) = last.filter(|_| walk.skip_exchange) else {
                return Ok(inside.or(walk.candidate));
            };
            let started = history::type_rows(
                &snapshot,
                id,
                "user",
                lower,
                Bound::Excluded(last),
                IndexOrder::Descending,
                None,
                1,
            )?;
            let Some(started) = started.first() else {
                return Ok(inside);
            };
            upper = Bound::Excluded(started.record.seq);
        }
    }
}

/// The messages a request would hold, without their text. `None` when there are too many.
fn outline(
    store: &crate::session::store::Service,
    id: &session::Id,
) -> Result<Option<Vec<Outline>>, ycoding_store::Error> {
    let mut outline = Vec::new();
    let mut whole = true;
    model_history::each(&store.client.snapshot()?, id, Bound::Unbounded, |entry| {
        whole = outline.len() < model_history::MOST_HISTORY_ENTRIES;
        if !whole {
            return Ok(ControlFlow::Break(()));
        }
        outline.push(Outline::from(&entry.message));
        Ok(ControlFlow::Continue(()))
    })?;
    Ok(whole.then_some(outline))
}

type Place = (session_message::Id, i64);

/// One walk from the newest message back.
struct Walk {
    /// The newest message that may be covered if everything older is finished.
    candidate: Option<Place>,
    finished: bool,
    /// The newest finished message before the unfinished work of the present exchange.
    inside: Option<Place>,
    skip_exchange: bool,
}

impl Walk {
    fn step(&mut self, message: &session_message::Info, seq: i64) -> ControlFlow<()> {
        let place = || (message.id().clone(), seq);
        match Outline::from(message).kind {
            Kind::User { .. } => {
                self.candidate = None;
                self.skip_exchange = false;
            }
            Kind::Assistant {
                completed: true,
                working: false,
            } => {
                if self.skip_exchange {
                    self.inside.get_or_insert_with(place);
                } else {
                    self.candidate.get_or_insert_with(place);
                    self.finished = true;
                }
                return ControlFlow::Break(());
            }
            Kind::Assistant { .. } => {
                self.candidate = None;
                self.inside = None;
                self.skip_exchange = true;
            }
            Kind::Shell { completed: false } => self.candidate = None,
            Kind::Compaction
                if !matches!(
                    message,
                    session_message::Info::Compaction(
                        session_message::Compaction::Completed(_)
                            | session_message::Compaction::CompletedV1(_)
                    )
                ) => {}
            _ if self.skip_exchange => {}
            _ => {
                self.candidate.get_or_insert_with(place);
            }
        }
        ControlFlow::Continue(())
    }
}

type Settling = futures_channel::oneshot::Receiver<Result<Job, compaction_job::CompactionError>>;

async fn settled(settling: Settling) -> Result<Job, compaction_job::CompactionError> {
    settling.await.map_err(|_| ycoding_store::Error::Domain {
        kind: "compaction.worker",
        message: "Compaction worker stopped before settlement",
    })?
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

fn budget_message(pressure: i64, cap: i64) -> String {
    format!("The request exceeds the input budget of {pressure}/{cap} tokens")
}

fn measured_on(assistant: &session_message::Assistant, route: &str) -> bool {
    let provider = assistant.model.provider_id.0.as_str().unwrap_or_default();
    assistant
        .diagnostics
        .as_ref()
        .and_then(|diagnostics| diagnostics.provider_cache.as_ref())
        .and_then(|cache| cache.mechanism.0.as_str())
        .is_none_or(|recorded| {
            [true, false].iter().any(|reported| {
                cache_diagnostics::mechanism(route, provider, *reported) == recorded
            })
        })
}

pub(super) fn budget_error(pressure: i64, cap: i64) -> Error {
    error("context.limit", &budget_message(pressure, cap))
}

pub(super) fn history_size_error() -> Error {
    error(
        "context.limit",
        &format!(
            "The messages since the last summary are too large to load: more than {} MiB or {} messages. Nothing was removed. Compact the Session, or continue in a new one",
            model_history::MOST_HISTORY_BYTES / (1024 * 1024),
            model_history::MOST_HISTORY_ENTRIES
        ),
    )
}

/// The input a request may have: what the model leaves after the safety margin, and after the least
/// output the request needs.
fn input_cap(request: &llm::Request, capabilities: &Capabilities) -> i64 {
    let cap = context_pressure::hard_input_cap_tokens(capabilities);
    request
        .most_input_tokens()
        .map_or(cap, |most| cap.min(most))
}

fn no_room_error(request: &llm::Request, cap: i64) -> Error {
    match request.fitted_output_tokens(0) {
        Err(failure) => error("context.limit", &failure.message),
        Ok(_) => budget_error(0, cap),
    }
}

pub(super) fn non_negative(value: i64) -> ycoding_schema::schema::NonNegativeInt {
    ycoding_schema::schema::NonNegativeInt::new(value.max(0))
        .expect("clamped value is non-negative")
}
