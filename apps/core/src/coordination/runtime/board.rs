use super::*;
use crate::session::{cow_btree::CowBTreeMap, execution::interrupted, history};
use ycoding_schema::event::Id as EventId;
use ycoding_store::session as store;

const RECORDED: &str = "coordination.task.recorded.1";
const DISPATCHED: &str = "coordination.task.dispatched.1";
const SETTLED: &str = "coordination.task.settled.1";

#[derive(Clone, Debug)]
pub struct TaskOptions {
    pub title: LosslessString,
    pub dependencies: Vec<session_message::Id>,
}

struct Assignment {
    task: c::BoardTask,
    text: LosslessString,
    delivery: Option<Delivery>,
    model: Option<model::Ref>,
    dispatched: bool,
}

type BoardRows = (
    c::Board,
    Scope,
    Vec<(session::Id, Vec<session::Id>)>,
    c::Revision,
);

struct Journal {
    tasks: Vec<Assignment>,
}

pub(super) enum Trigger<'a> {
    Recorded(&'a session_message::Id),
    Change,
    Reconcile,
}

impl Runtime {
    pub async fn board(&self, group_id: &c::GroupId) -> Result<c::Board, Error> {
        let id = group_id.clone();
        let (mut board, scope, families, revision) = self
            .read_project(move |runtime| runtime.board_rows(&id))
            .await?;
        let reviews = stream::iter(families)
            .map(|(id, descendants)| {
                let scope = &scope;
                async move {
                    let pending = self
                        .pending_of(scope, &scope.master_session_id, &id, descendants.clone())
                        .await?;
                    Ok::<_, Error>((id, descendants, pending))
                }
            })
            .buffered(8)
            .try_collect::<Vec<_>>()
            .await?;
        self.check_revision(group_id, revision).await?;
        let mut waiting = BTreeSet::new();
        let mut reviewing = BTreeSet::new();
        for (id, descendants, pending) in reviews {
            for item in pending {
                if item
                    .summary
                    .request_session_id
                    .as_ref()
                    .is_some_and(|requester| !descendants.contains(requester))
                {
                    continue;
                }
                waiting.insert(
                    item.summary
                        .request_session_id
                        .as_ref()
                        .unwrap_or(&id)
                        .clone(),
                );
                reviewing.insert(id.clone());
                board.reviews.push(c::BoardReview {
                    session_id: id.clone(),
                    request: item.summary,
                });
            }
        }
        for node in &mut board.nodes {
            if waiting.contains(&node.session_id) {
                node.state = c::BoardNodeState::Waiting;
            }
        }
        for task in &mut board.tasks {
            if matches!(task.state, c::TaskState::Running | c::TaskState::Queued)
                && reviewing.contains(&task.session_id)
            {
                task.state = c::TaskState::Waiting;
            }
        }
        Ok(board)
    }

    fn board_rows(&self, group_id: &c::GroupId) -> Result<BoardRows, Error> {
        let group = self.0.coordination.get(group_id)?;
        let scope = scope(&group);
        let index = self.0.sessions.index_snapshot()?;
        let journal = index.boards.for_work(group_id)?;
        let snapshot = self.0.coordination.client().snapshot()?;
        let members = ycoding_store::coordination::members(&snapshot, group_id.as_lossless())?;
        let owners = members
            .iter()
            .filter_map(|row| row.owner_session_id.as_ref())
            .collect::<BTreeSet<_>>();
        let mut nodes = Vec::new();
        let mut families = Vec::new();
        let previous_owners = journal
            .handoffs
            .values()
            .filter_map(|handoff| handoff.to_session_id.as_ref())
            .collect::<BTreeSet<_>>();
        for id in std::iter::once(&group.master_session_id).chain(&group.member_session_ids) {
            let Some(session) = index.get(id.as_lossless()).map(|entry| &entry.info) else {
                continue;
            };
            let is_master = id == &group.master_session_id;
            let mut children = Vec::new();
            let mut parents = vec![id.clone()];
            let mut seen = BTreeSet::from([id.clone()]);
            while let Some(parent) = parents.pop() {
                let mut siblings = Vec::new();
                for child in index.children_of(parent.as_lossless()) {
                    let Some(task) = index.task(child.info.id.as_lossless()) else {
                        continue;
                    };
                    if child.archived
                        || task.parent_id != parent
                        || !seen.insert(child.info.id.clone())
                    {
                        continue;
                    }
                    let JsonValue::String(state) = task.state.encode() else {
                        return Err(Error::refused("Invalid Project task state"));
                    };
                    siblings.push((state, task, child));
                }
                siblings.sort_by(|(a, left, _), (b, right, _)| {
                    a.cmp(b)
                        .then_with(|| left.time.updated.get().cmp(&right.time.updated.get()))
                });
                for (state, task, child) in siblings {
                    let supervisor = parent == group.master_session_id
                        && (owners.contains(task.session_id.as_lossless())
                            || state.as_str() == Some("supervising")
                            || previous_owners.contains(&task.session_id));
                    children.push(c::BoardNode {
                        session_id: task.session_id.clone(),
                        parent_session_id: Some(parent.clone()),
                        role: if supervisor {
                            c::BoardRole::Supervisor
                        } else {
                            c::BoardRole::Subagent
                        },
                        title: child.info.title.clone(),
                        state: c::BoardNodeState::decode(&JsonValue::String(state))?,
                        agent_id: Some(task.agent.clone()),
                        model: Some(child.info.model.as_ref().unwrap_or(&task.model).clone()),
                    });
                    parents.push(task.session_id.clone());
                }
            }
            let descendants = children
                .iter()
                .map(|child| child.session_id.clone())
                .collect::<Vec<_>>();
            families.push((id.clone(), descendants));
            let owner = members
                .iter()
                .find(|row| row.session_id == *id.as_lossless())
                .and_then(|row| row.owner_session_id.as_ref())
                .map(|owner| session::Id::new(owner.clone()))
                .transpose()?;
            nodes.push(c::BoardNode {
                session_id: id.clone(),
                parent_session_id: (!is_master)
                    .then(|| owner.unwrap_or_else(|| group.master_session_id.clone())),
                role: if is_master {
                    c::BoardRole::Master
                } else {
                    c::BoardRole::Member
                },
                title: session.title.clone(),
                state: if index.activity.running.contains(id.as_lossless()) {
                    c::BoardNodeState::Running
                } else {
                    match latest_lifecycle(&snapshot, id.as_lossless())? {
                        Lifecycle::Unknown => c::BoardNodeState::Lost,
                        Lifecycle::Known(event) if event.as_ref().is_some_and(run_failed) => {
                            c::BoardNodeState::Failed
                        }
                        Lifecycle::Known(_) => c::BoardNodeState::Idle,
                    }
                },
                agent_id: session.agent.clone(),
                model: session.model.clone(),
            });
            nodes.extend(children);
        }
        let visible: BTreeSet<_> = nodes.iter().map(|node| node.session_id.clone()).collect();
        for node in &mut nodes {
            if node.role == c::BoardRole::Member
                && node
                    .parent_session_id
                    .as_ref()
                    .is_some_and(|parent| !visible.contains(parent))
            {
                node.parent_session_id = Some(group.master_session_id.clone());
            }
        }
        let completed = journal
            .tasks
            .values()
            .filter(|(task, _)| task.state == c::TaskState::Completed)
            .map(|(task, _)| &task.task_id)
            .collect::<BTreeSet<_>>();
        let mut tasks = Vec::with_capacity(journal.tasks.len());
        for (task, dispatched) in journal.tasks.values() {
            let mut task = task.as_ref().clone();
            if !terminal(task.state) {
                task.state = if task
                    .depends_on_task_ids
                    .iter()
                    .any(|id| !completed.contains(id))
                {
                    c::TaskState::Blocked
                } else if *dispatched
                    && snapshot
                        .get::<MessageTable>(&key(task.task_id.as_lossless()))?
                        .is_some()
                {
                    c::TaskState::Running
                } else {
                    c::TaskState::Queued
                };
            }
            tasks.push(task);
        }
        Ok((
            c::Board {
                group_id: group_id.clone(),
                nodes,
                tasks,
                handoffs: journal
                    .handoffs
                    .values()
                    .map(|entry| entry.as_ref().clone())
                    .collect(),
                reviews: Vec::new(),
            },
            scope,
            families,
            group.revision,
        ))
    }

    pub(super) fn registered_task(&self, id: &session_message::Id) -> Result<bool, Error> {
        Ok(self
            .0
            .coordination
            .client()
            .snapshot()?
            .get::<EventTable>(&key(receipt_id("recorded", id)?.as_lossless()))?
            .is_some())
    }

    pub async fn send_task(
        &self,
        caller: &session::Id,
        mut input: SendInput,
        options: TaskOptions,
    ) -> Result<SendResult, Error> {
        self.under_ownership(caller, async {
            if !(1..=32_000).contains(&input.text.len())
                || !(1..=120).contains(&options.title.len())
                || readable(&options.title).trim().is_empty()
                || options.dependencies.len() > c::MAX_MEMBERS
                || options.dependencies.iter().collect::<BTreeSet<_>>().len()
                    != options.dependencies.len()
            {
                return Err(Error::refused(
                    "Invalid Project task title, message or dependencies",
                ));
            }
            let scope = self.member_scope(caller, &input.session_id)?;
            let task_id = match input.message_id.take() {
                Some(id) => id,
                None => session_message::Id::from_event(&random_event_id()?),
            };
            let snapshot = self.0.coordination.client().snapshot()?;
            let journal = journal(&snapshot, &scope.group_id)?;
            let target = input.session_id.clone();
            let reconciled = if let Some(existing) = journal
                .tasks
                .iter()
                .find(|entry| entry.task.task_id == task_id)
            {
                if existing.task.session_id != target
                    || existing.task.owner_session_id != *caller
                    || existing.text != input.text
                    || existing.delivery.unwrap_or(Delivery::Queue)
                        != input.delivery.unwrap_or(Delivery::Queue)
                    || existing.model != input.model
                    || existing.task.title != options.title
                    || existing.task.depends_on_task_ids != options.dependencies
                {
                    return Err(Error::refused(
                        "Task identity is already used with different content",
                    ));
                }
                true
            } else {
                if !scope.active {
                    return Err(Error::refused(INACTIVE_MESSAGE));
                }
                if options
                    .dependencies
                    .iter()
                    .any(|id| !journal.tasks.iter().any(|entry| &entry.task.task_id == id))
                {
                    return Err(Error::refused(
                        "A dependency must name a previously recorded task in this Project",
                    ));
                }
                if !matches!(self.lookup(&target, &task_id)?, Lookup::Vacant) {
                    return Err(Error::refused("Message identity is already used"));
                }
                if let Some(model) = &input.model {
                    (self.0.validate_model)(target.clone(), model.clone()).await?;
                }
                let task = c::BoardTask {
                    task_id: task_id.clone(),
                    session_id: target.clone(),
                    owner_session_id: caller.clone(),
                    title: options.title,
                    depends_on_task_ids: options.dependencies,
                    state: c::TaskState::Queued,
                    result: None,
                };
                self.task_event(
                    &scope.group_id,
                    receipt_id("recorded", &task_id)?,
                    RECORDED,
                    ObjectEncoder::new()
                        .field("task", &task)
                        .field("text", &input.text)
                        .optional("delivery", &input.delivery)
                        .optional("model", &input.model)
                        .finish(),
                )
                .await?;
                false
            };
            let trigger = if reconciled {
                Trigger::Reconcile
            } else {
                Trigger::Recorded(&task_id)
            };
            self.advance_tasks(&scope.group_id, trigger).await?;
            self.0.coordination.invalidate(&scope.group_id)?;
            Ok(SendResult {
                session_id: target.clone(),
                message_id: task_id,
                state: self.state_of(&scope, &target).await?,
                reconciled,
            })
        })
        .await
    }

    async fn task_event(
        &self,
        group: &c::GroupId,
        id: EventId,
        kind: &'static str,
        data: JsonValue,
    ) -> Result<(), Error> {
        let event = NewEvent {
            id: id.into_lossless(),
            aggregate_id: group.as_lossless().clone(),
            created: chrono::Utc::now().timestamp_millis(),
            type_: kind.into(),
            data,
        };
        self.0
            .coordination
            .client()
            .submit(move |tx| match store::append(tx, &event, None)? {
                store::Append::Appended(_) => Ok(()),
                _ => Err(ycoding_store::Error::Rejected(
                    "duplicate Project task receipt",
                )),
            })?
            .await?;
        Ok(())
    }

    async fn settle_assignment(
        &self,
        group: &c::GroupId,
        task: &mut c::BoardTask,
        state: c::TaskState,
        result: Option<c::TaskResult>,
    ) -> Result<(), Error> {
        self.task_event(
            group,
            receipt_id("settled", &task.task_id)?,
            SETTLED,
            ObjectEncoder::new()
                .field("taskID", &task.task_id)
                .field("state", &state)
                .optional("result", &result)
                .finish(),
        )
        .await?;
        self.forget_shutdown_assignment(&task.task_id);
        task.state = state;
        task.result = result;
        Ok(())
    }

    pub(super) async fn return_member_tasks(
        &self,
        group: &c::GroupId,
        member: &session::Id,
    ) -> Result<(), Error> {
        let snapshot = self.0.coordination.client().snapshot()?;
        for mut entry in journal(&snapshot, group)?
            .tasks
            .into_iter()
            .filter(|entry| entry.task.session_id == *member && !terminal(entry.task.state))
        {
            let result = c::TaskResult {
                message_id: None,
                summary: Some(
                    "The member was removed from the Project; this task is back with the Master"
                        .into(),
                ),
            };
            self.settle_assignment(
                group,
                &mut entry.task,
                c::TaskState::Cancelled,
                Some(result),
            )
            .await?;
        }
        Ok(())
    }

    pub(super) fn advance_tasks<'a>(
        &'a self,
        group_id: &'a c::GroupId,
        trigger: Trigger<'a>,
    ) -> impl std::future::Future<Output = Result<bool, Error>> + Send + 'a {
        Box::pin(self.advance_tasks_inner(group_id, trigger))
    }

    fn forget_shutdown_assignment(&self, id: &session_message::Id) {
        self.0
            .shutdown_assignments
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    fn ready_after_shutdown(
        &self,
        snapshot: &Snapshot,
        group_id: &c::GroupId,
        task: &c::BoardTask,
        trigger: &Trigger<'_>,
    ) -> Result<bool, Error> {
        let prior = match trigger {
            Trigger::Recorded(id) if *id == &task.task_id => None,
            Trigger::Change => {
                let assignments = self
                    .0
                    .shutdown_assignments
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let Some((group, interruption)) = assignments.get(&task.task_id) else {
                    return Ok(false);
                };
                if group != group_id {
                    return Ok(false);
                }
                Some(interruption.clone())
            }
            _ => return Ok(false),
        };
        let target = &task.session_id;
        let Some(event) = IndexedEvents::new(
            snapshot,
            target.as_lossless(),
            interrupted::LIFECYCLE_TYPES,
            IndexOrder::Descending,
            |_| None,
        )
        .next()?
        else {
            return Ok(false);
        };
        let JsonValue::Object(data) = event.data else {
            return Ok(false);
        };
        if event.type_.as_str() != Some("session.execution.interrupted.1")
            || data.get(&"reason".into()) != Some(&JsonValue::String("shutdown".into()))
            || prior.as_ref().is_some_and(|id| *id != event.id)
            || interrupted::requires_repair(snapshot, target.as_lossless())?
            || self
                .0
                .sessions
                .index_snapshot()?
                .has_any_open_review_in_family(target.as_lossless())
            || matches!(history::latest(snapshot, target, "user")?, Some(session_message::Info::User(user)) if user.time.consumed.is_none())
            || Self::uncertain_work(snapshot, target)?
        {
            return Ok(false);
        }
        if prior.is_none() {
            self.0
                .shutdown_assignments
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(task.task_id.clone(), (group_id.clone(), event.id));
        }
        Ok(true)
    }

    async fn advance_tasks_inner(
        &self,
        group_id: &c::GroupId,
        trigger: Trigger<'_>,
    ) -> Result<bool, Error> {
        let group = self.0.coordination.get(group_id)?;
        let snapshot = self.0.coordination.client().snapshot()?;
        let mut journal = journal(&snapshot, group_id)?;
        let mut busy = BTreeSet::new();
        let mut changed = false;
        for entry in journal
            .tasks
            .iter_mut()
            .filter(|entry| entry.dispatched && !terminal(entry.task.state))
        {
            if let Some((state, result)) = self.assignment_outcome(&snapshot, &entry.task)? {
                changed = true;
                self.settle_assignment(group_id, &mut entry.task, state, result)
                    .await?;
            } else {
                busy.insert(entry.task.session_id.clone());
            }
        }
        let completed = completed(&journal.tasks);
        for Assignment {
            mut task,
            text,
            delivery,
            model,
            ..
        } in journal
            .tasks
            .into_iter()
            .filter(|entry| !entry.dispatched && !terminal(entry.task.state))
        {
            let owner = &task.owner_session_id;
            let target = &task.session_id;
            let current = match self.member_scope(owner, target) {
                Ok(current)
                    if current.group_id == *group_id
                        && current.master_session_id == group.master_session_id =>
                {
                    current
                }
                Ok(_) | Err(Error::Refused(_)) => {
                    changed = true;
                    self.settle_assignment(group_id, &mut task, c::TaskState::Cancelled, None)
                        .await?;
                    continue;
                }
                Err(error) => return Err(error),
            };
            let Some(row) = snapshot.get::<SessionTable>(&key(target.as_lossless()))? else {
                changed = true;
                self.settle_assignment(group_id, &mut task, c::TaskState::Cancelled, None)
                    .await?;
                continue;
            };
            if row.time_archived.is_some() {
                changed = true;
                self.settle_assignment(group_id, &mut task, c::TaskState::Cancelled, None)
                    .await?;
                continue;
            }
            if !current.active
                || row.revert.is_some()
                || self.0.execution.is_active(target)
                || self.0.sessions.has_pending(target)?
                || (row.time_suspended.is_some()
                    && !self.ready_after_shutdown(&snapshot, group_id, &task, &trigger)?)
                || task
                    .depends_on_task_ids
                    .iter()
                    .any(|id| !completed.contains(id))
                || busy.contains(target)
                || self.send_gate(&current, owner, target).await?.is_some()
                || !self
                    .family_pending(&current, owner, target)
                    .await?
                    .is_empty()
            {
                continue;
            }
            if !matches!(self.lookup(target, &task.task_id)?, Lookup::Vacant) {
                changed = true;
                self.settle_assignment(group_id, &mut task, c::TaskState::Cancelled, None)
                    .await?;
                continue;
            }
            if let Some(model) = &model
                && let Err(error) = (self.0.validate_model)(target.clone(), model.clone()).await
            {
                let result = c::TaskResult {
                    message_id: None,
                    summary: Some(clip(&error.to_string().into())),
                };
                changed = true;
                self.settle_assignment(group_id, &mut task, c::TaskState::Failed, Some(result))
                    .await?;
                continue;
            }
            changed = true;
            self.task_event(
                group_id,
                receipt_id("dispatched", &task.task_id)?,
                DISPATCHED,
                ObjectEncoder::new().field("taskID", &task.task_id).finish(),
            )
            .await?;
            self.forget_shutdown_assignment(&task.task_id);
            let input = SendInput {
                session_id: target.clone(),
                text,
                delivery,
                message_id: Some(task.task_id.clone()),
                model,
            };
            if let Err(error) = self
                .admit_send(
                    &current,
                    owner,
                    input,
                    task.task_id.clone(),
                    receipt_id("admitted", &task.task_id)?,
                )
                .await
            {
                if self
                    .0
                    .coordination
                    .client()
                    .snapshot()?
                    .get::<EventTable>(&key(receipt_id("admitted", &task.task_id)?.as_lossless()))?
                    .is_none()
                {
                    let result = c::TaskResult {
                        message_id: None,
                        summary: Some(clip(&error.to_string().into())),
                    };
                    self.settle_assignment(group_id, &mut task, c::TaskState::Failed, Some(result))
                        .await?;
                } else {
                    return Err(error);
                }
            } else {
                busy.insert(target.clone());
            }
        }
        Ok(changed)
    }

    fn assignment_outcome(
        &self,
        snapshot: &Snapshot,
        task: &c::BoardTask,
    ) -> Result<Option<(c::TaskState, Option<c::TaskResult>)>, Error> {
        let Some(admission) =
            snapshot
                .get::<EventTable>(&key(receipt_id("admitted", &task.task_id)?.as_lossless()))?
        else {
            return Ok(Some((
                c::TaskState::Failed,
                Some(c::TaskResult {
                    message_id: None,
                    summary: Some("Dispatch could not be verified; task was not replayed".into()),
                }),
            )));
        };
        let prefix = key(task.session_id.as_lossless());
        let lower = ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(task.session_id.as_lossless()),
            ycoding_store::KeyPart::I64(admission.seq),
        ]);
        let mut promoted = false;
        let mut started = false;
        let mut assistant = None;
        let mut after = None;
        loop {
            let page = crate::skip::index_page::<EventTable>(
                snapshot,
                "event_aggregate_seq_idx",
                IndexQuery {
                    lower: Bound::Excluded(&lower),
                    ..range(&prefix, after.as_ref())
                },
                "Project assignments",
            )?;
            for event in page.records {
                let path = JsonPath::default();
                match event.type_.as_str() {
                    Some("session.execution.started.1") => started = true,
                    Some("session.input.promoted.1") => {
                        let object = ObjectDecoder::new(&event.data, &path)?;
                        let id: session_message::Id = object.field("inputID")?;
                        if id == task.task_id {
                            promoted = true;
                        } else if promoted
                            && !snapshot
                                .get::<AdmissionReceiptTable>(&key(id.as_lossless()))?
                                .is_some_and(|receipt| {
                                    receipt.session_id == *task.session_id.as_lossless()
                                        && receipt.admitted_seq < event.seq
                                        && receipt.type_.as_str() == Some("synthetic")
                                })
                        {
                            return Ok(Some((c::TaskState::Cancelled, None)));
                        }
                    }
                    Some("session.step.ended.1") if promoted => {
                        assistant = ObjectDecoder::new(&event.data, &path)?
                            .optional::<session_message::Id>("assistantMessageID")?
                    }
                    Some("session.execution.succeeded.1") if promoted => {
                        let result = if let Some(id) = assistant {
                            let summary = match self.0.sessions.message(&id)? {
                                Some((session, session_message::Info::Assistant(message)))
                                    if session == task.session_id =>
                                {
                                    let text =
                                        crate::session::runner::unfinished_ending::excerpt_text(
                                            &message,
                                        );
                                    (!text.is_empty()).then(|| clip(&text))
                                }
                                _ => None,
                            };
                            Some(c::TaskResult {
                                message_id: Some(id),
                                summary,
                            })
                        } else {
                            None
                        };
                        return Ok(Some((c::TaskState::Completed, result)));
                    }
                    Some("session.execution.failed.1") if promoted || started => {
                        let error: ycoding_schema::session_error::Error =
                            ObjectDecoder::new(&event.data, &path)?.field("error")?;
                        if promoted || error.r#type.as_str() != Some("interrupted") {
                            return Ok(Some((
                                c::TaskState::Failed,
                                Some(c::TaskResult {
                                    message_id: assistant,
                                    summary: Some(clip(&error.message)),
                                }),
                            )));
                        }
                        started = false;
                    }
                    Some("session.execution.interrupted.1") if started || promoted => {
                        return Ok(Some((c::TaskState::Cancelled, None)));
                    }
                    _ => {}
                }
            }
            let Some(next) = page.next else { break };
            after = Some(next);
        }
        Ok(None)
    }

    pub(super) async fn board_changed(&self, id: &session::Id, advance: bool) -> Result<(), Error> {
        let root = self.root_of(id)?;
        let scope = match self.0.coordination.scope_of(&root)? {
            Some(scope) => Some(scope),
            None => self.0.coordination.member_of(&root)?,
        };
        let Some(scope) = scope else {
            return Ok(());
        };
        self.0.coordination.invalidate(&scope.group_id)?;
        if advance {
            let advanced = self
                .0
                .coordination
                .with_ownership(
                    &scope.group_id,
                    self.advance_tasks(&scope.group_id, Trigger::Change),
                )
                .await;
            // An error after dispatch may also leave new durable receipts.
            if !matches!(advanced, Ok(false)) {
                self.0.coordination.invalidate(&scope.group_id)?;
            }
            advanced?;
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
pub(crate) struct Boards(CowBTreeMap<LosslessString, Option<Arc<BoardView>>>);

#[derive(Clone, Default)]
pub(super) struct BoardView {
    pub(super) successes: CowBTreeMap<i64, session_message::Id>,
    tasks: CowBTreeMap<i64, (Arc<c::BoardTask>, bool)>,
    positions: CowBTreeMap<session_message::Id, i64>,
    workers: BTreeMap<session::Id, WorkerTasks>,
    owners: BTreeMap<session::Id, Option<session::Id>>,
    handoffs: CowBTreeMap<i64, Arc<c::BoardHandoff>>,
    pub(super) last: Option<i64>,
}

#[derive(Clone, Default)]
struct WorkerTasks {
    first: i64,
    latest: i64,
    pending: crate::session::cow_btree::CowBTreeSet<i64>,
}

impl Boards {
    pub(super) fn for_work(&self, id: &c::GroupId) -> Result<&BoardView, Error> {
        self.0
            .get(id.as_lossless())
            .and_then(Option::as_deref)
            .ok_or_else(|| Error::refused("Project Board projection unavailable"))
    }

    pub(crate) fn tracks(kind: &str) -> bool {
        matches!(
            kind,
            "coordination.group.created.2"
                | RECORDED
                | DISPATCHED
                | SETTLED
                | "coordination.member.owner.changed.1"
                | "coordination.group.changed.1"
                | "coordination.group.deleted.1"
        )
    }

    pub(crate) fn load(
        &mut self,
        snapshot: &Snapshot,
        id: &LosslessString,
    ) -> Result<(), ycoding_store::Error> {
        let mut view = BoardView::default();
        match view.load(snapshot, id, |_| Ok(())) {
            Ok(()) => {
                self.0.insert(id.clone(), Some(Arc::new(view)));
            }
            Err(Error::Store(error)) => return Err(error),
            Err(_) => self.fail(id),
        }
        Ok(())
    }

    fn fail(&mut self, id: &LosslessString) {
        tracing::error!("Project Board event could not be projected");
        self.0.insert(id.clone(), None);
    }

    pub(crate) fn observe(&mut self, event: &Event) {
        let group = &event.aggregate_id;
        if event.type_.as_str() == Some("coordination.group.deleted.1") {
            self.0.remove(group);
            return;
        }
        if !self.0.contains_key(group) {
            self.0.insert(group.clone(), Some(Arc::default()));
        }
        if let Some(Some(board)) = self.0.get_mut(group)
            && Arc::make_mut(board).apply(event).is_err()
        {
            self.fail(group);
        }
    }
}

impl BoardView {
    pub(super) fn worker_task(&self, id: &session::Id) -> Option<(&c::BoardTask, bool)> {
        let worker = self.workers.get(id)?;
        let position = worker.pending.first().unwrap_or(&worker.latest);
        self.tasks
            .get(position)
            .map(|(task, dispatched)| (task.as_ref(), *dispatched))
    }

    pub(super) fn current_task(&self, id: &session_message::Id) -> Option<&c::BoardTask> {
        let position = self.positions.get(id)?;
        let (task, _) = self.tasks.get(position)?;
        (*position >= self.workers.get(&task.session_id)?.first).then_some(task)
    }

    pub(super) fn task(&self, id: &str) -> Result<(i64, &c::BoardTask), Error> {
        let id = session_message::Id::new(id)?;
        self.positions
            .get(&id)
            .and_then(|seq| self.tasks.get(seq).map(|(task, _)| (*seq, task.as_ref())))
            .ok_or_else(|| Error::refused("Unknown task in this Project"))
    }

    fn load(
        &mut self,
        snapshot: &Snapshot,
        group: &LosslessString,
        mut input: impl FnMut(&Event) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let prefix = key(group);
        let mut after = None;
        loop {
            let page = crate::skip::index_page::<EventTable>(
                snapshot,
                "event_aggregate_seq_idx",
                range(&prefix, after.as_ref()),
                "Project tasks",
            )?;
            for event in page.records {
                let applied = (|| -> Result<(), Error> {
                    if event.type_.as_str() == Some(RECORDED) {
                        input(&event)?;
                    }
                    self.apply(&event)
                })();
                match applied {
                    Err(Error::InvalidInput(_)) => {
                        crate::skip::report("Project tasks", "", crate::skip::UNUSABLE)
                    }
                    applied => applied?,
                }
            }
            let Some(next) = page.next else {
                return Ok(());
            };
            after = Some(next);
        }
    }

    fn apply(&mut self, event: &Event) -> Result<(), Error> {
        if self.last.is_some_and(|seq| seq >= event.seq) {
            return Ok(());
        }
        let path = JsonPath::default();
        match event.type_.as_str() {
            Some(RECORDED) => {
                let object = ObjectDecoder::new(&event.data, &path)?;
                let task: c::BoardTask = object.field("task")?;
                let worker = self
                    .workers
                    .entry(task.session_id.clone())
                    .or_insert_with(|| WorkerTasks {
                        first: event.seq,
                        ..WorkerTasks::default()
                    });
                worker.latest = event.seq;
                worker.pending.insert(event.seq);
                self.positions.insert(task.task_id.clone(), event.seq);
                self.tasks.insert(event.seq, (Arc::new(task), false));
            }
            Some(DISPATCHED | SETTLED) => {
                let object = ObjectDecoder::new(&event.data, &path)?;
                let id: session_message::Id = object.field("taskID")?;
                if let Some(position) = self.positions.get(&id)
                    && let Some((task, dispatched)) = self.tasks.get_mut(position)
                {
                    if event.type_.as_str() == Some(DISPATCHED) {
                        *dispatched = true;
                    } else {
                        let task = Arc::make_mut(task);
                        task.state = object.field("state")?;
                        if let Some(worker) = self.workers.get_mut(&task.session_id) {
                            worker.pending.remove(position);
                        }
                        if task.state == c::TaskState::Completed {
                            self.successes.insert(event.seq, id);
                        }
                        task.result = object.optional("result")?;
                    }
                }
            }
            Some("coordination.member.owner.changed.1") => {
                let change = c::OwnerChangedData::decode(&event.data)?;
                let previous = self
                    .owners
                    .insert(change.session_id.clone(), change.owner_session_id.clone())
                    .flatten();
                self.handoffs.insert(
                    event.seq,
                    Arc::new(c::BoardHandoff {
                        session_id: change.session_id,
                        from_session_id: previous,
                        to_session_id: change.owner_session_id,
                        time: NonNegativeInt::new(event.created)?,
                    }),
                );
            }
            Some("coordination.group.changed.1") => {
                let current = c::Snapshot::decode(&event.data)?;
                self.workers
                    .retain(|id, _| current.member_session_ids.contains(id));
                self.owners
                    .retain(|id, _| current.member_session_ids.contains(id));
            }
            _ => {}
        }
        self.last = Some(event.seq);
        Ok(())
    }
}

fn journal(snapshot: &Snapshot, group: &c::GroupId) -> Result<Journal, Error> {
    let mut view = BoardView::default();
    let mut inputs = Vec::new();
    view.load(snapshot, group.as_lossless(), |event| {
        let path = JsonPath::default();
        let object = ObjectDecoder::new(&event.data, &path)?;
        inputs.push((
            object.field("text")?,
            object.optional("delivery")?,
            object.optional("model")?,
        ));
        Ok(())
    })?;
    let tasks = view
        .tasks
        .values()
        .zip(inputs)
        .map(|((task, dispatched), (text, delivery, model))| Assignment {
            task: task.as_ref().clone(),
            dispatched: *dispatched,
            text,
            delivery,
            model,
        })
        .collect();
    Ok(Journal { tasks })
}

fn range<'a>(prefix: &'a [u8], after: Option<&'a ycoding_store::IndexCursor>) -> IndexQuery<'a> {
    IndexQuery {
        lower: Bound::Unbounded,
        upper: Bound::Unbounded,
        prefix: Some(prefix),
        order: IndexOrder::Ascending,
        after,
        limit: 128,
    }
}

fn receipt_id(kind: &str, id: &session_message::Id) -> Result<EventId, Error> {
    let units = id
        .as_lossless()
        .code_units()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let hash: String = digest::digest(&digest::SHA256, &units)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(EventId::new(format!("evt_project_task_{kind}_{hash}"))?)
}

fn completed(entries: &[Assignment]) -> BTreeSet<session_message::Id> {
    entries
        .iter()
        .filter(|entry| entry.task.state == c::TaskState::Completed)
        .map(|entry| entry.task.task_id.clone())
        .collect()
}

pub(super) fn terminal(state: c::TaskState) -> bool {
    matches!(
        state,
        c::TaskState::Completed | c::TaskState::Failed | c::TaskState::Cancelled
    )
}
