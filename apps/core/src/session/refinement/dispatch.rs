use super::{
    Arm, Limits, Mode, Owner, Prior, Probe, Report, Stop, Summary, Task, Ticket, digest, now,
    plan::{self, Variant},
    recovery::{prepare_probe, settle, unmatched},
    task::ANSWER_BYTES,
};
use crate::{
    exec, generation_activity,
    resources::{
        agent,
        config::Configuration,
        decision::engine::{DecisionEngine, in_decision_call},
    },
    session::{
        compaction_gate, harness_config, helper_generation::Generate, history, prompt_cache,
        runner, store::Service, usage_attribution::Attribution,
    },
    tools::{
        code_mode::Cancellation,
        policy::helper::{self, Models, Resolved, Role},
    },
};
use futures_util::{FutureExt, future::join_all};
use std::{
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use ycoding_ai::{
    llm,
    route::{Executor, Handoff, HandoffCheck, Transport},
};
use ycoding_schema::{
    DomainEncode, JsonValue, model, permission, provider_request, provider_usage, session,
    stringify_json,
};
use ycoding_store::{
    IndexOrder,
    resources::{Request, requests},
};

#[cfg(test)]
#[path = "recovery_tests.rs"]
mod recovery_tests;

pub struct Runtime<'a> {
    pub owner: &'a Owner,
    pub runner: &'a runner::Local,
    pub store: &'a Service,
    pub session: &'a session::Id,
    pub models: &'a Models,
    pub executor: &'a Executor,
    pub generation: &'a generation_activity::Service,
    pub decisions: Option<&'a DecisionEngine>,
    pub configuration: &'a Configuration,
    pub quota: Option<&'a provider_usage::Snapshot>,
    pub data: &'a Path,
}

fn owner(store: &Service, id: &session::Id) -> Result<session::Info, Stop> {
    let index = store.index_snapshot().map_err(|_| Stop::Storage)?;
    let record = index.get(id.as_lossless()).ok_or(Stop::Scope)?;
    let info = &record.info;
    if info.scope != session::Scope::Bound
        || record.archived
        || record.removed.is_some()
        || info.parent_id.is_some()
        || info.fork.is_some()
        || info.revert.is_some()
        || record.goal_active
        || info.model.is_none()
        || store.index_is_degraded()
        || index.has_any_open_review_in_family(id.as_lossless())
        || !index.children_of(id.as_lossless()).is_empty()
    {
        return Err(Stop::Scope);
    }
    if !index.activity.running.is_empty()
        || !index.status.pending_sessions.is_empty()
        || !index.status.active_tasks.is_empty()
        || !index.status.active_goal_sessions.is_empty()
        || !index.status.durable_waiting.is_empty()
    {
        return Err(Stop::Busy);
    }
    Ok(info.clone())
}

fn route_quota(
    snapshot: Option<&provider_usage::Snapshot>,
    model: &model::Ref,
) -> Result<bool, Stop> {
    let Some(snapshot) = snapshot else {
        return Ok(false);
    };
    if snapshot.provider_id != model.provider_id
        || model
            .profile
            .as_ref()
            .is_some_and(|profile| Some(&profile.0) != snapshot.profile.as_ref())
    {
        return Err(Stop::Scope);
    }
    if snapshot.status.as_str() == Some("unauthorized") {
        return Err(Stop::QuotaLimit);
    }
    if snapshot.status.as_str() != Some("available")
        || !(0..=600_000).contains(&(now() - snapshot.updated_at.get()))
    {
        return Ok(false);
    }
    let mut measured = false;
    for window in &snapshot.windows {
        if window.unlimited == Some(true) {
            measured = true;
            continue;
        }
        if window.reset_at.is_some_and(|at| at.get() <= now()) {
            continue;
        }
        let remaining = window.remaining.or_else(|| {
            let limit = window
                .limit
                .or_else(|| (window.unit.as_str() == Some("percent")).then_some(100.0))?;
            Some(limit - window.used?)
        });
        if let Some(left) = remaining {
            if left <= 0.0 || (window.unit.as_str() == Some("percent") && left < 5.0) {
                return Err(Stop::QuotaLimit);
            }
            measured = true;
        }
    }
    Ok(measured)
}

struct Execution<'a> {
    runtime: Runtime<'a>,
    task: Task,
    prior: Option<Prior>,
    ticket: Arc<Ticket>,
    owner: session::Info,
    agent: ycoding_schema::agent::Info,
    clock: Arc<dyn runner::Clock>,
}

pub async fn run(
    task: Task,
    limits: Limits,
    prior: Option<Prior>,
    runtime: Runtime<'_>,
    cancellation: &Cancellation,
) -> Result<Report, Stop> {
    let limits = task.limits(limits)?;
    if cancellation.is_cancelled() {
        return Err(Stop::Cancelled);
    }
    if in_decision_call()
        || runtime.models.standalone.is_some()
        || !runtime
            .models
            .store
            .client
            .downgrade()
            .refers_to(&runtime.store.client)
        || runtime.data != runtime.configuration.roots().data.as_path()
    {
        return Err(Stop::Scope);
    }
    let current = owner(runtime.store, runtime.session)?;
    let selected = current.model.as_ref().ok_or(Stop::ModelUnavailable)?;
    if runtime
        .models
        .models
        .catalog()
        .uses_antigravity_cli(selected)
    {
        return Err(Stop::UnsupportedRoute);
    }
    route_quota(runtime.quota, selected)?;
    let prior = prior.filter(|_| limits.recall_limit != 0);
    let mut agent = agent::empty(
        current
            .agent
            .clone()
            .unwrap_or_else(|| agent::DEFAULT_ID.into()),
    );
    agent.model = current.model.clone();
    agent.permissions = vec![permission::Rule {
        action: "*".into(),
        resource: "*".into(),
        effect: permission::Effect("deny".into()),
    }];
    if current.permission_ceiling.as_ref() != Some(&agent.permissions)
        || current.agent.as_ref() != Some(&agent.id)
        || runtime.models.models.catalog().configured_default() != Some(selected)
    {
        return Err(Stop::Scope);
    }
    let path = runtime.data.to_owned();
    let session = current.clone();
    let store = runtime.store.clone();
    let runner = runtime.runner.clone();
    let acting = agent.clone();
    let configuration = runtime.configuration.clone();
    let cancel = cancellation.clone();
    let guard = runtime.owner.clone();
    let (task, ticket, mut row, prior) = exec::spawn_blocking(move || {
        let directory = session
            .location
            .directory
            .as_lossless()
            .as_str()
            .ok_or(Stop::Scope)?;
        if std::fs::canonicalize(directory).map_err(|_| Stop::Scope)? != task.root {
            return Err(Stop::Scope);
        }
        let settings = check_configuration(&configuration)?;
        if task.limits(settings.limits)? != limits {
            return Err(Stop::Stale);
        }
        if !read_receipts(&store, &session.id, 1)?.is_empty() {
            return Err(Stop::RepeatedOwner);
        }
        if !runner.resolves(&session, Role::Decision, &acting) {
            return Err(Stop::ModelUnavailable);
        }
        guard.check(&store.client, &session.id)?;
        let (ticket, row) = task.admit(&path, limits, &cancel, Some(&guard), prior.as_ref())?;
        Ok::<_, Stop>((task, Arc::new(ticket), row, prior))
    })
    .await
    .map_err(|_| Stop::Storage)??;
    let mut execution = Execution {
        runtime,
        task,
        prior,
        ticket,
        owner: current,
        agent,
        clock: Arc::new(runner::WallClock),
    };
    let outcome = execution.execute(&mut row).await;
    row.stop = outcome.err();
    execution.ticket.save(&mut row, true).await?;
    Ok(Report(row))
}

fn check_configuration(configuration: &Configuration) -> Result<harness_config::Trial, Stop> {
    let current = configuration.snapshot().map_err(|_| Stop::Disabled)?;
    let settings = harness_config::trial(&current)?;
    if configuration.entries != current.entries {
        return Err(Stop::Stale);
    }
    Ok(settings)
}

fn read_receipts(store: &Service, id: &session::Id, limit: usize) -> Result<Vec<Request>, Stop> {
    let snapshot = store.client.snapshot().map_err(|_| Stop::Storage)?;
    if history::latest_seq(&snapshot, id)
        .map_err(|_| Stop::Storage)?
        .is_some()
    {
        return Err(Stop::Scope);
    }
    requests(
        &snapshot,
        id.as_lossless(),
        IndexOrder::Ascending,
        None,
        limit,
    )
    .map(|entries| entries.into_iter().map(|entry| entry.record).collect())
    .map_err(|_| Stop::Storage)
}

impl Execution<'_> {
    async fn batch(
        &self,
        row: &mut Summary,
        resolved: &Resolved,
        variants: &[Variant],
    ) -> Result<Vec<Probe>, Stop> {
        self.check(resolved).await?;
        if variants.is_empty() || variants.len() > row.limits.max_concurrency as usize {
            return Err(Stop::ConcurrencyLimit);
        }
        if self.runtime.generation.active() != 0 {
            return Err(Stop::Busy);
        }
        route_quota(self.runtime.quota, &resolved.selection)?;
        let mut prepared = Vec::new();
        let mut pending = Vec::new();
        for (index, variant) in variants.iter().enumerate() {
            let build = if variant.held_out() {
                &self.task.held_out
            } else {
                &self.task.primary
            };
            let system = variant.system(row.limits)?;
            let mut request = helper::request(
                &self.owner,
                resolved,
                vec![system.as_str().into()],
                vec![llm::Message::user(build.input.clone())],
            );
            let namespace = digest(&format!("{}:{}:{}", row.id, row.attempts, index));
            isolate(&mut request, &namespace);
            let (tokens, cost) = cap(&mut request, resolved)?;
            let (id, slot) = prepare_probe(
                variant.arm,
                &variant.guidance,
                resolved,
                &request,
                tokens,
                cost,
            )?;
            pending.push(slot);
            prepared.push((variant, request, id));
        }
        self.ticket.reserve_batch(row, pending.clone()).await?;
        let cancellation = Cancellation::default();
        let collect = join_all(prepared.into_iter().map(|(variant, request, id)| {
            self.probe(variant, request, resolved, &cancellation, id)
        }));
        let mut collect = std::pin::pin!(collect.fuse());
        let (observed, interrupted) = futures_util::select_biased! {
            reason = self.controlled().fuse() => {
                cancellation.cancel();
                (collect.await, Some(reason))
            },
            observed = collect.as_mut() => (observed, None),
        };
        let store = self.runtime.store.clone();
        let session = self.owner.id.clone();
        let offset = row.probes.len();
        let total = offset + observed.len();
        let receipts =
            exec::spawn_read_blocking(move || read_receipts(&store, &session, total + 1))
                .await
                .map_err(|_| Stop::Storage)??;
        let mut unmatched = unmatched(row, receipts)?;
        let mut reason = interrupted;
        for (slot, result) in pending.iter().zip(observed) {
            let Some(entry) = slot.take(&mut unmatched, &self.owner.id, &self.agent.id)? else {
                reason = reason.or(result.probe.stop).or(Some(Stop::MissingReceipt));
                continue;
            };
            reason = reason.or(settle(row, result.probe, &entry, Some(result.sent))?);
        }
        if let Some(reason) = reason {
            return Err(reason);
        }
        if !unmatched.is_empty() || row.in_flight != 0 {
            return Err(Stop::MissingReceipt);
        }
        if row.tokens.is_none_or(|value| value > row.reserved_tokens) {
            return Err(Stop::TokenLimit);
        }
        if row
            .cost_microusd
            .is_none_or(|value| value > row.reserved_microusd as i64)
        {
            return Err(Stop::SpendLimit);
        }
        self.ticket.save(row, false).await?;
        Ok(row.probes[offset..].to_vec())
    }

    async fn probe(
        &self,
        variant: &Variant,
        request: llm::Request,
        resolved: &Resolved,
        cancellation: &Cancellation,
        request_id: provider_request::Id,
    ) -> Observation {
        let start = Instant::now();
        let refusal = Arc::new(OnceLock::new());
        let check = self.before_send(resolved, cancellation, refusal.clone());
        let handoff = Handoff::new(false, Some(check));
        let output = helper::stream_observed_with_id(
            self.runtime.store,
            self.runtime.executor,
            helper::StreamInput {
                generation: self.runtime.generation,
                clock: &self.clock,
                session: &self.owner,
                resolved,
                agent: &self.agent,
                source: "harness-probe",
                input_id: None,
                request,
                cancellation,
                byte_limit: Some(ANSWER_BYTES),
                require_stop: true,
                attribution: Attribution::Unanchored,
            },
            false,
            handoff.clone(),
            Some(self.ticket.deadline),
            request_id,
        )
        .await;
        let trace = handoff.state();
        let build = if variant.held_out() {
            &self.task.held_out
        } else {
            &self.task.primary
        };
        let (verified, stop) = match output {
            _ if refusal.get().is_some() => (None, refusal.get().copied()),
            Ok(reply) if reply.cancelled => (None, Some(Stop::Cancelled)),
            Ok(reply) if reply.timed_out => (None, Some(Stop::TimeLimit)),
            Ok(reply)
                if !reply.failed
                    && reply.finished
                    && trace.sends == 1
                    && trace.confirmed
                    && !trace.rejected
                    && !reply.too_large
                    && !reply.saw_tool_call
                    && reply.finish_reason == Some(llm::FinishReason::Stop) =>
            {
                let artifact = reply.text.to_utf8().unwrap_or_default();
                (Some(build.verify(&artifact)), None)
            }
            _ => (None, Some(Stop::ProviderFailed)),
        };
        Observation {
            sent: trace.sends,
            probe: Probe {
                arm: variant.arm,
                guidance: variant.guidance.clone(),
                verified,
                receipt: None,
                attempts: 0,
                tokens: None,
                cost_microusd: None,
                elapsed_ms: Some(start.elapsed().as_millis() as u64),
                stop,
            },
        }
    }

    fn before_send(
        &self,
        resolved: &Resolved,
        cancellation: &Cancellation,
        refusal: Arc<OnceLock<Stop>>,
    ) -> HandoffCheck {
        let once = AtomicBool::new(false);
        let cancel = cancellation.clone();
        let ticket = self.ticket.clone();
        let expires = self.prior.as_ref().map(|prior| prior.expires_ms);
        let check = self.authorization(resolved);
        Arc::new(move || {
            let ticket = ticket.clone();
            let cancel = cancel.clone();
            let check = check.clone();
            let refusal = refusal.clone();
            let duplicate = once.swap(true, Ordering::AcqRel);
            Box::pin(async move {
                let reason = if duplicate {
                    Some(Stop::AttemptLimit)
                } else {
                    exec::spawn_read_blocking(move || check())
                        .await
                        .unwrap_or(Err(Stop::Storage))
                        .err()
                };
                let reason = reason.or_else(|| {
                    if cancel.is_cancelled() || ticket.cancellation.is_cancelled() {
                        Some(Stop::Cancelled)
                    } else if Instant::now() >= ticket.deadline {
                        Some(Stop::TimeLimit)
                    } else if expires.is_some_and(|at| at <= now()) {
                        Some(Stop::Stale)
                    } else {
                        None
                    }
                });
                if let Some(reason) = reason {
                    refusal.get_or_init(|| reason);
                    return false;
                }
                true
            })
        })
    }

    async fn controlled(&self) -> Stop {
        let ticket = &self.ticket;
        loop {
            futures_util::select_biased! {
                _ = ticket.cancellation.cancelled().fuse() => return Stop::Cancelled,
                _ = exec::sleep_until(ticket.deadline).fuse() => return Stop::TimeLimit,
                _ = exec::sleep(Duration::from_millis(200)).fuse() => {}
            }
            let watch = ticket.clone();
            match exec::spawn_read_blocking(move || watch.checkpoint()).await {
                Ok(Ok(())) => {}
                Ok(Err(reason)) => return reason,
                Err(_) => return Stop::Storage,
            }
            if let Err(reason) = self.check_owner() {
                return reason;
            }
        }
    }

    fn check_owner(&self) -> Result<(), Stop> {
        let current = owner(self.runtime.store, self.runtime.session)?;
        if current.location != self.owner.location
            || current.agent != self.owner.agent
            || current.model != self.owner.model
            || current.project_id != self.owner.project_id
            || current.permission_ceiling != self.owner.permission_ceiling
            || self
                .prior
                .as_ref()
                .is_some_and(|prior| prior.expires_ms <= now())
        {
            return Err(Stop::Stale);
        }
        Ok(())
    }

    async fn check(&self, resolved: &Resolved) -> Result<(), Stop> {
        self.check_owner()?;
        let check = self.authorization(resolved);
        exec::spawn_blocking(move || check())
            .await
            .map_err(|_| Stop::Storage)?
    }

    fn authorization(
        &self,
        resolved: &Resolved,
    ) -> Arc<dyn Fn() -> Result<(), Stop> + Send + Sync> {
        let configuration = self.runtime.configuration.clone();
        let guard = self.runtime.owner.clone();
        let ticket = self.ticket.clone();
        let session = self.owner.clone();
        let selected = resolved.selection.clone();
        let account = resolved.account_identity.clone();
        let models = self.runtime.models;
        let bound = Models {
            standalone: None,
            models: models.models.clone(),
            credentials: models.credentials.clone(),
            auth: models.auth.clone(),
            claude: models.claude.clone(),
            store: models.store.clone(),
            settings: models.settings.clone(),
        };
        Arc::new(move || {
            ticket.checkpoint()?;
            check_configuration(&configuration)?;
            guard.check(&bound.store.client, &session.id)?;
            let current = owner(&bound.store, &session.id)?;
            if current.model != session.model
                || current.agent != session.agent
                || current.project_id != session.project_id
                || current.location != session.location
                || current.permission_ceiling != session.permission_ceiling
            {
                return Err(Stop::Stale);
            }
            if bound
                .identity(Some(&session), &selected)
                .map_err(|_| Stop::Stale)?
                != account
            {
                return Err(Stop::Stale);
            }
            ticket.checkpoint()
        })
    }

    async fn execute(&mut self, row: &mut Summary) -> Result<(), Stop> {
        let selection = self.owner.model.as_ref().ok_or(Stop::ModelUnavailable)?;
        let resolved = futures_util::select_biased! {
            reason = self.controlled().fuse() => return Err(reason),
            resolved = self.runtime.models.resolve(&self.owner, selection).fuse() => resolved.map_err(|_| Stop::ModelUnavailable)?,
        };
        if &resolved.selection != selection
            || !matches!(
                resolved.model.route.transport,
                Transport::Http(_) | Transport::WebSocket(_)
            )
        {
            return Err(Stop::UnsupportedRoute);
        }
        let mut public_model = selection.clone();
        public_model.profile = None;
        row.model_key = digest(&format!(
            "refinement/v2:{}:{}:{}:{}",
            row.repository,
            resolved.model.route.id,
            resolved.account_identity.as_deref().unwrap_or_default(),
            stringify_json(&public_model.encode())
        ));
        row.tool_key = prompt_cache::tool_digest(&[]);
        self.prior = self.prior.take().filter(|prior| {
            row.held_out_fresh && prior.model_key == row.model_key && prior.tool_key == row.tool_key
        });
        let quota_known = route_quota(self.runtime.quota, selection)?;
        let baseline = self
            .batch(row, &resolved, &[Variant::new(Arm::Baseline, &[])])
            .await?[0]
            .clone();
        let mut depth = row.limits.steps.min(row.limits.max_depth);
        if row.limits.mode == Mode::Adaptive {
            if baseline.verified == Some(true)
                && self.prior.is_none()
                && self.task.primary.signals() <= row.limits.min_signals
            {
                return Err(Stop::InsufficientSignals);
            }
            if !quota_known
                || baseline.verified == Some(true)
                || row.limits.max_tokens < 2 * row.reserved_tokens.saturating_mul(5)
            {
                depth = 1;
            }
        }
        row.proposals = plan::proposals(row, self.prior.as_ref(), &baseline);
        let initial = self
            .prior
            .as_ref()
            .map(|_| plan::proposals(row, None, &baseline));
        let mut incumbent = baseline.clone();
        let mut parallel = Vec::new();
        let reverse = digest(&row.id).as_bytes()[0].is_multiple_of(2);
        for round in 1..=depth {
            let mut pending = row
                .proposals
                .iter()
                .enumerate()
                .filter(|(_, item)| item.depth == round)
                .map(|(index, item)| {
                    (
                        index,
                        Variant::new(
                            item.component,
                            &plan::with_delta(
                                &incumbent.guidance,
                                item.delta,
                                row.limits.max_items,
                            ),
                        ),
                    )
                })
                .collect::<Vec<_>>();
            if pending.is_empty()
                || row.attempts + pending.len() as u32 + 3 > row.limits.max_attempts
            {
                break;
            }
            if reverse {
                pending.reverse();
            }
            row.depth = round;
            let mut supported = Vec::new();
            for group in pending.chunks(row.limits.max_concurrency as usize) {
                let variants = group
                    .iter()
                    .map(|(_, variant)| variant.clone())
                    .collect::<Vec<_>>();
                let probes = self.batch(row, &resolved, &variants).await?;
                row.prior_changed_order |= initial.as_ref().is_some_and(|default| {
                    group
                        .iter()
                        .any(|(index, _)| row.proposals[*index].delta != default[*index].delta)
                });
                if row.prior_changed_order
                    || group.iter().any(|(index, _)| row.proposals[*index].prior)
                {
                    row.prior_revision = self.prior.as_ref().map(|prior| prior.revision.clone());
                }
                for ((index, _), probe) in group.iter().zip(probes) {
                    let accepted = plan::supported(
                        &self.runtime,
                        &probe,
                        &incumbent,
                        &self.ticket.cancellation,
                    )
                    .await;
                    row.proposals[*index].supported = Some(accepted);
                    if accepted {
                        supported.push(probe);
                    }
                }
            }
            if row.limits.mode == Mode::Parallel {
                parallel.extend(supported);
            } else if let Some(next) = supported.pop() {
                incumbent = next;
            }
            if row.limits.mode == Mode::Adaptive && incumbent.verified == Some(true) {
                break;
            }
        }
        if row.depth == 0 {
            return Err(Stop::AttemptLimit);
        }
        let mut composition = incumbent.guidance;
        parallel.sort_by_key(|probe| (probe.cost_microusd, probe.tokens));
        for probe in parallel {
            if composition.len() < row.limits.max_items as usize
                && !composition.iter().any(|delta| delta.arm() == probe.arm)
            {
                composition.extend(probe.guidance);
            }
        }
        composition.sort_unstable();
        let composed = self
            .batch(row, &resolved, &[Variant::new(Arm::Composed, &composition)])
            .await?[0]
            .clone();
        if plan::improves(&composed, &baseline) {
            row.guidance = composed.guidance.clone();
        }
        let mut holdout = [
            Variant::new(Arm::HeldOutBaseline, &[]),
            Variant::new(Arm::HeldOutComposed, &row.guidance),
        ];
        if reverse {
            holdout.reverse();
        }
        for variant in holdout {
            self.batch(row, &resolved, &[variant]).await?;
        }
        self.check(&resolved).await
    }
}

struct Observation {
    sent: u32,
    probe: Probe,
}

fn isolate(request: &mut llm::Request, namespace: &str) {
    prompt_cache::without_writes(request);
    for field in ["x-session-affinity", "X-Session-Id"] {
        request.http.headers.insert(field.into(), namespace.into());
    }
    runner::with_provider_field(
        &mut request.provider_options,
        "openai",
        "promptCacheKey",
        JsonValue::String(namespace.into()),
    );
    runner::with_provider_field(
        &mut request.provider_options,
        "openai",
        "store",
        JsonValue::Bool(false),
    );
}

fn cap(request: &mut llm::Request, resolved: &Resolved) -> Result<(u64, u64), Stop> {
    let info = &resolved.info;
    let route = &request.model.route;
    if !matches!(
        route.id.as_str(),
        "openai-responses"
            | "openai-responses-websocket"
            | "openai-chat"
            | "openai-codex-responses"
            | "openai-codex-websocket-responses"
            | "gemini"
            | "anthropic-messages"
            | "openai-compatible-chat"
            | "openai-compatible-responses"
    ) {
        return Err(Stop::UnsupportedRoute);
    }
    let output = info.limit.output.get().min(1024);
    if output <= 0 || info.limit.context.get() <= 0 {
        return Err(Stop::TokenLimit);
    }
    request.model.cap_output(output as f64);
    request.generation.max_tokens = request.model.unset_output_tokens();
    let estimate = compaction_gate::estimated_provider_input_tokens(request);
    request.fit_output(estimate).map_err(|_| Stop::TokenLimit)?;
    let prepared = request
        .model
        .route
        .prepare(request)
        .map_err(|_| Stop::UnsupportedRoute)?;
    let JsonValue::Object(fields) = &prepared.wire_body else {
        return Err(Stop::UnsupportedRoute);
    };
    if [
        "tools",
        "previous_response_id",
        "conversation",
        "cachedContent",
        "background",
    ]
    .iter()
    .any(|name| fields.get(&(*name).into()).is_some())
    {
        return Err(Stop::UnsupportedRoute);
    }
    let maximum = match prepared.protocol {
        "openai-responses" => fields.get(&"max_output_tokens".into()),
        "openai-chat" | "anthropic-messages" => fields.get(&"max_tokens".into()),
        "gemini" => match fields.get(&"generationConfig".into()) {
            Some(JsonValue::Object(config)) => config.get(&"maxOutputTokens".into()),
            _ => None,
        },
        _ => None,
    };
    if !matches!(maximum, Some(JsonValue::Number(limit)) if *limit > 0.0 && *limit <= output as f64)
    {
        return Err(Stop::UnsupportedRoute);
    }
    let input = prepared.encoded_body.len() as u64 + 128;
    let tokens = input + output as u64;
    if tokens > info.limit.context.get() as u64
        || info
            .limit
            .input
            .is_some_and(|limit| limit.get() > 0 && input > limit.get() as u64)
    {
        return Err(Stop::TokenLimit);
    }
    let mut ceiling = None::<f64>;
    for tier in &info.cost {
        let rate = (tier.input.get() * 2.0)
            .max(tier.cache.read.get())
            .max(tier.cache.write.get());
        let cost = input as f64 * rate + output as f64 * tier.output.get();
        ceiling = Some(ceiling.unwrap_or_default().max(cost));
    }
    let ceiling = ceiling
        .filter(|n| n.is_finite() && *n > 0.0)
        .ok_or(Stop::NoPrice)?;
    Ok((tokens, ceiling.ceil() as u64))
}

pub(super) fn token_count(receipt: &Request) -> Option<u64> {
    let tokens = receipt.tokens.domain().ok()?;
    [
        tokens.input,
        tokens.output,
        tokens.reasoning,
        tokens.cache.read,
        tokens.cache.write,
    ]
    .into_iter()
    .try_fold(0u64, |sum, amount| {
        let count = amount.get();
        if count < 0.0 || count.fract() != 0.0 {
            return None;
        }
        sum.checked_add(count as u64)
    })
}
