use super::*;
use crate::{
    coordination::{authority, service::pause_key},
    session::{execution::interrupted, index::SessionIndexSnapshot},
};
use ycoding_store::coordination::{Member, members};

pub(super) const RECENT: usize = 8;
const DECISIONS: usize = 32;

pub(super) fn valid_fact(text: &str) -> bool {
    !text.trim().is_empty() && text.chars().count() <= 500 && !text.chars().any(char::is_control)
}

impl Book {
    pub(super) fn decide(
        &mut self,
        mut record: DecisionRecord,
    ) -> Result<(JsonValue, bool), Error> {
        if !valid_id(&record.key)
            || !valid_fact(&record.value)
            || record.work.as_ref().is_some_and(|id| {
                !self
                    .items
                    .iter()
                    .any(|item| item.open() && &item.definition.id == id)
            })
        {
            return Err(Error::refused(
                "Use a decision key, a short value and an open work ID if scoped",
            ));
        }
        let current = self
            .decisions
            .iter_mut()
            .find(|d| d.work == record.work && d.key == record.key);
        if current.as_ref().map_or(0, |d| d.revision) != record.revision {
            return Err(Error::refused(
                "Decision changed; read current Project continuity",
            ));
        }
        if let Some(previous) = current.as_ref().filter(|d| d.value == record.value) {
            return Ok((
                encode(&json!({"action":"decide","decision":previous}))?,
                false,
            ));
        }
        record.revision += 1;
        let result = encode(&json!({"action":"decide","decision":record}))?;
        if let Some(previous) = current {
            *previous = record;
        } else {
            if self.decisions.len() >= DECISIONS {
                return Err(Error::refused("Project has 32 current decisions"));
            }
            self.decisions.push(record);
        }
        Ok((result, true))
    }

    pub(super) fn seed_recent(&mut self, archive: &Archive<'_>) -> Result<(), Error> {
        if self.recent.is_empty() {
            let start = key(archive.group);
            let rows = archive.snapshot.scan::<WorkArchiveTable>(
                Bound::Included(&start),
                Bound::Unbounded,
                RECENT + 1,
            )?;
            for row in rows
                .into_iter()
                .take_while(|row| row.group_id == *archive.group)
            {
                if self.recent.len() == RECENT {
                    self.more = true;
                    break;
                }
                self.recent.push(readable(&row.work_id));
            }
        }
        Ok(())
    }

    fn include_closed(&mut self, archive: &Archive<'_>) -> Result<(), Error> {
        self.seed_recent(archive)?;
        for id in &self.recent {
            self.items.push(archive.item(id)?.ok_or_else(invalid_book)?);
        }
        Ok(())
    }
}

impl Runtime {
    pub async fn continuity(
        &self,
        group: &c::GroupId,
        since: Option<&str>,
    ) -> Result<c::Continuity, Error> {
        let id = group.clone();
        let since = since.map(str::to_owned);
        self.coordination()
            .with_ownership(
                group,
                self.read_project(move |runtime| {
                    let service = runtime.coordination();
                    let snapshot = service.client().snapshot()?;
                    let row = snapshot
                        .get::<GroupTable>(&key(id.as_lossless()))?
                        .ok_or_else(crate::coordination::error::not_found)?;
                    let roster = members(&snapshot, id.as_lossless())?;
                    let group = service.group(row, roster.clone())?;
                    let index = runtime.0.sessions.index_snapshot()?;
                    let mut projection = Projection::new(&snapshot, &index, group, &roster)?;
                    projection.render(None, since.as_deref())
                }),
            )
            .await
    }
}

impl Service {
    pub fn continuity_for(
        &self,
        sessions: &store::Service,
        caller: &session::Id,
        since: Option<&str>,
    ) -> Result<Option<c::Continuity>, Error> {
        if !self.client().downgrade().refers_to(&sessions.client) {
            return Ok(None);
        }
        let snapshot = self.client().snapshot()?;
        let Some(access) = authority::access(
            &mut authority::Reader::Snapshot(&snapshot),
            caller.as_lossless(),
        )?
        else {
            return Ok(None);
        };
        let group = self.group(access.group, access.members.clone())?;
        let index = sessions.index_snapshot()?;
        let mut projection = Projection::new(&snapshot, &index, group, &access.members)?;
        if !projection.group.active || !projection.eligible(caller, access.role)? {
            return Ok(None);
        }
        let scope = (access.role != Role::Master).then_some((caller, access.role));
        let view = projection.render(scope, since)?;
        let fresh = self.client().snapshot()?;
        let Some(current) = authority::access(
            &mut authority::Reader::Snapshot(&fresh),
            caller.as_lossless(),
        )?
        else {
            return Ok(None);
        };
        if current.group.id != *view.group_id.as_lossless()
            || current.group.revision != view.group_revision.get()
            || current.role != access.role
            || current.members != access.members
            || fresh.get::<KvTable>(&pause_key(&view.group_id))?.is_some()
            || unavailable(&fresh, caller)?
            || recovery_held(sessions.index_snapshot()?.as_ref(), caller)
            || (current.role == Role::Supervisor
                && !live_supervisor(&fresh, &view.master_session_id, caller)?)
        {
            return Ok(None);
        }
        Ok(Some(view))
    }
}

pub(in crate::coordination::runtime) fn stopped(row: &ycoding_store::session::Session) -> bool {
    row.time_archived.is_some()
        || row.time_suspended.is_some()
        || row.revert.is_some()
        || row.scope.as_str() != Some("bound")
        || autonomy::State::read(row.autonomy.as_ref())
            .goal
            .is_some_and(|goal| {
                matches!(
                    goal.status,
                    autonomy::GoalStatus::Stopped | autonomy::GoalStatus::Exhausted
                )
            })
}

fn unavailable(snapshot: &Snapshot, id: &session::Id) -> Result<bool, Error> {
    Ok(snapshot
        .get::<SessionTable>(&key(id.as_lossless()))?
        .as_ref()
        .is_none_or(stopped))
}

fn recovery_held(index: &SessionIndexSnapshot, caller: &session::Id) -> bool {
    let id = caller.as_lossless();
    let Some(root) = index.root_id_of(id) else {
        return true;
    };
    index
        .open_reviews_for_root_map(root)
        .is_some_and(|reviews| {
            reviews.values().any(|review| {
                (root == id || &review.session_id == caller) && review.blocks_deferred_work()
            })
        })
}

fn live_supervisor(
    snapshot: &Snapshot,
    master: &session::Id,
    id: &session::Id,
) -> Result<bool, Error> {
    if Runtime::owner_problem_in(snapshot, master, id)?.is_some()
        || snapshot
            .get::<TaskTable>(&key(id.as_lossless()))?
            .is_none_or(|task| {
                !matches!(
                    task.state.as_str(),
                    Some("starting" | "running" | "supervising" | "waiting")
                )
            })
    {
        return Ok(false);
    }
    Ok(snapshot
        .get::<SessionTable>(&key(id.as_lossless()))?
        .is_some_and(|row| !stopped(&row) && row.parent_id.as_ref() == Some(master.as_lossless())))
}

struct Projection<'a> {
    snapshot: &'a Snapshot,
    index: &'a SessionIndexSnapshot,
    group: Group,
    board: &'a BoardView,
    roster: &'a [Member],
    book: Book,
}

impl<'a> Projection<'a> {
    fn new(
        snapshot: &'a Snapshot,
        index: &'a SessionIndexSnapshot,
        mut group: Group,
        roster: &'a [Member],
    ) -> Result<Self, Error> {
        group.active &= snapshot.get::<KvTable>(&pause_key(&group.id))?.is_none();
        let board = index.boards.for_work(&group.id)?;
        let book = Runtime::work_book(snapshot, &group.id)?;
        Ok(Self {
            snapshot,
            index,
            group,
            board,
            roster,
            book,
        })
    }

    fn eligible(&self, caller: &session::Id, role: Role) -> Result<bool, Error> {
        let id = caller.as_lossless();
        if unavailable(self.snapshot, caller)?
            || self.index.activity.lost_roots.contains(id)
            || latest_lifecycle(self.snapshot, id)?
                .is_some_and(|e| e.type_.as_str() == Some("session.execution.interrupted.1"))
            || recovery_held(self.index, caller)
        {
            return Ok(false);
        }
        let master = &self.group.master_session_id;
        if role == Role::Supervisor {
            return live_supervisor(self.snapshot, master, caller);
        }
        Ok(self
            .index
            .get(id)
            .is_some_and(|entry| entry.info.parent_id.is_none())
            && match role {
                Role::Master => master == caller,
                Role::Executor => self.group.member_session_ids.contains(caller),
                Role::Supervisor => false,
            })
    }

    fn render(
        &mut self,
        scope: Option<(&session::Id, Role)>,
        since: Option<&str>,
    ) -> Result<c::Continuity, Error> {
        if since.is_some_and(|token| token.len() > 128) {
            return Err(Error::refused("Invalid continuity revision"));
        }
        if scope.is_none() {
            self.book.include_closed(&Archive {
                snapshot: self.snapshot,
                group: self.group.id.as_lossless(),
            })?;
        }
        let mut workers = Vec::new();
        for member in self.roster {
            if let Some((id, role)) = scope {
                let visible = match role {
                    Role::Supervisor => member.owner_session_id.as_ref() == Some(id.as_lossless()),
                    _ => member.session_id == *id.as_lossless(),
                };
                if !visible {
                    continue;
                }
            }
            workers.push(self.worker(member)?);
        }
        let visible =
            |task: &c::BoardTask| workers.iter().find(|w| w.session_id == task.session_id);
        let mut outcomes = Vec::new();
        let mut truncated = scope.is_none() && self.book.more;
        for item in &self.book.items {
            let task = item.linked(self.board)?;
            let worker = task
                .and_then(|t| self.board.current_task(&t.task_id))
                .and_then(visible);
            if scope.is_some()
                && (!matches!(item.stage, Stage::Linked | Stage::Blocked)
                    || worker.is_none_or(|w| w.stopped))
            {
                continue;
            }
            let evidence = item.evidence.as_deref().map(|text| {
                let bounded = text.chars().take(500).collect::<String>();
                truncated |= bounded.len() < text.len();
                LosslessString::from(bounded)
            });
            let definition = &item.definition;
            outcomes.push(c::ContinuityOutcome {
                work_id: definition.id.as_str().into(),
                kind: match definition.kind {
                    Kind::Assignment => "assignment",
                    Kind::Routine => "routine",
                    Kind::Responsibility => "responsibility",
                }
                .into(),
                objective: definition.objective.as_str().into(),
                acceptance: definition.acceptance.as_str().into(),
                priority: NonNegativeInt::new(item.priority.into())?,
                revision: number(item.revision)?,
                state: item.state(self.board)?.into(),
                occurrence: number(item.occurrence)?,
                task_id: task.map(|t| t.task_id.clone()),
                session_id: task.map(|t| t.session_id.clone()),
                owner_session_id: worker.and_then(|w| w.owner_session_id.clone()),
                depends_on_task_ids: task
                    .into_iter()
                    .flat_map(|t| &t.depends_on_task_ids)
                    .cloned()
                    .collect(),
                evidence,
                next_due_at: item.next_due.map(NonNegativeInt::new).transpose()?,
            });
        }
        if scope.is_some() {
            let linked: BTreeSet<_> = outcomes.iter().filter_map(|o| o.task_id.clone()).collect();
            for outcome in &mut outcomes {
                outcome.depends_on_task_ids.retain(|id| linked.contains(id));
            }
            for worker in &mut workers {
                if worker
                    .task_id
                    .as_ref()
                    .is_some_and(|id| !linked.contains(id))
                {
                    worker.task_id = None;
                    worker.note = None;
                }
            }
        }
        let mut decisions = Vec::new();
        for record in &self.book.decisions {
            if scope.is_some()
                && !record
                    .work
                    .as_ref()
                    .is_some_and(|id| outcomes.iter().any(|o| o.work_id.as_str() == Some(id)))
            {
                continue;
            }
            decisions.push(c::ContinuityDecision {
                work_id: record.work.as_deref().map(Into::into),
                key: record.key.as_str().into(),
                value: record.value.as_str().into(),
                revision: NonNegativeInt::new(record.revision)?,
                supersedes: (record.revision > 1)
                    .then(|| NonNegativeInt::new(record.revision - 1))
                    .transpose()?,
            });
        }
        let mut view = c::Continuity {
            group_id: self.group.id.clone(),
            master_session_id: self.group.master_session_id.clone(),
            group_revision: self.group.revision,
            active: self.group.active,
            changed: true,
            truncated,
            revision: "".into(),
            outcomes,
            workers,
            decisions,
        };
        let token = prompt_cache::sha256(&stringify_json(&view.encode()));
        if since == Some(&token) {
            view.changed = false;
            view.outcomes.clear();
            view.workers.clear();
            view.decisions.clear();
        }
        view.revision = token.into();
        Ok(view)
    }

    fn worker(&self, member: &Member) -> Result<c::ContinuityWorker, Error> {
        let id = &member.session_id;
        let session_id = session::Id::new(id.clone())?;
        let master = &self.group.master_session_id;
        let mut owner = member
            .owner_session_id
            .clone()
            .map(session::Id::new)
            .transpose()?;
        if let Some(candidate) = &owner
            && candidate != master
            && !live_supervisor(self.snapshot, master, candidate)?
        {
            owner = None;
        }
        let active = self.index.activity.running_roots.contains(id);
        let waiting = self.index.activity.waiting_roots.contains(id)
            || self.index.has_any_open_review_in_family(id);
        let queued = self.index.status.pending_sessions.contains(id);
        let assignment = self.board.worker_task(&session_id);
        let task = assignment.map(|(task, _)| task);
        let missing = if let Some((task, true)) = assignment {
            task.state != c::TaskState::Completed
                && self
                    .snapshot
                    .get::<AdmissionReceiptTable>(&key(task.task_id.as_lossless()))?
                    .is_none_or(|r| {
                        r.session_id != *id
                            || r.coordination_group_id.as_ref() != Some(self.group.id.as_lossless())
                    })
        } else {
            false
        };
        let lifecycle = latest_lifecycle(self.snapshot, id)?;
        let interrupted = lifecycle
            .as_ref()
            .is_some_and(|e| e.type_.as_str() == Some("session.execution.interrupted.1"));
        let stopped = unavailable(self.snapshot, &session_id)? || interrupted;
        let uncertain = missing || self.index.activity.lost_roots.contains(id)
            || self.index.open_reviews_for_root_map(id).is_some_and(|items| items.values().any(|item| item.blocks_deferred_work()))
            || lifecycle.as_ref().is_some_and(|event| match (&event.data, event.type_.as_str()) {
                (JsonValue::Object(data), Some("session.execution.failed.1")) => matches!(data.get(&"error".into()), Some(JsonValue::Object(e)) if matches!(e.get(&"type".into()), Some(JsonValue::String(t)) if matches!(t.as_str(), Some("interrupted" | "recovery_invalid" | "aborted")))),
                (_, Some("session.execution.started.1")) => !active,
                _ => false,
            });
        let state = if stopped {
            "stopped"
        } else if uncertain {
            "uncertain"
        } else if waiting {
            "waiting"
        } else if queued {
            "pending"
        } else if active {
            "running"
        } else if let Some((task, dispatched)) = assignment {
            if task.state == c::TaskState::Queued
                && task.depends_on_task_ids.iter().any(|id| {
                    self.board
                        .current_task(id)
                        .is_none_or(|dep| dep.state != c::TaskState::Completed)
                })
            {
                "blocked"
            } else if task.state == c::TaskState::Queued && dispatched {
                "admitted"
            } else {
                task.state.as_str()
            }
        } else if self.index.status.failed_roots.contains(id) {
            "failed"
        } else {
            "idle"
        };
        let pending = queued || waiting || task.is_some_and(|t| !board::terminal(t.state));
        let note = task
            .filter(|t| !stopped && !uncertain && !waiting && !queued && !board::terminal(t.state))
            .and_then(|t| {
                self.book.items.iter().find(|item| {
                    item.stage == Stage::Linked
                        && item.task.as_deref() == t.task_id.as_lossless().as_str()
                })
            })
            .and_then(|item| item.note.as_deref())
            .map(Into::into);
        Ok(c::ContinuityWorker {
            session_id,
            owner_session_id: owner,
            state: state.into(),
            task_id: task.map(|t| t.task_id.clone()),
            pending,
            uncertain,
            stopped,
            note,
        })
    }
}

fn number(value: u64) -> Result<NonNegativeInt, Error> {
    Ok(NonNegativeInt::new(
        value.try_into().map_err(|_| invalid_book())?,
    )?)
}

fn latest_lifecycle(snapshot: &Snapshot, id: &LosslessString) -> Result<Option<Event>, Error> {
    let mut latest = None;
    for kind in interrupted::LIFECYCLE_TYPES {
        if let Some(entry) = event_page(
            snapshot,
            &event_prefix(id, kind),
            IndexOrder::Descending,
            None,
            None,
            1,
        )?
        .pop()
            && latest
                .as_ref()
                .is_none_or(|event: &Event| event.seq < entry.record.seq)
        {
            latest = Some(entry.record);
        }
    }
    Ok(latest)
}
