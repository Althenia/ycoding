use super::{
    Service, projection,
    service::{Error, now},
};
use crate::session::{
    autonomy,
    execution::Execution,
    fork,
    index::{SessionIndexSnapshot, TaskGate},
    key, model_switch,
    prompt_cache::{canonical_json, sha256},
    question_settlement, removal,
    retention::{ReadStore, goal_active, prefixed},
    run_coordinator::TransitionGuard,
    step_boundary, store,
};
use futures_util::FutureExt;
use std::{collections::BTreeSet, sync::Arc};
use ycoding_schema::{JsonValue, LosslessString, ObjectEncoder, session, session_orchestration};
use ycoding_store::{
    Error as StoreError, Snapshot, Versions, Write,
    coordination::{GroupTable, MemberTable},
    resources::{Kv, KvTable, set_kv},
    session::{
        self as tables, AdmissionReceiptTable, Document, JobTable, MessageTable, NotificationTable,
        PendingTable, SessionTable, Task, TaskTable,
    },
};

const MAX_NUMBER: u64 = 9_007_199_254_740_991;
const MAX_TARGETS: usize = 100;

#[derive(Clone, Default)]
pub struct ResourceOwners(step_boundary::Registry<()>);

#[derive(Clone)]
pub(crate) struct ResourceHold {
    _entry: Arc<step_boundary::Keyed<()>>,
}

impl ResourceOwners {
    pub(crate) fn hold(&self, owner: LosslessString) -> ResourceHold {
        ResourceHold {
            _entry: step_boundary::Keyed::acquire(&self.0, owner, || ()),
        }
    }

    pub fn held(&self, owner: &LosslessString) -> bool {
        let Ok(owners) = self.0.try_lock() else {
            return true;
        };
        owners
            .get(owner)
            .is_some_and(|entry| entry.strong_count() > 0)
    }
}

const CONFLICT: StoreError = StoreError::Domain {
    kind: "retirement_command",
    message: "No matching finished-agent removal receipt",
};

#[derive(Clone)]
pub struct Target {
    pub child_id: session::Id,
    pub revision: u64,
    pub run: u64,
}

pub struct Detail {
    pub run: Option<u64>,
    pub run_started_at: Option<u64>,
    pub protected: Option<&'static str>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Removed,
    AlreadyRemoved,
    Refused(&'static str),
}

pub struct Receipt {
    pub replayed: bool,
    pub outcomes: Vec<Outcome>,
}

impl Target {
    fn identity(&self, parent: &session::Id) -> JsonValue {
        ObjectEncoder::new()
            .field("parentID", parent)
            .field("childID", &self.child_id)
            .field("revision", &(self.revision as f64))
            .field("run", &(self.run as f64))
            .finish()
    }

    fn proof_key(&self, parent: &session::Id) -> LosslessString {
        let digest = sha256(&canonical_json(&self.identity(parent)));
        format!("retired-child:{digest}").into()
    }

    pub(in crate::session) fn from_row(
        snapshot: &mut Snapshot,
        task: &Task,
    ) -> Result<Self, StoreError> {
        let child_id = session::Id::new(task.session_id.clone())
            .map_err(|error| StoreError::Record(Box::new(error)))?;
        let revision = u64::try_from(task.revision)
            .ok()
            .filter(|revision| *revision <= MAX_NUMBER)
            .ok_or(StoreError::Rejected("invalid managed child revision"))?;
        let (run, _) = current_run(snapshot, &task.session_id)?;
        Ok(Self {
            child_id,
            run,
            revision,
        })
    }
}

pub(super) fn current_run(
    read: &mut impl ReadStore,
    id: &LosslessString,
) -> Result<(u64, Option<u64>), StoreError> {
    let row = read.get::<KvTable>(&key(&projection::run_key(id)))?;
    let value = row.as_ref().map(|row| row.value.value());
    let run = projection::run_number(value);
    if let Some(value) = value
        && (!(1..=MAX_NUMBER).contains(&run) || *value != JsonValue::Number(run as f64))
    {
        return Err(StoreError::Rejected("invalid managed child run"));
    }
    let started = row
        .map(|row| {
            u64::try_from(row.time_updated)
                .ok()
                .filter(|value| *value <= MAX_NUMBER)
                .ok_or(StoreError::Rejected("invalid managed child start time"))
        })
        .transpose()?;
    Ok((run, started))
}

struct Command {
    name: LosslessString,
    digest: LosslessString,
    targets: Vec<Target>,
    parent: session::Id,
}

impl Command {
    fn new(
        parent: &session::Id,
        command: &LosslessString,
        targets: Vec<Target>,
    ) -> Result<Self, Error> {
        let mut unique = BTreeSet::new();
        if !(1..=128).contains(&command.len())
            || command.as_str().is_none_or(|id| id.trim().is_empty())
            || !(1..=MAX_TARGETS).contains(&targets.len())
            || targets.iter().any(|target| {
                target.revision > MAX_NUMBER
                    || !(1..=MAX_NUMBER).contains(&target.run)
                    || !unique.insert(&target.child_id)
            })
        {
            return Err(Error::InvalidRequest(
                "Invalid finished-agent removal selection".into(),
            ));
        }
        let id = sha256(&canonical_json(&JsonValue::String(command.clone())));
        let selection = JsonValue::Array(
            targets
                .iter()
                .map(|target| target.identity(parent))
                .collect(),
        );
        Ok(Self {
            name: format!("remove-finished:{id}").into(),
            digest: sha256(&canonical_json(&selection)).into(),
            parent: parent.clone(),
            targets,
        })
    }

    fn replay(&self, row: Kv) -> Result<Receipt, StoreError> {
        let JsonValue::Object(fields) = row.value.value() else {
            return Err(CONFLICT);
        };
        if !matches!(fields.get(&"selection".into()), Some(JsonValue::String(digest)) if digest == &self.digest)
        {
            return Err(CONFLICT);
        }
        let Some(JsonValue::Array(values)) = fields.get(&"outcomes".into()) else {
            return Err(CONFLICT);
        };
        if values.len() != self.targets.len() {
            return Err(CONFLICT);
        }
        let outcomes = values
            .iter()
            .map(|value| {
                let JsonValue::String(code) = value else {
                    return Err(CONFLICT);
                };
                match code.as_str() {
                    Some("removed") => Ok(Outcome::Removed),
                    Some("alreadyRemoved") => Ok(Outcome::AlreadyRemoved),
                    _ => [
                        "changed",
                        "notChild",
                        "active",
                        "lost",
                        "recovery",
                        "pinned",
                        "descendants",
                        "notification",
                        "reference",
                        "pending",
                        "review",
                        "goal",
                        "resource",
                        "retained",
                    ]
                    .into_iter()
                    .find(|reason| Some(*reason) == code.as_str())
                    .map(Outcome::Refused)
                    .ok_or(CONFLICT),
                }
            })
            .collect::<Result<_, _>>()?;
        Ok(Receipt {
            replayed: true,
            outcomes,
        })
    }

    fn commit(
        &self,
        tx: &mut Write<'_>,
        sessions: &store::Service,
        proof: &Proof,
        reserved: &[bool],
    ) -> Result<Receipt, StoreError> {
        if let Some(row) = tx.get::<KvTable>(&key(&self.name))? {
            return self.replay(row);
        }
        if tx
            .get::<SessionTable>(&key(self.parent.as_lossless()))?
            .is_none()
        {
            return Err(StoreError::Domain {
                kind: "not_found",
                message: "Parent Session not found",
            });
        }
        let index = sessions.index_snapshot()?;
        let current = proof.current(tx, sessions, &index)?;
        let mut outcomes = Vec::with_capacity(self.targets.len());
        for (target, reserved) in self.targets.iter().zip(reserved) {
            let outcome = if tables::deleted(tx, target.child_id.as_lossless())? {
                if tx
                    .get::<KvTable>(&key(&target.proof_key(&self.parent)))?
                    .is_some_and(|proof| *proof.value.value() == JsonValue::Bool(true))
                {
                    Outcome::AlreadyRemoved
                } else {
                    Outcome::Refused("notChild")
                }
            } else if let Some(reason) =
                protection(tx, sessions, &index, &self.parent, target, None, *reserved)?
            {
                Outcome::Refused(reason)
            } else if !reserved {
                Outcome::Refused("active")
            } else if !current {
                Outcome::Refused("retained")
            } else {
                Outcome::Removed
            };
            outcomes.push(outcome);
        }
        let created = now();
        for (target, outcome) in self.targets.iter().zip(&outcomes) {
            if *outcome == Outcome::Removed {
                delete(tx, &self.parent, target, created)?;
            }
        }
        let codes = outcomes
            .iter()
            .map(|outcome| {
                JsonValue::String(
                    match outcome {
                        Outcome::Removed => "removed",
                        Outcome::AlreadyRemoved => "alreadyRemoved",
                        Outcome::Refused(reason) => *reason,
                    }
                    .into(),
                )
            })
            .collect();
        let value = ObjectEncoder::new()
            .field("selection", &self.digest)
            .field("outcomes", &JsonValue::Array(codes))
            .finish();
        set_kv(tx, &self.name, &Document::new(value)?, created)?;
        Ok(Receipt {
            replayed: false,
            outcomes,
        })
    }
}

pub(in crate::session) fn delete(
    tx: &mut Write<'_>,
    parent: &session::Id,
    target: &Target,
    created: i64,
) -> Result<(), StoreError> {
    removal::delete(
        tx,
        std::slice::from_ref(target.child_id.as_lossless()),
        created,
    )?;
    set_kv(
        tx,
        &target.proof_key(parent),
        &Document::new(JsonValue::Bool(true))?,
        created,
    )
}

pub(in crate::session) struct Proof(Option<Versions>);

impl Proof {
    pub(in crate::session) fn read(snapshot: &Snapshot) -> Self {
        Self(snapshot.versions(&[]))
    }

    pub(in crate::session) fn current(
        &self,
        tx: &Write<'_>,
        sessions: &store::Service,
        index: &SessionIndexSnapshot,
    ) -> Result<bool, StoreError> {
        Ok(self
            .0
            .as_ref()
            .is_some_and(|versions| sessions.client.versions_current(versions))
            && !sessions.index_is_degraded()
            && tx.table_len::<SessionTable>()? == index.len() as u64)
    }
}

pub struct ResourceAdmission {
    _access: async_lock::RwLockReadGuardArc<()>,
    _gate: Arc<step_boundary::Keyed<TaskGate>>,
}

impl ResourceAdmission {
    pub(super) async fn acquire(sessions: &store::Service, id: &LosslessString) -> Self {
        let gate = sessions.index.task_gate(id);
        Self {
            _access: gate.read_arc().await,
            _gate: gate,
        }
    }
}

pub(in crate::session) struct Permit {
    transition: Option<TransitionGuard>,
    _task: async_lock::RwLockWriteGuardArc<()>,
    _gate: Arc<step_boundary::Keyed<TaskGate>>,
    _boundary: step_boundary::Guard,
}

impl Permit {
    pub(in crate::session) fn acquire(
        sessions: &store::Service,
        child: &session::Id,
    ) -> Option<Self> {
        let gate = sessions.index.task_gate(child.as_lossless());
        let task = gate.try_write_arc()?;
        let transition = if let Some(execution) = Execution::for_store(sessions) {
            let coordinator = execution.coordinator();
            if !coordinator.idle_for_retirement(child, false) {
                return None;
            }
            Some(coordinator.transition(child).now_or_never()?.ok()?)
        } else {
            None
        };
        let boundary = step_boundary::for_client(&sessions.client)
            .step_guard(child)
            .now_or_never()?;
        Some(Self {
            transition,
            _task: task,
            _gate: gate,
            _boundary: boundary,
        })
    }

    pub(in crate::session) fn retire(self) {
        if let Some(transition) = self.transition {
            transition.retire();
        }
    }
}

fn result_delivered(
    read: &mut impl ReadStore,
    parent: &session::Id,
    task: &Task,
) -> Result<bool, StoreError> {
    let transition = ycoding_store::tuple_key(&[
        ycoding_store::KeyPart::String(&task.session_id),
        ycoding_store::KeyPart::String(&task.state),
        ycoding_store::KeyPart::I64(task.revision),
    ]);
    let Some(entry) = read
        .index_range::<NotificationTable>(
            "session_task_notification_transition_idx",
            prefixed(&transition, 1),
        )?
        .pop()
    else {
        return Ok(false);
    };
    let notice = entry.record;
    if notice.delivered != 1
        || notice.time_delivered.is_none()
        || notice.parent_id != task.parent_id
        || notice.task_session_id != task.session_id
        || notice.type_ != task.state
        || notice.revision != task.revision
    {
        return Ok(false);
    }
    let Ok((message, text, metadata)) = super::notifier::notification_input(task, &notice) else {
        return Ok(false);
    };
    let input = key(message.as_lossless());
    let Some(receipt) = read.get::<AdmissionReceiptTable>(&input)? else {
        return Ok(false);
    };
    let text = JsonValue::String(text.into());
    if receipt.session_id != task.parent_id
        || receipt.type_.as_str() != Some("synthetic")
        || receipt.text_digest != Some(sha256(&canonical_json(&text)).into())
        || read.reverted_after(parent, receipt.admitted_seq)?
    {
        return Ok(false);
    }
    let matches = |data: &JsonValue| {
        matches!(data, JsonValue::Object(fields)
        if fields.get(&"text".into()) == Some(&text) && fields.get(&"metadata".into()) == Some(&metadata))
    };
    Ok(
        match (
            read.get::<PendingTable>(&input)?,
            read.get::<MessageTable>(&input)?,
        ) {
            (Some(row), None) => {
                row.session_id == receipt.session_id
                    && row.type_ == receipt.type_
                    && row.admitted_seq == receipt.admitted_seq
                    && matches(&row.data)
            }
            (None, Some(row)) => {
                row.session_id == receipt.session_id
                    && row.type_ == receipt.type_
                    && row.seq > receipt.admitted_seq
                    && matches(&row.data)
            }
            _ => false,
        },
    )
}

pub(in crate::session) fn protection(
    read: &mut impl ReadStore,
    sessions: &store::Service,
    index: &SessionIndexSnapshot,
    parent: &session::Id,
    target: &Target,
    cutoff: Option<i64>,
    reserved: bool,
) -> Result<Option<&'static str>, StoreError> {
    let child = &target.child_id;
    let id = child.as_lossless();
    let prefix = key(id);
    let Some(task) = read.get::<TaskTable>(&prefix)? else {
        return Ok(Some("notChild"));
    };
    let Some(row) = read.get::<SessionTable>(&prefix)? else {
        return Ok(Some("notChild"));
    };
    if child == parent
        || &task.parent_id != parent.as_lossless()
        || row.parent_id.as_ref() != Some(parent.as_lossless())
    {
        return Ok(Some("notChild"));
    }
    if u64::try_from(task.revision).ok() != Some(target.revision)
        || current_run(read, id)?.0 != target.run
    {
        return Ok(Some("changed"));
    }
    match task.state.as_str() {
        Some("completed" | "failed" | "cancelled") => {}
        Some("lost") => return Ok(Some("lost")),
        _ => return Ok(Some("active")),
    }
    if row.time_pinned.is_some() {
        return Ok(Some("pinned"));
    }
    let Some(owner) = read.get::<SessionTable>(&key(parent.as_lossless()))? else {
        return Ok(Some("notChild"));
    };
    if row.scope.as_str() != Some("bound")
        || owner.scope.as_str() != Some("bound")
        || row.time_suspended.is_some()
        || row.time_archived.is_some()
        || row.time_removed.is_some()
        || row.revert.is_some()
        || owner.revert.is_some()
        || owner.time_removed.is_some()
        || owner.time_suspended.is_some()
        || cutoff.is_some_and(|cutoff| {
            owner.time_pinned.is_some()
                || row
                    .time_updated
                    .max(row.time_active.unwrap_or(0))
                    .max(task.time_updated)
                    >= cutoff
        })
    {
        return Ok(Some("retained"));
    }
    if task.attempt_started != 0
        || task.question_id.is_some()
        || task.question.is_some()
        || read.requires_repair(id)?
    {
        return Ok(Some("recovery"));
    }
    if read.execution_open(id)?
        || Execution::for_store(sessions)
            .is_some_and(|execution| !execution.coordinator().idle_for_retirement(child, reserved))
    {
        return Ok(Some("active"));
    }
    if goal_active(row.autonomy.as_ref())
        || autonomy::State::read(row.autonomy.as_ref()).request_in_flight()
    {
        return Ok(Some("goal"));
    }
    if !read
        .index_range::<SessionTable>("session_parent_idx", prefixed(&prefix, 1))?
        .is_empty()
        || !read
            .index_range::<TaskTable>(
                "session_task_parent_state_updated_idx",
                prefixed(&prefix, 1),
            )?
            .is_empty()
    {
        return Ok(Some("descendants"));
    }
    if row.fork_session_id.is_some()
        || index.has_external_fork(std::slice::from_ref(id))
        || read
            .get::<KvTable>(&key(&fork::marker_key(child)))?
            .is_some()
        || read.has_prefix(&fork::parent_prefix(id))?
        || !read
            .index_range::<GroupTable>("coordination_group_master_idx", prefixed(&prefix, 1))?
            .is_empty()
        || !read
            .index_range::<MemberTable>("coordination_member_session_idx", prefixed(&prefix, 1))?
            .is_empty()
        || !read
            .index_range::<MemberTable>("coordination_member_owner_idx", prefixed(&prefix, 1))?
            .is_empty()
    {
        return Ok(Some("reference"));
    }
    if index
        .reviews
        .retirement_blocked(id, read.review_revision(id)?)
    {
        return Ok(Some("review"));
    }
    if index.status.has_notification_hold(id) || !result_delivered(read, parent, &task)? {
        return Ok(Some("notification"));
    }
    if !read
        .index_range::<PendingTable>(
            "session_pending_session_admitted_seq_idx",
            prefixed(&prefix, 1),
        )?
        .is_empty()
        || !read
            .index_range::<JobTable>(
                "session_compaction_job_pending_revision_idx",
                prefixed(&prefix, 1),
            )?
            .is_empty()
        || read
            .get::<KvTable>(&key(&tables::running_key(id)))?
            .is_some()
        || read
            .get::<KvTable>(&key(&model_switch::intent_key(child)))?
            .is_some()
        || read
            .get::<KvTable>(&key(&question_settlement::pending_key(child)))?
            .is_some()
    {
        return Ok(Some("pending"));
    }
    if sessions.index.has_live_work(child)
        || index.status.has_owned_work(id)
        || read.has_prefix(&tables::video_job_prefix(id).into())?
    {
        return Ok(Some("resource"));
    }
    if !reserved && sessions.index.control_in_flight(id) {
        return Ok(Some("active"));
    }
    Ok(None)
}

impl Service {
    pub async fn guard_resource_admission(&self, owner: &session::Id) -> ResourceAdmission {
        ResourceAdmission::acquire(&self.sessions, owner.as_lossless()).await
    }

    pub fn bind_retirement_resources(
        &self,
        held: impl Fn(&session::Id) -> bool + Send + Sync + 'static,
    ) {
        assert!(
            self.sessions
                .index
                .resource_probe
                .set(Arc::new(held))
                .is_ok()
        );
    }

    pub async fn list_details(
        &self,
        parent: &session::Id,
        tasks: &[session_orchestration::Task],
        preview: bool,
    ) -> Result<Vec<Detail>, Error> {
        if tasks.is_empty() {
            return Ok(Vec::new());
        }
        let sessions = self.sessions.clone();
        let parent = parent.clone();
        let targets = tasks
            .iter()
            .map(|task| {
                (
                    task.session_id.clone(),
                    task.revision.get() as u64,
                    task.time.created.get() as u64,
                )
            })
            .collect::<Vec<_>>();
        crate::exec::spawn_blocking(move || {
            let mut snapshot = sessions.client.control_snapshot()?;
            let index = sessions.index_snapshot()?;
            targets
                .into_iter()
                .map(|(child_id, revision, created)| {
                    let (run, start) = current_run(&mut snapshot, child_id.as_lossless())?;
                    if run > 1
                        && snapshot
                            .get::<TaskTable>(&key(child_id.as_lossless()))?
                            .is_none_or(|row| {
                                row.revision as u64 != revision
                                    || row.parent_id != *parent.as_lossless()
                            })
                    {
                        return Ok(Detail {
                            run: None,
                            run_started_at: None,
                            protected: Some("changed"),
                        });
                    }
                    let target = Target {
                        child_id,
                        revision,
                        run,
                    };
                    let protected = if preview {
                        protection(
                            &mut snapshot,
                            &sessions,
                            &index,
                            &parent,
                            &target,
                            None,
                            false,
                        )?
                    } else {
                        None
                    };
                    Ok(Detail {
                        run: Some(run),
                        run_started_at: Some(start.unwrap_or(created)),
                        protected,
                    })
                })
                .collect::<Result<Vec<_>, Error>>()
        })
        .await
        .map_err(|_| StoreError::WriterPanicked)?
    }

    pub async fn remove_finished(
        &self,
        parent: &session::Id,
        command: &LosslessString,
        targets: Vec<Target>,
        receipt_only: bool,
    ) -> Result<Receipt, Error> {
        let command = Command::new(parent, command, targets)?;
        let service = self.clone();
        let priority = crate::exec::WritePriority::current();
        let (send, receive) = futures_channel::oneshot::channel();
        crate::exec::spawn(crate::exec::with_write_priority(priority, async move {
            let result = service.remove_selected(command, receipt_only).await;
            let removed = result.as_ref().is_ok_and(|receipt| {
                !receipt.replayed && receipt.outcomes.contains(&Outcome::Removed)
            });
            let _ = send.send(result);
            if removed {
                removal::finish(&service.sessions.client).await;
            }
        }))
        .detach();
        match receive.await.map_err(|_| StoreError::WriterPanicked)? {
            Err(StoreError::Domain {
                kind: "retirement_command",
                message,
            }) => Err(Error::Conflict(message.into())),
            Err(StoreError::Domain {
                kind: "not_found", ..
            }) => Err(Error::SessionNotFound(parent.clone())),
            result => result.map_err(Error::Store),
        }
    }

    async fn remove_selected(
        &self,
        command: Command,
        receipt_only: bool,
    ) -> Result<Receipt, StoreError> {
        let gate = self.sessions.index.task_gate(&command.name);
        let _command = gate.write_arc().await;
        let sessions = self.sessions.clone();
        let name = key(&command.name);
        let (proof, receipt) = crate::exec::spawn_blocking(move || {
            let snapshot = sessions.client.control_snapshot()?;
            let proof = Proof::read(&snapshot);
            Ok::<_, StoreError>((proof, snapshot.get::<KvTable>(&name)?))
        })
        .await
        .map_err(|_| StoreError::WriterPanicked)??;
        if let Some(receipt) = receipt {
            return command.replay(receipt);
        }
        if receipt_only {
            return Err(CONFLICT);
        }
        let index = self.sessions.index_snapshot()?;
        let permits = command
            .targets
            .iter()
            .map(|target| {
                let id = target.child_id.as_lossless();
                let task = index.tasks.get(id)?;
                if task.parent_id != command.parent
                    || index.get(id)?.info.parent_id.as_ref() != Some(&command.parent)
                    || !super::is_terminal(&task.state)
                    || task.revision.get() as u64 != target.revision
                {
                    return None;
                }
                Permit::acquire(&self.sessions, &target.child_id)
            })
            .collect::<Vec<_>>();
        let reserved = permits.iter().map(Option::is_some).collect::<Vec<_>>();
        let sessions = self.sessions.clone();
        let (receipt, command) = self
            .sessions
            .client
            .submit_deletion(move |tx| {
                let receipt = command.commit(tx, &sessions, &proof, &reserved)?;
                Ok((receipt, command))
            })?
            .await?;
        let mut removed = Vec::new();
        for ((target, permit), outcome) in
            command.targets.iter().zip(permits).zip(&receipt.outcomes)
        {
            if !receipt.replayed
                && *outcome == Outcome::Removed
                && let Some(permit) = permit
            {
                permit.retire();
                self.release_reservation(&target.child_id);
                removed.push(target.child_id.as_lossless().clone());
            }
        }
        if !removed.is_empty() {
            autonomy::release_removed(&self.sessions.client, &removed).await;
        }
        Ok(receipt)
    }
}
