pub mod interrupted;
#[cfg(test)]
mod plugin_admission_tests;

use super::{
    autonomy,
    completion::Completion,
    index::Live,
    orchestration,
    pending::Request,
    review_fold,
    run_coordinator::{
        Coordinator, Drain, DrainRequest, Error, InterruptReason, Outcome, RunFuture,
        TransitionGuard,
    },
    store::Service,
};
use crate::{event_feed, job, platform::shell::ledger, tools::builtin::shell::JobShells};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    ops::Bound,
    pin::Pin,
    sync::{Arc, Mutex, OnceLock},
};
use ycoding_schema::{
    LosslessString, ObjectEncoder, location, session, session_error, session_message,
    session_pending, session_review::Kind, session_status_event,
};
use ycoding_store::{
    IndexOrder, IndexQuery,
    session::{AdmissionReceipt, NewEvent, PendingTable, TaskTable},
};

pub type PrepareInputFuture<'a> =
    Pin<Box<dyn Future<Output = Result<session_pending::Message, Error>> + Send + 'a>>;

pub trait Runner: Send + Sync + 'static {
    fn prepare_input(&self, input: session_pending::Message) -> PrepareInputFuture<'_> {
        Box::pin(async move { Ok(input) })
    }
    fn drain(&self, request: DrainRequest) -> RunFuture;
    fn settled(&self, _id: session::Id, _outcome: Outcome) -> RunFuture {
        Box::pin(async { Ok(()) })
    }
}

pub trait Locations: Send + Sync + 'static {
    fn get(&self, session: &session::Info) -> Result<Arc<dyn Runner>, Error>;
}

#[derive(Clone, Debug, PartialEq)]
pub enum Terminal {
    Succeeded,
    Interrupted(InterruptReason),
    Failed(session_error::Error),
}

pub fn terminal(outcome: &Outcome) -> Terminal {
    match outcome {
        Ok(()) => Terminal::Succeeded,
        Err(Error::Interrupted(reason)) => Terminal::Interrupted(*reason),
        Err(Error::Runner(error)) => Terminal::Failed(error.clone()),
        Err(error) => Terminal::Failed(session_error::Error {
            r#type: "unknown".into(),
            message: error.to_string().into(),
        }),
    }
}

static EXECUTION: OnceLock<Execution> = OnceLock::new();

pub struct Execution {
    store: Service,
    locations: Arc<dyn Locations>,
    jobs: job::Jobs,
    coordinator: Coordinator,
    status: Arc<OnceLock<event_feed::Feed>>,
    successors: Arc<Mutex<SuccessorDrain>>,
    orchestration: orchestration::Service,
}

impl Execution {
    pub fn install(
        store: Service,
        locations: Arc<dyn Locations>,
        jobs: job::Jobs,
        steer: Option<Arc<dyn autonomy::Steer>>,
    ) -> Result<&'static Self, Error> {
        let status = Arc::new(OnceLock::new());
        let successors = Arc::new(Mutex::new(SuccessorDrain::default()));
        let notices = orchestration::Service::new(store.clone(), Arc::new(ProcessExecution));
        let coordinator = Coordinator::new(Arc::new(RuntimeDrain {
            store: store.clone(),
            locations: locations.clone(),
            jobs: jobs.clone(),
            steer,
            orchestration: notices.clone(),
            active: Arc::new(Mutex::new(std::collections::BTreeMap::new())),
            status: status.clone(),
            successors: successors.clone(),
        }));
        EXECUTION
            .set(Self {
                orchestration: notices,
                store,
                locations,
                jobs,
                coordinator,
                status,
                successors,
            })
            .map_err(|_| Error::AlreadyInstalled)?;
        let installed = EXECUTION.get().expect("installed process-global execution");
        installed
            .coordinator
            .bind_live(installed.store.live_source(Live::Running));
        installed.jobs.bind_live(
            installed.store.live_source(Live::Running),
            installed.store.live_source(Live::Owed),
        );
        Ok(installed)
    }

    pub fn global() -> Option<&'static Self> {
        EXECUTION.get()
    }

    pub(super) fn for_store(store: &Service) -> Option<&'static Self> {
        Self::global().filter(|execution| {
            std::ptr::eq(execution.store.client.metadata(), store.client.metadata())
        })
    }

    pub fn bind_status(&self, feed: event_feed::Feed) -> Result<(), String> {
        self.status
            .set(feed)
            .map_err(|_| "Session status feed is already bound".to_owned())
    }

    pub fn jobs(&self) -> &job::Jobs {
        &self.jobs
    }

    pub fn coordinator(&self) -> &Coordinator {
        &self.coordinator
    }

    pub fn job_shells(&'static self) -> JobShells {
        JobShells::new(self.jobs.clone(), self.notice_delivery(None))
            .with_quiet_delivery(self.notice_delivery(Some(false)))
    }
    fn notice_delivery(
        &'static self,
        resume: Option<bool>,
    ) -> crate::tools::builtin::shell::Deliver {
        Arc::new(move |session_id, input| {
            Box::pin(async move {
                let event_id = super::projector::random_event_id().map_err(io_error)?;
                let message_id = shell_completion_id(&session_id, &input)
                    .unwrap_or_else(|| session_message::Id::from_event(&event_id));
                let request = Request {
                    id: message_id.clone(),
                    session_id: session_id.clone(),
                    input,
                    event_id,
                    created: chrono::Utc::now().timestamp_millis(),
                };
                self.orchestration
                    .deliver_notice_with(
                        &session_id,
                        &message_id,
                        async move {
                            self.prompt_with_origin(request, Some(false), autonomy::Origin::Runtime)
                                .await
                                .map(|_| ())
                                .map_err(notice_error)
                        },
                        resume != Some(false),
                    )
                    .await
            })
        })
    }
    pub fn is_active(&self, id: &session::Id) -> bool {
        self.coordinator.is_active(id)
            && !self
                .store
                .index_snapshot()
                .is_ok_and(|index| index.get(id.as_lossless()).is_none())
    }

    pub fn active(&self) -> Vec<session::Id> {
        let mut active = self.coordinator.active();
        if !active.is_empty()
            && let Ok(index) = self.store.index_snapshot()
        {
            active.retain(|id| index.get(id.as_lossless()).is_some());
        }
        active
    }

    pub fn wake(&self, id: &session::Id) -> Outcome {
        self.require(id)?;
        match recovery_gate(&self.store, id) {
            Err(Error::Runner(error))
                if matches!(
                    error.r#type.as_str(),
                    Some("recovery_required" | "task_paused")
                ) =>
            {
                return Ok(());
            }
            result => result?,
        }
        self.successors
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .woken
            .insert(id.clone());
        self.coordinator.wake(id)
    }
    async fn wake_unconsumed(&self, id: &session::Id) -> Outcome {
        self.require(id)?;
        match recovery_gate(&self.store, id) {
            Err(Error::Runner(error))
                if matches!(
                    error.r#type.as_str(),
                    Some("recovery_required" | "task_paused")
                ) =>
            {
                return Ok(());
            }
            result => result?,
        }
        self.successors
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .woken
            .insert(id.clone());
        self.coordinator.request_resume(id).await
    }
    pub async fn resume(&self, id: &session::Id) -> Outcome {
        self.require(id)?;
        recovery_gate(&self.store, id)?;
        self.coordinator.run(id).await
    }
    pub async fn request_resume(&self, id: &session::Id) -> Outcome {
        self.require(id)?;
        recovery_gate(&self.store, id)?;
        self.coordinator.request_resume(id).await
    }
    pub async fn interrupt(&self, id: &session::Id) -> Outcome {
        self.require(id)?;
        self.successors
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .request_stop(id);
        self.coordinator.interrupt(id, InterruptReason::User).await
    }
    pub fn revoke_removed(&self, id: &session::Id) {
        let mut successors = self
            .successors
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        successors.woken.remove(id);
        successors.clear(id);
        drop(successors);
        self.coordinator.revoke_removed(id);
    }

    pub fn request_interrupt(&self, id: &session::Id) -> Outcome {
        self.require(id)?;
        self.successors
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .request_stop(id);
        self.coordinator
            .request_interrupt(id, InterruptReason::User)
    }

    pub fn signal_execution(&self, id: &session::Id, generation: u64) -> Outcome {
        if self
            .store
            .get(id)?
            .is_none_or(|info| info.parent_id.is_some())
        {
            return Err(Error::TurnConflict(
                "The selected execution is not an active root",
            ));
        }
        self.coordinator.signal_execution(id, generation, || {
            self.successors
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .request_stop(id);
        })
    }

    pub async fn await_idle(&self, id: &session::Id) {
        self.coordinator.await_idle(id).await
    }
    pub async fn shutdown(&self) -> Outcome {
        self.store.client.stop_waiting_for_space();
        self.coordinator.shutdown().await
    }

    pub async fn with_transition<T>(
        &self,
        id: &session::Id,
        effect: impl Future<Output = T>,
    ) -> Result<T, Error> {
        self.require(id)?;
        self.coordinator.with_transition(id, effect).await
    }

    pub async fn transition(&self, id: &session::Id) -> Result<TransitionGuard, Error> {
        self.require(id)?;
        self.coordinator.transition(id).await
    }

    pub async fn prompt(
        &self,
        request: Request,
        resume: Option<bool>,
    ) -> Result<AdmissionReceipt, Error> {
        self.prompt_with_origin(request, resume, autonomy::Origin::User)
            .await
    }

    pub async fn prompt_meeting(
        &self,
        request: Request,
        location: location::Ref,
    ) -> Result<AdmissionReceipt, Error> {
        self.prompt_checked(
            request,
            None,
            autonomy::Origin::User,
            Some(super::pending::CheckedAdmission::Meeting(location)),
            None,
            None,
        )
        .await
    }

    pub async fn admit_app_turn(
        &self,
        request: Request,
        directory: LosslessString,
        expected: Option<session_message::Id>,
    ) -> Outcome {
        let id = request.session_id.clone();
        let start = expected.is_none();
        let turn = expected.unwrap_or_else(|| request.id.clone());
        let admission = async {
            self.app_turn_workspace(&id, &directory)?;
            recovery_gate(&self.store, &id)?;
            self.prompt_checked(
                request,
                Some(false),
                autonomy::Origin::User,
                Some(super::pending::CheckedAdmission::AppTurn {
                    turn: turn.clone(),
                    directory: directory.clone(),
                    start,
                }),
                None,
                None,
            )
            .await
            .map(|_| ())
        };
        if start {
            self.coordinator
                .start_turn(
                    &id,
                    &turn,
                    || self.app_turn_workspace(&id, &directory),
                    admission,
                )
                .await
        } else {
            self.coordinator.steer_turn(&id, &turn, admission).await
        }
    }

    pub(super) fn interrupt_voice_turn(
        &self,
        transition: &TransitionGuard,
        admission: &super::run_coordinator::VoiceAdmission,
        target: &super::voice::Receipt,
    ) -> Result<RunFuture, Error> {
        self.coordinator
            .interrupt_voice_turn(transition, admission, target, |id| {
                self.successors
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .request_stop(id);
            })
    }

    pub async fn interrupt_app_turn(
        &self,
        id: &session::Id,
        directory: &LosslessString,
        turn: &session_message::Id,
    ) -> Outcome {
        self.coordinator
            .interrupt_turn(
                id,
                turn,
                || self.app_turn_workspace(id, directory),
                || {
                    self.successors
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .request_stop(id);
                },
            )
            .await
    }

    fn app_turn_workspace(&self, id: &session::Id, directory: &LosslessString) -> Outcome {
        self.require(id)?;
        let info = self
            .store
            .get(id)?
            .ok_or_else(|| Error::TurnConflict("Thread no longer exists"))?;
        if info.location.directory.as_lossless() != directory
            || info.location.workspace_id.is_some()
            || info.parent_id.is_some()
            || info.scope != session::Scope::Bound
            || info.time.archived.is_some()
            || info.revert.is_some()
        {
            return Err(Error::TurnConflict(
                "Turn control requires an unarchived root Session in the attached workspace without a staged revert",
            ));
        }
        Ok(())
    }

    pub async fn prompt_with_origin(
        &self,
        request: Request,
        resume: Option<bool>,
        origin: autonomy::Origin,
    ) -> Result<AdmissionReceipt, Error> {
        self.prompt_checked(request, resume, origin, None, None, None)
            .await
    }

    pub(crate) async fn prompt_command(
        &self,
        request: Request,
        resume: Option<bool>,
        origin: autonomy::Origin,
        cue: Option<super::runner::CommandCue>,
        paths: Vec<super::attachment_admission::VerifiedPath>,
    ) -> Result<AdmissionReceipt, Error> {
        self.prompt_checked(
            request,
            resume,
            origin,
            None,
            None,
            (cue.is_some() || !paths.is_empty()).then_some(super::runner::InputCue {
                command: cue,
                paths,
            }),
        )
        .await
    }

    pub async fn prompt_with_paths(
        &self,
        request: Request,
        resume: Option<bool>,
        paths: Vec<super::attachment_admission::VerifiedPath>,
    ) -> Result<AdmissionReceipt, Error> {
        self.prompt_checked(
            request,
            resume,
            autonomy::Origin::User,
            None,
            None,
            (!paths.is_empty()).then_some(super::runner::InputCue {
                command: None,
                paths,
            }),
        )
        .await
    }

    pub(crate) async fn prompt_plugin(
        &self,
        request: Request,
        resume: Option<bool>,
        runner: &super::runner::Local,
    ) -> Result<AdmissionReceipt, Error> {
        self.prompt_checked(
            request,
            resume,
            autonomy::Origin::Plugin,
            None,
            Some((runner.location(), runner)),
            None,
        )
        .await
    }

    pub async fn prompt_native(
        &self,
        request: Request,
        resume: Option<bool>,
        admission: crate::dots::Admission,
        paths: Vec<super::attachment_admission::VerifiedPath>,
    ) -> Result<AdmissionReceipt, Error> {
        admission
            .validate(&self.store, Some(&request.session_id))
            .await?;
        self.prompt_checked(
            request,
            resume,
            autonomy::Origin::User,
            Some(super::pending::CheckedAdmission::Native(Box::new(
                admission,
            ))),
            None,
            (!paths.is_empty()).then_some(super::runner::InputCue {
                command: None,
                paths,
            }),
        )
        .await
    }

    pub async fn prompt_coordination(
        &self,
        request: Request,
        resume: Option<bool>,
        admission: crate::coordination::Admission,
    ) -> Result<AdmissionReceipt, Error> {
        let claim = admission.clone();
        let target = request.clone();
        self.store
            .client
            .submit(move |tx| super::pending::validate_coordination_in(tx, &target, &claim))?
            .await?;
        self.prompt_checked(
            request,
            resume,
            autonomy::Origin::Runtime,
            Some(super::pending::CheckedAdmission::Coordination(Box::new(
                admission,
            ))),
            None,
            None,
        )
        .await
    }

    async fn prompt_checked(
        &self,
        mut request: Request,
        resume: Option<bool>,
        origin: autonomy::Origin,
        admission: Option<super::pending::CheckedAdmission>,
        scoped_runner: Option<(&location::Ref, &dyn Runner)>,
        command_cue: Option<super::runner::InputCue>,
    ) -> Result<AdmissionReceipt, Error> {
        let kind = match &request.input {
            session_pending::Message::User(_) => "user",
            session_pending::Message::Synthetic(_) => "synthetic",
        };
        let prior = self.store.pending(&request.id)?.is_some()
            || self.store.message(&request.id)?.is_some();
        if !prior
            && !matches!(
                &admission,
                Some(super::pending::CheckedAdmission::AppTurn { .. })
            )
            && let Some(receipt) = self
                .store
                .admission(&request.session_id, &request.id, kind)?
        {
            if let Some(super::pending::CheckedAdmission::Native(native)) = &admission {
                native
                    .validate(&self.store, Some(&request.session_id))
                    .await?;
            }
            return Ok(receipt);
        }
        if !prior && let session_pending::Message::User(user) = &mut request.input {
            // Only orchestration's internal snapshot composer can establish this
            // provenance. Strip caller claims before skill preparation; admission
            // reconciliation still returns the original durable record on retries.
            let mut admitted = ycoding_schema::JsonObject::new();
            for (key, value) in user
                .data
                .metadata
                .as_ref()
                .into_iter()
                .flat_map(|metadata| metadata.iter())
            {
                if !matches!(
                    key.as_str(),
                    Some(
                        "sharedContext"
                            | "nativeSource"
                            | "inputOrigin"
                            | "coordination"
                            | "remoteMcp"
                            | "appServerTurnID"
                    )
                ) {
                    admitted.insert(key.clone(), value.clone());
                }
            }
            use ycoding_schema::DomainEncode;
            admitted.insert(
                "inputOrigin".into(),
                match origin {
                    autonomy::Origin::User => "direct",
                    autonomy::Origin::Subagent => "subagent",
                    autonomy::Origin::Plugin => "plugin",
                    autonomy::Origin::Review => "review",
                    autonomy::Origin::Runtime => "runtime",
                }
                .encode(),
            );
            if let Some(super::pending::CheckedAdmission::Native(native)) = &admission
                && let Some(source) = native.source()
            {
                admitted.insert("nativeSource".into(), source.encode());
            }
            if let Some(super::pending::CheckedAdmission::AppTurn { turn, .. }) = &admission {
                admitted.insert("appServerTurnID".into(), turn.encode());
            }
            user.data.metadata = Some(admitted);
        }
        if !prior
            && matches!(
                &request.input,
                session_pending::Message::User(user)
                    if user.data.text.code_units().any(|unit| unit == u16::from(b'$'))
            )
            && let Some(session) = self.store.get(&request.session_id)?
        {
            request.input =
                match scoped_runner.filter(|(location, _)| *location == &session.location) {
                    Some((_, runner)) => runner.prepare_input(request.input).await?,
                    None => {
                        self.locations
                            .get(&session)?
                            .prepare_input(request.input)
                            .await?
                    }
                };
        }
        let id = request.session_id.clone();
        let input_id = request.id.clone();
        let allow_receipt_fallback = !matches!(
            &admission,
            Some(super::pending::CheckedAdmission::AppTurn { .. })
        );
        let native_check = match &admission {
            Some(super::pending::CheckedAdmission::Native(native)) => Some(native.clone()),
            _ => None,
        };
        let admitted = match autonomy::Service::new(self.store.client.clone())
            .admit_checked(&self.store, request, None, origin, admission, command_cue)
            .await
        {
            Ok(admitted) => admitted,
            Err(autonomy::Error::Store(ycoding_store::Error::Domain {
                kind: "history_pruned",
                ..
            })) if allow_receipt_fallback => {
                if let Some(native) = &native_check {
                    native.validate(&self.store, Some(&id)).await?;
                }
                if let Some(receipt) = self.store.admission(&id, &input_id, kind)? {
                    return Ok(receipt);
                }
                return Err(Error::from(ycoding_store::Error::Rejected(
                    "admission receipt missing",
                )));
            }
            Err(autonomy::Error::Store(error)) => return Err(Error::from(error)),
            Err(autonomy::Error::NotFound(_)) => {
                return Err(Error::from(ycoding_store::Error::Domain {
                    kind: "not_found",
                    message: "Session not found",
                }));
            }
        };
        if resume != Some(false) && admitted.wake {
            let wake = if admitted.fresh || self.store.pending(&input_id)?.is_some() {
                self.wake(&id)
            } else if matches!(
                self.store.message(&input_id)?,
                Some((_, session_message::Info::User(user))) if user.time.consumed.is_none()
            ) {
                self.wake_unconsumed(&id).await
            } else {
                Ok(())
            };
            if let Err(error) = wake {
                let reason = match error {
                    Error::Closed => "coordinator_closed",
                    Error::Store(_) => "store_unavailable",
                    _ => "execution_unavailable",
                };
                tracing::warn!(parent: None, reason, "Failed to wake Session after prompt admission");
                return Err(error);
            }
        }
        self.store
            .admission(&id, &input_id, kind)?
            .ok_or_else(|| Error::from(ycoding_store::Error::Rejected("admission receipt missing")))
    }

    pub async fn suspend_active(&self, now: i64) -> Outcome {
        self.store
            .suspend(&self.active(), now)
            .await
            .map_err(Error::from)
    }

    fn require(&self, id: &session::Id) -> Outcome {
        self.store.get(id)?.ok_or_else(|| {
            Error::Runner(session_error::Error {
                r#type: "not_found".into(),
                message: "Session not found".into(),
            })
        })?;
        Ok(())
    }
}

const FAILED_SUCCESSOR_LIMIT: u8 = 3;

#[derive(Default)]
struct SuccessorDrain {
    failed: BTreeMap<session::Id, (u8, BTreeSet<LosslessString>)>,
    stop_requested: BTreeSet<session::Id>,
    snapshots: BTreeMap<session::Id, BTreeSet<LosslessString>>,
    woken: BTreeSet<session::Id>,
}

impl SuccessorDrain {
    fn begin(&mut self, id: &session::Id, ids: BTreeSet<LosslessString>) {
        self.woken.remove(id);
        self.stop_requested.remove(id);
        self.snapshots.insert(id.clone(), ids);
    }

    fn request_stop(&mut self, id: &session::Id) {
        self.stop_requested.insert(id.clone());
    }

    fn clear(&mut self, id: &session::Id) {
        self.failed.remove(id);
        self.snapshots.remove(id);
        self.stop_requested.remove(id);
    }

    fn retry(
        &mut self,
        id: &session::Id,
        has_task: bool,
        current: &BTreeSet<LosslessString>,
    ) -> bool {
        let snapshot = self.snapshots.remove(id);
        if self.stop_requested.contains(id) {
            return false;
        }
        let Some(snapshot) = snapshot.filter(|snapshot| !snapshot.is_empty()) else {
            return false;
        };
        if has_task {
            return false;
        }
        if current.is_empty() {
            self.failed.remove(id);
            return false;
        }
        if snapshot.iter().any(|pending| !current.contains(pending)) {
            return false;
        }
        let count = match self.failed.get(id) {
            Some((count, ids)) if ids == current => *count + 1,
            _ => 1,
        };
        self.failed.insert(id.clone(), (count, current.clone()));
        count <= FAILED_SUCCESSOR_LIMIT
    }
}

fn pending_input_ids(
    store: &Service,
    id: &session::Id,
) -> Result<BTreeSet<LosslessString>, ycoding_store::Error> {
    let snapshot = store.client.snapshot()?;
    let prefix = super::key(id.as_lossless());
    let mut after = None;
    let mut ids = BTreeSet::new();
    loop {
        let rows = snapshot.index_range::<PendingTable>(
            "session_pending_session_admitted_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        if rows.is_empty() {
            return Ok(ids);
        }
        after = rows.last().map(|row| row.cursor.clone());
        ids.extend(
            rows.into_iter()
                .filter(|row| row.record.type_.as_str() != Some("compaction"))
                .map(|row| row.record.id),
        );
    }
}

fn retry_failed_pending(
    store: &Service,
    successors: &Mutex<SuccessorDrain>,
    id: &session::Id,
) -> Result<bool, ycoding_store::Error> {
    let has_task = store
        .client
        .snapshot()?
        .get::<TaskTable>(&super::key(id.as_lossless()))?
        .is_some();
    let current = pending_input_ids(store, id)?;
    Ok(successors
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .retry(id, has_task, &current))
}

type OpenDrains = BTreeMap<session::Id, Option<Arc<dyn Runner>>>;

struct RuntimeDrain {
    store: Service,
    locations: Arc<dyn Locations>,
    jobs: job::Jobs,
    steer: Option<Arc<dyn autonomy::Steer>>,
    orchestration: orchestration::Service,
    active: Arc<Mutex<OpenDrains>>,
    status: Arc<OnceLock<event_feed::Feed>>,
    successors: Arc<Mutex<SuccessorDrain>>,
}
impl Drain for RuntimeDrain {
    fn drain(&self, request: DrainRequest) -> RunFuture {
        let store = self.store.clone();
        let locations = self.locations.clone();
        let active = self.active.clone();
        let successors = self.successors.clone();
        Box::pin(async move {
            let id = request.session_id.clone();
            if !active
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .contains_key(&id)
            {
                return Ok(());
            }
            let force = request.force;
            let runner = crate::exec::spawn_blocking(move || -> Result<Option<Arc<dyn Runner>>, Error> {
            successors
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .begin(
                    &id,
                    pending_input_ids(&store, &id)?,
                );
            let session = store.get(&id)?.ok_or_else(|| {
                Error::Runner(session_error::Error {
                    r#type: "not_found".into(),
                    message: "Session not found".into(),
                })
            })?;
            if let Some(task) = store
                .client
                .snapshot()?
                .get::<TaskTable>(&super::key(id.as_lossless()))?
            {
                if task.state.as_str() != Some("running") {
                    tracing::warn!(
                        sessionID = %String::from_utf16_lossy(&id.as_lossless().code_units().collect::<Vec<_>>()),
                        state = %String::from_utf16_lossy(&task.state.code_units().collect::<Vec<_>>()),
                        "Session drain skipped for non-running managed task"
                    );
                    return Ok(None);
                }
                if !ledger::locally_owned(&task) {
                    tracing::warn!(
                        sessionID = %String::from_utf16_lossy(&id.as_lossless().code_units().collect::<Vec<_>>()),
                        "Session drain skipped for a managed task claimed by another process"
                    );
                    return Ok(None);
                }
            }
            if !force && !store.has_eligible_pending(&id)? {
                return Ok(None);
            }
            locations.get(&session).map(Some)
            }).await.map_err(|_| Error::Closed)??;
            let Some(runner) = runner else {
                return Ok(());
            };
            active
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(request.session_id.clone(), Some(runner.clone()));
            runner.drain(request).await
        })
    }

    fn started(&self, id: session::Id) -> RunFuture {
        let store = self.store.clone();
        let active = self.active.clone();
        let orchestration = self.orchestration.clone();
        let status = self.status.clone();
        Box::pin(async move {
            recovery_gate(&store, &id)?;
            if !lifecycle(&store, &id, None).await? {
                return Ok(());
            }
            active
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(id.clone(), None);
            publish_status(&store, &status, &id);
            orchestration
                .dispatch_restart_losses(&id)
                .await
                .map_err(orchestration_error)?;
            Ok(())
        })
    }

    fn after_settled(&self, id: session::Id) -> RunFuture {
        let store = self.store.clone();
        let status = self.status.clone();
        Box::pin(async move {
            publish_status(&store, &status, &id);
            Ok(())
        })
    }

    fn settled(&self, id: session::Id, outcome: Outcome) -> RunFuture {
        let store = self.store.clone();
        let jobs = self.jobs.clone();
        let active = self.active.clone();
        let steer = self.steer.clone();
        let orchestration = self.orchestration.clone();
        let successors = self.successors.clone();
        Box::pin(async move {
            let Some(runner) = active
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(&id)
            else {
                let mut successors = successors.lock().unwrap_or_else(|error| error.into_inner());
                successors.woken.remove(&id);
                successors.clear(&id);
                return Ok(());
            };
            let outcome = match runner {
                Some(runner) => runner
                    .settled(id.clone(), outcome.clone())
                    .await
                    .and(outcome),
                None => outcome,
            };
            let terminal = terminal(&outcome);
            let handback = {
                let store = store.clone();
                let id = id.clone();
                let successors = successors.clone();
                crate::exec::spawn_read_blocking(move || hands_back(&store, &id, &successors))
                    .await
                    .map_err(|_| Error::Closed)??
            };
            let advanced = if !handback && !matches!(terminal, Terminal::Interrupted(_)) {
                match steer {
                    Some(steer) => {
                        let result = async {
                            let error = match &terminal {
                                Terminal::Failed(error) => Some(error.clone()),
                                _ => latest_assistant_error(&store, &id)?,
                            };
                            let autonomy = autonomy::Service::new(store.client.clone());
                            if let Some(error) = error {
                                if terminal == Terminal::Succeeded
                                    && error.r#type.as_str() == Some("provider.invalid-output")
                                    && let Some((revision, wait)) =
                                        recovery_wait(&store, &jobs, &id).await?
                                {
                                    autonomy.record_wait(&id, revision, wait).await?;
                                    return Ok(None);
                                }
                                autonomy::prepare_failure(
                                    &autonomy,
                                    &store,
                                    steer.as_ref(),
                                    &id,
                                    &error,
                                    latest_assistant_text(&store, &id)?,
                                )
                                .await
                            } else {
                                let text = latest_assistant_text(&store, &id)?;
                                let waiter = super::completion::shell_waiter(
                                    store.client.clone(),
                                    jobs.clone(),
                                );
                                let owner = id.clone();
                                let waiting =
                                    crate::exec::spawn_read_blocking(move || waiter(&owner))
                                        .await
                                        .unwrap_or(false);
                                autonomy::prepare_continuation(
                                    &autonomy,
                                    &store,
                                    steer.as_ref(),
                                    &id,
                                    text,
                                    waiting,
                                )
                                .await
                            }
                        }
                        .await;
                        match result {
                            Ok(advanced) => advanced,
                            Err(error) => {
                                tracing::warn!(sessionID = %String::from_utf16_lossy(&id.as_lossless().code_units().collect::<Vec<_>>()), error = %error, "Failed to continue the autonomous goal");
                                None
                            }
                        }
                    }
                    None => None,
                }
            } else {
                None
            };
            if !lifecycle(&store, &id, Some(terminal.clone())).await? {
                return Ok(());
            }
            if terminal == Terminal::Succeeded {
                let coordinated =
                    Arc::new(|| Execution::global().map_or_else(Vec::new, Execution::active));
                Completion::new(store.clone(), jobs)
                    .complete(&id, coordinated)
                    .await?;
            }
            if let Err(error) = settle_task(&store, &id, &terminal, successors.clone()).await {
                tracing::error!(sessionID = %String::from_utf16_lossy(&id.as_lossless().code_units().collect::<Vec<_>>()), error = %error, "Failed to settle managed child task");
            }
            if let Err(error) = orchestration.dispatch_notifications().await {
                tracing::error!(sessionID = %String::from_utf16_lossy(&id.as_lossless().code_units().collect::<Vec<_>>()), error = %error, "Failed to dispatch subagent notifications");
            }
            if matches!(terminal, Terminal::Failed(_)) {
                match retry_failed_pending(&store, &successors, &id) {
                    Ok(true) => {
                        if let Err(error) = orchestration::Execution::wake(&ProcessExecution, &id) {
                            tracing::warn!(sessionID = %String::from_utf16_lossy(&id.as_lossless().code_units().collect::<Vec<_>>()), error = %error, "Failed to schedule a successor drain for pending inputs");
                        }
                    }
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(sessionID = %String::from_utf16_lossy(&id.as_lossless().code_units().collect::<Vec<_>>()), error = %error, "Failed to schedule a successor drain for pending inputs");
                    }
                }
            } else {
                successors
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .clear(&id);
            }
            if let Some(advanced) = advanced {
                match advanced.admit(&store, &id).await {
                    Ok(Some(admitted)) if admitted.wake => {
                        orchestration::Execution::wake(&ProcessExecution, &id)?
                    }
                    Ok(_) => {}
                    Err(error) => {
                        tracing::warn!(sessionID = %String::from_utf16_lossy(&id.as_lossless().code_units().collect::<Vec<_>>()), error = %error, "Failed to queue autonomous goal continuation")
                    }
                }
            }
            Ok(())
        })
    }
}

fn publish_status(store: &Service, status: &OnceLock<event_feed::Feed>, id: &session::Id) {
    let Some(feed) = status.get() else {
        return;
    };
    let Ok(Some(session)) = store.get(id) else {
        return;
    };
    let busy = Execution::global().is_some_and(|execution| execution.is_active(id));
    let data = event_feed::Data::SessionStatus(Box::new(session_status_event::StatusData {
        session_id: id.clone(),
        status: if busy {
            session_status_event::Info::Busy
        } else {
            session_status_event::Info::Idle
        },
    }));
    if let Err(error) = feed.emit(data, Some(session.location)) {
        tracing::warn!(error = %error, "Failed to publish Session status");
    }
}

fn recovery_gate(store: &Service, id: &session::Id) -> Outcome {
    let snapshot = store.client.snapshot()?;
    if interrupted::requires_repair(&snapshot, id.as_lossless())? {
        return Err(Error::Runner(session_error::Error {
            r#type: "recovery_required".into(),
            message: interrupted::INVALID_STEP.into(),
        }));
    }
    let Some(task) = snapshot.get::<TaskTable>(&super::key(id.as_lossless()))? else {
        return Ok(());
    };
    if task.state.as_str() == Some("paused") {
        return Err(Error::Runner(session_error::Error {
            r#type: "task_paused".into(),
            message: "Resume the paused task in Team before continuing.".into(),
        }));
    }
    if review_fold::fold(&snapshot, &[id.as_lossless().clone()])?
        .iter()
        .any(|item| {
            item.deferral.kind == Kind::Recovery && (item.is_open() || item.is_stopped_recovery())
        })
    {
        return Err(Error::Runner(session_error::Error {
            r#type: "recovery_required".into(),
            message:
                "Only the user can continue this subagent through its restart recovery review."
                    .into(),
        }));
    }
    Ok(())
}

pub struct ProcessExecution;

impl super::goal_decisions::Execution for ProcessExecution {
    fn active(&self) -> Vec<session::Id> {
        Execution::global().map_or_else(Vec::new, Execution::active)
    }

    fn wake(&self, id: &session::Id) -> Result<(), String> {
        Execution::global()
            .ok_or(Error::Closed)
            .and_then(|execution| execution.wake(id))
            .map_err(|error| error.to_string())
    }
}

impl orchestration::Execution for ProcessExecution {
    fn wake(&self, id: &session::Id) -> Outcome {
        Execution::global().ok_or(Error::Closed)?.wake(id)
    }

    fn resume(&self, id: &session::Id) -> RunFuture {
        let id = id.clone();
        Box::pin(async move {
            Execution::global()
                .ok_or(Error::Closed)?
                .request_resume(&id)
                .await
        })
    }

    fn interrupt(&self, id: &session::Id) -> RunFuture {
        let id = id.clone();
        Box::pin(async move {
            Execution::global()
                .ok_or(Error::Closed)?
                .interrupt(&id)
                .await
        })
    }
}

async fn recovery_wait(
    store: &Service,
    jobs: &job::Jobs,
    id: &session::Id,
) -> Result<Option<(i64, autonomy::GoalWait)>, autonomy::Error> {
    let client = store.client.clone();
    let jobs = jobs.clone();
    let id = id.clone();
    crate::exec::spawn_read_blocking(move || {
        let current = autonomy::Service::new(client.clone()).snapshot(&id)?;
        if !current
            .state
            .goal
            .as_ref()
            .is_some_and(autonomy::Goal::is_active)
        {
            return Ok(None);
        }
        let snapshot = client.snapshot()?;
        let wait = match review_fold::goal_wait(&snapshot, &id)? {
            Some(autonomy::GoalWait::Child) => autonomy::GoalWait::Child,
            _ if super::completion::waiting_on_shells(&snapshot, &jobs, &id)? => {
                autonomy::GoalWait::Shell
            }
            _ => return Ok(None),
        };
        let latest = |kind: &str| {
            let prefix = ycoding_store::tuple_key(&[
                ycoding_store::KeyPart::String(id.as_lossless()),
                ycoding_store::KeyPart::String(&kind.into()),
            ]);
            snapshot
                .index_range::<ycoding_store::session::EventTable>(
                    "event_aggregate_type_seq_idx",
                    IndexQuery {
                        lower: Bound::Unbounded,
                        upper: Bound::Unbounded,
                        prefix: Some(&prefix),
                        order: IndexOrder::Descending,
                        after: None,
                        limit: 1,
                    },
                )
                .map(|mut events| events.pop().map(|entry| entry.record))
        };
        let Some(decision) = latest("session.lifecycle.recorded.1")? else {
            return Ok(None);
        };
        if autonomy::verification::field(&decision.data, "recovery")
            != Some(&ycoding_schema::JsonValue::Bool(true))
            || latest("session.execution.started.1")?.is_none_or(|start| start.seq >= decision.seq)
        {
            return Ok(None);
        }
        Ok(Some((current.sequence, wait)))
    })
    .await
    .map_err(|_| ycoding_store::Error::Closed)?
}

fn latest_assistant_error(
    store: &Service,
    id: &session::Id,
) -> Result<Option<session_error::Error>, ycoding_store::Error> {
    let Some(session_message::Info::Assistant(assistant)) = store.latest(id, "assistant")? else {
        return Ok(None);
    };
    Ok(assistant.error)
}

fn latest_assistant_excerpt(
    store: &Service,
    id: &session::Id,
) -> Result<Option<LosslessString>, ycoding_store::Error> {
    let Some(session_message::Info::Assistant(assistant)) = store.latest(id, "assistant")? else {
        return Ok(None);
    };
    let text = super::runner::unfinished_ending::excerpt_text(&assistant)
        .to_utf8()
        .map_err(|error| ycoding_store::Error::Record(Box::new(error)))?;
    Ok(Some(orchestration::truncate_utf8(&text, 16 * 1024).into()))
}

fn latest_assistant_text(
    store: &Service,
    id: &session::Id,
) -> Result<Option<String>, ycoding_store::Error> {
    let Some(session_message::Info::Assistant(assistant)) = store.latest(id, "assistant")? else {
        return Ok(None);
    };
    assistant
        .content
        .into_iter()
        .try_fold(String::new(), |mut text, part| {
            if let session_message::AssistantContent::Text(part) = part {
                text.push_str(
                    &part
                        .text
                        .to_utf8()
                        .map_err(|error| ycoding_store::Error::Record(Box::new(error)))?,
                );
            }
            Ok(text)
        })
        .map(Some)
}

fn hands_back(
    store: &Service,
    id: &session::Id,
    successors: &Mutex<SuccessorDrain>,
) -> Result<bool, ycoding_store::Error> {
    let running = store
        .client
        .snapshot()?
        .get::<TaskTable>(&super::key(id.as_lossless()))?
        .is_some_and(|task| task.state.as_str() == Some("running"));
    Ok(running
        && !successors
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .woken
            .contains(id)
        && pending_input_ids(store, id)?.is_empty())
}

async fn settle_task(
    store: &Service,
    id: &session::Id,
    terminal: &Terminal,
    successors: Arc<Mutex<SuccessorDrain>>,
) -> Result<(), ycoding_store::Error> {
    if !store
        .client
        .snapshot()?
        .get::<TaskTable>(&super::key(id.as_lossless()))?
        .is_some_and(|task| task.state.as_str() == Some("running"))
    {
        return Ok(());
    }
    let change = match terminal {
        Terminal::Interrupted(_) => return Ok(()),
        Terminal::Succeeded => ycoding_schema::session_orchestration::Change::Completed {
            excerpt: latest_assistant_excerpt(store, id)?,
        },
        Terminal::Failed(error) => {
            let message = error
                .message
                .to_utf8()
                .map_err(|error| ycoding_store::Error::Record(Box::new(error)))?;
            let error = orchestration::truncate_utf8(&message, 16 * 1024);
            ycoding_schema::session_orchestration::Change::Failed {
                error: error.into(),
                excerpt: Some(error.into()),
            }
        }
    };
    let event = NewEvent {
        id: super::projector::random_event_id()?.as_lossless().clone(),
        aggregate_id: id.as_lossless().clone(),
        created: chrono::Utc::now().timestamp_millis(),
        type_: "session.task.updated.1".into(),
        data: ObjectEncoder::new()
            .field("sessionID", id)
            .field("change", &change)
            .finish(),
    };
    let id = id.clone();
    let succeeded = matches!(terminal, Terminal::Succeeded);
    let settled = super::projector::closing_write(&store.client, move |tx| {
        let successors = successors.lock().unwrap_or_else(|error| error.into_inner());
        let key = super::key(&event.aggregate_id);
        if !tx
            .get::<TaskTable>(&key)?
            .is_some_and(|task| task.state.as_str() == Some("running"))
        {
            return Ok(false);
        }
        if succeeded
            && (successors.woken.contains(&id)
                || !tx
                    .index_range::<PendingTable>(
                        "session_pending_session_admitted_seq_idx",
                        IndexQuery {
                            lower: Bound::Unbounded,
                            upper: Bound::Unbounded,
                            prefix: Some(&key),
                            order: IndexOrder::Ascending,
                            after: None,
                            limit: 1,
                        },
                    )?
                    .is_empty())
        {
            return Ok(false);
        }
        super::projector::append(tx, &event)?;
        Ok(true)
    })
    .await?;
    if settled {
        ycoding_store::analytics::operations::record(
            ycoding_store::analytics::operations::Metric::AgentTask,
            1,
            if succeeded {
                ycoding_store::analytics::operations::Outcome::Ok
            } else {
                ycoding_store::analytics::operations::Outcome::Failed
            },
        );
    }
    Ok(())
}

fn orchestration_error(error: orchestration::Error) -> Error {
    match error {
        orchestration::Error::Store(error) => error.into(),
        orchestration::Error::Execution(error) => error,
        error => Error::Runner(session_error::Error {
            r#type: "unknown".into(),
            message: error.to_string().into(),
        }),
    }
}

fn shell_completion_id(
    session_id: &session::Id,
    input: &session_pending::Message,
) -> Option<session_message::Id> {
    let session_pending::Message::Synthetic(notice) = input else {
        return None;
    };
    let metadata = notice.data.metadata.as_ref()?;
    let field = |name: &str| match metadata.get(&name.into()) {
        Some(ycoding_schema::JsonValue::String(value)) => value.as_str(),
        _ => None,
    };
    if field("source") != Some("shell")
        || !matches!(field("state"), Some("completed" | "cancelled"))
    {
        return None;
    }
    let digest = super::prompt_cache::sha256(&format!(
        "{}\0{}",
        session_id.as_lossless().as_str()?,
        field("shellID")?
    ));
    session_message::Id::new(format!("msg_shell_{}", &digest[..24])).ok()
}

fn notice_error(error: Error) -> std::io::Error {
    let missing = match &error {
        Error::Store(store) => matches!(
            store.as_ref(),
            ycoding_store::Error::Domain {
                kind: "not_found",
                ..
            }
        ),
        Error::Runner(runner) => runner.r#type.as_str() == Some("not_found"),
        _ => false,
    };
    std::io::Error::new(
        if missing {
            std::io::ErrorKind::NotFound
        } else {
            std::io::ErrorKind::Other
        },
        error.to_string(),
    )
}

fn io_error(error: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::other(error.to_string())
}

pub(super) async fn lifecycle(
    store: &Service,
    id: &session::Id,
    terminal: Option<Terminal>,
) -> Result<bool, ycoding_store::Error> {
    let mut data = ObjectEncoder::new().field("sessionID", id);
    let turn = Execution::global().and_then(|execution| execution.coordinator.app_turn(id));
    if let Some(turn) = &turn {
        data = data.field("appServerTurnID", turn);
    }
    let type_ = match &terminal {
        None => "session.execution.started.1",
        Some(Terminal::Succeeded) => "session.execution.succeeded.1",
        Some(Terminal::Interrupted(reason)) => {
            data = data.field(
                "reason",
                match reason {
                    InterruptReason::User => "user",
                    InterruptReason::Shutdown => "shutdown",
                    InterruptReason::Superseded => "superseded",
                },
            );
            "session.execution.interrupted.1"
        }
        Some(Terminal::Failed(error)) => {
            data = data.field("error", error);
            "session.execution.failed.1"
        }
    };
    let event = NewEvent {
        id: super::projector::random_event_id()?.as_lossless().clone(),
        aggregate_id: id.as_lossless().clone(),
        created: chrono::Utc::now().timestamp_millis(),
        type_: type_.into(),
        data: data.finish(),
    };
    let clear_suspended = !matches!(terminal, Some(Terminal::Interrupted(_)));
    let withdraw = matches!(terminal, Some(Terminal::Interrupted(InterruptReason::User)));
    let starting = terminal.is_none();
    super::projector::closing_write(&store.client, move |tx| {
        let Some(mut row) =
            tx.get::<ycoding_store::session::SessionTable>(&super::key(&event.aggregate_id))?
        else {
            return Ok(false);
        };
        if starting
            && let Some(task) = tx.get::<TaskTable>(&super::key(&event.aggregate_id))?
            && (task.state.as_str() == Some("paused")
                || !ledger::locally_owned(&task)
                || interrupted::open(tx, &event.aggregate_id)?)
        {
            return Ok(false);
        }
        if withdraw && let Some(turn) = &turn {
            super::pending::withdraw_app_turn_in(tx, &event.aggregate_id, turn, event.created)?;
        }
        if clear_suspended && row.time_suspended.is_some() {
            row.time_suspended = None;
            ycoding_store::session::SessionTable::put(tx, &row)?;
        }
        super::projector::append(tx, &event)?;
        Ok(true)
    })
    .await
}

#[cfg(test)]
mod successor_tests {
    use super::SuccessorDrain;
    use std::collections::BTreeSet;
    use ycoding_schema::{LosslessString, session};

    fn id() -> session::Id {
        session::Id::new("ses_u4").unwrap()
    }

    fn ids(values: &[&str]) -> BTreeSet<LosslessString> {
        values
            .iter()
            .map(|value| LosslessString::from(*value))
            .collect()
    }

    #[test]
    fn failed_successor_wakes_are_bounded_to_three_for_the_same_pending_set() {
        let mut drain = SuccessorDrain::default();
        for expected in [true, true, true, false] {
            drain.begin(&id(), ids(&["msg_one"]));
            assert_eq!(drain.retry(&id(), false, &ids(&["msg_one"])), expected);
        }
    }

    #[test]
    fn promote_then_fail_does_not_schedule_a_successor() {
        let mut drain = SuccessorDrain::default();
        drain.begin(&id(), ids(&["msg_one", "msg_two"]));
        assert!(!drain.retry(&id(), false, &ids(&["msg_two"])));
    }

    #[test]
    fn explicit_stop_and_managed_tasks_do_not_schedule_successors() {
        let mut drain = SuccessorDrain::default();
        drain.begin(&id(), ids(&["msg_one"]));
        drain.request_stop(&id());
        assert!(!drain.retry(&id(), false, &ids(&["msg_one"])));
        drain.begin(&id(), ids(&["msg_one"]));
        assert!(!drain.retry(&id(), true, &ids(&["msg_one"])));
    }

    #[test]
    fn changed_pending_set_resets_the_failure_budget() {
        let mut drain = SuccessorDrain::default();
        drain.begin(&id(), ids(&["msg_one"]));
        assert!(drain.retry(&id(), false, &ids(&["msg_one"])));
        drain.begin(&id(), ids(&["msg_one", "msg_two"]));
        assert!(drain.retry(&id(), false, &ids(&["msg_one", "msg_two"])));
        drain.begin(&id(), ids(&["msg_one", "msg_two"]));
        assert!(drain.retry(&id(), false, &ids(&["msg_one", "msg_two"])));
    }
}
