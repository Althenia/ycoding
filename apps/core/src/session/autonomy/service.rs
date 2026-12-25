use super::state::{
    DecisionChange, DecisionMode, Effective, ExecutionMode, Goal, GoalChange, Inherited, State,
    resolve,
};
use super::{
    FailureCause, GoalFailure, GoalRecovery, GoalRework, GoalSupervision, GoalWait, RecoverySeen,
};
use crate::session::{
    family, key,
    prompt_cache::{canonical_json, sha256},
};
use crate::skip;
use async_channel as mpsc;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex, OnceLock, Weak},
};
use ycoding_schema::{JsonObject, JsonValue, session};
use ycoding_store::{
    Client, KeyPart, database_format,
    resources::{Migration, MigrationTable},
    session::{SessionTable, TaskTable},
    tuple_key,
};

const MIGRATION_BATCH: usize = 100;
const MIGRATION: &str = "session-yolo-toggle-v1";
const DECISION_MIGRATION: &str = "session-decision-modes-v1";
const STABLE_MIGRATION: &str = "20261020120000_session-yolo-toggle";

#[derive(Debug)]
pub enum Error {
    NotFound(session::Id),
    Store(ycoding_store::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(_) => write!(formatter, "Session not found"),
            Self::Store(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<ycoding_store::Error> for Error {
    fn from(error: ycoding_store::Error) -> Self {
        Self::Store(error)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub state: State,
    pub sequence: i64,
    pub digest: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    pub effective: Effective,
    pub inherited: Inherited,
}

#[derive(Clone, Debug)]
pub enum Marked {
    Applied(Box<Applied>),
    Refused(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    pub revision: i64,
    pub state: State,
    pub applied: bool,
}

#[derive(Default)]
struct Notifications {
    ready: VecDeque<session::Id>,
    counts: BTreeMap<session::Id, u64>,
}

impl Notifications {
    fn pop(&mut self) -> Option<session::Id> {
        let id = self.ready.pop_front()?;
        let count = self
            .counts
            .get_mut(&id)
            .expect("ready owner has notifications");
        *count -= 1;
        if *count == 0 {
            self.counts.remove(&id);
        } else {
            self.ready.push_back(id.clone());
        }
        Some(id)
    }
}

pub struct Changes {
    client: Option<ycoding_store::WeakClient>,
    family: VecDeque<session::Id>,
    pending: Arc<Mutex<Notifications>>,
    wake: mpsc::Receiver<()>,
}

impl Changes {
    pub async fn next(&mut self) -> Option<session::Id> {
        let mut delay = 10;
        loop {
            if let Some(id) = self.family.pop_front() {
                return Some(id);
            }
            let root = self
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .ready
                .front()
                .cloned();
            let Some(root) = root else {
                self.wake.recv().await.ok()?;
                continue;
            };
            if let Some(owner) = &self.client {
                let client = owner.upgrade()?;
                let id = root.clone();
                match crate::exec::spawn_blocking(move || {
                    Service::new(client).notification_family(&id)
                })
                .await
                {
                    Ok(Ok(family)) => self.family = family,
                    Ok(Err(Error::Store(
                        ycoding_store::Error::SnapshotLimit | ycoding_store::Error::QueueFull,
                    ))) if delay <= 320 => {
                        crate::exec::sleep(std::time::Duration::from_millis(delay)).await;
                        delay *= 2;
                        continue;
                    }
                    Err(error) if error.is_overloaded() && delay <= 320 => {
                        crate::exec::sleep(std::time::Duration::from_millis(delay)).await;
                        delay *= 2;
                        continue;
                    }
                    _ => tracing::warn!("autonomy family notification unavailable"),
                }
            }
            return self
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .pop();
        }
    }
}

struct Subscriber {
    pending: Weak<Mutex<Notifications>>,
    wake: mpsc::Sender<()>,
}

#[derive(Default)]
struct Hub(Mutex<Vec<Subscriber>>);

impl Hub {
    fn subscribe(&self) -> Changes {
        let (sender, wake) = mpsc::bounded(1);
        let pending = Arc::default();
        let mut subscribers = self.0.lock().unwrap_or_else(|error| error.into_inner());
        subscribers.retain(|subscriber| !subscriber.wake.is_closed());
        subscribers.push(Subscriber {
            pending: Arc::downgrade(&pending),
            wake: sender,
        });
        Changes {
            pending,
            wake,
            client: None,
            family: VecDeque::new(),
        }
    }

    fn publish(&self, id: &session::Id) {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .retain(|subscriber| {
                let Some(queue) = subscriber.pending.upgrade() else {
                    return false;
                };
                let mut pending = queue.lock().unwrap_or_else(|error| error.into_inner());
                let idle = pending.ready.is_empty();
                let count = pending.counts.entry(id.clone()).or_default();
                *count += 1;
                if *count == 1 {
                    pending.ready.push_back(id.clone());
                }
                drop(pending);
                if idle {
                    let _ = subscriber.wake.try_send(());
                }
                true
            });
    }
}

fn hub(client: &Client) -> Arc<Hub> {
    static REGISTRY: OnceLock<Mutex<BTreeMap<usize, Weak<Hub>>>> = OnceLock::new();
    let mut registry = REGISTRY
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    registry.retain(|_, hub| hub.strong_count() > 0);
    let identity = std::ptr::from_ref(client.metadata()).addr();
    if let Some(hub) = registry.get(&identity).and_then(Weak::upgrade) {
        return hub;
    }
    let hub = Arc::new(Hub::default());
    registry.insert(identity, Arc::downgrade(&hub));
    let retained = hub.clone();
    client.observe_shutdown(move || drop(retained)).detach();
    hub
}

#[derive(Clone)]
pub struct Service {
    pub(super) client: Client,
}

impl Service {
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    pub fn changes(&self) -> Changes {
        let mut changes = hub(&self.client).subscribe();
        changes.client = Some(self.client.downgrade());
        changes
    }

    pub(super) fn notify_tree(&self, id: &session::Id) {
        hub(&self.client).publish(id);
    }

    fn notification_family(&self, id: &session::Id) -> Result<VecDeque<session::Id>, Error> {
        let snapshot = self.client.control_snapshot()?;
        let mut members = vec![id.as_lossless().clone()];
        let mut seen = BTreeSet::new();
        let mut family = VecDeque::new();
        let mut cursor = 0;
        while cursor < members.len() {
            let member = members[cursor].clone();
            cursor += 1;
            if !seen.insert(member.clone()) {
                continue;
            }
            if member != *id.as_lossless()
                && let Ok(child) = session::Id::new(member.clone())
            {
                family.push_back(child);
            }
            let prefix = key(&member);
            members.extend(
                skip::index_all::<SessionTable>(
                    &snapshot,
                    "session_parent_idx",
                    &prefix,
                    "stored autonomy",
                )?
                .into_iter()
                .map(|row| row.id),
            );
            members.extend(
                skip::index_all::<TaskTable>(
                    &snapshot,
                    "session_task_parent_state_updated_idx",
                    &prefix,
                    "stored autonomy",
                )?
                .into_iter()
                .map(|row| row.session_id),
            );
        }
        Ok(family)
    }

    pub fn get(&self, id: &session::Id) -> Result<State, Error> {
        let snapshot = self.client.control_snapshot()?;
        let row = snapshot
            .get::<SessionTable>(&key(id.as_lossless()))?
            .ok_or_else(|| Error::NotFound(id.clone()))?;
        let mut state = State::read(row.autonomy.as_ref());
        state.defer = super::defer::deferred_in(&snapshot, id)?;
        state.execution = super::defer::execution_in(&snapshot, id)?;
        Ok(state)
    }

    pub async fn get_async(&self, id: &session::Id) -> Result<State, Error> {
        let service = self.clone();
        let id = id.clone();
        crate::exec::spawn_blocking(move || service.get(&id))
            .await
            .map_err(|_| Error::Store(ycoding_store::Error::Rejected("autonomy read failed")))?
    }

    pub fn snapshot(&self, id: &session::Id) -> Result<Snapshot, Error> {
        let row = self
            .client
            .control_snapshot()?
            .get::<SessionTable>(&key(id.as_lossless()))?
            .ok_or_else(|| Error::NotFound(id.clone()))?;
        let state = State::read(row.autonomy.as_ref());
        Ok(Snapshot {
            digest: state.digest(),
            sequence: row.autonomy_revision,
            state,
        })
    }

    pub fn effective(&self, id: &session::Id) -> Result<Effective, Error> {
        effective_in(&self.client.control_snapshot()?, id)
    }

    pub fn execution(&self, id: &session::Id) -> Result<ExecutionMode, Error> {
        Ok(self.effective(id)?.execution)
    }

    pub fn resolve(&self, id: &session::Id) -> Result<Resolved, Error> {
        resolve_in(&self.client.control_snapshot()?, id)
    }

    pub fn can_auto_answer(&self, id: &session::Id) -> Result<bool, Error> {
        Ok(self.effective(id)?.can_auto_answer())
    }

    pub fn snapshot_inherited(&self, id: &session::Id) -> Result<Snapshot, Error> {
        inherited_in(&self.client.control_snapshot()?, id)
    }

    pub async fn set_decisions(
        &self,
        id: &session::Id,
        change: DecisionChange,
    ) -> Result<State, Error> {
        self.apply(id, None, move |state| state.set_decisions(change))
            .await
    }

    pub async fn migrate_stored_autonomy(&self) -> Result<usize, Error> {
        let stable = self
            .client
            .snapshot()?
            .get::<database_format::MigrationTable>(&tuple_key(&[KeyPart::String(
                &STABLE_MIGRATION.into(),
            )]))?
            .is_some();
        let levels = self
            .migrate_rows(
                MIGRATION,
                Arc::new(move |object: &mut JsonObject| rewrite_levels(object, stable)),
            )
            .await?;
        let modes = self
            .migrate_rows(DECISION_MIGRATION, Arc::new(rewrite_decision_modes))
            .await?;
        Ok(levels + modes)
    }

    async fn migrate_rows(
        &self,
        ledger: &'static str,
        rewrite: Arc<dyn Fn(&mut JsonObject) -> bool + Send + Sync>,
    ) -> Result<usize, Error> {
        if self
            .client
            .snapshot()?
            .get::<MigrationTable>(&tuple_key(&[KeyPart::String(&ledger.into())]))?
            .is_some()
        {
            return Ok(0);
        }
        let now = chrono::Utc::now().timestamp_millis();
        let mut after: Option<Vec<u8>> = None;
        let mut migrated = 0;
        let mut skipped = 0;
        loop {
            let page = skip::page::<SessionTable>(
                &self.client.snapshot()?,
                after.as_deref(),
                MIGRATION_BATCH,
                "stored autonomy",
            )?;
            skipped += page.skipped;
            let complete = page.next.is_none() && skipped == 0;
            let batch = page
                .records
                .iter()
                .map(|row| key(&row.id))
                .collect::<Vec<_>>();
            let rewrite = rewrite.clone();
            let count = self
                .client
                .submit(move |tx| {
                    let mut count = 0;
                    for primary in batch {
                        let Some(mut row) = tx.get::<SessionTable>(&primary)? else {
                            continue;
                        };
                        let Some(JsonValue::Object(object)) = row.autonomy.as_mut() else {
                            continue;
                        };
                        if !rewrite(object) {
                            continue;
                        }
                        row.autonomy_revision += 1;
                        SessionTable::put(tx, &row)?;
                        count += 1;
                    }
                    if complete {
                        MigrationTable::insert(
                            tx,
                            &Migration {
                                name: ledger.into(),
                                time_completed: now,
                            },
                        )?;
                    }
                    Ok(count)
                })?
                .await?;
            migrated += count;
            let Some(next) = page.next else {
                return Ok(migrated);
            };
            after = Some(next);
        }
    }

    pub fn view(&self, id: &session::Id) -> Result<(State, i64, Resolved), Error> {
        let snapshot = self.client.control_snapshot()?;
        let row = snapshot
            .get::<SessionTable>(&key(id.as_lossless()))?
            .ok_or_else(|| Error::NotFound(id.clone()))?;
        let resolved = resolve_in(&snapshot, id)?;
        let mut state = State::read(row.autonomy.as_ref());
        state.defer = resolved.effective.deferred;
        state.execution = super::defer::execution_in(&snapshot, id)?;
        Ok((state, row.autonomy_revision, resolved))
    }

    pub async fn view_async(&self, id: &session::Id) -> Result<(State, i64, Resolved), Error> {
        let service = self.clone();
        let id = id.clone();
        crate::exec::spawn_blocking(move || service.view(&id))
            .await
            .map_err(|_| Error::Store(ycoding_store::Error::Rejected("autonomy view failed")))?
    }

    /// Clients assign the next generation from the last observed request.
    /// Equal generations can only acknowledge the identical intent.
    pub async fn accept_goal(
        &self,
        id: &session::Id,
        expected_revision: i64,
        generation: Option<u64>,
        text: String,
        max: u64,
    ) -> Result<Applied, Error> {
        self.mutate(id, Some(expected_revision), move |state| {
            let current = state.goal_request.as_ref();
            let previous = current.map_or(0, |r| r.generation);
            let next = previous
                .checked_add(1)
                .filter(|n| *n <= 9_007_199_254_740_991)?;
            if generation.is_some_and(|n| n != next)
                || generation.is_none()
                    && current.is_some_and(|r| {
                        r.text.as_str() == Some(&text)
                            && r.max_no_progress == max
                            && (r.status.in_flight()
                                || r.status == super::RequestStatus::Active
                                    && state.goal.as_ref().is_some_and(|goal| {
                                        goal.is_active() && !goal.session_written()
                                    }))
                    })
            {
                return None;
            }
            Some(State {
                goal_request: Some(super::GoalRequest {
                    generation: next,
                    text: text.into(),
                    max_no_progress: max,
                    status: super::RequestStatus::Accepted,
                }),
                ..state.clone()
            })
        })
        .await
    }

    pub async fn goal_progress(
        &self,
        id: &session::Id,
        generation: u64,
        status: super::RequestStatus,
    ) -> Result<Applied, Error> {
        self.mutate(id, None, move |state| {
            let mut next = state.clone();
            let request = next.goal_request.as_mut()?;
            if request.generation != generation
                || !request.status.in_flight()
                || !matches!(
                    (request.status, status),
                    (
                        super::RequestStatus::Accepted,
                        super::RequestStatus::Generating
                    ) | (_, super::RequestStatus::Failed(_))
                )
            {
                return None;
            }
            request.status = status;
            Some(next)
        })
        .await
    }

    pub async fn activate_request(
        &self,
        id: &session::Id,
        generation: u64,
        goal: Goal,
        input: crate::session::pending::Request,
    ) -> Result<Applied, Error> {
        let _inbox = super::inbox(&self.client, id).await;
        self.mutate_with_input(
            id,
            None,
            Some(input),
            |_, _| Ok(true),
            move |state| {
                let mut next = accepted(state.replace_goal(goal));
                let request = next.goal_request.as_mut()?;
                if request.generation != generation
                    || request.status != super::RequestStatus::Generating
                {
                    return None;
                }
                request.status = super::RequestStatus::Active;
                Some(next)
            },
        )
        .await
    }

    pub(crate) async fn edit_goal_if_current(
        &self,
        id: &session::Id,
        revision: i64,
        notice: Option<crate::session::pending::Request>,
        cancellation: crate::tools::code_mode::Cancellation,
        next: State,
    ) -> Result<Applied, Error> {
        let _inbox = match notice {
            Some(_) => Some(super::inbox(&self.client, id).await),
            None => None,
        };
        self.mutate_with_input(
            id,
            Some(revision),
            notice,
            move |_, _| Ok(!cancellation.is_cancelled()),
            move |_| Some(next),
        )
        .await
    }

    pub(crate) async fn settle_goal_if_current(
        &self,
        id: &session::Id,
        revision: i64,
        fence: crate::session::review_fold::Fence,
        cancellation: crate::tools::code_mode::Cancellation,
        transition: fn(&State) -> Option<State>,
    ) -> Result<Applied, Error> {
        self.mutate_with_input(
            id,
            Some(revision),
            None,
            move |row, tx| {
                if cancellation.is_cancelled() {
                    return Ok(false);
                }
                fence.holds_family(tx, &row.id)
            },
            transition,
        )
        .await
    }

    pub async fn set_goal(&self, id: &session::Id, goal: Goal) -> Result<State, Error> {
        self.apply(id, None, move |state| {
            Some(accepted(state.replace_goal(goal).supersede_request()))
        })
        .await
    }

    pub async fn set_goal_if_current(
        &self,
        id: &session::Id,
        expected_sequence: i64,
        goal: Goal,
    ) -> Result<Applied, Error> {
        self.mutate(id, Some(expected_sequence), move |state| {
            Some(accepted(state.replace_goal(goal).supersede_request()))
        })
        .await
    }

    pub async fn resume_goal_if_current(
        &self,
        id: &session::Id,
        expected_sequence: i64,
    ) -> Result<Applied, Error> {
        self.mutate(id, Some(expected_sequence), |state| {
            state.resume_goal().map(accepted)
        })
        .await
    }

    pub async fn change(&self, id: &session::Id, goal: GoalChange) -> Result<State, Error> {
        self.apply(id, None, move |state| change_goal(state, &goal))
            .await
    }

    pub async fn change_if_current(
        &self,
        id: &session::Id,
        revision: i64,
        goal: GoalChange,
    ) -> Result<Applied, Error> {
        self.mutate(id, Some(revision), move |state| change_goal(state, &goal))
            .await
    }

    pub async fn stop(&self, id: &session::Id) -> Result<State, Error> {
        self.apply(id, None, |state| Some(state.stop_goal())).await
    }

    pub async fn report(&self, id: &session::Id) -> Result<State, Error> {
        self.apply(id, None, State::report).await
    }

    pub async fn complete_checked(
        &self,
        id: &session::Id,
        expected: Option<i64>,
        jobs: crate::job::Jobs,
        active: Vec<session::Id>,
    ) -> Result<Marked, Error> {
        let (service, owner) = (self.clone(), id.clone());
        let (current, gate) = crate::exec::spawn_read_blocking(move || {
            let current = service.snapshot(&owner)?;
            let gate = current
                .state
                .goal
                .as_ref()
                .filter(|goal| goal.is_active())
                .map(|goal| {
                    super::verification::completion_gate(
                        &service.client,
                        &jobs,
                        &active,
                        &owner,
                        goal,
                    )
                })
                .transpose()?;
            Ok::<_, Error>((current, gate))
        })
        .await
        .map_err(|_| Error::Store(ycoding_store::Error::Rejected("Goal read unavailable")))??;
        let unchanged = |current: Snapshot| {
            Marked::Applied(Box::new(Applied {
                revision: current.sequence,
                state: current.state,
                applied: false,
            }))
        };
        if expected.is_some_and(|revision| revision != current.sequence) {
            return Ok(unchanged(current));
        }
        let Some(gate) = gate else {
            return Ok(
                if current
                    .state
                    .goal
                    .as_ref()
                    .is_some_and(|goal| goal.status == super::GoalStatus::Completed)
                {
                    unchanged(current)
                } else {
                    Marked::Refused("Only an active goal can be marked complete".into())
                },
            );
        };
        if let Some(refusal) = gate.refusal {
            return Ok(Marked::Refused(format!(
                "{}\n{}",
                refusal.reason, refusal.detail
            )));
        }
        let applied = self
            .settle_goal_if_current(
                id,
                current.sequence,
                gate.fence,
                crate::tools::code_mode::Cancellation::default(),
                State::complete,
            )
            .await?;
        Ok(if applied.applied {
            Marked::Applied(Box::new(applied))
        } else {
            Marked::Refused("The Session changed while completion was checked. Try again.".into())
        })
    }

    pub async fn complete(&self, id: &session::Id) -> Result<State, Error> {
        self.apply(id, None, State::complete).await
    }

    pub async fn advance(&self, id: &session::Id) -> Result<State, Error> {
        self.apply(id, None, State::advance).await
    }

    pub async fn advance_if_current(
        &self,
        id: &session::Id,
        expected_sequence: i64,
    ) -> Result<Applied, Error> {
        self.mutate(id, Some(expected_sequence), State::advance)
            .await
    }

    pub fn goal_owner(&self, id: &session::Id) -> Result<Option<session::Id>, Error> {
        let snapshot = self.client.control_snapshot()?;
        let mut current = id.as_lossless().clone();
        let mut seen = BTreeSet::new();
        while seen.insert(current.clone()) {
            let Some(row) = snapshot.get::<SessionTable>(&key(&current))? else {
                break;
            };
            if State::read(row.autonomy.as_ref())
                .goal
                .as_ref()
                .is_some_and(Goal::is_active)
            {
                return session::Id::new(current)
                    .map(Some)
                    .map_err(|error| Error::Store(ycoding_store::Error::Record(Box::new(error))));
            }
            let Some(parent) = row.parent_id else { break };
            current = parent;
        }
        Ok(None)
    }

    pub async fn rework(
        &self,
        id: &session::Id,
        unit: String,
        reason: String,
        opened: bool,
    ) -> Result<State, Error> {
        self.rework_if_current(id, None, unit, reason, opened)
            .await
            .map(|applied| applied.state)
    }

    pub(crate) async fn rework_if_current(
        &self,
        id: &session::Id,
        guard: Option<(i64, crate::tools::code_mode::Cancellation)>,
        unit: String,
        reason: String,
        opened: bool,
    ) -> Result<Applied, Error> {
        self.mutate_with_input(
            id,
            guard.as_ref().map(|(seq, _)| *seq),
            None,
            move |_, _| Ok(guard.is_none_or(|(_, cancel)| !cancel.is_cancelled())),
            move |state| {
                let mut goal = state.goal.clone().filter(Goal::is_active)?;
                let mut open = goal.rework_open.take().unwrap_or_default();
                let before = open.len();
                open.retain(|item| item.unit.as_str() != Some(unit.as_str()));
                if opened {
                    goal.rework = Some(goal.rework.unwrap_or(0) + 1);
                    open.push(GoalRework {
                        unit: unit.into(),
                        reason: reason.into(),
                    });
                    if open.len() > 16 {
                        open.drain(..open.len() - 16);
                    }
                } else if before == open.len() {
                    return None;
                }
                goal.rework_open = (!open.is_empty()).then_some(open);
                Some(state.replace_goal(goal))
            },
        )
        .await
    }

    pub async fn record_stall(
        &self,
        id: &session::Id,
        cause: Option<FailureCause>,
    ) -> Result<State, Error> {
        self.apply(id, None, move |state| {
            let mut goal = state.goal.clone().filter(Goal::is_active)?;
            goal.stalls = Some(goal.stalls.unwrap_or(0) + 1);
            if let Some(cause) = cause {
                let count = goal
                    .failure
                    .as_ref()
                    .filter(|failure| failure.fingerprint == cause.fingerprint)
                    .map_or(1, |failure| failure.count + 1);
                goal.failure = Some(GoalFailure {
                    fingerprint: cause.fingerprint,
                    class: cause.class,
                    unit: cause.unit,
                    count,
                    recovering: true,
                });
            }
            Some(state.replace_goal(goal))
        })
        .await
    }

    pub async fn resolve_failure(
        &self,
        id: &session::Id,
        tool: Option<&str>,
    ) -> Result<State, Error> {
        let tool = tool.map(|tool| format!("tool/{tool}"));
        self.apply(id, None, move |state| {
            let mut goal = state.goal.clone()?;
            let failure = goal.failure.as_ref()?;
            let resolves = match &tool {
                Some(tool) => failure.unit.as_str() == Some(tool.as_str()),
                None => !failure.unit.as_str()?.starts_with("tool/"),
            };
            if !resolves {
                return None;
            }
            goal.failure = None;
            Some(state.replace_goal(goal))
        })
        .await
    }

    pub async fn record_wait(
        &self,
        id: &session::Id,
        expected: i64,
        wait: GoalWait,
    ) -> Result<Applied, Error> {
        self.mutate(id, Some(expected), move |state| {
            let mut goal = state.goal.clone().filter(Goal::is_active)?;
            if goal.wait == Some(wait) && goal.failure.is_none() {
                return None;
            }
            goal.wait = Some(wait);
            goal.failure = None;
            Some(state.replace_goal(goal))
        })
        .await
    }

    pub async fn record_suppressed(
        &self,
        id: &session::Id,
        expected: i64,
        supervision: GoalSupervision,
    ) -> Result<Applied, Error> {
        self.mutate(id, Some(expected), move |state| {
            let mut goal = state.goal.clone().filter(Goal::is_active)?;
            if goal.supervision.as_ref() == Some(&supervision)
                && goal.wait.is_none()
                && goal.failure.is_none()
            {
                return None;
            }
            goal.supervision = Some(supervision);
            goal.wait = None;
            goal.failure = None;
            Some(state.replace_goal(goal))
        })
        .await
    }

    pub async fn record_failure(
        &self,
        id: &session::Id,
        expected: i64,
        cause: FailureCause,
        condition: String,
    ) -> Result<Applied, Error> {
        self.mutate(id, Some(expected), move |state| {
            let mut goal = state.goal.clone().filter(Goal::is_active)?;
            let mut seen = goal
                .recovery
                .take()
                .filter(|recovery| recovery.condition.as_str() == Some(condition.as_str()))
                .map_or_else(Vec::new, |recovery| recovery.seen);
            let previous = seen
                .iter()
                .find(|item| item.fingerprint == cause.fingerprint);
            let count = previous.map_or(1, |item| item.count + 1);
            let recovering = previous.is_none();
            if recovering {
                goal.rework = Some(goal.rework.unwrap_or(0) + 1);
            }
            seen.retain(|item| item.fingerprint != cause.fingerprint);
            seen.push(RecoverySeen {
                fingerprint: cause.fingerprint.clone(),
                count,
            });
            if seen.len() > 16 {
                seen.drain(..seen.len() - 16);
            }
            goal.failure = Some(GoalFailure {
                fingerprint: cause.fingerprint,
                class: cause.class,
                unit: cause.unit,
                count,
                recovering,
            });
            goal.recovery = Some(GoalRecovery {
                condition: condition.into(),
                seen,
            });
            goal.wait = None;
            Some(state.replace_goal(goal))
        })
        .await
    }

    async fn apply(
        &self,
        id: &session::Id,
        expected: Option<i64>,
        transition: impl FnOnce(&State) -> Option<State> + Send + 'static,
    ) -> Result<State, Error> {
        self.mutate(id, expected, transition)
            .await
            .map(|applied| applied.state)
    }

    async fn mutate(
        &self,
        id: &session::Id,
        expected: Option<i64>,
        transition: impl FnOnce(&State) -> Option<State> + Send + 'static,
    ) -> Result<Applied, Error> {
        self.mutate_with_input(id, expected, None, |_, _| Ok(true), transition)
            .await
    }

    async fn mutate_with_input(
        &self,
        id: &session::Id,
        expected: Option<i64>,
        input: Option<crate::session::pending::Request>,
        current: impl FnOnce(
            &ycoding_store::session::Session,
            &mut ycoding_store::Write<'_>,
        ) -> Result<bool, ycoding_store::Error>
        + Send
        + 'static,
        transition: impl FnOnce(&State) -> Option<State> + Send + 'static,
    ) -> Result<Applied, Error> {
        let session_id = id.as_lossless().clone();
        let now = chrono::Utc::now().timestamp_millis();
        let applied = self
            .client
            .submit(move |tx| {
                let Some(mut row) = tx.get::<SessionTable>(&key(&session_id))? else {
                    return Ok(None);
                };
                let state = State::read(row.autonomy.as_ref());
                let inherited =
                    match family::root(&mut family::Reader::Transaction(&mut *tx), &session_id)? {
                        Some(root) if root != session_id => {
                            let root = tx
                                .get::<SessionTable>(&key(&root))?
                                .map(|root| State::read(root.autonomy.as_ref()))
                                .unwrap_or_default();
                            Some((root.is_deferred(), root.execution))
                        }
                        _ => None,
                    };
                let reported = |state: State| match inherited {
                    Some((defer, execution)) => State {
                        defer,
                        execution,
                        ..state
                    },
                    None => state,
                };
                if expected.is_some_and(|sequence| sequence != row.autonomy_revision)
                    || !current(&row, tx)?
                {
                    return Ok(Some(Applied {
                        revision: row.autonomy_revision,
                        state: reported(state),
                        applied: false,
                    }));
                }
                let Some(mut next) = transition(&state) else {
                    return Ok(Some(Applied {
                        revision: row.autonomy_revision,
                        state: reported(state),
                        applied: false,
                    }));
                };
                if let Some(goal) = &mut next.goal {
                    goal.normalize_phase();
                }
                if let (Some(old), Some(new)) = (&state.goal_request, &next.goal_request)
                    && old.generation != new.generation
                    && old.status.in_flight()
                {
                    let mut ended = state.clone();
                    ended.goal_request.as_mut().unwrap().status =
                        super::RequestStatus::Failed(super::RequestFailure::Superseded);
                    publish_state(tx, &row, &ended, now, false)?;
                    row.autonomy_revision += 1;
                }
                let changed_modes = state.permissions != next.permissions
                    || state.guardrails != next.guardrails
                    || state.answers != next.answers
                    || state.execution_mode() != next.execution_mode();
                publish_family(tx, &row, &next, now, changed_modes)?;
                if let Some(input) = input {
                    crate::session::pending::admit_in(tx, &input, &None)?;
                }
                Ok(Some(Applied {
                    revision: row.autonomy_revision + 1,
                    state: reported(next),
                    applied: true,
                }))
            })?
            .await?
            .ok_or_else(|| Error::NotFound(id.clone()))?;
        if applied.applied {
            self.notify_tree(id);
        }
        Ok(applied)
    }
}

fn change_goal(state: &State, goal: &GoalChange) -> Option<State> {
    let next = state.change(Some(goal))?;
    Some(
        if matches!(goal, GoalChange::Stop) || next.goal == state.goal {
            next
        } else {
            accepted(next)
        },
    )
}

pub(crate) fn accepted(mut state: State) -> State {
    if let Some(goal) = state.goal.as_mut() {
        goal.accepted = Some(chrono::Utc::now().timestamp_millis().max(0) as u64);
    }
    state
}

pub(crate) fn set_root_execution_in(
    tx: &mut ycoding_store::Write<'_>,
    row: &ycoding_store::session::Session,
    mode: ExecutionMode,
) -> Result<bool, ycoding_store::Error> {
    let state = State::read(row.autonomy.as_ref());
    if state.execution_mode() == mode {
        return Ok(false);
    }
    let next = State {
        execution: Some(mode),
        ..state
    };
    publish_family(tx, row, &next, chrono::Utc::now().timestamp_millis(), true)?;
    Ok(true)
}

fn publish_family(
    tx: &mut ycoding_store::Write<'_>,
    row: &ycoding_store::session::Session,
    next: &State,
    now: i64,
    changed_modes: bool,
) -> Result<(), ycoding_store::Error> {
    publish_state(tx, row, next, now, changed_modes)?;
    if changed_modes {
        for member in family::members(&mut family::Reader::Transaction(tx), &row.id)? {
            if member != row.id
                && let Some(child) = tx.get::<SessionTable>(&key(&member))?
            {
                publish_state(tx, &child, &State::read(child.autonomy.as_ref()), now, true)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn end_task_goal_in(
    tx: &mut ycoding_store::Write<'_>,
    id: &ycoding_schema::LosslessString,
    now: i64,
) -> Result<(), ycoding_store::Error> {
    let Some(row) = tx.get::<SessionTable>(&key(id))? else {
        return Ok(());
    };
    let state = State::read(row.autonomy.as_ref());
    if state.goal.as_ref().is_some_and(Goal::is_active) || state.request_in_flight() {
        publish_state(tx, &row, &state.stop_goal(), now, false)?;
    }
    Ok(())
}

pub(super) fn publish_state(
    tx: &mut ycoding_store::Write<'_>,
    row: &ycoding_store::session::Session,
    state: &State,
    now: i64,
    effective_changed: bool,
) -> Result<(), ycoding_store::Error> {
    use crate::session::projector;
    projector::append(
        tx,
        &ycoding_store::session::NewEvent {
            id: projector::random_event_id()?.as_lossless().clone(),
            aggregate_id: row.id.clone(),
            created: now,
            type_: "session.autonomy.updated.1".into(),
            data: ycoding_schema::ObjectEncoder::new()
                .field("sessionID", &row.id)
                .field("revision", &((row.autonomy_revision + 1) as f64))
                .field("state", &state.encode())
                .optional("effectiveChanged", &effective_changed.then_some(true))
                .finish(),
        },
    )?;
    Ok(())
}

pub(crate) fn effective_in(
    snapshot: &ycoding_store::Snapshot,
    id: &session::Id,
) -> Result<Effective, Error> {
    resolve_in(snapshot, id).map(|resolved| resolved.effective)
}

pub(crate) fn resolve_in(
    snapshot: &ycoding_store::Snapshot,
    id: &session::Id,
) -> Result<Resolved, Error> {
    let session = snapshot
        .get::<SessionTable>(&key(id.as_lossless()))?
        .ok_or_else(|| Error::NotFound(id.clone()))?;
    let mut chain = vec![(
        id.as_lossless().clone(),
        State::read(session.autonomy.as_ref()),
    )];
    let mut seen = BTreeSet::new();
    let mut current = id.as_lossless().clone();
    while seen.insert(current.clone()) {
        let Some(task) = snapshot.get::<TaskTable>(&key(&current))? else {
            break;
        };
        let Some(parent) = snapshot.get::<SessionTable>(&key(&task.parent_id))? else {
            break;
        };
        chain.push((
            task.parent_id.clone(),
            State::read(parent.autonomy.as_ref()),
        ));
        current = task.parent_id;
    }
    let root_id = family::root(&mut family::Reader::Snapshot(snapshot), id.as_lossless())?
        .unwrap_or_else(|| id.as_lossless().clone());
    let root = if root_id == *id.as_lossless() {
        chain[0].1.clone()
    } else {
        snapshot
            .get::<SessionTable>(&key(&root_id))?
            .map_or_else(State::default, |row| State::read(row.autonomy.as_ref()))
    };
    let states = chain.iter().map(|(_, state)| state).collect::<Vec<_>>();
    let (permissions, guardrails, answers) = resolve(&states, &root);
    let source = |pick: fn(&State) -> DecisionMode, resolved: DecisionMode| {
        if pick(&chain[0].1) == resolved {
            return None;
        }
        chain[1..]
            .iter()
            .find(|(_, state)| pick(state) == resolved)
            .map(|(ancestor, _)| ancestor.clone())
    };
    Ok(Resolved {
        inherited: Inherited {
            permissions: source(|state: &State| state.permissions, permissions),
            guardrails: (root_id != *id.as_lossless()).then(|| root_id.clone()),
            answers: source(|state: &State| state.answers, answers),
        },
        effective: Effective {
            permissions,
            guardrails,
            answers,
            goal_active: chain
                .iter()
                .any(|(_, state)| state.goal.as_ref().is_some_and(Goal::is_active)),
            deferred: super::defer::deferred_in(snapshot, id)?,
            execution: root.execution_mode(),
        },
    })
}

const RULE_FLAGS: &[&str] = &["autoPermission", "autoGuardrail"];

fn rewrite_levels(object: &mut JsonObject, stable: bool) -> bool {
    let Some(flags) = legacy_flags(object, stable) else {
        return false;
    };
    object.insert("mode".into(), JsonValue::String("normal".into()));
    object.insert("yolo".into(), JsonValue::Bool(false));
    for flag in flags {
        object.insert((*flag).into(), JsonValue::Bool(true));
    }
    true
}

fn rewrite_decision_modes(object: &mut JsonObject) -> bool {
    if object.get(&"permissions".into()).is_some() {
        return false;
    }
    let yolo = object.get(&"yolo".into()) == Some(&JsonValue::Bool(true));
    let mode = |flag: &str| {
        let auto = object.get(&flag.into()) == Some(&JsonValue::Bool(true));
        JsonValue::String(
            if auto || yolo {
                DecisionMode::Auto
            } else {
                DecisionMode::Manual
            }
            .as_str()
            .into(),
        )
    };
    let (permissions, guardrails, answers) = (
        mode("autoPermission"),
        mode("autoGuardrail"),
        mode("autoAnswer"),
    );
    let mut next = JsonObject::new();
    for (name, value) in object.iter() {
        if !matches!(
            name.as_str(),
            Some("yolo" | "autoPermission" | "autoGuardrail" | "autoAnswer")
        ) {
            next.insert(name.clone(), value.clone());
        }
    }
    next.insert("mode".into(), JsonValue::String("normal".into()));
    next.insert("permissions".into(), permissions);
    next.insert("guardrails".into(), guardrails);
    next.insert("answers".into(), answers);
    *object = next;
    true
}

fn legacy_flags(
    object: &ycoding_schema::JsonObject,
    stable: bool,
) -> Option<&'static [&'static str]> {
    let mode = object.get(&"mode".into());
    let yolo = object.get(&"yolo".into());
    let integer = match yolo {
        Some(JsonValue::Number(number)) if number.is_finite() && number.fract() == 0.0 => {
            Some(*number)
        }
        _ => None,
    };
    let legacy_true = yolo == Some(&JsonValue::Bool(true)) && !stable;
    if mode == Some(&JsonValue::String("yolo".into()))
        || legacy_true
        || matches!(integer, Some(level) if level == 2.0 || level == 3.0)
    {
        return Some(RULE_FLAGS);
    }
    if integer == Some(1.0) {
        return Some(&RULE_FLAGS[..1]);
    }
    let other_mode = mode == Some(&JsonValue::String("goal".into()));
    let other_yolo = yolo.is_some_and(|value| {
        value != &JsonValue::Bool(false) && !(value == &JsonValue::Bool(true) && stable)
    });
    (other_mode || other_yolo).then_some(&[])
}

pub(crate) fn inherited_in(
    snapshot: &ycoding_store::Snapshot,
    id: &session::Id,
) -> Result<Snapshot, Error> {
    inherited_with(id, |current| {
        let Some(row) = snapshot.get::<SessionTable>(&key(current))? else {
            return Ok(None);
        };
        let task = snapshot.get::<TaskTable>(&key(current))?;
        Ok(Some((row, task)))
    })
}

pub(crate) fn inherited_in_tx(
    tx: &mut ycoding_store::Write<'_>,
    id: &session::Id,
) -> Result<Snapshot, Error> {
    inherited_with(id, |current| {
        let Some(row) = tx.get::<SessionTable>(&key(current))? else {
            return Ok(None);
        };
        let task = tx.get::<TaskTable>(&key(current))?;
        Ok(Some((row, task)))
    })
}

type Link = (
    ycoding_store::session::Session,
    Option<ycoding_store::session::Task>,
);

fn inherited_with(
    id: &session::Id,
    mut read: impl FnMut(&ycoding_schema::LosslessString) -> Result<Option<Link>, ycoding_store::Error>,
) -> Result<Snapshot, Error> {
    let mut chain = Vec::new();
    let mut seen = BTreeSet::new();
    let mut current = id.as_lossless().clone();
    while seen.insert(current.clone()) {
        let Some((row, task)) = read(&current)? else {
            if chain.is_empty() {
                return Err(Error::NotFound(id.clone()));
            }
            break;
        };
        chain.push((
            current.clone(),
            row.autonomy_revision,
            State::read(row.autonomy.as_ref()),
        ));
        let Some(task) = task else {
            break;
        };
        current = task.parent_id;
    }
    let digest = chain
        .iter()
        .rev()
        .fold(None::<String>, |parent, (session, sequence, state)| {
            Some(sha256(&canonical_json(&JsonValue::Array(vec![
                JsonValue::String(session.clone()),
                JsonValue::Number(*sequence as f64),
                state.encode(),
                parent.map_or(JsonValue::Null, |digest| {
                    JsonValue::String(digest.as_str().into())
                }),
            ]))))
        });
    let (_, sequence, state) = chain.swap_remove(0);
    Ok(Snapshot {
        state,
        sequence,
        digest: digest.unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[compio::test]
    async fn goal_settlement_rejects_a_new_descendant_with_an_open_review() {
        let store = crate::test_support::store();
        let service = Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        service
            .set_goal(&id, Goal::new("Verify", None, None))
            .await
            .unwrap();
        let before = service.snapshot(&id).unwrap();
        let reviews = || {
            crate::session::review_fold::family_open(
                &store.client().snapshot().unwrap(),
                id.as_lossless(),
            )
            .unwrap()
        };
        let (open, fence) = reviews();
        assert_eq!(open, 0);
        store.submit(|tx| {
            let mut child = crate::test_support::record("ses_new");
            child.parent_id = Some("ses_one".into());
            SessionTable::insert(tx,&child)?;
            ycoding_store::session::append(tx, &ycoding_store::session::NewEvent {
                id: "evt_review_new".into(), aggregate_id: "ses_new".into(), created: 3, type_: "session.review.deferred.1".into(),
                data: ycoding_schema::parse_json(r#"{"sessionID":"ses_new","itemID":"rvw_late","kind":"question","reason":"free_text","origin":{"requestID":"frm_late"},"payload":{"type":"form","title":"Plan","fields":[{"key":"plan","type":"string","required":true}]}}"#).unwrap()
            }, None).map(|_| ())
        }).unwrap().await.unwrap();
        assert_eq!(reviews().0, 1);
        for transition in [
            State::complete as fn(&State) -> Option<State>,
            State::report,
        ] {
            let result = service
                .settle_goal_if_current(
                    &id,
                    before.sequence,
                    fence.clone(),
                    Default::default(),
                    transition,
                )
                .await
                .unwrap();
            assert!(!result.applied);
            assert_eq!(service.snapshot(&id).unwrap(), before);
        }
    }

    #[compio::test]
    async fn stalled_consumer_preserves_counts_without_starving_another_owner() {
        let hub = Hub::default();
        let mut changes = hub.subscribe();
        let busy = session::Id::new("ses_busy").unwrap();
        let sibling = session::Id::new("ses_sibling").unwrap();
        for _ in 0..4096 {
            hub.publish(&busy);
        }
        hub.publish(&sibling);
        assert_eq!(changes.pending.lock().unwrap().ready.len(), 2);
        assert_eq!(changes.wake.len(), 1);
        drop(hub);
        assert_eq!(changes.next().await, Some(busy.clone()));
        assert_eq!(changes.next().await, Some(sibling));
        for _ in 1..4096 {
            assert_eq!(changes.next().await, Some(busy.clone()));
        }
        assert_eq!(changes.next().await, None);
    }

    #[compio::test]
    async fn set_execution_propagates_decision_priority_and_uses_control_snapshot() {
        let catalog = crate::test_support::store().catalog();
        let store = ycoding_store::Store::disposable(
            ycoding_store::Options {
                queue_capacity: 2,
                max_snapshots: 2,
                ..ycoding_store::Options::core()
            },
            catalog,
            ycoding_store::Metadata::new([5; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let id = session::Id::new("ses_exec_prio").unwrap();
        store
            .submit(|tx| {
                ycoding_store::project::ProjectTable::insert(
                    tx,
                    &ycoding_store::project::Project {
                        id: "prj_one".into(),
                        worktree: "/project".into(),
                        vcs: None,
                        name: None,
                        icon_url: None,
                        icon_url_override: None,
                        icon_color: None,
                        time_created: 1,
                        time_updated: 1,
                        time_initialized: None,
                        sandboxes: vec![],
                        commands: None,
                    },
                )?;
                SessionTable::insert(tx, &crate::test_support::record("ses_exec_prio"))
            })
            .unwrap()
            .await
            .unwrap();
        let service = Service::new(client.clone());

        let _s1 = client.snapshot().unwrap();
        let _s2 = client.snapshot().unwrap();
        assert!(matches!(
            client.snapshot(),
            Err(ycoding_store::Error::SnapshotLimit)
        ));

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let blocker = client
            .submit(move |_| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            })
            .unwrap();
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let mut ordinary = Vec::new();
        for _ in 0..2 {
            ordinary.push(client.submit(|_| Ok(())).unwrap());
        }
        assert!(matches!(
            client.submit(|_| Ok(())),
            Err(ycoding_store::Error::QueueFull)
        ));

        let service_clone = service.clone();
        let id_clone = id.clone();
        let toggle = crate::exec::spawn(crate::exec::with_write_priority(
            crate::exec::WritePriority::Decision,
            async move {
                service_clone
                    .set_execution(&id_clone, ExecutionMode::FullAccess)
                    .await
            },
        ));
        crate::exec::sleep(std::time::Duration::from_millis(50)).await;
        release_tx.send(()).unwrap();
        blocker.await.unwrap();
        for receipt in ordinary {
            receipt.await.unwrap();
        }
        let updated = toggle
            .await
            .unwrap()
            .expect("set_execution must preserve Decision priority and control snapshot");
        assert_eq!(updated.execution_mode(), ExecutionMode::FullAccess);
        drop((_s1, _s2));
        store.shutdown().unwrap();
    }
}
