use super::{
    autonomy,
    context_manifest::{ProtectedStateEntry, ProtectedStateSource},
    key,
    orchestration::{self, Rendered, TEAM_OBSERVATION_BYTES},
    prompt_cache::{canonical_json, sha256},
};
use std::ops::Bound;
use ycoding_ai::llm::Message;
use ycoding_schema::{
    DomainEncode, JsonObject, JsonValue, LosslessString, permission::Ruleset,
    schema::NonNegativeInt, session, session_orchestration,
};
use ycoding_store::{
    Client, Error, IndexEntry, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec, Write,
    session::{
        EventTable, InstructionStateTable, PendingTable, Session, SessionTable, Task, TaskTable,
        Todo, TodoStateTable, TodoTable,
    },
    tuple_key,
};

pub const AUTHORITATIVE_STATE_PREFIX: &str = "Authoritative current Session state (JSON):";

const GUARDRAIL_STABLE_ATTEMPTS: usize = 16;

const INSTRUCTION_EVENTS: &[&str] = &[
    "session.instructions.updated.2",
    "session.compaction.ended.1",
    "session.compaction.ended.2",
    "session.moved.1",
    "session.revert.committed.1",
];
const PENDING_EVENTS: &[&str] = &[
    "session.input.admitted.1",
    "session.input.withdrawn.1",
    "session.input.steered.1",
    "session.input.promoted.1",
    "session.compaction.admitted.1",
    "session.compaction.ended.1",
    "session.compaction.failed.1",
];
const PERMISSION_EVENTS: &[&str] = &["session.created.2", "session.forked.2"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub sequence: u64,
    pub digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatabaseSources {
    pub instructions: Source,
    pub todos: Source,
    pub goal: Source,
    pub autonomy: Source,
    pub permissions: Source,
    pub pending_work: Source,
    pub orchestration: Source,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sources {
    pub instructions: Source,
    pub todos: Source,
    pub goal: Source,
    pub autonomy: Source,
    pub permissions: Source,
    pub guardrails: Source,
    pub pending_work: Source,
    pub orchestration: Source,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoItem {
    pub content: String,
    pub status: String,
    pub priority: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DatabaseCapture {
    pub autonomy: autonomy::State,
    pub execution: autonomy::ExecutionMode,
    pub permission_ceiling: Ruleset,
    pub todos: Vec<TodoItem>,
    pub sources: DatabaseSources,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LiveState {
    pub rendered: Message,
    pub text: String,
    pub execution: autonomy::ExecutionMode,
    pub approve_for_me_notice: Option<&'static str>,
    pub team_view: Option<Rendered>,
    pub sources: Sources,
}

impl LiveState {
    pub fn model_text(&self) -> String {
        match self.approve_for_me_notice {
            Some(notice) => format!("{}\n\n{}\n\n{notice}", self.text, self.execution.notice()),
            None => format!("{}\n\n{}", self.text, self.execution.notice()),
        }
    }
}

#[derive(Debug)]
pub enum LoadError<E> {
    Store(Error),
    Guardrail(E),
}

pub fn protected_state(sources: &Sources) -> Vec<ProtectedStateEntry> {
    [
        (ProtectedStateSource::Instructions, &sources.instructions),
        (ProtectedStateSource::Todos, &sources.todos),
        (ProtectedStateSource::Goal, &sources.goal),
        (ProtectedStateSource::Autonomy, &sources.autonomy),
        (ProtectedStateSource::Permissions, &sources.permissions),
        (ProtectedStateSource::Guardrails, &sources.guardrails),
        (ProtectedStateSource::PendingWork, &sources.pending_work),
        (ProtectedStateSource::Orchestration, &sources.orchestration),
    ]
    .into_iter()
    .map(|(source, value)| entry(source, value))
    .collect()
}

pub fn database_protected_state(sources: &DatabaseSources) -> Vec<ProtectedStateEntry> {
    [
        (ProtectedStateSource::Instructions, &sources.instructions),
        (ProtectedStateSource::Todos, &sources.todos),
        (ProtectedStateSource::Goal, &sources.goal),
        (ProtectedStateSource::Autonomy, &sources.autonomy),
        (ProtectedStateSource::Permissions, &sources.permissions),
        (ProtectedStateSource::PendingWork, &sources.pending_work),
        (ProtectedStateSource::Orchestration, &sources.orchestration),
    ]
    .into_iter()
    .map(|(source, value)| entry(source, value))
    .collect()
}

pub fn capture(snapshot: &Snapshot, id: &session::Id) -> Result<DatabaseCapture, Error> {
    read(&mut Reader::Snapshot(snapshot), id).map(|(capture, _)| capture)
}

pub fn capture_in(tx: &mut Write<'_>, id: &session::Id) -> Result<DatabaseCapture, Error> {
    read(&mut Reader::Transaction(tx), id).map(|(capture, _)| capture)
}

/// Whether every listed source still has the state it had when `entries` were read.
pub(super) fn unchanged_in(
    tx: &mut Write<'_>,
    id: &session::Id,
    entries: &[ProtectedStateEntry],
) -> Result<bool, Error> {
    let owner = key(id.as_lossless());
    let Some(session) = tx.get::<SessionTable>(&owner)? else {
        return Ok(false);
    };
    let reader = &mut Reader::Transaction(tx);
    let autonomy = current_autonomy(reader, id, &session)?;
    for entry in entries {
        let current = match entry.source {
            ProtectedStateSource::Guardrails => continue,
            ProtectedStateSource::Todos => (
                reader
                    .get::<TodoStateTable>(&owner)?
                    .map_or(Ok(0), |state| revision(state.revision))?,
                None,
            ),
            ProtectedStateSource::Goal => (
                revision(session.autonomy_revision)?,
                Some(digest(&goal_json(&autonomy))),
            ),
            ProtectedStateSource::Autonomy => (
                revision(session.autonomy_revision)?,
                Some(digest(&autonomy.encode())),
            ),
            ProtectedStateSource::Permissions => (
                latest_sequence(reader, id, PERMISSION_EVENTS)?,
                Some(digest(&permission_ceiling(&session)?.encode())),
            ),
            ProtectedStateSource::Instructions => {
                (latest_sequence(reader, id, INSTRUCTION_EVENTS)?, None)
            }
            ProtectedStateSource::PendingWork => {
                (latest_sequence(reader, id, PENDING_EVENTS)?, None)
            }
            ProtectedStateSource::Orchestration => {
                (revision(session.orchestration_revision)?, None)
            }
        };
        let read = i64::try_from(current.0).unwrap_or(i64::MAX);
        if entry.revision.get() != read
            || current
                .1
                .is_some_and(|digest| entry.digest.as_str() != Some(digest.as_str()))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn load<E>(
    client: &Client,
    id: &session::Id,
    guardrails: impl FnMut() -> Result<Source, E>,
) -> Result<LiveState, LoadError<E>> {
    load_with_shell_jobs(client, id, guardrails, None)
}

pub(super) fn load_with_shell_jobs<E>(
    client: &Client,
    id: &session::Id,
    mut guardrails: impl FnMut() -> Result<Source, E>,
    shell_jobs: Option<&JsonValue>,
) -> Result<LiveState, LoadError<E>> {
    for _ in 0..GUARDRAIL_STABLE_ATTEMPTS {
        let before = guardrails().map_err(LoadError::Guardrail)?;
        let snapshot = client.snapshot().map_err(LoadError::Store)?;
        let (capture, tasks) =
            read(&mut Reader::Snapshot(&snapshot), id).map_err(LoadError::Store)?;
        let current = guardrails().map_err(LoadError::Guardrail)?;
        if before != current {
            continue;
        }
        let mut tasks = tasks
            .iter()
            .map(|row| {
                let mut task = orchestration::task_from_row(row)?;
                super::review_fold::present_task(&snapshot, &mut task)?;
                Ok(task)
            })
            .collect::<Result<Vec<_>, Error>>()
            .map_err(LoadError::Store)?;
        let partial = recent_outcomes(&snapshot, id, &mut tasks).map_err(LoadError::Store)?;
        return render(capture, &tasks, current, shell_jobs, partial).map_err(LoadError::Store);
    }
    Err(LoadError::Store(Error::Domain {
        kind: "live_state.unstable",
        message: "Guardrail state kept changing while live state was read",
    }))
}

fn recent_outcomes(
    snapshot: &Snapshot,
    id: &session::Id,
    tasks: &mut Vec<session_orchestration::Task>,
) -> Result<bool, Error> {
    let mut partial = false;
    for state in orchestration::TERMINAL {
        let prefix = tuple_key(&[
            KeyPart::String(id.as_lossless()),
            KeyPart::String(&state.into()),
        ]);
        let page = crate::skip::index_page::<TaskTable>(
            snapshot,
            "session_task_parent_state_updated_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: None,
                limit: orchestration::MAX_OBSERVED_TERMINAL_CHILDREN + 1,
            },
            STAGE,
        )?;
        partial |= page.next.is_some() || page.skipped > 0;
        for mut row in page.records {
            let Some(session) =
                crate::skip::get::<SessionTable>(snapshot, &key(&row.session_id), STAGE)?
            else {
                continue;
            };
            if session.time_archived.is_some() || session.time_removed.is_some() {
                continue;
            }
            if let Some(model) = session.model {
                row.model = model;
            }
            tasks.push(orchestration::task_from_row(&row)?);
        }
    }
    Ok(partial)
}

fn render(
    capture: DatabaseCapture,
    tasks: &[session_orchestration::Task],
    guardrails: Source,
    shell_jobs: Option<&JsonValue>,
    partial: bool,
) -> Result<LiveState, Error> {
    let state = object([
        (
            "todos",
            JsonValue::Array(
                capture
                    .todos
                    .iter()
                    .map(|todo| {
                        object([
                            ("content", string(&todo.content)),
                            ("status", string(&todo.status)),
                            ("priority", string(&todo.priority)),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("autonomy", capture.autonomy.encode()),
        ("permissionCeiling", capture.permission_ceiling.encode()),
    ]);
    let text = [
        Some(format!(
            "{AUTHORITATIVE_STATE_PREFIX}\n{}",
            canonical_json(&state)
        )),
        capture.autonomy.goal_reminder(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n\n");
    let team_view = (!tasks.is_empty() || shell_jobs.is_some()).then(|| {
        orchestration::render_observation(tasks, TEAM_OBSERVATION_BYTES, shell_jobs, partial)
    });
    let mut rendered = Message::system(text.as_str());
    rendered.volatile = true;
    let approve_for_me_notice = capture.autonomy.approve_for_me_notice();
    let sources = capture.sources;
    Ok(LiveState {
        rendered,
        text,
        execution: capture.execution,
        approve_for_me_notice,
        team_view,
        sources: Sources {
            instructions: sources.instructions,
            todos: sources.todos,
            goal: sources.goal,
            autonomy: sources.autonomy,
            permissions: sources.permissions,
            guardrails,
            pending_work: sources.pending_work,
            orchestration: sources.orchestration,
        },
    })
}

const STAGE: &str = "session live state";

fn read(
    reader: &mut Reader<'_, '_>,
    id: &session::Id,
) -> Result<(DatabaseCapture, Vec<Task>), Error> {
    let session = reader
        .get::<SessionTable>(&key(id.as_lossless()))?
        .ok_or(Error::Domain {
            kind: "not_found",
            message: "Session not found",
        })?;
    let prefix = key(id.as_lossless());
    let mut todos = reader.range::<TodoTable>(
        "session_todo_session_idx",
        &prefix,
        IndexOrder::Ascending,
        usize::MAX,
    )?;
    todos.sort_by_key(|row| row.position);
    let todo_state = reader.get::<TodoStateTable>(&prefix)?;
    let instruction_state = reader.get::<InstructionStateTable>(&prefix)?;
    let pending = reader.range::<PendingTable>(
        "session_pending_session_admitted_seq_idx",
        &prefix,
        IndexOrder::Ascending,
        usize::MAX,
    )?;
    let mut tasks = Vec::new();
    for state in super::completion::ACTIVE_TASKS {
        let active = tuple_key(&[
            KeyPart::String(id.as_lossless()),
            KeyPart::String(&state.into()),
        ]);
        tasks.extend(reader.range::<TaskTable>(
            "session_task_parent_state_updated_idx",
            &active,
            IndexOrder::Ascending,
            usize::MAX,
        )?);
    }
    tasks.sort_by(|left, right| left.session_id.cmp(&right.session_id));
    for task in &mut tasks {
        if let Some(model) = reader
            .get::<SessionTable>(&key(&task.session_id))
            .or_else(|error| {
                if error.stops_start() {
                    Err(error)
                } else {
                    Ok(None)
                }
            })?
            .and_then(|session| session.model)
        {
            task.model = model;
        }
    }
    let instruction_sequence = latest_sequence(reader, id, INSTRUCTION_EVENTS)?;
    let pending_sequence = latest_sequence(reader, id, PENDING_EVENTS)?;
    let permission_sequence = latest_sequence(reader, id, PERMISSION_EVENTS)?;

    let autonomy = current_autonomy(reader, id, &session)?;
    let execution = autonomy.execution_mode();
    let permission_ceiling = permission_ceiling(&session)?;
    let autonomy_revision = revision(session.autonomy_revision)?;
    let todo_digest = match &todo_state {
        Some(state) => state
            .digest
            .to_utf8()
            .map_err(|error| Error::Record(Box::new(error)))?,
        None => digest(&JsonValue::Array(
            todos
                .iter()
                .map(|todo| {
                    object([
                        ("content", JsonValue::String(todo.content.clone())),
                        ("status", JsonValue::String(todo.status.clone())),
                        ("priority", JsonValue::String(todo.priority.clone())),
                        ("position", JsonValue::Number(todo.position as f64)),
                    ])
                })
                .collect(),
        )),
    };
    let sources = DatabaseSources {
        instructions: Source {
            sequence: instruction_sequence,
            digest: digest(
                instruction_state
                    .as_ref()
                    .map_or(&JsonValue::Object(JsonObject::new()), |state| {
                        state.current_values.value()
                    }),
            ),
        },
        todos: Source {
            sequence: todo_state
                .as_ref()
                .map_or(Ok(0), |state| revision(state.revision))?,
            digest: todo_digest,
        },
        goal: Source {
            sequence: autonomy_revision,
            digest: digest(&goal_json(&autonomy)),
        },
        autonomy: Source {
            sequence: autonomy_revision,
            digest: digest(&autonomy.encode()),
        },
        permissions: Source {
            sequence: permission_sequence,
            digest: digest(&permission_ceiling.encode()),
        },
        pending_work: Source {
            sequence: pending_sequence,
            digest: digest(&JsonValue::Array(
                pending
                    .iter()
                    .map(|row| {
                        object([
                            ("id", JsonValue::String(row.id.clone())),
                            ("type", JsonValue::String(row.type_.clone())),
                            (
                                "delivery",
                                row.delivery
                                    .clone()
                                    .map_or(JsonValue::Null, JsonValue::String),
                            ),
                            ("admittedSeq", JsonValue::Number(row.admitted_seq as f64)),
                        ])
                    })
                    .collect(),
            )),
        },
        orchestration: Source {
            sequence: revision(session.orchestration_revision)?,
            digest: digest(&JsonValue::Array(
                tasks
                    .iter()
                    .map(|task| {
                        object([
                            ("sessionID", JsonValue::String(task.session_id.clone())),
                            ("revision", JsonValue::Number(task.revision as f64)),
                        ])
                    })
                    .collect(),
            )),
        },
    };
    Ok((
        DatabaseCapture {
            autonomy,
            execution,
            permission_ceiling,
            todos: todos
                .iter()
                .filter_map(|todo| {
                    todo_item(todo)
                        .inspect_err(|_| {
                            crate::skip::report(
                                STAGE,
                                &crate::skip::item(&key(id.as_lossless())),
                                crate::skip::UNUSABLE,
                            )
                        })
                        .ok()
                })
                .collect(),
            sources,
        },
        tasks,
    ))
}

fn revision(value: i64) -> Result<u64, Error> {
    u64::try_from(value).map_err(|_| Error::Rejected("negative live-state revision"))
}

fn permission_ceiling(session: &Session) -> Result<Ruleset, Error> {
    Ok(orchestration::inherit_permission_ceiling(
        None,
        session
            .permission
            .as_ref()
            .map(|document| document.domain())
            .transpose()?
            .as_ref(),
    ))
}

fn current_autonomy(
    reader: &mut Reader<'_, '_>,
    id: &session::Id,
    session: &Session,
) -> Result<autonomy::State, Error> {
    let mut autonomy = autonomy::State::read(session.autonomy.as_ref());
    let root = super::family::root(
        &mut match reader {
            Reader::Snapshot(snapshot) => super::family::Reader::Snapshot(snapshot),
            Reader::Transaction(tx) => super::family::Reader::Transaction(tx),
        },
        id.as_lossless(),
    )?;
    if let Some(root) = root.filter(|root| root != id.as_lossless())
        && let Some(mode) = reader
            .get::<SessionTable>(&key(&root))?
            .and_then(|row| autonomy::State::read(row.autonomy.as_ref()).execution)
    {
        autonomy.execution = Some(mode);
    }
    Ok(autonomy)
}

fn todo_item(todo: &Todo) -> Result<TodoItem, Error> {
    let text = |value: &LosslessString| {
        value
            .to_utf8()
            .map_err(|error| Error::Record(Box::new(error)))
    };
    Ok(TodoItem {
        content: text(&todo.content)?,
        status: text(&todo.status)?,
        priority: text(&todo.priority)?,
    })
}

fn latest_sequence(
    reader: &mut Reader<'_, '_>,
    id: &session::Id,
    types: &[&str],
) -> Result<u64, Error> {
    let mut latest = 0;
    for type_ in types {
        let prefix = tuple_key(&[
            KeyPart::String(id.as_lossless()),
            KeyPart::String(&(*type_).into()),
        ]);
        let newest = reader.range::<EventTable>(
            "event_aggregate_type_seq_idx",
            &prefix,
            IndexOrder::Descending,
            1,
        )?;
        if let Some(event) = newest.first() {
            latest = latest.max(
                u64::try_from(event.seq).map_err(|_| Error::Rejected("negative event sequence"))?,
            );
        }
    }
    Ok(latest)
}

fn goal_json(state: &autonomy::State) -> JsonValue {
    match state.encode() {
        JsonValue::Object(fields) => fields
            .get(&"goal".into())
            .cloned()
            .unwrap_or(JsonValue::Null),
        _ => JsonValue::Null,
    }
}

fn entry(source: ProtectedStateSource, value: &Source) -> ProtectedStateEntry {
    ProtectedStateEntry {
        source,
        revision: NonNegativeInt::new(i64::try_from(value.sequence).unwrap_or(i64::MAX))
            .expect("non-negative revision"),
        digest: value.digest.as_str().into(),
    }
}

fn digest(value: &JsonValue) -> String {
    sha256(&canonical_json(value))
}

fn string(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn object<const N: usize>(fields: [(&str, JsonValue); N]) -> JsonValue {
    let mut object = JsonObject::new();
    for (name, value) in fields {
        object.insert(name.into(), value);
    }
    JsonValue::Object(object)
}

enum Reader<'a, 'b> {
    Snapshot(&'a Snapshot),
    Transaction(&'a mut Write<'b>),
}

impl Reader<'_, '_> {
    fn get<T: TableSpec>(&mut self, key: &[u8]) -> Result<Option<T::Record>, Error> {
        match self {
            Self::Snapshot(snapshot) => match snapshot.get::<T>(key) {
                Err(error) if !error.stops_start() && T::NAME != SessionTable::NAME => {
                    crate::skip::report(STAGE, &crate::skip::item(key), crate::skip::UNREADABLE);
                    Ok(None)
                }
                result => result,
            },
            Self::Transaction(tx) => tx.get::<T>(key),
        }
    }

    fn range<T: TableSpec>(
        &mut self,
        index: &str,
        prefix: &[u8],
        order: IndexOrder,
        limit: usize,
    ) -> Result<Vec<T::Record>, Error> {
        let mut records = Vec::new();
        let mut after = None;
        while records.len() < limit {
            let query = IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(prefix),
                order,
                after: after.as_ref(),
                limit: (limit - records.len()).min(128),
            };
            match self {
                Self::Snapshot(snapshot) => {
                    let page = crate::skip::index_page::<T>(snapshot, index, query, STAGE)?;
                    records.extend(page.records);
                    let Some(next) = page.next else { break };
                    after = Some(next);
                }
                Self::Transaction(tx) => {
                    let rows: Vec<IndexEntry<T::Record>> = tx.index_range::<T>(index, query)?;
                    if rows.is_empty() {
                        break;
                    }
                    after = rows.last().map(|row| row.cursor.clone());
                    records.extend(rows.into_iter().map(|row| row.record));
                }
            }
        }
        Ok(records)
    }
}
