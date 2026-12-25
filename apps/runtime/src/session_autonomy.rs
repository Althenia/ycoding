use crate::{
    convert,
    dispatch::{Failure, Invocation},
    ids,
};
use std::sync::Arc;
use ycoding_core::{
    session::{
        autonomy::{self, Error, GoalChange},
        goal,
        helper_generation::trim,
        pending,
        prompt_cache::sha256,
    },
    tools::code_mode::Cancellation,
    ycoding_schema::{DomainDecode, ObjectEncoder, session_message, session_pending},
};
use ycoding_protocol::v5;

pub async fn get(
    invocation: Invocation,
    request: v5::SessionAutonomyGetRequest,
) -> Result<v5::SessionAutonomyGetResult, Failure> {
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    Ok(v5::SessionAutonomyGetResult {
        data: view(core, &id, false).await?,
    })
}

async fn apply_goal(
    core: &crate::Core,
    id: &ycoding_core::ycoding_schema::session::Id,
    goal: GoalChange,
    expected: Option<u64>,
) -> Result<Result<autonomy::State, Error>, Failure> {
    let Some(revision) = expected else {
        return Ok(core.autonomy.change(id, goal).await);
    };
    let applied = core
        .autonomy
        .change_if_current(id, revision as i64, goal)
        .await
        .map_err(failure)?;
    if !applied.applied && applied.revision != revision as i64 {
        return Err(Failure::GoalStaleCalculation(convert::readable(
            id.as_lossless(),
        )));
    }
    Ok(Ok(applied.state))
}

pub async fn set(
    invocation: Invocation,
    request: v5::SessionAutonomySetRequest,
) -> Result<v5::SessionAutonomySetResult, Failure> {
    use v5::{session_autonomy_set::Kind, session_autonomy_set_value1_goal::Kind as Goal};
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    match request.payload.kind {
        Some(Kind::Value1(change)) => {
            if change.generation.is_some() && !matches!(&change.goal.kind, Some(Goal::Value1(_))) {
                return Err(Failure::InvalidField {
                    message: "generation requires goal text".into(),
                    field: "generation",
                });
            }
            let goal = match change.goal.kind {
                Some(Goal::Clear(_)) => GoalChange::Stop,
                Some(Goal::Value2(true)) => {
                    if core
                        .autonomy
                        .get_async(&id)
                        .await
                        .map_err(failure)?
                        .goal
                        .is_none()
                    {
                        return Err(Failure::InvalidField {
                            message: "No retained goal to resume. Set a goal with /goal <text>."
                                .into(),
                            field: "goal",
                        });
                    }
                    GoalChange::Resume
                }
                Some(Goal::Value1(text)) => {
                    if change.expected_revision.is_some() {
                        return Err(Failure::InvalidField {
                            message: "expectedRevision applies to stop and resume".into(),
                            field: "expectedRevision",
                        });
                    }
                    let raw_text = trim(&convert::readable(&convert::domain(&text)?));
                    if raw_text.is_empty() {
                        return Err(Failure::InvalidField {
                            message: "goal must not be blank".into(),
                            field: "goal",
                        });
                    }
                    let max = change
                        .max_no_progress
                        .unwrap_or(autonomy::DEFAULT_MAX_NO_PROGRESS);
                    let generation = change.generation;
                    return submit(core, id, generation, raw_text, max).await;
                }
                Some(Goal::Value2(false)) | None => {
                    return Err(Failure::InvalidField {
                        message: "A goal change is a goal string, true, or null".into(),
                        field: "goal",
                    });
                }
            };
            apply_goal(core, &id, goal, change.expected_revision).await?
        }
        Some(Kind::Value2(change)) => {
            let change = decisions(Some(change.permissions), change.guardrails, change.answers)?;
            core.autonomy.set_decisions(&id, change).await
        }
        Some(Kind::Value3(change)) => {
            let state = core.autonomy.set_defer(&id, change.defer).await;
            if change.defer && state.is_ok() {
                crate::session_review::convert_family(core, &id).await?;
            }
            state
        }
        Some(Kind::Value7(change)) => {
            let change = decisions(change.permissions, Some(change.guardrails), change.answers)?;
            core.autonomy.set_decisions(&id, change).await
        }
        Some(Kind::Value8(change)) => {
            let change = decisions(change.permissions, change.guardrails, Some(change.answers))?;
            core.autonomy.set_decisions(&id, change).await
        }
        Some(Kind::Value10(change)) => {
            let marked = core
                .autonomy
                .complete_checked(
                    &id,
                    change.expected_revision.map(|revision| revision as i64),
                    core.execution.jobs().clone(),
                    core.execution.active(),
                )
                .await
                .map_err(failure)?;
            match marked {
                autonomy::Marked::Refused(message) => {
                    return Err(Failure::InvalidField {
                        message,
                        field: "completeGoal",
                    });
                }
                autonomy::Marked::Applied(applied) => {
                    if !applied.applied
                        && change
                            .expected_revision
                            .is_some_and(|revision| revision as i64 != applied.revision)
                    {
                        return Err(Failure::GoalStaleCalculation(convert::readable(
                            id.as_lossless(),
                        )));
                    }
                    Ok(applied.state)
                }
            }
        }
        Some(Kind::Value9(change)) => {
            let mode = convert::execution_mode(change.execution)?;
            core.autonomy.set_execution(&id, mode).await
        }
        None => return Err(Failure::Invalid("missing autonomy change".into())),
    }
    .map_err(failure)?;
    Ok(v5::SessionAutonomySetResult {
        data: view(core, &id, true).await?,
    })
}

async fn submit(
    core: &crate::Core,
    id: ycoding_core::ycoding_schema::session::Id,
    generation: Option<u64>,
    text: String,
    max: u64,
) -> Result<v5::SessionAutonomySetResult, Failure> {
    // Resolve access and the serving location before granting a receipt.
    let (_, services) = core.locations.session_async(&id).await?;
    let worker = core.clone();
    let stopped = core.goal_workers.stopped.clone();
    let (reply, receipt) = futures_channel::oneshot::channel();
    let session_key = convert::readable(id.as_lossless());
    core.goal_workers
        .spawn_session(&session_key, async move {
            let result = accept(
                &worker,
                &id,
                generation,
                text,
                max,
                services.guardrails.enabled(),
            )
            .await;
            match result {
                Ok((accepted, work)) => {
                    let _ = reply.send(Ok(accepted));
                    if let Some(request) = work {
                        ycoding_core::exec::with_write_priority(
                            ycoding_core::exec::WritePriority::Ordinary,
                            run_goal(&worker, &id, request, stopped),
                        )
                        .await;
                    }
                }
                Err(error) => {
                    let _ = reply.send(Err(error));
                }
            }
        })
        .await?;
    receipt
        .await
        .map_err(|_| Failure::Unavailable("Goal acceptance interrupted".into()))?
}

async fn accept(
    core: &crate::Core,
    id: &ycoding_core::ycoding_schema::session::Id,
    generation: Option<u64>,
    text: String,
    max: u64,
    guardrails: bool,
) -> Result<(v5::SessionAutonomySetResult, Option<autonomy::GoalRequest>), Failure> {
    let (applied, resolved) = loop {
        let (_, revision, resolved) = core.autonomy.view_async(id).await.map_err(failure)?;
        let applied = core
            .autonomy
            .accept_goal(id, revision, generation, text.clone(), max)
            .await
            .map_err(failure)?;
        if applied.applied || applied.revision == revision {
            break (applied, resolved);
        }
        // An interleaved write changed the policy behind this receipt.
    };
    let request = applied
        .state
        .goal_request
        .as_ref()
        .filter(|r| {
            generation.is_none_or(|n| n == r.generation)
                && r.text.as_str() == Some(text.as_str())
                && r.max_no_progress == max
        })
        .ok_or_else(|| Failure::GoalStaleCalculation(convert::readable(id.as_lossless())))?;
    let mut data = convert::autonomy_view(
        &applied.state,
        convert::autonomy_effective(&resolved, guardrails),
    );
    data.revision = Some(applied.revision as u64);
    Ok((
        v5::SessionAutonomySetResult { data },
        applied.applied.then(|| request.clone()),
    ))
}

async fn view(
    core: &crate::Core,
    id: &ycoding_core::ycoding_schema::session::Id,
    mutation: bool,
) -> Result<v5::SessionAutonomyView, Failure> {
    let autonomy = core.autonomy.clone();
    let lookup = id.clone();
    let work = move || autonomy.view(&lookup);
    let view = if mutation {
        ycoding_core::exec::spawn_blocking(work)
    } else {
        ycoding_core::exec::spawn_read_blocking(work)
    };
    let (state, revision, resolved) = view
        .await
        .map_err(|_| Failure::Unavailable("Session autonomy read worker failed".into()))?
        .map_err(failure)?;
    let info = crate::dispatch::session_info_for_control(core, id, mutation)
        .await
        .map_err(|error| crate::handlers::store_failure(error, id))?
        .ok_or_else(|| Failure::SessionNotFound(convert::readable(id.as_lossless())))?;
    let locations = core.locations.clone();
    let configuration = core.configuration.clone();
    let guardrails_work = move || {
        if let Some(services) = locations.cached_session_services(&info)? {
            return Ok(services.guardrails.enabled());
        }
        let Some(configuration) = configuration else {
            return Ok(true);
        };
        let unavailable =
            || Failure::Unavailable("Session guardrail configuration unavailable".into());
        let location = &info.location;
        let info = locations.info(
            location.directory.as_lossless(),
            location.workspace_id.as_ref().map(|id| id.as_lossless()),
        )?;
        let configuration = configuration(&info).map_err(|_| unavailable())?;
        Ok(!matches!(
            configuration.latest("guardrails"),
            Some(ycoding_core::ycoding_schema::JsonValue::Object(settings))
                if settings.get(&"enabled".into())
                    == Some(&ycoding_core::ycoding_schema::JsonValue::Bool(false))
        ))
    };
    let guardrails_enabled = if mutation {
        ycoding_core::exec::spawn_blocking(guardrails_work).await
    } else {
        ycoding_core::exec::spawn_read_blocking(guardrails_work).await
    }
    .map_err(|_| Failure::Unavailable("Session guardrail configuration unavailable".into()))??;
    let mut view = convert::autonomy_view(
        &state,
        convert::autonomy_effective(&resolved, guardrails_enabled),
    );
    view.revision = Some(revision as u64);
    Ok(view)
}

fn decisions(
    permissions: Option<i32>,
    guardrails: Option<i32>,
    answers: Option<i32>,
) -> Result<autonomy::DecisionChange, Failure> {
    let mode = |value: Option<i32>| value.map(convert::decision_mode).transpose();
    autonomy::DecisionChange::new(mode(permissions)?, mode(guardrails)?, mode(answers)?)
        .ok_or_else(|| Failure::Invalid("autonomy change selects no category".into()))
}

fn failure(error: Error) -> Failure {
    match error {
        Error::NotFound(id) => Failure::SessionNotFound(convert::readable(id.as_lossless())),
        Error::Store(ycoding_core::ycoding_store::Error::QueueFull) => {
            Failure::Unavailable("Session store write queue is full".into())
        }
        Error::Store(ycoding_core::ycoding_store::Error::SnapshotLimit) => {
            Failure::Unavailable("Session store read snapshot limit reached".into())
        }
        Error::Store(ycoding_core::ycoding_store::Error::StorageBudgetExceeded) => {
            Failure::Unavailable("Session store storage budget exceeded".into())
        }
        Error::Store(_) => Failure::Unavailable("Session store unavailable".into()),
    }
}

/// Goal calculations belong to the runtime after acceptance, including when the
/// command connection closes. Shutdown cancels and joins them before the store.
#[derive(Default)]
pub(crate) struct Workers {
    tasks: std::sync::Mutex<ycoding_core::exec::JoinSet<()>>,
    stopped: Cancellation,
}

impl Workers {
    async fn spawn_session(
        &self,
        session: &str,
        work: impl std::future::Future<Output = ()> + Send + 'static,
    ) -> Result<(), Failure> {
        if self.stopped.is_cancelled() {
            return Err(Failure::Unavailable("Goal service is shutting down".into()));
        }
        let mut handle = crate::dispatch::spawn_session_write(session, work).await;
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        if self.stopped.is_cancelled() {
            handle.abort();
            return Err(Failure::Unavailable("Goal service is shutting down".into()));
        }
        while tasks.try_join_next().is_some() {}
        tasks.push(handle);
        Ok(())
    }

    pub(crate) async fn shutdown(&self) {
        let mut tasks = {
            let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            self.stopped.cancel();
            std::mem::take(&mut *tasks)
        };
        while tasks.join_next().await.is_some() {}
    }
}

pub(crate) fn goals(
    sessions: ycoding_core::session::store::Service,
    locations: crate::Locations,
) -> goal::Service {
    goal::Service::for_session(sessions, move |session| {
        let (current, services) = locations.session(&session.id).ok()?;
        if current.location != session.location || current.scope != session.scope {
            return None;
        }
        let runner = match &services.standalone {
            Some(standalone) => &standalone.runner,
            None => &services.production.as_ref()?.runner,
        };
        Some((
            goal::Environment {
                location: runner.location().clone(),
                agents: services.agents.clone(),
                generate: Arc::new(runner.clone()),
                decisions: runner.decisions().cloned(),
            },
            services,
        ))
    })
}

async fn run_goal(
    core: &crate::Core,
    id: &ycoding_core::ycoding_schema::session::Id,
    request: autonomy::GoalRequest,
    stopped: Cancellation,
) {
    use autonomy::{RequestFailure, RequestStatus};
    let mut changes = core.autonomy.changes();
    let generation = request.generation;
    let cancellation = Cancellation::default();
    let outcome = async {
        let progress = core
            .autonomy
            .goal_progress(id, generation, RequestStatus::Generating)
            .await
            .map_err(|_| RequestFailure::Interrupted)?;
        if !progress.applied {
            return Ok(());
        }
        let (session, _lease) = core
            .locations
            .session_async(id)
            .await
            .map_err(|_| RequestFailure::ModelUnavailable)?;
        let goals = goals(core.sessions.clone(), core.locations.clone());
        let text = convert::readable(&request.text);
        let synthesized = goals
            .synthesize(&session, &text, &cancellation)
            .await
            .map_err(request_failure)?;
        let candidate =
            autonomy::Goal::new(&synthesized, Some(&text), Some(request.max_no_progress));
        let steer = goals
            .start(&session, &candidate, &cancellation)
            .await
            .map_err(request_failure)?;
        let input =
            steer_input(id, generation, &steer).map_err(|_| RequestFailure::CalculationFailed)?;
        let result = core
            .autonomy
            .activate_request(id, generation, candidate, input)
            .await
            .map_err(|_| RequestFailure::CalculationFailed)?;
        if result.applied
            && core
                .sessions
                .get_async(id)
                .await
                .ok()
                .flatten()
                .is_some_and(|s| s.revert.is_none())
            && let Err(error) = core.execution.wake(id)
        {
            tracing::warn!(?error, "Unable to wake Session after goal steer admission");
        }
        Ok::<(), RequestFailure>(())
    };
    let superseded = async {
        while let Some(changed) = changes.next().await {
            if changed == *id
                && !core
                    .autonomy
                    .snapshot(id)
                    .ok()
                    .and_then(|snapshot| snapshot.state.goal_request)
                    .is_some_and(|current| {
                        current.generation == generation
                            && !matches!(current.status, RequestStatus::Failed(_))
                    })
            {
                break;
            }
        }
    };
    let result = {
        use futures_util::FutureExt as _;
        let mut outcome = std::pin::pin!(outcome.fuse());
        let mut stop = std::pin::pin!(stopped.cancelled().fuse());
        let mut superseded = std::pin::pin!(superseded.fuse());
        futures_util::select! {
            result = outcome => result,
            _ = stop => Err(RequestFailure::Interrupted),
            _ = superseded => Err(RequestFailure::Superseded),
        }
    };
    cancellation.cancel();
    if let Err(code) = result
        && let Err(error) = core
            .autonomy
            .goal_progress(id, generation, RequestStatus::Failed(code))
            .await
    {
        tracing::warn!(?error, "Unable to persist goal generation failure");
    }
}

fn request_failure(error: goal::Error) -> autonomy::RequestFailure {
    match error {
        goal::Error::ModelUnavailable => autonomy::RequestFailure::ModelUnavailable,
        goal::Error::CalculationFailed => autonomy::RequestFailure::CalculationFailed,
        goal::Error::Interrupted => autonomy::RequestFailure::Interrupted,
    }
}

fn steer_input(
    id: &ycoding_core::ycoding_schema::session::Id,
    generation: u64,
    steer: &autonomy::SteerDecision,
) -> Result<pending::Request, Failure> {
    let event_id =
        ids::event_id().map_err(|_| Failure::Unavailable("event ID generation failed".into()))?;
    let input_id = session_message::Id::new(format!(
        "msg_goal_{}",
        &sha256(&format!(
            "{}:{generation}",
            convert::readable(id.as_lossless())
        ))[..24]
    ))
    .map_err(|_| Failure::Unavailable("goal input ID generation failed".into()))?;
    let input = session_pending::Message::decode(
        &ObjectEncoder::new()
            .field("type", "synthetic")
            .field(
                "data",
                &ObjectEncoder::new()
                    .field("text", steer.text.as_str())
                    .field("description", steer.kind.label())
                    .field(
                        "metadata",
                        &ObjectEncoder::new()
                            .field(
                                "autonomy",
                                &ObjectEncoder::new()
                                    .field("goal", &true)
                                    .field("iteration", &0.0)
                                    .field("intervention", steer.kind.as_str())
                                    .optional(
                                        "focus",
                                        &steer.focus.as_deref().map(
                                            ycoding_core::ycoding_schema::LosslessString::from,
                                        ),
                                    )
                                    .finish(),
                            )
                            .finish(),
                    )
                    .finish(),
            )
            .field("delivery", "steer")
            .finish(),
    )
    .map_err(|_| Failure::Unavailable("goal steer is not representable".into()))?;
    Ok(pending::Request {
        id: input_id,
        session_id: id.clone(),
        input,
        event_id,
        created: ids::now_millis(),
    })
}
