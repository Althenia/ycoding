pub(super) mod continuity;

use super::{board::BoardView, work_wake::WorkDelivery, *};
use crate::coordination::work_key;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ycoding_store::coordination::{
    GroupTable, WORK_PREFIX, WorkArchive, WorkArchiveTable, context_name, work_name,
};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Command {
    Continuity {
        #[serde(rename = "sinceRevision")]
        since: Option<String>,
    },
    Decide(DecisionRecord),
    Checkpoint {
        #[serde(rename = "workID")]
        id: String,
        revision: u64,
        #[serde(rename = "taskID")]
        task: String,
        note: String,
    },
    Work {
        #[serde(rename = "workID")]
        id: Option<String>,
    },
    Track(Definition),
    Link {
        #[serde(rename = "workID")]
        id: String,
        revision: u64,
        #[serde(rename = "taskID")]
        task: String,
    },
    Prioritize {
        #[serde(rename = "workID")]
        id: String,
        revision: u64,
        priority: u8,
    },
    Resolve {
        #[serde(rename = "workID")]
        id: String,
        revision: u64,
        outcome: Outcome,
        #[serde(rename = "taskID")]
        task: Option<String>,
        evidence: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DecisionRecord {
    #[serde(rename = "workID", skip_serializing_if = "Option::is_none")]
    work: Option<String>,
    key: String,
    value: String,
    revision: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Verified,
    Blocked,
    Rework,
    Cancelled,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Assignment,
    Responsibility,
    Routine,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Definition {
    #[serde(rename = "workID")]
    id: String,
    kind: Kind,
    objective: String,
    acceptance: String,
    priority: Option<u8>,
    interval_minutes: Option<i64>,
    first_due_at: Option<i64>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Stage {
    Ready,
    Scheduled,
    Watching,
    Linked,
    Blocked,
    Verified,
    Cancelled,
}

#[derive(Serialize, Deserialize)]
struct Item {
    definition: Definition,
    priority: u8,
    revision: u64,
    stage: Stage,
    after: i64,
    task: Option<String>,
    check_task: Option<String>,
    evidence: Option<String>,
    next_due: Option<i64>,
    occurrence: u64,
    notified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Book {
    open: bool,
    items: Vec<Item>,
    batch: Vec<(String, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    batch_master: Option<String>,
    #[serde(default)]
    decisions: Vec<DecisionRecord>,
    #[serde(default)]
    recent: Vec<String>,
    #[serde(default)]
    more: bool,
}

struct Archive<'a> {
    snapshot: &'a Snapshot,
    group: &'a LosslessString,
}

impl Archive<'_> {
    fn item(&self, id: &str) -> Result<Option<Item>, Error> {
        let key = tuple_key(&[KeyPart::String(self.group), KeyPart::String(&id.into())]);
        self.snapshot
            .get::<WorkArchiveTable>(&key)?
            .map(decode_archive)
            .transpose()
    }

    fn linked(&self, task: &LosslessString) -> Result<Option<Item>, Error> {
        let key = tuple_key(&[KeyPart::String(self.group), KeyPart::String(task)]);
        self.snapshot
            .index::<WorkArchiveTable>("coordination_work_archive_task_idx", &key, None, 1)?
            .pop()
            .map(decode_archive)
            .transpose()
    }
}

fn decode_archive(row: WorkArchive) -> Result<Item, Error> {
    serde_json::from_str(&stringify_json(row.value.value())).map_err(|_| invalid_book())
}

fn check_id(kind: Kind) -> Result<Option<String>, Error> {
    if kind != Kind::Responsibility {
        return Ok(None);
    }
    Ok(Some(readable(
        session_message::Id::from_event(&random_event_id()?).as_lossless(),
    )))
}

fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn valid_text(text: &str) -> bool {
    !text.trim().is_empty() && text.chars().count() <= 2000
}

impl Item {
    fn new(definition: Definition, board: &BoardView, now: i64) -> Result<Self, Error> {
        let priority = definition.priority.unwrap_or(3);
        if !valid_id(&definition.id)
            || !valid_text(&definition.objective)
            || !valid_text(&definition.acceptance)
            || !(1..=5).contains(&priority)
        {
            return Err(Error::refused(
                "Expected a work ID, objective and acceptance (1–2000 characters), and priority 1–5",
            ));
        }
        let next_due = match (
            definition.kind,
            definition.interval_minutes,
            definition.first_due_at,
        ) {
            (Kind::Routine, Some(interval @ 5..=525600), first)
                if first.is_none_or(|at| (1..=253402300799999).contains(&at)) =>
            {
                Some(first.unwrap_or(now + interval * 60000))
            }
            (Kind::Assignment | Kind::Responsibility, None, None) => None,
            _ => {
                return Err(Error::refused(
                    "Only routines take a schedule; supply intervalMinutes (5–525600) and optional firstDueAt in Unix milliseconds",
                ));
            }
        };
        Ok(Self {
            check_task: check_id(definition.kind)?,
            definition,
            priority,
            revision: 1,
            after: board.last.unwrap_or(0),
            stage: if next_due.is_some() {
                Stage::Scheduled
            } else {
                Stage::Ready
            },
            occurrence: if next_due.is_some() { 0 } else { 1 },
            task: None,
            evidence: None,
            next_due,
            notified: false,
            note: None,
        })
    }

    fn start_occurrence(&mut self, board: &BoardView) -> Result<(), Error> {
        self.check_task = check_id(self.definition.kind)?;
        self.stage = Stage::Ready;
        self.after = board.last.unwrap_or(0);
        self.task = None;
        self.evidence = None;
        self.note = None;
        self.revision += 1;
        self.occurrence += 1;
        self.notified = false;
        Ok(())
    }

    fn open(&self) -> bool {
        !matches!(self.stage, Stage::Verified | Stage::Cancelled)
    }

    fn linked<'a>(&self, board: &'a BoardView) -> Result<Option<&'a c::BoardTask>, Error> {
        self.task
            .as_deref()
            .map(|id| board.task(id).map(|(_, task)| task))
            .transpose()
    }

    fn state(&self, board: &BoardView) -> Result<&'static str, Error> {
        Ok(match self.stage {
            Stage::Ready => "ready",
            Stage::Scheduled => "scheduled",
            Stage::Watching => "watching",
            Stage::Verified => "verified",
            Stage::Cancelled => "cancelled",
            Stage::Blocked => "blocked",
            Stage::Linked => match self.linked(board)?.map(|task| task.state) {
                Some(c::TaskState::Completed) => "review",
                Some(c::TaskState::Failed | c::TaskState::Cancelled) => "attention",
                _ => "assigned",
            },
        })
    }

    fn view(&self, board: &BoardView) -> Result<Value, Error> {
        let linked = self.linked(board)?;
        Ok(json!({
            "workID": self.definition.id, "kind": self.definition.kind,
            "objective": self.definition.objective, "acceptance": self.definition.acceptance,
            "priority": self.priority, "revision": self.revision, "state": self.state(board)?,
            "checkTaskID": self.check_task, "taskID": self.task, "sessionID": linked.map(|t| readable(t.session_id.as_lossless())),
            "taskResult": linked.and_then(|t| t.result.as_ref()).and_then(|r| r.summary.as_ref()).map(readable),
            "evidence": self.evidence, "occurrence": self.occurrence,
            "intervalMinutes": self.definition.interval_minutes, "nextDueAt": self.next_due,
        }))
    }

    fn resolve(
        &mut self,
        board: &BoardView,
        outcome: Outcome,
        task: Option<String>,
        evidence: String,
        now: i64,
    ) -> Result<(), Error> {
        if !valid_text(&evidence) {
            return Err(Error::refused(
                "Provide verification evidence or a reason (1–2000 characters)",
            ));
        }
        if matches!(outcome, Outcome::Verified) != task.is_some()
            || (task.is_some() && task != self.task)
        {
            return Err(Error::refused(
                "Only verification takes taskID; supply the current linked task",
            ));
        }
        self.stage = match outcome {
            Outcome::Cancelled => Stage::Cancelled,
            _ if matches!(self.stage, Stage::Watching | Stage::Scheduled) => {
                return Err(Error::refused("No open occurrence to resolve"));
            }
            Outcome::Blocked => Stage::Blocked,
            Outcome::Rework => {
                let reserved = self
                    .check_task
                    .as_ref()
                    .and_then(|id| board.task(id).ok().map(|(_, task)| task));
                if self.linked(board)?.or(reserved).is_some_and(|t| {
                    !matches!(
                        t.state,
                        c::TaskState::Completed | c::TaskState::Failed | c::TaskState::Cancelled
                    )
                }) {
                    return Err(Error::refused(
                        "Settle the current assignment before rework",
                    ));
                }
                self.task = None;
                self.check_task = check_id(self.definition.kind)?;
                Stage::Ready
            }
            Outcome::Verified => {
                if self.state(board)? != "review" {
                    return Err(Error::refused(
                        "Verification requires a successful Board task for this attempt",
                    ));
                }
                match self.definition.kind {
                    Kind::Assignment => Stage::Verified,
                    Kind::Responsibility => Stage::Watching,
                    Kind::Routine => {
                        let interval =
                            self.definition.interval_minutes.ok_or_else(invalid_book)? * 60000;
                        let due = self.next_due.ok_or_else(invalid_book)?;
                        self.next_due = Some(due + ((now - due).max(0) / interval + 1) * interval);
                        Stage::Scheduled
                    }
                }
            }
        };
        self.after = board.last.unwrap_or(0);
        self.note = None;
        self.evidence = Some(evidence);
        Ok(())
    }
}

fn invalid_book() -> Error {
    Error::refused("Invalid stored Project work")
}

fn encode(data: &impl Serialize) -> Result<JsonValue, Error> {
    ycoding_schema::parse_json(&serde_json::to_string(data).map_err(|_| invalid_book())?)
        .map_err(|_| invalid_book())
}

impl Book {
    fn change(&mut self, id: &str, revision: u64) -> Result<&mut Item, Error> {
        let item = self
            .items
            .iter_mut()
            .find(|item| item.definition.id == id)
            .ok_or_else(|| Error::refused("Unknown Project work ID"))?;
        if !item.open() || item.revision != revision {
            return Err(Error::refused(
                "Work is closed or revision changed; read current Project work",
            ));
        }
        item.revision += 1;
        item.notified = false;
        Ok(item)
    }

    fn apply(
        &mut self,
        command: Command,
        archive: &Archive<'_>,
        board: &BoardView,
        now: i64,
    ) -> Result<(JsonValue, bool), Error> {
        let lookup = match &command {
            Command::Work { id: Some(id) } | Command::Track(Definition { id, .. }) => Some(id),
            _ => None,
        };
        if let Some(id) = lookup {
            if !valid_id(id) {
                return Err(Error::refused("Invalid Project work ID"));
            }
            if !self.items.iter().any(|item| item.definition.id == *id)
                && let Some(item) = archive.item(id)?
            {
                self.items.push(item);
            }
        }
        let mut changed = true;
        let (action, item) = match command {
            Command::Continuity { .. } => {
                return Err(Error::refused("Expected a scoped continuity read"));
            }
            Command::Decide(record) => return self.decide(record),
            Command::Checkpoint {
                id,
                revision,
                task,
                note,
            } => {
                let item = self.change(&id, revision)?;
                if item.stage != Stage::Linked
                    || item.task.as_ref() != Some(&task)
                    || item.state(board)? != "assigned"
                    || !continuity::valid_fact(&note)
                {
                    return Err(Error::refused(
                        "Checkpoint requires a current unresolved assignment and a short fact",
                    ));
                }
                item.note = Some(note);
                ("checkpoint", &*item)
            }
            Command::Work { id } => {
                let items = self
                    .items
                    .iter()
                    .filter(|item| id.as_ref().is_none_or(|id| item.definition.id == *id))
                    .map(|item| item.view(board))
                    .collect::<Result<Vec<_>, _>>()?;
                return Ok((encode(&json!({"action":"work", "items":items}))?, false));
            }
            Command::Track(definition) => {
                if let Some(i) = self
                    .items
                    .iter()
                    .position(|item| item.definition.id == definition.id)
                {
                    if self.items[i].definition != definition {
                        return Err(Error::refused(
                            "Work ID already used with different requirements",
                        ));
                    }
                    changed = false;
                    ("track", &self.items[i])
                } else {
                    if self.items.len() >= 64 {
                        return Err(Error::refused("Project has 64 open work items"));
                    }
                    let item = Item::new(definition, board, now)?;
                    let i = self.items.len();
                    self.items.push(item);
                    ("track", &self.items[i])
                }
            }
            Command::Link { id, revision, task } => {
                let (position, _) = board.task(&task)?;
                if self.items.iter().any(|item| {
                    item.task.as_ref() == Some(&task)
                        || (item.definition.id != id && item.check_task.as_ref() == Some(&task))
                }) || archive.linked(&task.as_str().into())?.is_some()
                {
                    return Err(Error::refused("Task already linked"));
                }
                let item = self.change(&id, revision)?;
                if item
                    .check_task
                    .as_ref()
                    .is_some_and(|reserved| reserved != &task)
                {
                    return Err(Error::refused(
                        "Link the reserved checkTaskID for this responsibility",
                    ));
                }
                if item.stage != Stage::Ready || position <= item.after {
                    return Err(Error::refused(
                        "Link a fresh Board task for the current work attempt",
                    ));
                }
                item.task = Some(task);
                item.stage = Stage::Linked;
                ("link", &*item)
            }
            Command::Resolve {
                id,
                revision,
                outcome,
                task,
                evidence,
            } => {
                if matches!(outcome, Outcome::Rework) {
                    self.advance_watches(board, archive)?;
                }
                let item = self.change(&id, revision)?;
                item.resolve(board, outcome, task, evidence, now)?;
                ("resolve", &*item)
            }
            Command::Prioritize {
                id,
                revision,
                priority,
            } => {
                if !(1..=5).contains(&priority) {
                    return Err(Error::refused("Priority must be 1–5"));
                }
                let item = self.change(&id, revision)?;
                item.priority = priority;
                ("prioritize", &*item)
            }
        };
        let result = encode(&json!({"action":action,"item":item.view(board)?}))?;
        if changed && !item.open() {
            self.seed_recent(archive)?;
        }
        self.items
            .sort_by_key(|item| (!item.open(), std::cmp::Reverse(item.priority)));
        self.open = self.items.iter().any(Item::open);
        Ok((result, changed))
    }

    fn advance_watches(&mut self, board: &BoardView, archive: &Archive<'_>) -> Result<bool, Error> {
        let Some((&latest, _)) = board.successes.last_key_value() else {
            return Ok(false);
        };
        let checks: BTreeSet<_> = self
            .items
            .iter()
            .filter(|item| item.definition.kind == Kind::Responsibility)
            .filter_map(|item| item.check_task.clone())
            .collect();
        let mut advanced = false;
        for item in &mut self.items {
            if item.stage != Stage::Watching || latest <= item.after {
                continue;
            }
            advanced = true;
            let after = item.after;
            item.after = latest;
            for (_, id) in board
                .successes
                .range((Bound::Excluded(after), Bound::Unbounded))
            {
                if checks.contains(&readable(id.as_lossless()))
                    || archive
                        .linked(id.as_lossless())?
                        .is_some_and(|item| item.definition.kind == Kind::Responsibility)
                {
                    continue;
                }
                item.start_occurrence(board)?;
                break;
            }
        }
        Ok(advanced)
    }

    fn delivered(&mut self) {
        for item in &mut self.items {
            if self
                .batch
                .iter()
                .any(|(id, rev)| item.definition.id == *id && item.revision == *rev)
            {
                item.notified = true;
            }
        }
        self.batch.clear();
        self.batch_master = None;
    }

    fn prepare(
        &mut self,
        board: &BoardView,
        archive: &Archive<'_>,
        now: i64,
    ) -> Result<bool, Error> {
        let before = std::mem::take(&mut self.batch);
        let advanced = self.advance_watches(board, archive)?;
        for item in &mut self.items {
            if item.stage == Stage::Scheduled && item.next_due.is_some_and(|time| time <= now) {
                item.start_occurrence(board)?;
            }
            if !item.notified && matches!(item.state(board)?, "ready" | "review" | "attention") {
                self.batch.push((item.definition.id.clone(), item.revision));
            }
        }
        Ok(advanced || before != self.batch)
    }
}

impl Runtime {
    fn work_book(snapshot: &Snapshot, group: &c::GroupId) -> Result<Book, Error> {
        let row = match snapshot.get::<KvTable>(&work_key(group.as_lossless()))? {
            Some(row) => Some(row),
            None => snapshot.get::<KvTable>(&key(&context_name(group.as_lossless())))?,
        };
        match row {
            None => Ok(Book::default()),
            Some(row) => {
                serde_json::from_str(&stringify_json(row.value.value())).map_err(|_| invalid_book())
            }
        }
    }

    async fn save_work(&self, scope: &Scope, book: &mut Book) -> Result<(), Error> {
        let group = scope.group_id.as_lossless().clone();
        let master = scope.master_session_id.as_lossless().clone();
        let mut closed = Vec::new();
        for item in book.items.extract_if(.., |item| !item.open()) {
            book.decisions
                .retain(|record| record.work.as_ref() != Some(&item.definition.id));
            book.recent.insert(0, item.definition.id.clone());
            if book.recent.len() > continuity::RECENT {
                book.recent.pop();
                book.more = true;
            }
            closed.push(WorkArchive {
                group_id: group.clone(),
                work_id: item.definition.id.as_str().into(),
                task_id: item
                    .task
                    .as_deref()
                    .or(item.check_task.as_deref())
                    .map(Into::into),
                value: Document::new(encode(&item)?)?,
            });
        }
        let (name, previous) = if book.open {
            (work_name(&group), context_name(&group))
        } else {
            book.batch.clear();
            book.batch_master = None;
            (context_name(&group), work_name(&group))
        };
        let value = encode(book)?;
        self.client()
            .submit(move |tx| {
                let row = tx
                    .get::<GroupTable>(&key(&group))?
                    .ok_or_else(crate::coordination::error::not_found)?;
                if row.master_session_id != master {
                    return Err(crate::coordination::error::conflict());
                }
                for row in closed {
                    WorkArchiveTable::insert(tx, &row)?;
                }
                ycoding_store::resources::remove_kv(tx, &previous)?;
                let time = chrono::Utc::now().timestamp_millis();
                ycoding_store::resources::set_kv(tx, &name, &Document::new(value)?, time)
            })?
            .await?;
        Ok(())
    }

    pub async fn work(&self, caller: &session::Id, input: &JsonValue) -> Result<JsonValue, Error> {
        if let JsonValue::Object(fields) = input
            && fields.iter().any(|(_, value)| *value == JsonValue::Null)
        {
            return Err(Error::refused("Omit unused Project work fields"));
        }
        let command: Command = serde_json::from_str(&stringify_json(input))
            .map_err(|_| Error::refused("Invalid Project work fields"))?;
        if let Command::Continuity { since } = command {
            let source = caller.clone();
            return self
                .read_project(move |runtime| {
                    runtime.scope_for(&source)?;
                    let view = runtime
                        .coordination()
                        .continuity_for(&runtime.0.sessions, &source, since.as_deref())?
                        .ok_or_else(|| {
                            Error::refused("Project continuity is unavailable to this Session")
                        })?;
                    let JsonValue::Object(mut fields) = view.encode() else {
                        return Err(invalid_book());
                    };
                    fields.insert("action".into(), "continuity".encode());
                    Ok(JsonValue::Object(fields))
                })
                .await;
        }
        let refusal = "Only the Master manages Project work";
        let owner = caller.clone();
        let group = self
            .read_project(move |runtime| Ok(runtime.master_scope(&owner, None, refusal)?.group_id))
            .await?;
        let owner = caller.clone();
        let id = group.clone();
        self.0
            .coordination
            .with_ownership(&group, async {
                let (scope, mut book, result, changed) = self
                    .read_project(move |runtime| {
                        let scope = runtime.master_scope(&owner, Some(&id), refusal)?;
                        if !scope.active
                            && !matches!(
                                command,
                                Command::Work { .. }
                                    | Command::Resolve {
                                        outcome: Outcome::Cancelled,
                                        ..
                                    }
                            )
                        {
                            return Err(Error::refused(INACTIVE_MESSAGE));
                        }
                        let snapshot = runtime.client().snapshot()?;
                        let mut book = Self::work_book(&snapshot, &id)?;
                        let index = runtime.0.sessions.index_snapshot()?;
                        let (result, changed) = book.apply(
                            command,
                            &Archive {
                                snapshot: &snapshot,
                                group: id.as_lossless(),
                            },
                            index.boards.for_work(&id)?,
                            chrono::Utc::now().timestamp_millis(),
                        )?;
                        Ok((scope, book, result, changed))
                    })
                    .await?;
                if changed {
                    self.save_work(&scope, &mut book).await?;
                    self.read_project(move |runtime| {
                        runtime.coordination().invalidate(&scope.group_id)
                    })
                    .await?;
                }
                Ok(result)
            })
            .await
    }

    pub async fn review_work(&self, now_ms: i64) -> Result<(), Error> {
        let groups = self
            .read_project(|runtime| {
                let snapshot = runtime.client().snapshot()?;
                let start = key(&WORK_PREFIX.into());
                let mut after = Bound::Included(start);
                let mut ids = Vec::new();
                loop {
                    let page = snapshot.scan::<KvTable>(
                        after.as_ref().map(Vec::as_slice),
                        Bound::Unbounded,
                        32,
                    )?;
                    let Some(last) = page.last() else { break };
                    after = Bound::Excluded(key(&last.key));
                    for row in page {
                        let Some(id) = row
                            .key
                            .as_str()
                            .and_then(|name| name.strip_prefix(WORK_PREFIX))
                        else {
                            return Ok(ids);
                        };
                        if let JsonValue::Object(fields) = row.value.value()
                            && fields.get(&"open".into()) == Some(&JsonValue::Bool(true))
                        {
                            ids.push(c::GroupId::new(id)?);
                        }
                    }
                }
                Ok(ids)
            })
            .await?;
        let mut failure = None;
        for group in groups {
            if let Err(error) = self
                .0
                .coordination
                .with_ownership(&group, self.review_group(group.clone(), now_ms))
                .await
            {
                failure = Some(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    async fn review_group(&self, group: c::GroupId, now: i64) -> Result<(), Error> {
        let Some((scope, mut book, changed)) = self
            .read_project(move |runtime| {
                let current = runtime.0.coordination.get(&group)?;
                if !current.active {
                    return Ok(None);
                }
                let scope = scope(&current);
                let snapshot = runtime.client().snapshot()?;
                let mut book = Self::work_book(&snapshot, &group)?;
                let mut delivered = false;
                if !book.batch.is_empty() {
                    let data = serde_json::to_string(&book.batch).map_err(|_| invalid_book())?;
                    let (recipient, receipt) = runtime.batch_receipt(
                        &snapshot,
                        &scope,
                        &data,
                        book.batch_master.as_deref(),
                    )?;
                    match receipt {
                        WorkDelivery::Pending if recipient == scope.master_session_id => {
                            return Ok(Some((scope, book, false)));
                        }
                        WorkDelivery::Pending | WorkDelivery::Promoted => {
                            book.delivered();
                            delivered = true;
                        }
                        WorkDelivery::New => {}
                        WorkDelivery::Blocked => return Ok(None),
                    }
                }
                let index = runtime.0.sessions.index_snapshot()?;
                let board = index.boards.for_work(&group)?;
                let changed = book.prepare(
                    board,
                    &Archive {
                        snapshot: &snapshot,
                        group: group.as_lossless(),
                    },
                    now,
                )?;
                let recipient = (!book.batch.is_empty())
                    .then(|| readable(scope.master_session_id.as_lossless()));
                let rebound = book.batch_master != recipient;
                book.batch_master = recipient;
                Ok(Some((scope, book, changed || delivered || rebound)))
            })
            .await?
        else {
            return Ok(());
        };
        if changed {
            self.save_work(&scope, &mut book).await?;
        }
        if book.batch.is_empty() {
            return Ok(());
        }
        let ids = book
            .batch
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>();
        let summary = format!("Review due: {}", ids.join(", "));
        let data = serde_json::to_string(&book.batch).map_err(|_| invalid_book())?;
        if self.wake_work(&scope, &summary, &data).await? {
            book.delivered();
            self.save_work(&scope, &mut book).await?;
        }
        Ok(())
    }
}
