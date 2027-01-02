use crate::{
    chrome::LABEL,
    projects::{Canvas, ERROR, INFO, QUIET, SELECTED, SUCCESS, TEXT, WARNING, truncate},
    shell,
    style::Color,
    terminal::{Frame, Key, safe},
    wire::{self, field},
};
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use ycoding_client::{Client, Location, Scope};

fn request_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub(crate) const BATCH: usize = 30;
const STATES: [&str; 5] = ["All states", "Active", "Stopped", "Failed", "Completed"];
const KINDS: [&str; 3] = ["Agents and shells", "Agents", "Shells"];
const MACHINES: [&str; 2] = ["All machines", "This machine"];
const PAGES: usize = 50;

mod aside;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Agent,
    Shell,
}

#[derive(Clone)]
pub(crate) struct Row {
    pub kind: Kind,
    pub id: String,
    pub owner: String,
    pub root: String,
    pub title: String,
    pub agent: String,
    pub model: String,
    pub state: String,
    pub progress: String,
    pub project: String,
    pub directory: String,
    pub cwd: Option<String>,
    pub workspace: Option<String>,
    pub started: u64,
    pub ended: Option<u64>,
    pub pid: Option<u64>,
    pub exit: Option<i64>,
    pub run: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub kind: Kind,
    pub id: String,
    pub owner: String,
    pub started: u64,
    pub run: Option<u64>,
}

impl Target {
    pub(crate) fn agent(task: &Value) -> Option<Self> {
        Some(Self {
            kind: Kind::Agent,
            id: field(task, "sessionID")?.into(),
            owner: field(task, "parentID")?.into(),
            started: number(&task["time"]["created"])?,
            run: Some(number(&task["run"])?),
        })
    }

    pub(crate) fn shell(shell: &shell::Shell) -> Option<Self> {
        if field(&shell.info["metadata"], "sessionID") != Some(shell.owner.as_str())
            || field(&shell.info, "id") != Some(shell.id.as_str())
        {
            return None;
        }
        Some(Self {
            kind: Kind::Shell,
            id: shell.id.clone(),
            owner: shell.owner.clone(),
            started: number(&shell.info["time"]["started"])?,
            run: None,
        })
    }

    pub(crate) fn recorded(row: &Row) -> Self {
        Self {
            kind: row.kind,
            id: row.id.clone(),
            owner: row.owner.clone(),
            started: row.started,
            run: row.run,
        }
    }

    fn matches(&self, row: &Row) -> bool {
        self.kind == row.kind
            && self.id == row.id
            && self.owner == row.owner
            && self.started == row.started
            && self.run == row.run
    }
}

impl Row {
    fn active(&self) -> bool {
        active(&self.state)
    }

    fn execution(&self) -> (&str, &str, &str, &str, bool, Option<u64>, u64) {
        (
            &self.project,
            &self.root,
            &self.owner,
            &self.id,
            self.kind == Kind::Shell,
            self.run,
            self.started,
        )
    }

    fn same_execution(&self, other: &Self) -> bool {
        self.execution() == other.execution()
            && self.directory == other.directory
            && self.workspace == other.workspace
    }

    fn matches_state(&self, state: usize) -> bool {
        let clean = self.exit.is_none_or(|code| code == 0);
        match state {
            1 => self.active(),
            2 => matches!(self.state.as_str(), "cancelled" | "killed" | "timeout"),
            3 => {
                matches!(self.state.as_str(), "failed" | "lost")
                    || (self.state == "exited" && !clean)
            }
            4 => self.state == "completed" || (self.state == "exited" && clean),
            _ => true,
        }
    }

    pub(crate) fn location(&self) -> Location {
        Location {
            directory: self.directory.clone(),
            workspace_id: self.workspace.clone(),
        }
    }

    fn duration(&self, now: u64) -> String {
        let text = shell::elapsed(
            &json!({"time":{"started":self.started,"completed":self.ended}}),
            now,
        );
        if text.is_empty() { "0s".into() } else { text }
    }
}

pub(crate) fn active(state: &str) -> bool {
    matches!(
        state,
        "starting" | "running" | "waiting" | "paused" | "supervising" | "cancelling"
    )
}

#[derive(Clone, Default)]
pub(crate) struct Session {
    pub id: String,
    pub parent: Option<String>,
    pub title: String,
    pub project: String,
    pub directory: String,
    pub workspace: Option<String>,
    pub updated: u64,
    pub standalone: bool,
}

#[derive(Clone, Default)]
pub(crate) struct Data {
    pub sessions: Vec<Session>,
    pub rows: Vec<Row>,
    pub branches: BTreeMap<String, String>,
    pub names: BTreeMap<String, String>,
    pub more: bool,
    pub unread: Vec<String>,
}

impl Data {
    fn session(&self, id: &str) -> Option<&Session> {
        self.sessions.iter().find(|session| session.id == id)
    }

    fn title(&self, id: &str) -> String {
        self.session(id)
            .map(|session| safe(&session.title))
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| safe(id))
    }

    fn project(&self, id: &str) -> String {
        if let Some(name) = self.names.get(id) {
            return safe(name);
        }
        self.sessions
            .iter()
            .find(|session| session.project == id)
            .map(|session| safe(basename(&session.directory)))
            .unwrap_or_else(|| safe(id))
    }

    fn branch(&self, directory: &str) -> String {
        self.branches
            .get(directory)
            .map_or_else(|| "branch unknown".into(), |branch| safe(branch))
    }

    fn projects(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        self.sessions
            .iter()
            .filter(|session| seen.insert(session.project.clone()))
            .map(|session| session.project.clone())
            .collect()
    }

    fn fixed(&self, row: &Row) -> bool {
        self.session(&row.root).is_some_and(|root| root.standalone)
    }

    fn project_sessions(&self, project: &str) -> Vec<&Session> {
        let mut sessions = self
            .sessions
            .iter()
            .filter(|session| session.parent.is_none() && session.project == project)
            .collect::<Vec<_>>();
        sessions.sort_by_key(|session| std::cmp::Reverse(session.updated));
        sessions
    }

    fn project_roots(&self, project: &str) -> BTreeSet<String> {
        self.sessions
            .iter()
            .filter(|session| {
                session.parent.is_none() && session.project == project && !session.standalone
            })
            .map(|session| session.id.clone())
            .collect()
    }

    fn task_stops(&self, row: &Row) -> Vec<Act> {
        match row.kind {
            Kind::Agent => self.subtree(row),
            Kind::Shell => vec![row.clone()],
        }
        .into_iter()
        .filter(Row::active)
        .map(Act::Stop)
        .collect()
    }

    fn subtree(&self, row: &Row) -> Vec<Row> {
        let mut members = vec![row.id.clone()];
        let mut seen = BTreeSet::from([row.id.clone()]);
        let mut index = 0;
        while index < members.len() {
            let owner = members[index].clone();
            members.extend(
                self.rows
                    .iter()
                    .filter(|item| {
                        item.kind == Kind::Agent
                            && item.root == row.root
                            && item.owner == owner
                            && seen.insert(item.id.clone())
                    })
                    .map(|item| item.id.clone()),
            );
            index += 1;
        }
        let mut agents: Vec<Row> = members
            .iter()
            .rev()
            .filter_map(|id| {
                self.rows.iter().find(|item| {
                    item.kind == Kind::Agent && item.root == row.root && &item.id == id
                })
            })
            .cloned()
            .collect();
        agents.extend(
            self.rows
                .iter()
                .filter(|item| {
                    item.kind == Kind::Shell
                        && item.root == row.root
                        && seen.contains(item.owner.as_str())
                })
                .cloned(),
        );
        agents
    }
}

fn basename(path: &str) -> &str {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
}

fn directory_label(path: &str, width: usize) -> String {
    let path = safe(path);
    let shortened = crate::projects::middle(&path, width);
    let name = basename(&path);
    if shortened.ends_with(name) || width < 4 {
        return shortened;
    }
    format!("…/{}", crate::projects::middle(name, width - 2))
}

pub(crate) fn project_name(entry: &Value) -> Option<&str> {
    field(entry, "projectName").or_else(|| {
        field(entry, "projectWorktree")
            .map(basename)
            .filter(|name| !name.is_empty())
    })
}

#[derive(Default)]
pub(crate) struct Memory {
    pub removed: Vec<Row>,
    pub stopped: BTreeMap<String, Vec<Row>>,
    pub shelved: Vec<(String, String, Vec<String>)>,
}

impl Memory {
    fn hidden(&self, row: &Row) -> bool {
        self.removed
            .iter()
            .any(|removed| removed.kind == row.kind && removed.id == row.id)
    }
}

#[derive(Clone)]
pub(crate) enum Act {
    Stop(Row),
    Restart(Row),
    Remove(Row),
    Restore(Row),
    Steer(Row, String),
    Archive {
        project: String,
        name: String,
        session: String,
    },
    Unarchive {
        project: String,
        session: String,
    },
}

impl Act {
    fn call(&self) -> Result<(&'static str, Scope, Value), String> {
        if matches!(self,Self::Stop(row)|Self::Steer(row,_)|Self::Restart(row) if row.kind==Kind::Agent && row.run.is_none())
        {
            return Err("The agent run is not reported; refresh before continuing".into());
        }
        let shell = |row: &Row, action: &str| {
            (
                "session.team.shell.control",
                Scope::Session(row.owner.clone()),
                json!({"payload":{"shellID":row.id,"action":action}}),
            )
        };
        let agent = |row: &Row, operation: &'static str| {
            let mut request = json!({"params":{"parentID":row.owner,"childID":row.id}});
            if let Some(run) = row.run {
                request["params"]["expectedRun"] = json!(run);
            }
            (operation, Scope::Session(row.owner.clone()), request)
        };
        let message = |row: &Row, message: String, text: &str| {
            let mut payload = json!({"messageID":message,"text":text,"delivery":"steer"});
            if let Some(run) = row.run {
                payload["expectedRun"] = json!(run);
            }
            (
                "session.subagent.message",
                Scope::Session(row.owner.clone()),
                json!({"params":{"parentID":row.owner,"childID":row.id},"payload":payload}),
            )
        };
        let unarchive = |session: &str| {
            (
                "session.unarchive",
                Scope::Session(session.to_owned()),
                json!({"params":{"sessionID":session}}),
            )
        };
        let archive = |session: &str| {
            (
                "session.archive",
                Scope::Session(session.to_owned()),
                json!({"params":{"sessionID":session},"payload":{"removed":true}}),
            )
        };
        Ok(match self {
            Self::Stop(row) if row.kind == Kind::Shell => shell(row, "stop"),
            Self::Stop(row) => agent(row, "session.subagent.cancel"),
            Self::Restart(row) if row.kind == Kind::Shell => shell(row, "restart"),
            Self::Restart(row) => {
                let id = crate::session::new_id("msg").map_err(|error| error.to_string())?;
                message(row, id, "Restart the task.")
            }
            Self::Remove(row) if row.kind == Kind::Shell => shell(row, "remove"),
            Self::Remove(row) => archive(&row.id),
            Self::Restore(row) if row.kind == Kind::Shell => shell(row, "restore"),
            Self::Restore(row) => unarchive(&row.id),
            Self::Steer(row, text) => {
                let id = crate::session::new_id("msg").map_err(|error| error.to_string())?;
                message(row, id, text)
            }
            Self::Archive { session, .. } => archive(session),
            Self::Unarchive { session, .. } => unarchive(session),
        })
    }

    fn verb(&self) -> &'static str {
        match self {
            Self::Stop(_) => "Stop",
            Self::Restart(_) => "Restart",
            Self::Remove(_) | Self::Archive { .. } => "Remove",
            Self::Restore(_) | Self::Unarchive { .. } => "Restore",
            Self::Steer(..) => "Steer",
        }
    }

    fn subject(&self) -> String {
        match self {
            Self::Stop(row)
            | Self::Restart(row)
            | Self::Remove(row)
            | Self::Restore(row)
            | Self::Steer(row, _) => safe(&row.title),
            Self::Archive { session, .. } | Self::Unarchive { session, .. } => session.clone(),
        }
    }
}

pub(crate) struct TailRead {
    row: Arc<Row>,
    cursor: u64,
}

pub(crate) struct TailPage {
    output: String,
    cursor: u64,
    more: bool,
}

struct Tail {
    row: Arc<Row>,
    cursor: u64,
    text: String,
    ansi: shell::EscapeState,
    error: Option<String>,
    reading: bool,
    reported: bool,
    more: bool,
}

impl Tail {
    fn read(&mut self) -> Request {
        self.reading = true;
        self.more = false;
        Request::Tail(TailRead {
            row: self.row.clone(),
            cursor: self.cursor,
        })
    }
}

pub(crate) enum Request {
    Load { generation: u64, limit: usize },
    Run(u64, Vec<Act>),
    Tail(TailRead),
}

pub(crate) enum Response {
    Loaded(u64, Result<Data, String>),
    Ran(u64, Vec<(Act, Result<(), String>)>),
    Tail(TailRead, Result<TailPage, String>),
}

pub(crate) async fn respond(client: &Client, view: Option<String>, request: Request) -> Response {
    match request {
        Request::Load { generation, limit } => {
            Response::Loaded(generation, load(client, view.as_deref(), limit).await)
        }
        Request::Run(token, acts) => Response::Ran(token, perform(client, acts).await),
        Request::Tail(read) => {
            let result = tail(client, &read).await;
            Response::Tail(read, result)
        }
    }
}

pub(crate) async fn perform(client: &Client, mut acts: Vec<Act>) -> Vec<(Act, Result<(), String>)> {
    let Some(at) = acts
        .iter()
        .position(|act| matches!(act, Act::Archive { .. }))
    else {
        return execute(client, acts).await;
    };
    let archives = acts.split_off(at);
    let mut results = Vec::new();
    let mut ready = verify_removal(client, &archives, &acts).await;
    if ready.is_ok() && !acts.is_empty() {
        results = execute(client, acts).await;
        ready = if results.iter().any(|(_, result)| result.is_err()) {
            Err("Not removed because a task could not be stopped".into())
        } else {
            verify_removal(client, &archives, &[]).await
        };
    }
    match ready {
        Ok(()) => results.extend(execute(client, archives).await),
        Err(error) => results.extend(archives.into_iter().map(|act| (act, Err(error.clone())))),
    }
    results
}

async fn execute(client: &Client, acts: Vec<Act>) -> Vec<(Act, Result<(), String>)> {
    let mut results = Vec::with_capacity(acts.len());
    let mut stopped = Vec::new();
    for act in acts {
        let result = match act.call() {
            Ok((operation, scope, request)) => compio::time::timeout(
                Duration::from_secs(10),
                client.call(operation, scope, wire::encode(request)),
            )
            .await
            .map_err(|_| "may not have completed".to_owned())
            .and_then(|result| result.map(drop).map_err(crate::actions::failure)),
            Err(error) => Err(error),
        };
        let result = ended_with_owner(&act, result, &stopped);
        if let Act::Stop(row) = &act
            && row.kind == Kind::Agent
            && result.is_ok()
        {
            stopped.push(row.id.clone());
        }
        results.push((act, result));
    }
    results
}

fn ended_with_owner(
    act: &Act,
    result: Result<(), String>,
    stopped: &[String],
) -> Result<(), String> {
    match (act, result) {
        (Act::Stop(row), Err(error))
            if row.kind == Kind::Shell
                && stopped.contains(&row.owner)
                && error == "Shell is unavailable in this family" =>
        {
            Ok(())
        }
        (_, result) => result,
    }
}

async fn tail(client: &Client, read: &TailRead) -> Result<TailPage, String> {
    let row = &read.row;
    let mut place = json!({"directory":row.directory});
    if let Some(workspace) = &row.workspace {
        place["workspace"] = json!(workspace);
    }
    let page = wire::read(
        client,
        "shell.output",
        Scope::Location(row.location()),
        json!({"params":{"id":row.id},"query":{"location":place,"cursor":read.cursor,"limit":65536}}),
    )
    .await
    .map_err(|error| error.to_string())?;
    let body = &page["data"];
    let cursor = body["cursor"].as_u64().ok_or("Invalid shell output")?;
    let size = body["size"].as_u64().ok_or("Invalid shell output")?;
    let output = body["output"].as_str().ok_or("Invalid shell output")?;
    if cursor < read.cursor || cursor > size || (cursor == read.cursor && !output.is_empty()) {
        return Err("Invalid shell output cursor".into());
    }
    Ok(TailPage {
        output: output.to_owned(),
        cursor,
        more: cursor > read.cursor && cursor < size,
    })
}

async fn pages(
    client: &Client,
    operation: &str,
    scope: Scope,
    base: Value,
    limit: usize,
) -> Result<(Vec<Value>, bool), String> {
    let mut request = base;
    let mut items = Vec::new();
    for _ in 0..PAGES {
        let mut reply = wire::read(client, operation, scope.clone(), request.clone())
            .await
            .map_err(|error| error.to_string())?;
        let page = &mut reply["data"];
        if page["stale"] == true {
            return Err(format!("Stale {operation} reply"));
        }
        let found = if page["data"].is_array() {
            page["data"].as_array_mut()
        } else {
            page["data"]["items"].as_array_mut()
        };
        items.append(found.ok_or_else(|| format!("Invalid {operation} reply"))?);
        let Some(next) = field(&page["cursor"], "next").map(str::to_owned) else {
            return Ok((items, false));
        };
        if items.len() >= limit {
            break;
        }
        request["query"]["cursor"] = json!(next);
    }
    Ok((items, true))
}

fn parse_session(info: &Value) -> Option<Session> {
    Some(Session {
        id: field(info, "id")?.to_owned(),
        parent: field(info, "parentID").map(str::to_owned),
        title: field(info, "title").unwrap_or_default().to_owned(),
        project: field(info, "projectID").unwrap_or_default().to_owned(),
        directory: field(&info["location"], "directory")
            .unwrap_or_default()
            .to_owned(),
        workspace: field(&info["location"], "workspaceID").map(str::to_owned),
        updated: number(&info["time"]["updated"]).unwrap_or_default(),
        standalone: field(info, "scope") == Some("standalone"),
    })
}

fn listed_root(info: &Value) -> Option<Session> {
    if crate::switcher::is_removed(info) || !info["time"]["archived"].is_null() {
        return None;
    }
    parse_session(info).filter(|session| session.parent.is_none())
}

fn number(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_f64().map(|number| number.max(0.0) as u64))
}

fn model(value: &Value) -> String {
    let (Some(provider), Some(id)) = (field(value, "providerID"), field(value, "id")) else {
        return "model unknown".into();
    };
    let name = crate::chrome::model_id_label(provider, id);
    match field(value, "variant") {
        Some(variant) => format!("{name} · {variant}"),
        None => name,
    }
}

fn agent_row(task: &Value, root: &str, child: &Session) -> Option<Row> {
    let state = field(task, "state").unwrap_or("unknown").to_owned();
    let mut row = Row {
        kind: Kind::Agent,
        id: field(task, "sessionID")?.to_owned(),
        owner: field(task, "parentID")?.to_owned(),
        root: root.to_owned(),
        title: field(task, "description")
            .unwrap_or(&child.title)
            .to_owned(),
        agent: field(task, "agent").unwrap_or("agent").to_owned(),
        model: model(&task["model"]),
        state,
        progress: field(&task["progress"], "text")
            .unwrap_or_default()
            .to_owned(),
        project: child.project.clone(),
        directory: child.directory.clone(),
        cwd: None,
        workspace: child.workspace.clone(),
        started: number(&task["time"]["created"]).unwrap_or_default(),
        ended: None,
        pid: None,
        exit: None,
        run: number(&task["run"]),
    };
    if !row.active() {
        row.ended = number(&task["time"]["updated"]);
    }
    Some(row)
}

fn shell_row(item: &Value, root: &str, owner: &Session) -> Option<Row> {
    Some(Row {
        kind: Kind::Shell,
        id: field(item, "id")?.to_owned(),
        owner: owner.id.clone(),
        root: root.to_owned(),
        title: field(item, "command").unwrap_or_default().to_owned(),
        agent: field(item, "ownerAgent").unwrap_or("shell").to_owned(),
        model: String::new(),
        state: field(item, "status").unwrap_or("unknown").to_owned(),
        progress: String::new(),
        project: field(item, "projectID")
            .unwrap_or(&owner.project)
            .to_owned(),
        directory: owner.directory.clone(),
        cwd: field(item, "cwd")
            .filter(|cwd| !cwd.is_empty())
            .map(str::to_owned),
        workspace: owner.workspace.clone(),
        started: number(&item["startedAt"]).unwrap_or_default(),
        ended: number(&item["completedAt"]),
        pid: number(&item["pid"]),
        exit: item["exit"].as_f64().map(|code| code as i64),
        run: None,
    })
}

async fn standalone(client: &Client, root: Session) -> (Vec<Session>, Vec<Row>, Vec<String>) {
    let location = Location {
        directory: root.directory.clone(),
        workspace_id: root.workspace.clone(),
    };
    let mut rows = Vec::new();
    let mut unread = Vec::new();
    match wire::read(
        client,
        "shell.list",
        Scope::Location(location),
        json!({"query":{}}),
    )
    .await
    {
        Ok(reply) => {
            for info in reply["data"].as_array().into_iter().flatten() {
                if field(&info["metadata"], "sessionID") != Some(root.id.as_str()) {
                    continue;
                }
                let item = json!({
                    "id": info["id"], "command": info["command"], "status": info["status"],
                    "pid": info["pid"], "exit": info["exit"], "cwd": info["cwd"],
                    "startedAt": info["time"]["started"], "completedAt": info["time"]["completed"],
                });
                rows.extend(shell_row(&item, &root.id, &root));
            }
        }
        Err(error) => unread.push(format!("Shells of {}: {error}", root.id)),
    }
    (vec![root], rows, unread)
}

async fn family(client: &Client, root: Session) -> (Vec<Session>, Vec<Row>, Vec<String>) {
    if root.standalone {
        return standalone(client, root).await;
    }
    let id = root.id.clone();
    let mut unread = Vec::new();
    let mut rows = Vec::new();
    let mut sessions = vec![root];
    let mut queue = VecDeque::from([id.clone()]);
    let mut seen = BTreeSet::new();
    while let Some(parent) = queue.pop_front() {
        if !seen.insert(parent.clone()) {
            continue;
        }
        let tasks = pages(
            client,
            "session.subagent.list",
            Scope::Session(parent.clone()),
            json!({"params":{"parentID":parent},"query":{"limit":10}}),
            usize::MAX,
        )
        .await;
        let tasks = match tasks {
            Ok((tasks, more)) => {
                if more {
                    unread.push(format!("Some tasks are missing for {parent} · g refreshes"));
                }
                if tasks.is_empty() {
                    continue;
                }
                tasks
            }
            Err(error) => {
                unread.push(format!("Agents of {parent}: {error}"));
                continue;
            }
        };
        let children = pages(
            client,
            "session.list",
            Scope::Machine,
            json!({"query":{"parentID":parent,"limit":200}}),
            usize::MAX,
        )
        .await;
        let children = match children {
            Ok((children, more)) => {
                if more {
                    unread.push(format!(
                        "Some child Sessions are missing for {parent} · g refreshes"
                    ));
                }
                children
            }
            Err(error) => {
                unread.push(format!("Agents of {parent}: {error}"));
                continue;
            }
        };
        let mut running = tasks
            .iter()
            .filter(|task| active(field(task, "state").unwrap_or_default()))
            .filter_map(|task| field(task, "sessionID"))
            .collect::<BTreeSet<_>>();
        for info in &children {
            if !info["time"]["archived"].is_null() {
                continue;
            }
            let Some(child) = parse_session(info) else {
                continue;
            };
            let Some(row) = tasks
                .iter()
                .find(|task| field(task, "sessionID") == Some(child.id.as_str()))
                .and_then(|task| agent_row(task, &id, &child))
            else {
                continue;
            };
            if row.owner != parent || child.parent.as_ref() != Some(&parent) {
                unread.push(format!("Unverified owner of {}", row.id));
                continue;
            }
            running.remove(row.id.as_str());
            queue.push_back(child.id.clone());
            sessions.push(child);
            rows.push(row);
        }
        if !running.is_empty() {
            unread.push(format!("Unverified running tasks of {parent}"));
        }
    }
    match wire::read(
        client,
        "session.team.shell.list",
        Scope::Session(id.clone()),
        json!({}),
    )
    .await
    {
        Ok(reply) => {
            if shell::running_partial(&reply) {
                unread.push(format!(
                    "Some running shells are missing for {id} · g refreshes"
                ));
            }
            for item in wire::rows(&reply) {
                let owner = field(item, "ownerID")
                    .and_then(|owner| sessions.iter().find(|session| session.id == owner));
                if let Some(row) = owner.and_then(|owner| shell_row(item, &id, owner)) {
                    rows.push(row);
                } else if field(item, "status") == Some("running") {
                    unread.push(format!("Unverified running shell owner in {id}"));
                }
            }
        }
        Err(error) => unread.push(format!("Shells of {id}: {error}")),
    }
    (sessions, rows, unread)
}

async fn verify_removal(client: &Client, archives: &[Act], stops: &[Act]) -> Result<(), String> {
    let Some(Act::Archive { project, .. }) = archives.first() else {
        return Err("No project to remove".into());
    };
    let roots = archives
        .iter()
        .filter_map(|act| match act {
            Act::Archive {
                project: selected,
                session,
                ..
            } if selected == project => Some(session.as_str()),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    let (list, more) = pages(
        client,
        "session.list",
        Scope::Machine,
        json!({"query":{"parentID":null,"project":project,"background":"exclude","limit":200}}),
        usize::MAX,
    )
    .await?;
    let current = list
        .iter()
        .filter_map(listed_root)
        .filter(|root| !root.standalone)
        .collect::<Vec<_>>();
    if more
        || roots.len() != archives.len()
        || roots.len() != current.len()
        || current
            .iter()
            .any(|root| root.project != *project || !roots.contains(root.id.as_str()))
    {
        return Err("Project Sessions changed or are missing · g refreshes, n loads more".into());
    }
    let data = families(client, current).await;
    if let Some(error) = data.unread.first() {
        return Err(error.clone());
    }
    let confirmed = stops
        .iter()
        .filter_map(|act| match act {
            Act::Stop(row) if &row.project == project => Some(row.execution()),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    let running = data
        .rows
        .iter()
        .filter(|row| row.active())
        .map(Row::execution)
        .collect::<BTreeSet<_>>();
    if confirmed.len() != stops.len() || confirmed != running {
        return Err("Running tasks changed; check the list and confirm again".into());
    }
    Ok(())
}

async fn load(client: &Client, view: Option<&str>, limit: usize) -> Result<Data, String> {
    let (roots, more) = pages(
        client,
        "session.list",
        Scope::Machine,
        json!({"query":{"parentID":null,"background":"exclude","order":"desc","limit":limit.min(200)}}),
        limit,
    )
    .await?;
    let mut roots: Vec<Session> = roots.iter().filter_map(listed_root).collect();
    let mut current = view.map(str::to_owned);
    let mut seen = BTreeSet::new();
    while let Some(id) = current.take() {
        if roots.iter().any(|root| root.id == id) || !seen.insert(id.clone()) {
            break;
        }
        let reply = wire::read(
            client,
            "session.get",
            Scope::Session(id.clone()),
            json!({"params":{"sessionID":id}}),
        )
        .await
        .map_err(|error| error.to_string())?;
        let Some(session) = parse_session(&reply["data"]) else {
            break;
        };
        match session.parent.clone() {
            Some(parent) => current = Some(parent),
            None => roots.insert(0, session),
        }
    }
    let mut data = families(client, roots).await;
    data.more = more;
    match pages(
        client,
        "project.inventory",
        Scope::Machine,
        json!({"query":{"limit":50}}),
        usize::MAX,
    )
    .await
    {
        Ok((entries, _)) => {
            for entry in entries {
                let Some(directory) = field(&entry, "directory") else {
                    continue;
                };
                if let Some(branch) = field(&entry, "branch") {
                    data.branches.insert(directory.into(), branch.into());
                }
                if let Some(project) = field(&entry, "projectID")
                    && let Some(name) = project_name(&entry)
                {
                    data.names.insert(project.into(), name.into());
                }
            }
        }
        Err(error) => data.unread.push(format!("Branches: {error}")),
    }
    Ok(data)
}

async fn families(client: &Client, roots: Vec<Session>) -> Data {
    let mut data = Data::default();
    let mut families = futures_util::stream::iter(roots)
        .map(|root| family(client, root))
        .buffered(4);
    while let Some((sessions, rows, unread)) = families.next().await {
        data.sessions.extend(sessions);
        data.rows.extend(rows);
        data.unread.extend(unread);
    }
    data
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum View {
    #[default]
    Tasks,
    Projects,
}

pub(crate) enum Outcome {
    None,
    Close,
    Open(String),
    Send(Request),
    Projects,
}

enum Confirmation {
    Stop(String, Vec<Act>),
    TaskStop(Box<Row>, Vec<Act>),
    Remove {
        project: String,
        roots: BTreeSet<String>,
    },
}

enum Item {
    Lead(String),
    Row {
        index: usize,
        branch: String,
        rail: String,
        matched: bool,
    },
}

#[derive(Default)]
pub(crate) struct Page {
    data: Option<Data>,
    error: Option<String>,
    loading: Option<u64>,
    generation: u64,
    dirty: bool,
    limit: usize,
    view: View,
    selected: Option<(Kind, String)>,
    card: usize,
    project_session: Option<String>,
    detail: Option<(Kind, String)>,
    project: Option<String>,
    machine: usize,
    state: usize,
    kind: usize,
    input: Option<(Box<Row>, String)>,
    confirm: Option<Confirmation>,
    pub transcript: Option<String>,
    notes: Vec<(String, bool)>,
    tail: Option<Tail>,
    visible_output: Cell<Option<usize>>,
    hits: RefCell<Vec<aside::Hit>>,
    pending_stop: Option<(Kind, String, String)>,
    target: Option<(Target, bool)>,
    back: usize,
    max_back: Cell<usize>,
    pub busy: bool,
}

impl Page {
    pub(crate) fn open(view: View) -> Self {
        Self {
            view,
            limit: BATCH,
            dirty: true,
            ..Self::default()
        }
    }

    pub(crate) fn inspect(target: Target, stop: bool) -> Self {
        let mut page = Self::open(View::Tasks);
        page.target = Some((target, stop));
        page
    }

    pub(crate) fn restore(&mut self, memory: &Memory, target: &Target) -> Option<Request> {
        let row = memory
            .removed
            .iter()
            .find(|row| target.matches(row) && row.kind == Kind::Shell && !row.active())?;
        match self.run(vec![Act::Restore(row.clone())]) {
            Outcome::Send(request) => Some(request),
            _ => None,
        }
    }

    pub(crate) fn mark(&mut self) {
        self.dirty = true;
    }

    pub(crate) fn disconnected(&mut self) {
        self.loading = None;
        self.dirty = true;
        self.hits.get_mut().clear();
        self.visible_output.set(None);
        self.tail = None;
        self.pending_stop = None;
        self.target = None;
        self.confirm = None;
        if self.busy {
            self.busy = false;
            self.notes = vec![(
                "Connection lost; check the list before retrying".into(),
                true,
            )];
        }
    }

    pub(crate) fn refuse(&mut self, reason: &str) {
        self.busy = false;
        self.dirty = true;
        self.notes = vec![(format!("{reason}; nothing was sent"), true)];
    }

    fn begin_tail(&mut self, index: usize) -> Option<Request> {
        let row = self.data.as_ref()?.rows.get(index)?;
        self.visible_output.set(Some(index));
        self.back = 0;
        let mut tail = Tail {
            row: Arc::new(row.clone()),
            cursor: 0,
            text: String::new(),
            ansi: shell::EscapeState::default(),
            error: None,
            reading: false,
            reported: false,
            more: false,
        };
        let request = tail.read();
        self.tail = Some(tail);
        Some(request)
    }

    fn due_tail(&mut self) -> Option<Request> {
        let index = self.visible_output.get()?;
        let row = self.data.as_ref()?.rows.get(index)?;
        let Some(tail) = self
            .tail
            .as_mut()
            .filter(|tail| tail.row.same_execution(row))
        else {
            return self.begin_tail(index);
        };
        if tail.reading || tail.error.is_some() {
            return None;
        }
        if tail.row.active() && !row.active() {
            tail.row = Arc::new(row.clone());
            return Some(tail.read());
        }
        (tail.more || row.active()).then(|| tail.read())
    }

    pub(crate) fn due(&mut self) -> Option<Request> {
        if self.loading.is_some() || self.busy {
            return None;
        }
        if !self.dirty {
            return self.due_tail();
        }
        self.dirty = false;
        self.generation = request_id();
        self.loading = Some(self.generation);
        Some(Request::Load {
            generation: self.generation,
            limit: self.limit,
        })
    }

    pub(crate) fn settle(&mut self, memory: &mut Memory, response: Response) {
        match response {
            Response::Loaded(generation, result) => {
                if self.loading != Some(generation) {
                    return;
                }
                self.loading = None;
                self.hits.get_mut().clear();
                self.visible_output.set(None);
                match result {
                    Ok(data) => {
                        let selected_project = match &self.confirm {
                            Some(Confirmation::Remove { project, .. }) => Some(project),
                            _ => self
                                .project_session
                                .as_ref()
                                .and_then(|id| data.session(id))
                                .map(|session| &session.project),
                        };
                        if let Some(project) = selected_project
                            && let Some(index) = data.projects().iter().position(|id| id == project)
                        {
                            self.card = index;
                        }
                        self.data = Some(data);
                        self.error = None;
                    }
                    Err(error) => self.error = Some(error),
                }
                if let Some((target, stop)) = self.target.take() {
                    let key = (target.kind, target.id.clone());
                    if self.error.is_some()
                        || self.dirty
                        || self
                            .row(&key)
                            .is_none_or(|row| !target.matches(row) || memory.hidden(row))
                    {
                        self.stop_changed();
                    } else if stop {
                        self.confirm_stop(memory, target.kind, &target.id, &target.owner);
                    } else {
                        self.selected = Some(key.clone());
                        self.detail = Some(key);
                    }
                }
                if let Some((kind, id, owner)) = self.pending_stop.take() {
                    self.confirm_stop(memory, kind, &id, &owner);
                }
            }
            Response::Tail(read, result) => {
                let Some(tail) = self.tail.as_mut().filter(|tail| {
                    tail.reading && Arc::ptr_eq(&tail.row, &read.row) && tail.cursor == read.cursor
                }) else {
                    return;
                };
                tail.reading = false;
                match result {
                    Ok(page) => {
                        let text = tail.ansi.plain(&page.output);
                        if self.back > 0 {
                            self.back = self
                                .back
                                .saturating_add(text.bytes().filter(|b| *b == b'\n').count());
                        }
                        shell::append_tail(&mut tail.text, &text);
                        tail.cursor = page.cursor;
                        tail.reported = true;
                        tail.more = page.more;
                    }
                    Err(error) => tail.error = Some(error),
                }
            }
            Response::Ran(token, results) => {
                if !self.busy || token != self.generation {
                    settle_closed(memory, Response::Ran(token, results));
                    self.mark();
                    return;
                }
                self.hits.get_mut().clear();
                self.visible_output.set(None);
                self.busy = false;
                self.notes.clear();
                let total = results.len();
                let mut done = 0;
                let mut verb = "Request";
                let mut removed = BTreeSet::new();
                for (act, result) in results {
                    verb = act.verb();
                    match result {
                        Ok(()) => {
                            done += 1;
                            if let Act::Archive { session, .. } = &act {
                                removed.insert(session.clone());
                            }
                            remember(memory, act);
                        }
                        Err(error) => self.notes.push((
                            format!(
                                "{} failed · {}: {}",
                                act.verb(),
                                act.subject(),
                                safe(&error)
                            ),
                            true,
                        )),
                    }
                }
                if !removed.is_empty()
                    && let Some(data) = &mut self.data
                {
                    data.rows.retain(|row| {
                        let keep = !removed.contains(&row.root);
                        if !keep && row.kind == Kind::Agent {
                            removed.insert(row.id.clone());
                        }
                        keep
                    });
                    data.sessions
                        .retain(|session| !removed.contains(&session.id));
                }
                self.notes
                    .insert(0, (format!("{verb}: {done} of {total} done"), done < total));
                self.dirty = true;
            }
        }
    }

    fn row(&self, key: &(Kind, String)) -> Option<&Row> {
        self.data
            .as_ref()?
            .rows
            .iter()
            .find(|row| row.kind == key.0 && row.id == key.1)
    }

    fn matches(&self, row: &Row) -> bool {
        self.project
            .as_ref()
            .is_none_or(|project| project == &row.project)
            && row.matches_state(self.state)
            && match self.kind {
                1 => row.kind == Kind::Agent,
                2 => row.kind == Kind::Shell,
                _ => true,
            }
    }

    fn items(&self, memory: &Memory) -> Vec<Item> {
        let Some(data) = &self.data else {
            return Vec::new();
        };
        let hidden = |row: &Row| memory.hidden(row);
        let mut items = Vec::new();
        for root in data
            .sessions
            .iter()
            .filter(|session| session.parent.is_none())
        {
            let children = self.walk(data, &hidden, &root.id, "", 0);
            if !children.is_empty() {
                items.push(Item::Lead(root.id.clone()));
                items.extend(children);
            }
        }
        items
    }

    fn walk(
        &self,
        data: &Data,
        hidden: &dyn Fn(&Row) -> bool,
        owner: &str,
        rail: &str,
        depth: usize,
    ) -> Vec<Item> {
        if depth > 16 {
            return Vec::new();
        }
        let mut nodes = Vec::new();
        for kind in [Kind::Agent, Kind::Shell] {
            for (index, row) in data.rows.iter().enumerate() {
                if row.kind != kind || row.owner != owner || hidden(row) {
                    continue;
                }
                let matched = self.matches(row);
                let nested = if kind == Kind::Agent {
                    !self.walk(data, hidden, &row.id, "", depth + 1).is_empty()
                } else {
                    false
                };
                if matched || nested {
                    nodes.push((index, matched));
                }
            }
        }
        let count = nodes.len();
        let mut items = Vec::new();
        for (position, (index, matched)) in nodes.into_iter().enumerate() {
            let last = position + 1 == count;
            let below = format!("{rail}{}", if last { "   " } else { "│  " });
            items.push(Item::Row {
                index,
                branch: format!("{rail}{}", if last { "└─ " } else { "├─ " }),
                rail: below.clone(),
                matched,
            });
            let row = &data.rows[index];
            if row.kind == Kind::Agent {
                items.extend(self.walk(data, hidden, &row.id, &below, depth + 1));
            }
        }
        items
    }

    fn keys(&self, items: &[Item]) -> Vec<(Kind, String)> {
        let Some(data) = &self.data else {
            return Vec::new();
        };
        items
            .iter()
            .filter_map(|item| match item {
                Item::Row {
                    index,
                    matched: true,
                    ..
                } => {
                    let row = &data.rows[*index];
                    Some((row.kind, row.id.clone()))
                }
                _ => None,
            })
            .collect()
    }

    fn current(&self, memory: &Memory) -> Option<(Kind, String)> {
        let keys = self.keys(&self.items(memory));
        if let Some(Confirmation::TaskStop(row, _)) = &self.confirm
            && keys.iter().any(|key| {
                key.0 == row.kind
                    && key.1 == row.id
                    && self
                        .row(key)
                        .is_some_and(|current| current.same_execution(row))
            })
        {
            return Some((row.kind, row.id.clone()));
        }
        self.selected
            .as_ref()
            .and_then(|selected| keys.iter().find(|key| *key == selected))
            .or_else(|| keys.first())
            .cloned()
    }

    fn stop_target(&self, memory: &Memory, kind: Kind, id: &str, owner: &str) -> Option<&Row> {
        let data = self.data.as_ref()?;
        if self.error.is_some() || self.busy || self.loading.is_some() || self.dirty {
            return None;
        }
        let mut matches = data
            .rows
            .iter()
            .filter(|row| row.kind == kind && row.id == id);
        let row = matches.next()?;
        if matches.next().is_some()
            || row.owner != owner
            || data.fixed(row)
            || !row.active()
            || (row.kind == Kind::Agent && row.run.is_none())
            || memory.hidden(row)
        {
            return None;
        }
        data.session(owner)?;
        if kind == Kind::Agent && data.session(id)?.parent.as_deref() != Some(owner) {
            return None;
        }
        Some(row)
    }

    fn stop_changed(&mut self) {
        self.notes = vec![("Task or owner not verified; nothing was sent".into(), true)];
    }

    pub(crate) fn confirm_stop(&mut self, memory: &Memory, kind: Kind, id: &str, owner: &str) {
        if self.data.is_none() && self.error.is_none() && (self.loading.is_some() || self.dirty) {
            self.pending_stop = Some((kind, id.to_owned(), owner.to_owned()));
            return;
        }
        let Some(row) = self.stop_target(memory, kind, id, owner).cloned() else {
            self.stop_changed();
            return;
        };
        self.act(&Key::Char('x'), row);
    }

    fn approve_stop(&mut self, memory: &Memory, row: &Row, acts: Vec<Act>) -> Outcome {
        let valid = self
            .stop_target(memory, row.kind, &row.id, &row.owner)
            .filter(|current| current.same_execution(row))
            .zip(self.data.as_ref())
            .is_some_and(|(current, data)| {
                let fresh = data.task_stops(current);
                fresh.len() == acts.len()
                    && acts.iter().all(|act| {
                        let Act::Stop(expected) = act else {
                            return false;
                        };
                        self.stop_target(memory, expected.kind, &expected.id, &expected.owner)
                        .is_some_and(|actual| actual.same_execution(expected))
                        && fresh.iter().any(
                            |new| matches!(new, Act::Stop(child) if child.same_execution(expected)),
                        )
                    })
            });
        if !valid {
            self.stop_changed();
            return Outcome::None;
        }
        self.run(acts)
    }

    fn click(&mut self, memory: &mut Memory, y: usize, x: usize) -> Outcome {
        let Some(hit) = self
            .hits
            .get_mut()
            .iter()
            .rev()
            .find(|hit| hit.y == y && hit.cols.contains(&x))
            .cloned()
        else {
            return Outcome::None;
        };
        let Some(row) = self
            .row(&hit.target)
            .filter(|row| !memory.hidden(row))
            .cloned()
        else {
            return Outcome::None;
        };
        self.hits.get_mut().clear();
        if hit.key == Key::Enter {
            self.selected = Some(hit.target);
            self.detail = None;
            return self.task_key(memory, &Key::Enter);
        }
        if matches!(hit.key, Key::Char('x' | 'r' | 'd')) {
            return self.act(&hit.key, row);
        }
        if self.detail.as_ref() == Some(&hit.target) {
            return self.detail_key(memory, &hit.key);
        }
        Outcome::None
    }

    pub(crate) fn key(&mut self, memory: &mut Memory, key: &Key, viewing: Option<&str>) -> Outcome {
        if self.pending_stop.is_some() || self.target.is_some() {
            if *key == Key::Escape {
                self.pending_stop = None;
                return Outcome::Close;
            }
            return Outcome::None;
        }
        if let Some((_, text)) = &mut self.input {
            match key {
                Key::Escape => self.input = None,
                Key::Backspace => {
                    text.pop();
                }
                Key::Char(value) => text.push(*value),
                Key::Paste(value) => text.push_str(value),
                Key::Enter if !text.trim().is_empty() => {
                    let text = text.trim().to_owned();
                    let Some((expected, _)) = self.input.take() else {
                        return Outcome::None;
                    };
                    if self
                        .stop_target(memory, Kind::Agent, &expected.id, &expected.owner)
                        .is_some_and(|row| row.same_execution(&expected))
                    {
                        return self.run(vec![Act::Steer(*expected, text)]);
                    }
                    self.notes = vec![(
                        "The agent or its run changed; nothing was sent".into(),
                        true,
                    )];
                }
                _ => {}
            }
            return Outcome::None;
        }
        if let Some(confirm) = self.confirm.take() {
            return match (key, confirm) {
                (Key::Enter, Confirmation::Stop(_, acts)) => {
                    let current = acts.first().and_then(|first| match first {
                        Act::Stop(row) => Some(stops(self.data.as_ref()?, &row.project)),
                        _ => None,
                    });
                    if self.error.is_none() && current.is_some_and(|current| current.len()==acts.len() && current.iter().all(|item|acts.iter().any(|expected|matches!((item,expected),(Act::Stop(a),Act::Stop(b)) if a.same_execution(b))))) {
                        self.run(acts)
                    } else {
                        self.stop_changed();Outcome::None
                    }
                }
                (Key::Enter, Confirmation::TaskStop(row, acts)) => {
                    self.approve_stop(memory, &row, acts)
                }
                (Key::Enter, Confirmation::Remove { project, roots }) => {
                    self.remove_project(project, Some(roots), viewing)
                }
                (Key::Escape, _) => Outcome::None,
                (_, confirm) => {
                    self.confirm = Some(confirm);
                    Outcome::None
                }
            };
        }
        match key {
            Key::Click { row, col } => return self.click(memory, *row, *col),
            Key::Char('g') => {
                self.dirty = true;
                if let Some(index) = self.visible_output.get()
                    && self.tail.as_ref().is_none_or(|tail| !tail.reading)
                {
                    return self.begin_tail(index).map_or(Outcome::None, Outcome::Send);
                }
                return Outcome::None;
            }
            Key::Char('n') if self.data.as_ref().is_some_and(|data| data.more) => {
                self.limit += BATCH;
                self.dirty = true;
                return Outcome::None;
            }
            _ => {}
        }
        if self.detail.is_some() {
            return self.detail_key(memory, key);
        }
        match key {
            Key::Escape => Outcome::Close,
            Key::Tab => {
                self.visible_output.set(None);
                self.hits.get_mut().clear();
                self.view = match self.view {
                    View::Tasks => View::Projects,
                    View::Projects => View::Tasks,
                };
                self.project = None;
                Outcome::None
            }
            _ if self.view == View::Projects => self.project_key(memory, key, viewing),
            _ => self.task_key(memory, key),
        }
    }

    fn run(&mut self, acts: Vec<Act>) -> Outcome {
        if acts.is_empty() || self.busy {
            return Outcome::None;
        }
        self.loading = None;
        self.busy = true;
        self.notes = vec![(format!("{}…", acts[0].verb()), false)];
        self.generation = request_id();
        Outcome::Send(Request::Run(self.generation, acts))
    }

    fn task_key(&mut self, memory: &mut Memory, key: &Key) -> Outcome {
        self.visible_output.set(None);
        self.hits.get_mut().clear();
        let keys = self.keys(&self.items(memory));
        let current = self.current(memory);
        let at = current
            .as_ref()
            .and_then(|current| keys.iter().position(|key| key == current))
            .unwrap_or(0);
        let last = keys.len().saturating_sub(1);
        match key {
            Key::Up | Key::Char('k') | Key::Wheel { up: true, .. } => {
                self.selected = keys.get(at.saturating_sub(1)).cloned()
            }
            Key::Down | Key::Char('j') | Key::Wheel { up: false, .. } => {
                self.selected = keys.get((at + 1).min(last)).cloned()
            }
            Key::Home => self.selected = keys.first().cloned(),
            Key::End => self.selected = keys.last().cloned(),
            Key::Char('p') => {
                let projects = self.data.as_ref().map(Data::projects).unwrap_or_default();
                let next = self
                    .project
                    .as_ref()
                    .and_then(|chosen| projects.iter().position(|item| item == chosen))
                    .map_or(0, |index| index + 1);
                self.project = projects.get(next).cloned();
            }
            Key::Char('m') => self.machine = (self.machine + 1) % MACHINES.len(),
            Key::Char('f') => self.state = (self.state + 1) % STATES.len(),
            Key::Char('t') => self.kind = (self.kind + 1) % KINDS.len(),
            Key::Char('u') => return self.undo(memory),
            Key::Enter => {
                let Some(current) = current else {
                    return Outcome::None;
                };
                self.selected = Some(current.clone());
                self.detail = Some(current.clone());
                self.back = 0;
                if current.0 == Kind::Shell
                    && let Some(index) = self.data.as_ref().and_then(|data| {
                        data.rows
                            .iter()
                            .position(|row| row.kind == Kind::Shell && row.id == current.1)
                    })
                {
                    return self.begin_tail(index).map_or(Outcome::None, Outcome::Send);
                }
            }
            Key::Char('x' | 'r' | 'd') => {
                if let Some(row) = current.and_then(|key| self.row(&key).cloned()) {
                    return self.act(key, row);
                }
            }
            _ => {}
        }
        Outcome::None
    }

    fn act(&mut self, key: &Key, row: Row) -> Outcome {
        if self.data.as_ref().is_some_and(|data| data.fixed(&row)) {
            self.notes = vec![(
                "A standalone Session's tasks cannot be changed here".into(),
                false,
            )];
            return Outcome::None;
        }
        match key {
            Key::Char('x') => {
                let Some(data) = &self.data else {
                    return Outcome::None;
                };
                let targets = data.task_stops(&row);
                if targets.is_empty() {
                    self.notes = vec![("Nothing here is running".into(), false)];
                } else {
                    self.confirm = Some(Confirmation::TaskStop(Box::new(row), targets));
                }
                Outcome::None
            }
            Key::Char('r') if !row.active() => self.run(vec![Act::Restart(row)]),
            Key::Char('d') if !row.active() => {
                self.detail = None;
                self.run(vec![Act::Remove(row)])
            }
            _ => {
                self.notes = vec![("Stop it first".into(), false)];
                Outcome::None
            }
        }
    }

    fn undo(&mut self, memory: &Memory) -> Outcome {
        match memory.removed.last() {
            Some(row) => self.run(vec![Act::Restore(row.clone())]),
            None => {
                self.notes = vec![("Nothing to undo".into(), false)];
                Outcome::None
            }
        }
    }

    fn detail_key(&mut self, memory: &mut Memory, key: &Key) -> Outcome {
        let Some(row) = self.detail.as_ref().and_then(|key| self.row(key)).cloned() else {
            self.detail = None;
            return Outcome::None;
        };
        match key {
            Key::Escape => {
                self.detail = None;
                self.hits.get_mut().clear();
                self.back = 0;
                self.visible_output.set(None);
            }
            Key::Home => self.back = usize::MAX,
            Key::Up => self.back = self.back.saturating_add(1),
            Key::PageUp => self.back = self.back.saturating_add(10),
            Key::Down => self.back = self.back.min(self.max_back.get()).saturating_sub(1),
            Key::PageDown => self.back = self.back.min(self.max_back.get()).saturating_sub(10),
            Key::End => self.back = 0,
            Key::Char('o') => {
                return Outcome::Open(match row.kind {
                    Kind::Agent => {
                        self.transcript = Some(row.id.clone());
                        row.id
                    }
                    Kind::Shell => row.owner,
                });
            }
            Key::Char('s') if row.kind == Kind::Agent && row.active() => {
                self.input = Some((Box::new(row), String::new()));
            }
            Key::Char('u') => return self.undo(memory),
            Key::Char('x' | 'r' | 'd') => return self.act(key, row),
            _ => {}
        }
        Outcome::None
    }

    fn session_index(&self, sessions: &[&Session]) -> usize {
        sessions
            .iter()
            .position(|session| Some(&session.id) == self.project_session.as_ref())
            .unwrap_or(0)
    }

    fn project_key(&mut self, memory: &mut Memory, key: &Key, viewing: Option<&str>) -> Outcome {
        let projects = self.data.as_ref().map(Data::projects).unwrap_or_default();
        let previous = self.card;
        self.card = self.card.min(projects.len().saturating_sub(1));
        match key {
            Key::Up | Key::Char('k') => self.card = self.card.saturating_sub(1),
            Key::Down | Key::Char('j') => {
                self.card = (self.card + 1).min(projects.len().saturating_sub(1))
            }
            Key::Char('u') => {
                let Some((project, _, sessions)) = memory.shelved.last() else {
                    self.notes = vec![("No removed project to restore".into(), false)];
                    return Outcome::None;
                };
                let acts = sessions
                    .iter()
                    .map(|session| Act::Unarchive {
                        project: project.clone(),
                        session: session.clone(),
                    })
                    .collect();
                return self.run(acts);
            }
            _ => {}
        }
        if previous != self.card {
            self.project_session = None;
        }
        let (Some(data), Some(project)) = (&self.data, projects.get(self.card).cloned()) else {
            return Outcome::None;
        };
        let name = data.project(&project);
        match key {
            Key::Enter => {
                self.project = Some(project);
                self.view = View::Tasks;
                self.selected = None;
            }
            Key::Char('h') => return Outcome::Projects,
            Key::Left | Key::Right | Key::Char('o') => {
                let sessions = data.project_sessions(&project);
                let index = self.session_index(&sessions);
                let next = match key {
                    Key::Left => index.saturating_sub(1),
                    Key::Right => (index + 1).min(sessions.len().saturating_sub(1)),
                    _ => index,
                };
                if let Some(session) = sessions.get(next) {
                    if *key == Key::Char('o') {
                        return Outcome::Open(session.id.clone());
                    }
                    self.project_session = Some(session.id.clone());
                }
            }
            Key::Char('x') => {
                let targets = stops(data, &project);
                if targets.is_empty() {
                    self.notes = vec![(format!("Nothing is running in {name}"), false)];
                } else {
                    let question = format!(
                        "Stop {} tasks in {name}? enter stops · esc keeps",
                        targets.len()
                    );
                    memory.stopped.remove(&project);
                    self.confirm = Some(Confirmation::Stop(question, targets));
                }
            }
            Key::Char('r') => {
                let set: Vec<Act> = memory
                    .stopped
                    .get(&project)
                    .into_iter()
                    .flatten()
                    .rev()
                    .cloned()
                    .map(Act::Restart)
                    .collect();
                if set.is_empty() {
                    self.notes = vec![(format!("No tasks were stopped here in {name}"), false)];
                } else {
                    return self.run(set);
                }
            }
            Key::Char('d') => return self.remove_project(project, None, viewing),
            _ => {}
        }
        Outcome::None
    }

    fn remove_project(
        &mut self,
        project: String,
        confirmed: Option<BTreeSet<String>>,
        viewing: Option<&str>,
    ) -> Outcome {
        let Some(data) = &self.data else {
            return Outcome::None;
        };
        let name = data.project(&project);
        if let Some(id) = viewing {
            let Some(open) = data.session(id) else {
                self.notes = vec![(
                    "Cannot verify the open Session; refresh and confirm again".into(),
                    true,
                )];
                return Outcome::None;
            };
            if open.project == project {
                self.notes = vec![(
                    format!("{name} holds the open Session; open another Session first"),
                    true,
                )];
                return Outcome::None;
            }
        }
        let roots = data.project_roots(&project);
        if roots.is_empty()
            || self.error.is_some()
            || confirmed
                .as_ref()
                .is_some_and(|expected| *expected != roots)
        {
            self.notes = vec![(
                format!("Cannot verify {name} Sessions; refresh and confirm again"),
                true,
            )];
            return Outcome::None;
        }
        if confirmed.is_none() {
            self.confirm = Some(Confirmation::Remove { project, roots });
            return Outcome::None;
        }
        let mut acts = stops(data, &project);
        acts.extend(roots.into_iter().map(|session| Act::Archive {
            project: project.clone(),
            name: name.clone(),
            session,
        }));
        self.run(acts)
    }
}

pub(crate) fn settle_closed(memory: &mut Memory, response: Response) {
    if let Response::Ran(_, results) = response {
        for (act, result) in results {
            if result.is_ok() {
                remember(memory, act);
            }
        }
    }
}

fn stops(data: &Data, project: &str) -> Vec<Act> {
    let mut rows: Vec<&Row> = data
        .rows
        .iter()
        .filter(|row| row.project == project && row.active() && !data.fixed(row))
        .collect();
    rows.sort_by_key(|row| row.kind == Kind::Shell);
    rows.into_iter().rev().cloned().map(Act::Stop).collect()
}

fn remember(memory: &mut Memory, act: Act) {
    let same = |left: &Row, right: &Row| left.same_execution(right);
    match act {
        Act::Stop(row) => {
            let set = memory.stopped.entry(row.project.clone()).or_default();
            set.retain(|item| !same(item, &row));
            set.push(row);
        }
        Act::Restart(row) => {
            if let Some(set) = memory.stopped.get_mut(&row.project) {
                set.retain(|item| !same(item, &row));
            }
        }
        Act::Remove(row) => {
            memory.removed.retain(|item| !same(item, &row));
            memory.removed.push(row);
        }
        Act::Restore(row) => memory.removed.retain(|item| !same(item, &row)),
        Act::Archive {
            project,
            name,
            session,
        } => match memory.shelved.iter_mut().find(|item| item.0 == project) {
            Some(item) => item.2.push(session),
            None => memory.shelved.push((project, name, vec![session])),
        },
        Act::Unarchive { project, session } => {
            for item in memory.shelved.iter_mut().filter(|item| item.0 == project) {
                item.2.retain(|id| id != &session);
            }
            memory.shelved.retain(|item| !item.2.is_empty());
        }
        Act::Steer(..) => {}
    }
}

fn glyph(row: &Row) -> (&'static str, Color) {
    match row.state.as_str() {
        "starting" | "running" | "supervising" | "cancelling" => ("●", INFO),
        "waiting" => ("◆", WARNING),
        "failed" | "lost" | "timeout" => ("✕", ERROR),
        "completed" => ("✓", SUCCESS),
        "exited" if row.exit.is_none_or(|code| code == 0) => ("✓", SUCCESS),
        "exited" => ("✕", ERROR),
        _ => ("○", QUIET),
    }
}

fn state_word(row: &Row) -> String {
    match row.exit {
        Some(code) if !row.active() => format!("{} {code}", row.state),
        _ => row.state.clone(),
    }
}

fn put(
    canvas: &mut Canvas,
    x: usize,
    y: usize,
    right: usize,
    text: &str,
    color: Color,
    bold: bool,
) {
    if right > x {
        canvas.text(x, y, right, &truncate(text, right - x), color, bold);
    }
}

impl Page {
    pub(crate) fn filtered(&mut self, kind: usize) {
        self.kind = kind.min(KINDS.len() - 1);
    }

    pub(crate) fn destination(&self) -> &'static str {
        if let Some((target, stop)) = &self.target {
            return if *stop {
                "stop"
            } else if target.kind == Kind::Shell {
                "shell"
            } else {
                "agent"
            };
        }
        if matches!(
            self.confirm,
            Some(Confirmation::Stop(..) | Confirmation::TaskStop(..))
        ) {
            return "stop";
        }
        if let Some((kind, _)) = &self.detail {
            return match kind {
                Kind::Agent => "agent",
                Kind::Shell => "shell",
            };
        }
        match (self.view, self.kind) {
            (View::Projects, _) => "team",
            (View::Tasks, 1) => "subagents",
            (View::Tasks, 2) => "shells",
            _ => "tasks",
        }
    }

    pub(crate) fn heading(&self) -> &'static str {
        match (self.view, self.kind) {
            (View::Tasks, 1) => "Subagents",
            (View::Tasks, 2) => "Shells",
            (View::Projects, _) => "Projects",
            _ => "Running",
        }
    }
}

pub(crate) fn render(page: &Page, memory: &Memory, size: (usize, usize), now: u64) -> Frame {
    let (width, height) = size;
    page.hits.borrow_mut().clear();
    page.visible_output.set(None);
    let mut canvas = Canvas::new(size);
    let right = width.saturating_sub(2);
    if width < 40 || height < 12 {
        put(
            &mut canvas,
            1,
            0,
            width,
            "Running · enlarge the terminal · esc back",
            QUIET,
            false,
        );
        return canvas.frame(None);
    }
    let title = match page.view {
        View::Tasks => page.heading(),
        View::Projects => "Projects · team and processes",
    };
    put(&mut canvas, 2, 0, right, title, TEXT, true);
    let footer = height - 1;
    let Some(data) = &page.data else {
        let (text, color) = match &page.error {
            Some(error) => (format!("Could not read tasks: {}", safe(error)), ERROR),
            None => ("Loading tasks…".into(), QUIET),
        };
        put(&mut canvas, 2, 2, right, &text, color, false);
        put(
            &mut canvas,
            2,
            footer,
            right,
            "g retry · esc back",
            QUIET,
            false,
        );
        return canvas.frame(None);
    };
    let mut note_row = height - 2;
    if let Some(confirm) = &page.confirm {
        let question = match confirm {
            Confirmation::Stop(question, _) => question.clone(),
            Confirmation::TaskStop(row, targets) => format!(
                "Stop {} and what it owns ({} tasks)? enter stops · esc keeps",
                truncate(&safe(&row.title), 30),
                targets.len()
            ),
            Confirmation::Remove { project, roots } => {
                let name = data.project(project);
                let running = data
                    .rows
                    .iter()
                    .filter(|row| {
                        roots.contains(&row.root) && &row.project == project && row.active()
                    })
                    .count();
                format!(
                    "Remove {name}: stop {running} tasks, keep its files? enter removes · esc keeps"
                )
            }
        };
        put(&mut canvas, 2, note_row, right, &question, WARNING, true);
    } else if let Some((_, text)) = &page.input {
        put(
            &mut canvas,
            2,
            note_row,
            right,
            &format!("Steer this agent: {text}▏"),
            INFO,
            true,
        );
    } else {
        let unread = data.unread.first().map(|error| (safe(error), true));
        let error = page.error.as_ref().map(|error| {
            (
                format!("Refresh failed, showing the last list: {}", safe(error)),
                true,
            )
        });
        let notes: Vec<_> = page
            .notes
            .iter()
            .cloned()
            .chain(error)
            .chain(unread)
            .collect();
        let shown = notes.len().min(3);
        note_row = height.saturating_sub(1 + shown.max(1));
        for (offset, (text, failed)) in notes.iter().take(shown).enumerate() {
            let color = if *failed { ERROR } else { LABEL };
            put(&mut canvas, 2, note_row + offset, right, text, color, false);
        }
    }
    let bottom = note_row;
    match page.view {
        View::Tasks => {
            let detail = page
                .detail
                .as_ref()
                .and_then(|key| page.row(key))
                .filter(|row| !memory.hidden(row));
            let selected = detail.or_else(|| {
                if width < aside::FROM || page.kind == 2 {
                    return None;
                }
                page.current(memory).and_then(|key| page.row(&key))
            });
            let list = if selected.is_none() {
                right
            } else if width >= aside::FROM {
                right.saturating_sub((width * 2 / 5).clamp(56, 72))
            } else {
                0
            };
            if list > 0 {
                tasks(&mut canvas, page, memory, data, (list, bottom), now);
            }
            if let Some(row) = selected {
                let left = if list == 0 { 0 } else { list + 2 };
                aside::draw(
                    &mut canvas,
                    page,
                    data,
                    memory,
                    row,
                    (left, right, bottom),
                    now,
                );
            }
            if let Some(row) = detail {
                let hint = match row.kind {
                    _ if data.fixed(row) => "o open Session · End latest · esc back",
                    Kind::Agent => {
                        "esc back · ↑↓ scroll · g refresh · u undo · o transcript · s steer · x stop · r restart · d remove"
                    }
                    Kind::Shell => {
                        "esc back · ↑↓ scroll · End latest · g refresh · u undo · o owner · x stop · r restart · d remove"
                    }
                };
                put(&mut canvas, 2, footer, right, hint, QUIET, false);
            } else {
                let more = if data.more { " · n more" } else { "" };
                let hint = format!(
                    "↑↓ · enter detail · x stop · r restart · d remove · u undo · tab projects{more} · esc"
                );
                put(&mut canvas, 2, footer, right, &hint, QUIET, false);
            }
        }
        View::Projects => {
            projects(&mut canvas, page, memory, data, (right, bottom), now);
            put(
                &mut canvas,
                2,
                footer,
                right,
                "enter team · o open · x stop tasks · r restart · d remove · u restore · tab · esc",
                QUIET,
                false,
            );
        }
    }
    canvas.frame(None)
}

fn tasks(
    canvas: &mut Canvas,
    page: &Page,
    memory: &Memory,
    data: &Data,
    (right, bottom): (usize, usize),
    now: u64,
) {
    let items = page.items(memory);
    let shown: Vec<&Row> = items
        .iter()
        .filter_map(|item| match item {
            Item::Row {
                index,
                matched: true,
                ..
            } => Some(&data.rows[*index]),
            _ => None,
        })
        .collect();
    let agents = shown.iter().filter(|row| row.kind == Kind::Agent).count();
    let shells = shown.len() - agents;
    let running = shown.iter().filter(|row| row.active()).count();
    let counted =
        |count: usize, word: &str| format!("{count} {word}{}", if count == 1 { "" } else { "s" });
    let counts = match page.kind {
        1 => format!("Matching: {}", counted(agents, "agent")),
        2 => format!("Matching: {}", counted(shells, "shell")),
        _ => format!(
            "{} · {}",
            counted(agents, "agent"),
            counted(shells, "shell")
        ),
    };
    put(
        canvas,
        14,
        0,
        right,
        &format!("{counts} · {running} active"),
        QUIET,
        false,
    );
    let project = page
        .project
        .as_ref()
        .map_or_else(|| "All projects".into(), |id| data.project(id));
    put(
        canvas,
        2,
        1,
        right,
        &format!(
            "p Project: {project} · m Machine: {} (only this one is known)",
            MACHINES[page.machine]
        ),
        LABEL,
        false,
    );
    put(
        canvas,
        2,
        2,
        right,
        &format!(
            "f State: {} · t Type: {}",
            STATES[page.state], KINDS[page.kind]
        ),
        LABEL,
        false,
    );
    if shown.is_empty() {
        let text = if data.rows.is_empty() {
            "No agents or shells yet"
        } else {
            "Nothing matches these filters"
        };
        put(canvas, 2, 4, right, text, QUIET, false);
        return;
    }
    let current = page
        .selected
        .as_ref()
        .and_then(|key| {
            shown
                .iter()
                .copied()
                .find(|row| row.kind == key.0 && row.id == key.1)
        })
        .or_else(|| shown.first().copied());
    let selected = match &page.confirm {
        Some(Confirmation::TaskStop(row, _)) => shown
            .iter()
            .copied()
            .find(|s| s.same_execution(row))
            .or(current),
        _ => current,
    };
    if page.kind != 0 {
        filtered_tasks(
            canvas,
            page,
            memory,
            data,
            (&shown, selected),
            (right, bottom),
            now,
        );
        return;
    }
    let mut start = 0;
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for item in &items {
        let tall = if matches!(item, Item::Lead(_)) { 1 } else { 2 };
        spans.push((start, tall));
        start += tall;
    }
    let is_current = |item: &Item| match item {
        Item::Row { index, .. } => {
            selected.is_some_and(|row| std::ptr::eq(row, &data.rows[*index]))
        }
        Item::Lead(_) => false,
    };
    let top = 4;
    let viewport = bottom.saturating_sub(top);
    let scroll = items
        .iter()
        .position(is_current)
        .map_or(0, |at| (spans[at].0 + spans[at].1).saturating_sub(viewport));
    let line = |offset: usize| {
        (offset >= scroll && offset < scroll + viewport).then(|| top + offset - scroll)
    };
    for (item, (offset, _)) in items.iter().zip(&spans) {
        match item {
            Item::Lead(root) => {
                if let Some(y) = line(*offset) {
                    put(
                        canvas,
                        2,
                        y,
                        right,
                        &format!("◇ {}", lead_summary(data, memory, root)),
                        TEXT,
                        true,
                    );
                }
            }
            Item::Row {
                index,
                branch,
                rail,
                matched,
            } => {
                let row = &data.rows[*index];
                let active = is_current(item);
                let (symbol, ink) = glyph(row);
                let word = format!("{} · {}", safe(&state_word(row)), row.duration(now));
                let word_at = right.saturating_sub(crate::terminal::cell_width(&word));
                let indent = 2 + branch.chars().count();
                if let Some(y) = line(*offset) {
                    if active {
                        canvas.band(0, y, right, SELECTED);
                        put(canvas, 0, y, right, "▌", INFO, false);
                    }
                    if *matched {
                        page.target(row, y, 2..right, Key::Enter);
                    }
                    put(canvas, 2, y, right, branch, QUIET, false);
                    put(canvas, indent, y, right, symbol, ink, false);
                    let kind = if row.kind == Kind::Agent {
                        row.agent.as_str()
                    } else {
                        "shell"
                    };
                    put(
                        canvas,
                        indent + 2,
                        y,
                        word_at.saturating_sub(1),
                        &format!("{} · {}", safe(kind), safe(&row.title)),
                        if *matched { TEXT } else { QUIET },
                        active,
                    );
                    put(canvas, word_at, y, right, &word, ink, false);
                }
                if let Some(y) = line(*offset + 1) {
                    if active {
                        canvas.band(0, y, right, SELECTED);
                        put(canvas, 0, y, right, "▌", INFO, false);
                    }
                    if *matched {
                        page.target(row, y, 2..right, Key::Enter);
                    }
                    put(canvas, 2, y, right, rail, QUIET, false);
                    let mut meta = format!(
                        "{} / This machine / {}",
                        data.project(&row.project),
                        data.branch(&row.directory)
                    );
                    if row.kind == Kind::Agent {
                        meta.push_str(&format!(" / {}", safe(&row.model)));
                    } else {
                        meta.push_str(&format!(" / owner {}", data.title(&row.owner)));
                    }
                    put(canvas, indent + 2, y, right, &meta, QUIET, false);
                }
            }
        }
    }
}

fn lead_summary(data: &Data, memory: &Memory, root: &str) -> String {
    let count = |kind, label| {
        crate::sheet_view::plural(
            data.rows
                .iter()
                .filter(|row| row.root == root && row.kind == kind && !memory.hidden(row))
                .count(),
            label,
        )
    };
    format!(
        "{} · lead session · {} · {} total",
        data.title(root),
        count(Kind::Agent, "agent"),
        count(Kind::Shell, "shell")
    )
}

fn filtered_tasks(
    canvas: &mut Canvas,
    page: &Page,
    memory: &Memory,
    data: &Data,
    (rows, selected): (&[&Row], Option<&Row>),
    (right, bottom): (usize, usize),
    now: u64,
) {
    use crate::terminal::cell_width;
    let shell = page.kind == 2;
    let heading = if shell { "Command" } else { "Subagent" };
    put(canvas, 4, 3, right, heading, LABEL, true);
    let available = bottom.saturating_sub(4);
    let stride = if available >= 8 { 4 } else { 3 };
    let slots = (available / stride).max(1);
    let active = rows
        .iter()
        .position(|row| selected.is_some_and(|current| std::ptr::eq(*row, current)))
        .unwrap_or(0);
    let first = (active + 1).saturating_sub(slots);
    let mut leads = BTreeMap::new();
    for (index, row) in rows.iter().enumerate().skip(first).take(slots) {
        let y = 4 + (index - first) * stride;
        let mutable = row.active() && !data.fixed(row);
        let stop_at = right.saturating_sub(6);
        let end = if mutable {
            stop_at.saturating_sub(2)
        } else {
            right
        };
        let state = format!("{} · {}", safe(&state_word(row)), row.duration(now));
        let state_at = end.saturating_sub(cell_width(&state)).max(5);
        let (symbol, tone) = glyph(row);
        let title = format!(
            "{} · {}",
            if shell {
                "shell".into()
            } else {
                safe(&row.agent)
            },
            safe(&row.title)
        );
        let name = if shell {
            format!(">_ {symbol}")
        } else {
            format!("▙▟ {symbol}")
        };
        let chosen = index == active;
        for line in y..(y + 3).min(bottom) {
            if chosen {
                canvas.band(0, line, right, SELECTED);
                put(canvas, 0, line, right, "▌", crate::chrome::ACTIVE, false);
            } else {
                canvas.band(1, line, right.saturating_sub(1), crate::dialog::PANEL);
            }
            page.target(row, line, 1..right, Key::Enter);
        }
        put(canvas, 2, y, right, &name, tone, true);
        put(canvas, 7, y, state_at.saturating_sub(1), &title, TEXT, true);
        put(canvas, state_at, y, end, &state, tone, false);
        if mutable {
            put(canvas, stop_at, y, right, "x Stop", ERROR, true);
            page.target(row, y, stop_at..right, Key::Char('x'));
        }
        let project = data.project(&row.project);
        let branch = data.branch(&row.directory);
        let who = if shell {
            let owner = data
                .rows
                .iter()
                .find(|parent| {
                    parent.kind == Kind::Agent
                        && parent.id == row.owner
                        && parent.root == row.root
                        && !memory.hidden(parent)
                })
                .map_or_else(|| data.title(&row.owner), |parent| safe(&parent.title));
            format!("owner {owner}")
        } else {
            safe(&row.model)
        };
        let meta = format!("{project} / This machine / {who} / {branch}");
        put(canvas, 7, y + 1, right, &meta, QUIET, false);
        let extra = if shell {
            let pid = row
                .pid
                .map_or_else(|| "not reported".into(), |pid| pid.to_string());
            let base = format!("PID {pid} · ");
            let path = directory_label(
                row.cwd.as_deref().unwrap_or(&row.directory),
                right.saturating_sub(7 + cell_width(&base)),
            );
            format!("{base}{path}")
        } else {
            leads
                .entry(&row.root)
                .or_insert_with(|| lead_summary(data, memory, &row.root))
                .clone()
        };
        put(canvas, 7, y + 2, right, &extra, LABEL, false);
    }
}

fn projects(
    canvas: &mut Canvas,
    page: &Page,
    memory: &Memory,
    data: &Data,
    (right, bottom): (usize, usize),
    now: u64,
) {
    let columns = if canvas.width() >= 140 { 2 } else { 1 };
    let stride = canvas.width() / columns;
    let card_width = stride - 2;
    let top = if memory.shelved.is_empty() { 2 } else { 3 };
    let viewport = bottom.saturating_sub(top);
    let projects = data.projects();
    let chosen = page.card.min(projects.len().saturating_sub(1));
    let mut cards: Vec<Vec<(String, Color, bool)>> = Vec::new();
    for project in projects {
        let sessions = data.project_sessions(&project);
        let selected = page.session_index(&sessions);
        let rows: Vec<&Row> = data
            .rows
            .iter()
            .filter(|row| row.project == project && !memory.hidden(row))
            .collect();
        let running = rows.iter().filter(|row| row.active()).count();
        let directory = data
            .sessions
            .iter()
            .find(|session| session.project == project)
            .map_or_else(String::new, |session| session.directory.clone());
        let room = card_width.saturating_sub(2 + "This machine ·  · ".chars().count());
        let branch = crate::projects::middle(
            &data.branch(&directory),
            room.saturating_sub((room / 2).min(32)),
        );
        let path = directory_label(
            &directory,
            room.saturating_sub(crate::terminal::cell_width(&branch)),
        );
        let mut card = vec![
            (
                format!("{} · {running} running", data.project(&project)),
                TEXT,
                true,
            ),
            (format!("This machine · {branch} · {path}"), QUIET, false),
        ];
        let slots = viewport.saturating_sub(5);
        let listed = sessions
            .len()
            .min((slots / 2).max(slots.saturating_sub(rows.len())));
        let tasks = rows.len().min(slots.saturating_sub(listed));
        let heading = |text: &str, total: usize, shown: usize, action: &str| {
            let more = if shown < total {
                format!("  +{} more · {action}", total - shown)
            } else {
                String::new()
            };
            (format!("{text}  {total}{more}"), INFO, true)
        };
        card.push(heading("SESSIONS", sessions.len(), listed, "←→"));
        let first = (selected + 1).saturating_sub(listed);
        for (index, session) in sessions.iter().enumerate().skip(first).take(listed) {
            let active = index == selected && cards.len() == chosen;
            let mark = if active { "›" } else { "·" };
            let title = data.title(&session.id);
            card.push((
                format!("  {mark} {title}"),
                if active { SUCCESS } else { TEXT },
                active,
            ));
        }
        card.push(heading("TEAM & PROCESSES", rows.len(), tasks, "enter"));
        let expanded = viewport >= 22 && listed + 2 * tasks <= slots;
        for row in rows.iter().take(tasks) {
            let (mark, tone) = glyph(row);
            let icon = if row.kind == Kind::Agent {
                "▙▟"
            } else {
                ">_"
            };
            let title = if row.kind == Kind::Agent {
                format!("{}  {}", safe(&row.agent), safe(&row.title))
            } else {
                safe(&row.title)
            };
            let status = format!("{} · {}", safe(&state_word(row)), row.duration(now));
            let owner = data.title(&row.owner);
            if expanded {
                card.push((format!("{icon} {title}"), TEXT, true));
                let owner = crate::projects::middle(
                    &owner,
                    card_width.saturating_sub(16 + crate::terminal::cell_width(&status)),
                );
                card.push((format!(" {mark} Owner {owner} · {status}"), tone, false));
            } else {
                let room = card_width.saturating_sub(10 + crate::terminal::cell_width(&status));
                let owner = crate::projects::middle(&owner, room / 2);
                let title = truncate(
                    &title,
                    room.saturating_sub(crate::terminal::cell_width(&owner)),
                );
                card.push((format!("{mark} {title} / {owner} · {status}"), tone, false));
            }
        }
        card.push((
            "enter Team   x Stop tasks   ←→ o Open   h Project Home".to_owned(),
            INFO,
            false,
        ));
        cards.push(card);
    }
    let removed: Vec<&str> = memory.shelved.iter().map(|item| item.1.as_str()).collect();
    if !removed.is_empty() {
        put(
            canvas,
            2,
            1,
            right,
            &format!("Removed from list: {} · u restores", removed.join(", ")),
            WARNING,
            false,
        );
    }
    if cards.is_empty() {
        put(
            canvas,
            2,
            top,
            right,
            "No projects with Sessions",
            QUIET,
            false,
        );
        return;
    }
    let height = |pair: &[Vec<(String, Color, bool)>]| pair.iter().map(Vec::len).max().unwrap_or(0);
    let selected_top = cards
        .chunks(columns)
        .take(chosen / columns)
        .map(|pair| height(pair) + 1)
        .sum::<usize>();
    let scroll = (selected_top + cards[chosen].len()).saturating_sub(viewport);
    let mut start = 0;
    for (line, pair) in cards.chunks(columns).enumerate() {
        if start >= scroll + viewport {
            break;
        }
        for (col, card) in pair.iter().enumerate() {
            let selected = line * columns + col == chosen;
            let x = col * stride;
            for (offset, (text, color, bold)) in card.iter().enumerate() {
                let at = start + offset;
                if at < scroll || at >= scroll + viewport {
                    continue;
                }
                let y = top + at - scroll;
                if selected {
                    canvas.band(x, y, card_width, SELECTED);
                    put(canvas, x, y, x + card_width, "▌", INFO, false);
                } else {
                    canvas.band(x, y, card_width, crate::dialog::PANEL);
                }
                put(canvas, x + 2, y, x + card_width, text, *color, *bold);
            }
        }
        start += height(pair) + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    mod inspectors;

    fn row(kind: Kind, id: &str, owner: &str, project: &str, state: &str) -> Row {
        Row {
            kind,
            id: id.into(),
            owner: owner.into(),
            root: if project == "prj_a" { "ses_a" } else { "ses_b" }.into(),
            title: format!("title-{id}"),
            agent: "zeus".into(),
            model: "fixture/scripted".into(),
            state: state.into(),
            progress: String::new(),
            project: project.into(),
            directory: format!("/work/{project}"),
            workspace: None,
            cwd: None,
            started: 1_000,
            ended: (state != "running").then_some(4_000),
            pid: (kind == Kind::Shell).then_some(41),
            exit: None,
            run: (kind == Kind::Agent).then_some(2),
        }
    }

    fn session(id: &str, parent: Option<&str>, project: &str) -> Session {
        Session {
            id: id.into(),
            parent: parent.map(str::to_owned),
            title: format!("lead-{id}"),
            project: project.into(),
            directory: format!("/work/{project}"),
            workspace: None,
            updated: 1,
            standalone: false,
        }
    }

    fn data() -> Data {
        Data {
            sessions: vec![
                session("ses_a", None, "prj_a"),
                session("kid", Some("ses_a"), "prj_a"),
                session("ses_b", None, "prj_b"),
            ],
            rows: vec![
                row(Kind::Agent, "kid", "ses_a", "prj_a", "running"),
                row(Kind::Shell, "sh_kid", "kid", "prj_a", "running"),
                row(Kind::Shell, "sh_lead", "ses_a", "prj_a", "killed"),
                row(Kind::Agent, "other", "ses_b", "prj_b", "running"),
            ],
            branches: BTreeMap::from([("/work/prj_a".into(), "release/mac".into())]),
            names: BTreeMap::from([
                ("prj_a".into(), "Alpha".into()),
                ("prj_b".into(), "Beta".into()),
            ]),
            more: false,
            unread: Vec::new(),
        }
    }

    fn loaded(view: View) -> (Page, Memory) {
        let mut page = Page::open(view);
        let mut memory = Memory::default();
        let Some(Request::Load { generation, .. }) = page.due() else {
            panic!("expected a load");
        };
        page.settle(&mut memory, Response::Loaded(generation, Ok(data())));
        (page, memory)
    }

    fn text(page: &Page, memory: &Memory, size: (usize, usize)) -> String {
        render(page, memory, size, 9_000)
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn reopening_the_list_rejects_the_previous_read_and_job_result() {
        let mut memory = Memory::default();
        let mut first = Page::open(View::Tasks);
        let mut second = Page::open(View::Tasks);
        let Some(Request::Load {
            generation: old, ..
        }) = first.due()
        else {
            panic!()
        };
        let Some(Request::Load {
            generation: latest, ..
        }) = second.due()
        else {
            panic!()
        };
        second.settle(
            &mut memory,
            Response::Loaded(old, Err("previous read".into())),
        );
        let shown = text(&second, &memory, (140, 36));
        assert!(
            shown.contains("Loading tasks") && !shown.contains("previous read"),
            "{shown}"
        );
        first.settle(&mut memory, Response::Loaded(old, Ok(data())));
        second.settle(&mut memory, Response::Loaded(latest, Ok(data())));
        for page in [&mut first, &mut second] {
            press(page, &mut memory, Key::Char('x'));
        }
        let Outcome::Send(Request::Run(earlier, acts)) = press(&mut first, &mut memory, Key::Enter)
        else {
            panic!()
        };
        let Outcome::Send(Request::Run(current, now)) = press(&mut second, &mut memory, Key::Enter)
        else {
            panic!()
        };
        second.settle(
            &mut memory,
            Response::Ran(
                earlier,
                acts.into_iter()
                    .map(|act| (act, Err("previous result".into())))
                    .collect(),
            ),
        );
        assert!(!text(&second, &memory, (140, 36)).contains("previous result"));
        assert!(second.due().is_none());
        second.settle(
            &mut memory,
            Response::Ran(current, now.into_iter().map(|act| (act, Ok(()))).collect()),
        );
        assert!(text(&second, &memory, (140, 36)).contains("Stop: 2 of 2 done"));
    }

    #[test]
    fn changing_run_while_writing_guidance_never_redirects_the_message() {
        let (mut page, mut memory) = loaded(View::Tasks);
        for key in [Key::Enter, Key::Char('s'), Key::Char('a')] {
            press(&mut page, &mut memory, key);
        }
        page.mark();
        let Some(Request::Load { generation, .. }) = page.due() else {
            panic!()
        };
        let mut latest = data();
        latest.rows[0].run = Some(3);
        page.settle(&mut memory, Response::Loaded(generation, Ok(latest)));
        assert!(matches!(
            press(&mut page, &mut memory, Key::Enter),
            Outcome::None
        ));
        assert!(text(&page, &memory, (140, 36)).contains("nothing was sent"));
    }

    #[test]
    fn a_team_stop_cannot_follow_a_changed_run_or_member_set() {
        for change in ["run", "member", "owner"] {
            let (mut page, mut memory) = loaded(View::Projects);
            press(&mut page, &mut memory, Key::Char('x'));
            page.mark();
            let Some(Request::Load { generation, .. }) = page.due() else {
                panic!()
            };
            let mut latest = data();
            match change {
                "run" => latest.rows[0].run = Some(3),
                "member" => latest
                    .rows
                    .push(row(Kind::Shell, "new", "kid", "prj_a", "running")),
                _ => latest.rows[1].owner = "other".into(),
            }
            page.settle(&mut memory, Response::Loaded(generation, Ok(latest)));
            assert!(matches!(
                press(&mut page, &mut memory, Key::Enter),
                Outcome::None
            ));
            assert!(text(&page, &memory, (140, 36)).contains("nothing was sent"));
        }
    }

    #[test]
    fn a_wide_terminal_shows_the_selected_task_beside_the_list() {
        let (page, memory) = loaded(View::Tasks);
        let wide = text(&page, &memory, (160, 40));
        assert!(wide.contains("Owner") && wide.contains("Process"), "{wide}");
        assert!(!text(&page, &memory, (100, 40)).contains("Process"));
    }

    #[test]
    fn a_shell_that_ended_with_its_stopped_agent_counts_as_stopped() {
        let (page, _) = loaded(View::Tasks);
        let data = page.data.as_ref().expect("loaded rows");
        let shell = data
            .rows
            .iter()
            .find(|row| row.kind == Kind::Shell)
            .expect("a shell row")
            .clone();
        let owner = [shell.owner.clone()];
        let gone = || Err("Shell is unavailable in this family".to_owned());
        let stop = Act::Stop(shell.clone());
        assert!(ended_with_owner(&stop, gone(), &owner).is_ok());
        assert!(ended_with_owner(&stop, gone(), &[]).is_err());
        assert!(ended_with_owner(&stop, Err("may not have completed".into()), &owner).is_err());
        assert!(ended_with_owner(&Act::Restart(shell), gone(), &owner).is_err());
    }

    #[test]
    fn the_tree_header_counts_one_agent_in_the_singular() {
        let (mut page, memory) = loaded(View::Tasks);
        page.data.as_mut().unwrap().rows.truncate(1);
        let shown = text(&page, &memory, (140, 42));
        assert!(shown.contains("1 agent · 0 shells · 1 active"), "{shown}");
    }

    fn press(page: &mut Page, memory: &mut Memory, key: Key) -> Outcome {
        page.key(memory, &key, None)
    }

    fn acts(outcome: Outcome) -> Vec<Act> {
        match outcome {
            Outcome::Send(Request::Run(_, acts)) => acts,
            _ => panic!("expected actions"),
        }
    }

    fn targets(acts: &[Act]) -> Vec<String> {
        acts.iter().map(Act::subject).collect()
    }

    #[test]
    fn a_non_git_project_is_named_by_its_folder_and_its_card_keeps_machine_and_branch() {
        assert_eq!(project_name(&json!({"projectWorktree":"/"})), None);
        assert_eq!(
            project_name(&json!({"projectName":"","projectWorktree":"/work/app"})),
            Some("app")
        );
        let (mut page, memory) = loaded(View::Projects);
        let long = format!("/work{}/prj_a", "/deep".repeat(40));
        let data = page.data.as_mut().unwrap();
        data.names.remove("prj_a");
        for session in data.sessions.iter_mut() {
            if session.project == "prj_a" {
                session.directory = long.clone();
            }
        }
        data.branches.insert(long, "release/mac".into());
        let shown = text(&page, &memory, (140, 42));
        assert!(shown.contains("prj_a · "), "{shown}");
        assert!(
            shown.contains("This machine · release/mac · /work/deep"),
            "{shown}"
        );
    }

    #[test]
    fn project_cards_pair_at_the_dock_and_keep_the_selected_actions_on_resize() {
        let (mut page, mut memory) = loaded(View::Projects);
        assert_eq!(page.heading(), "Projects");
        for width in [139, 140, 160, 80] {
            let shown = text(&page, &memory, (width, 30));
            let row = |name: &str| shown.lines().position(|line| line.contains(name)).unwrap();
            assert_eq!(
                row("Alpha · 2 running") == row("Beta · 1 running"),
                width >= 140,
                "{shown}"
            );
            assert_eq!(shown.matches("x Stop tasks").count(), 2, "{shown}");
        }
        press(&mut page, &mut memory, Key::Down);
        for width in [140, 80, 140] {
            assert!(text(&page, &memory, (width, 14)).contains("Beta · 1 running"));
            assert!(
                matches!(press(&mut page,&mut memory,Key::Char('o')),Outcome::Open(id) if id=="ses_b")
            );
        }
        press(&mut page, &mut memory, Key::Char('x'));
        assert_eq!(
            targets(&acts(press(&mut page, &mut memory, Key::Enter))),
            ["title-other"]
        );
    }

    #[test]
    fn project_cards_list_sessions_and_each_task_with_its_actual_owner() {
        let (mut page, memory) = loaded(View::Projects);
        let data = page.data.as_mut().unwrap();
        for id in ["two", "three", "four", "five"] {
            data.sessions.push(session(id, None, "prj_a"));
        }
        for id in ["fourth-command", "fifth-command"] {
            data.rows
                .push(row(Kind::Shell, id, "two", "prj_a", "running"));
        }
        let frame = render(&page, &memory, (140, 36), 9_000);
        let lines = frame
            .lines
            .iter()
            .map(|line| line.text.chars().take(68).collect::<String>())
            .collect::<Vec<_>>();
        let shown = lines.join("\n");
        let at = |word: &str| {
            lines
                .iter()
                .position(|line| line.contains(word))
                .unwrap_or_else(|| panic!("{word}\n{shown}"))
        };
        assert!(at("SESSIONS") < at("lead-ses_a"));
        assert!(at("lead-ses_a") < at("lead-two"));
        assert!(at("lead-four") < at("lead-five"));
        assert!(at("lead-five") < at("TEAM & PROCESSES"));
        for (label, owner) in [
            ("title-kid", "lead-ses_a"),
            ("title-sh_kid", "lead-kid"),
            ("title-fourth-command", "lead-two"),
            ("title-fifth-command", "lead-two"),
        ] {
            let row = at(label);
            assert!(
                lines[row + 1].contains(owner)
                    && lines[row + 1].contains("running")
                    && lines[row + 1].contains("8s"),
                "{shown}"
            );
        }
        assert!(!shown.contains("more · enter"), "{shown}");
        let compact = text(&page, &memory, (80, 14));
        for word in [
            "Alpha",
            "SESSIONS",
            "TEAM & PROCESSES",
            "x Stop tasks",
            "more",
        ] {
            assert!(compact.contains(word), "{word}\n{compact}");
        }
    }

    #[test]
    fn a_project_opens_the_chosen_session_across_refresh_and_resize() {
        let (mut page, mut memory) = loaded(View::Projects);
        let mut second = session("second", None, "prj_a");
        second.updated = 20;
        page.data.as_mut().unwrap().sessions.push(second);
        assert!(
            matches!(press(&mut page, &mut memory, Key::Char('o')), Outcome::Open(id) if id == "second")
        );
        press(&mut page, &mut memory, Key::Right);
        let mut latest = page.data.clone().unwrap();
        latest.sessions[0].updated = 30;
        latest.sessions.swap(0, 2);
        page.mark();
        let Some(Request::Load { generation, .. }) = page.due() else {
            panic!()
        };
        page.settle(&mut memory, Response::Loaded(generation, Ok(latest)));
        for width in [140, 80] {
            let shown = text(&page, &memory, (width, 20));
            assert!(shown.contains("› lead-ses_a"), "{shown}");
            assert!(
                matches!(press(&mut page, &mut memory, Key::Char('o')), Outcome::Open(id) if id == "ses_a")
            );
        }
        press(&mut page, &mut memory, Key::Up);
        assert!(
            matches!(press(&mut page, &mut memory, Key::Char('o')), Outcome::Open(id) if id == "ses_b")
        );
    }

    #[test]
    fn long_directories_keep_the_folder_on_cards_and_both_task_inspectors() {
        let (mut page, mut memory) = loaded(View::Projects);
        let data = page.data.as_mut().unwrap();
        let path = format!("/root/{}/東京-workspace", "working-copy/".repeat(18));
        for session in &mut data.sessions {
            session.directory = if session.project == "prj_a" {
                path.clone()
            } else {
                path.replace("東京-workspace", "second-root")
            };
        }
        data.rows[0].directory = path.clone();
        data.branches.insert(path, "feature-row81".into());
        for size in [(80, 24), (100, 30), (140, 42)] {
            let shown = text(&page, &memory, size);
            for (name, branch) in [
                ("東京-workspace", "feature-row81"),
                ("second-root", "branch unknown"),
            ] {
                assert!(
                    shown.lines().any(|line| line
                        .split("This machine")
                        .skip(1)
                        .any(|card| card.contains(branch) && card.trim_end().ends_with(name))),
                    "{shown}"
                );
            }
        }
        press(&mut page, &mut memory, Key::Tab);
        let shown = text(&page, &memory, (140, 42));
        assert!(
            shown
                .lines()
                .any(|line| line.contains("Directory")
                    && line.trim_end().ends_with("東京-workspace")),
            "{shown}"
        );
        press(&mut page, &mut memory, Key::Enter);
        let shown = text(&page, &memory, (80, 24));
        assert!(
            shown.lines().any(
                |line| line.contains("Worktree") && line.trim_end().ends_with("東京-workspace")
            ),
            "{shown}"
        );
    }

    #[test]
    fn filtered_counts_distinguish_matches_from_retained_work_and_exclude_removed_shells() {
        let (mut page, mut memory) = loaded(View::Tasks);
        press(&mut page, &mut memory, Key::Char('f'));
        press(&mut page, &mut memory, Key::Char('t'));
        let shown = text(&page, &memory, (140, 42));
        assert!(shown.contains("Matching: 2 agents · 2 active"), "{shown}");
        assert!(
            shown.contains("lead session · 1 agent · 2 shells total"),
            "{shown}"
        );
        memory
            .removed
            .push(row(Kind::Shell, "sh_lead", "ses_a", "prj_a", "killed"));
        let shown = text(&page, &memory, (80, 24));
        assert!(
            shown.contains("lead session · 1 agent · 1 shell total"),
            "{shown}"
        );
        press(&mut page, &mut memory, Key::Char('t'));
        let shown = text(&page, &memory, (140, 42));
        assert!(shown.contains("Matching: 1 shell · 1 active"), "{shown}");
        assert!(
            shown.contains("title-kid") && shown.contains("title-sh_kid"),
            "{shown}"
        );
    }

    #[test]
    fn the_shell_filter_keeps_ancestors_visible_but_opens_only_a_matching_shell() {
        let (mut page, mut memory) = loaded(View::Tasks);
        page.filtered(2);
        press(&mut page, &mut memory, Key::Char('f'));
        let shown = text(&page, &memory, (140, 42));
        assert!(
            shown.contains("title-kid") && shown.contains("title-sh_kid"),
            "{shown}"
        );
        assert!(
            shown.contains("Command") && !shown.contains("Linked shells"),
            "{shown}"
        );
        assert!(
            matches!(press(&mut page, &mut memory, Key::Enter), Outcome::Send(Request::Tail(read)) if read.row.id == "sh_kid")
        );
    }

    #[test]
    fn linked_commands_keep_their_complete_state_in_the_inspector() {
        let (mut page, memory) = loaded(View::Tasks);
        page.data.as_mut().unwrap().rows[1].title =
            "cargo test --locked --package widget verify-final-case".into();
        let shown = text(&page, &memory, (140, 42));
        let (_, linked) = shown.split_once("Linked shells").unwrap();
        assert!(
            linked.contains("running") && linked.contains("verify-final-case"),
            "{shown}"
        );
    }

    #[test]
    fn a_stopped_shell_cannot_be_restarted_during_sync_and_can_be_retried_when_fresh() {
        let (mut page, mut memory) = loaded(View::Tasks);
        press(&mut page, &mut memory, Key::End);
        press(&mut page, &mut memory, Key::Up);
        let mut app = crate::session::App::new(
            Location {
                directory: "/work/prj_a".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_a".into()),
        );
        app.online = true;
        app.fresh = false;
        app.modal = crate::session::Modal::Operations(Box::new(page));
        app.press(Key::Char('r'), (140, 42));
        let crate::session::Modal::Operations(page) = &app.modal else {
            panic!("expected tasks")
        };
        let shown = text(page, &app.operations, (140, 42));
        assert!(
            shown.contains("Synchronizing") && shown.contains("nothing was sent"),
            "{shown}"
        );
        assert!(!page.busy);
        app.fresh = true;
        app.press(Key::Char('r'), (140, 42));
        assert!(matches!(&app.modal, crate::session::Modal::Operations(page) if page.busy));
    }

    #[test]
    fn an_agents_transcript_opens_on_the_focus_sheet_of_a_wide_terminal() {
        let (mut page, _) = loaded(View::Tasks);
        page.detail = Some((Kind::Agent, "kid".into()));
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/work/prj_a".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Home,
        );
        app.online = true;
        app.fresh = true;
        app.modal = crate::session::Modal::Operations(Box::new(page));
        let Some(crate::composer::Next::Switch(id)) = app.react(Key::Char('o'), (140, 42)) else {
            panic!("o should open the agent's Session");
        };
        app.switch(id);
        app.set_terminal_width(140);
        assert_eq!(app.sheets.view, crate::sheet::View::Focus);
    }

    #[test]
    fn one_list_shows_agents_and_owned_shells_under_their_lead_with_filters() {
        for size in [(80, 24), (140, 42)] {
            let (mut page, mut memory) = loaded(View::Tasks);
            let shown = text(&page, &memory, size);
            for expected in [
                "lead-ses_a",
                "└─ ",
                "title-kid",
                "title-sh_kid",
                "title-sh_lead",
                "release/mac",
                "This machine",
                "title-other",
            ] {
                assert!(shown.contains(expected), "{expected}\n{shown}");
            }
            press(&mut page, &mut memory, Key::Char('p'));
            let alpha = text(&page, &memory, size);
            assert!(alpha.contains("p Project: Alpha") && !alpha.contains("title-other"));
            press(&mut page, &mut memory, Key::Char('f'));
            press(&mut page, &mut memory, Key::Char('f'));
            let stopped = text(&page, &memory, size);
            assert!(stopped.contains("f State: Stopped") && stopped.contains("title-sh_lead"));
            assert!(!stopped.contains("title-sh_kid"));
            press(&mut page, &mut memory, Key::Char('m'));
            assert!(text(&page, &memory, size).contains("m Machine: This machine"));
        }
    }

    #[test]
    fn agent_detail_stops_only_its_subtree_and_reports_each_failure() {
        for size in [(80, 24), (140, 42)] {
            let (mut page, mut memory) = loaded(View::Tasks);
            press(&mut page, &mut memory, Key::Enter);
            let shown = text(&page, &memory, size);
            for expected in [
                "Agent detail",
                "lead-ses_a",
                "release/mac",
                "fixture/scripted",
            ] {
                assert!(shown.contains(expected), "{expected}\n{shown}");
            }
            press(&mut page, &mut memory, Key::Char('x'));
            assert!(text(&page, &memory, size).contains("2 tasks"));
            let sent = acts(press(&mut page, &mut memory, Key::Enter));
            assert_eq!(targets(&sent), ["title-kid", "title-sh_kid"]);
            let mut results: Vec<_> = sent.into_iter().map(|act| (act, Ok(()))).collect();
            results[1].1 = Err("still running".into());
            page.settle(&mut memory, Response::Ran(page.generation, results));
            let shown = text(&page, &memory, size);
            assert!(shown.contains("Stop: 1 of 2 done"), "{shown}");
            assert!(shown.contains("Stop failed · title-sh_kid: still running"));
        }
    }

    #[test]
    fn steering_sends_to_that_agent_only() {
        let (mut page, mut memory) = loaded(View::Tasks);
        press(&mut page, &mut memory, Key::Enter);
        press(&mut page, &mut memory, Key::Char('s'));
        for value in "go".chars() {
            press(&mut page, &mut memory, Key::Char(value));
        }
        let sent = acts(press(&mut page, &mut memory, Key::Enter));
        assert!(matches!(&sent[..], [Act::Steer(row, text)] if row.id == "kid" && text == "go"));
        let (operation, _, request) = sent[0].call().unwrap();
        assert_eq!(operation, "session.subagent.message");
        assert_eq!(
            request["params"],
            json!({"parentID":"ses_a","childID":"kid"})
        );
    }

    #[test]
    fn a_control_names_the_run_it_was_chosen_on() {
        let (mut page, mut memory) = loaded(View::Tasks);
        press(&mut page, &mut memory, Key::Enter);
        press(&mut page, &mut memory, Key::Char('s'));
        press(&mut page, &mut memory, Key::Char('g'));
        let sent = acts(press(&mut page, &mut memory, Key::Enter));
        let (_, _, request) = sent[0].call().unwrap();
        assert_eq!(request["payload"]["expectedRun"], 2);
        let shown = text(&page, &memory, (140, 42));
        assert!(shown.contains("Run 2 · kid"), "{shown}");
    }

    #[test]
    fn a_stopped_shell_can_be_removed_and_undone_and_a_running_one_cannot() {
        let (mut page, mut memory) = loaded(View::Tasks);
        press(&mut page, &mut memory, Key::Char('d'));
        assert!(text(&page, &memory, (80, 24)).contains("Stop it first"));
        press(&mut page, &mut memory, Key::End);
        press(&mut page, &mut memory, Key::Up);
        let sent = acts(press(&mut page, &mut memory, Key::Char('d')));
        assert_eq!(targets(&sent), ["title-sh_lead"]);
        let (operation, _, request) = sent[0].call().unwrap();
        assert_eq!(operation, "session.team.shell.control");
        assert_eq!(request["payload"]["action"], "remove");
        page.settle(
            &mut memory,
            Response::Ran(
                page.generation,
                sent.into_iter().map(|act| (act, Ok(()))).collect(),
            ),
        );
        assert!(!text(&page, &memory, (140, 42)).contains("title-sh_lead"));
        let undo = acts(press(&mut page, &mut memory, Key::Char('u')));
        assert!(matches!(&undo[..], [Act::Restore(row)] if row.id == "sh_lead"));
    }

    #[test]
    fn a_live_refresh_during_project_removal_updates_the_count_and_keeps_the_confirmed_project() {
        let (mut page, mut memory) = loaded(View::Projects);
        page.data
            .as_mut()
            .unwrap()
            .rows
            .retain(|row| row.project != "prj_a");
        page.mark();
        let Some(Request::Load { generation, .. }) = page.due() else {
            panic!("expected refresh")
        };
        press(&mut page, &mut memory, Key::Char('d'));
        let mut latest = data();
        latest.sessions.rotate_right(1);
        page.settle(&mut memory, Response::Loaded(generation, Ok(latest)));
        page.settle(
            &mut memory,
            Response::Loaded(generation - 1, Ok(Data::default())),
        );
        let shown = text(&page, &memory, (140, 42));
        assert!(
            shown.contains("Remove Alpha: stop 2 tasks, keep its files?"),
            "{shown}"
        );
        let sent = acts(press(&mut page, &mut memory, Key::Enter));
        assert_eq!(targets(&sent), ["title-sh_kid", "title-kid", "ses_a"]);
        assert_eq!(sent[1].call().unwrap().2["params"]["expectedRun"], 2);
        assert_eq!(sent[2].call().unwrap().2["payload"]["removed"], true);
    }

    #[test]
    fn removing_a_project_never_redirects_to_another_owner_or_the_open_session() {
        for moved in [true, false] {
            let (mut page, mut memory) = loaded(View::Projects);
            press(&mut page, &mut memory, Key::Char('d'));
            if moved {
                page.mark();
                let Some(Request::Load { generation, .. }) = page.due() else {
                    panic!("expected refresh")
                };
                let mut latest = data();
                latest.sessions[0].project = "prj_b".into();
                page.settle(&mut memory, Response::Loaded(generation, Ok(latest)));
            }
            assert!(matches!(
                page.key(&mut memory, &Key::Enter, (!moved).then_some("kid")),
                Outcome::None
            ));
            assert!(memory.shelved.is_empty());
        }
        let (mut page, mut memory) = loaded(View::Projects);
        press(&mut page, &mut memory, Key::Char('d'));
        assert!(matches!(
            page.key(&mut memory, &Key::Enter, Some("missing")),
            Outcome::None
        ));
        assert!(text(&page, &memory, (140, 42)).contains("Cannot verify the open Session"));
    }

    #[test]
    fn an_inflight_refresh_cannot_restore_tasks_after_a_mutation() {
        let (mut page, mut memory) = loaded(View::Projects);
        page.mark();
        let Some(Request::Load { generation, .. }) = page.due() else {
            panic!("missing load")
        };
        press(&mut page, &mut memory, Key::Char('x'));
        let stopped = acts(press(&mut page, &mut memory, Key::Enter));
        page.settle(
            &mut memory,
            Response::Ran(
                page.generation,
                stopped.into_iter().map(|act| (act, Ok(()))).collect(),
            ),
        );
        page.settle(
            &mut memory,
            Response::Loaded(generation, Ok(Data::default())),
        );
        assert!(text(&page, &memory, (140, 42)).contains("Beta · 1 running"));
        assert!(
            matches!(page.due(), Some(Request::Load { generation: fresh, .. }) if fresh > generation)
        );
    }

    #[compio::test]
    async fn removal_verifies_live_owners_and_stops_before_archive_and_undo_never_restarts() {
        async fn inventory(peer: &mut crate::testing::Peer, shells: Value) {
            let root = json!({"id":"ses_a","projectID":"prj_a","scope":"bound","title":"Alpha",
                "location":{"directory":"/work/prj_a"},"time":{"created":1,"updated":1},"cost":0,
                "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}});
            let (op, body) = peer
                .answer(json!({"data":{"data":[root],"cursor":{}}}))
                .await;
            assert_eq!(op, "session.list");
            assert_eq!(body["query"]["project"], "prj_a");
            let (op, body) = peer.answer(json!({"data":{"data":[],"summary":{"total":0,"active":0,"running":0,"waiting":0},"cursor":{}}})).await;
            assert_eq!(op, "session.subagent.list");
            assert_eq!(body["params"]["parentID"], "ses_a");
            assert_eq!(peer.answer(shells).await.0, "session.team.shell.list");
        }
        for case in [
            "changed owner",
            "partial",
            "failed stop",
            "new work",
            "success",
        ] {
            let (mut page, mut memory) = loaded(View::Projects);
            let data = page.data.as_mut().unwrap();
            data.rows.retain(|row| row.project != "prj_a");
            data.rows
                .push(row(Kind::Shell, "sh_lead", "ses_a", "prj_a", "running"));
            press(&mut page, &mut memory, Key::Char('d'));
            let sent = acts(press(&mut page, &mut memory, Key::Enter));
            let (client, mut peer) = crate::testing::peer().await;
            let ((), ()) = futures_util::join!(
                async {
                    let results = perform(&client, sent).await;
                    page.settle(&mut memory, Response::Ran(page.generation, results));
                    if case == "failed stop" {
                        let shown = text(&page, &memory, (140, 42));
                        assert!(shown.contains("Stop failed · title-sh_lead"), "{shown}");
                        assert!(shown.contains("Not removed"), "{shown}");
                    }
                    let undo = press(&mut page, &mut memory, Key::Char('u'));
                    if case == "success" {
                        let results = perform(&client, acts(undo)).await;
                        page.settle(&mut memory, Response::Ran(page.generation, results));
                        assert!(text(&page, &memory, (140, 42)).contains("Restore: 1 of 1 done"));
                    } else {
                        assert!(matches!(undo, Outcome::None), "{case}");
                    }
                    assert!(memory.shelved.is_empty());
                    wire::read(
                        &client,
                        "session.team.shell.list",
                        Scope::Session("ses_b".into()),
                        json!({}),
                    )
                    .await
                    .unwrap();
                },
                async {
                    let shell = |id: &str, owner: &str| json!({"id":id,"ownerID":owner,"projectID":"prj_a","command":"work","status":"running","startedAt":1000});
                    let owner = if case == "changed owner" {
                        "ses_b"
                    } else {
                        "ses_a"
                    };
                    inventory(
                        &mut peer,
                        json!({"data":[shell("sh_lead",owner)],"truncated":case == "partial"}),
                    )
                    .await;
                    if case != "partial" && case != "changed owner" {
                        let (op, body) = if case == "failed stop" {
                            peer.reject("ycoding.v5.Connector_Error", json!({"code":"outcome_unknown","message":"Shell stop outcome is unknown"})).await
                        } else {
                            peer.answer(json!({})).await
                        };
                        assert_eq!(op, "session.team.shell.control");
                        assert_eq!(
                            body["payload"],
                            json!({"shellID":"sh_lead","action":"stop"})
                        );
                        if case != "failed stop" {
                            let after = if case == "new work" {
                                vec![shell("sh_next", "ses_a")]
                            } else {
                                vec![]
                            };
                            inventory(&mut peer, json!({"data":after,"truncated":false})).await;
                        }
                        if case == "success" {
                            for expected in ["session.archive", "session.unarchive"] {
                                let (op, body) = peer.answer(json!({"data":{}})).await;
                                assert_eq!(op, expected);
                                assert_eq!(body["params"]["sessionID"], "ses_a");
                                if expected == "session.archive" {
                                    assert_eq!(body["payload"]["removed"], true);
                                }
                            }
                        }
                    }
                    assert_eq!(
                        peer.answer(json!({"data":[],"truncated":false})).await.0,
                        "session.team.shell.list",
                        "unexpected extra action: {case}"
                    );
                }
            );
        }
    }

    #[test]
    fn project_stop_restart_remove_and_restore_never_touch_another_project() {
        for size in [(80, 24), (140, 42)] {
            let (mut page, mut memory) = loaded(View::Projects);
            let shown = text(&page, &memory, size);
            for expected in [
                "Alpha · 2 running",
                "release/mac",
                "lead-ses_a",
                "Beta · 1 running",
            ] {
                assert!(shown.contains(expected), "{expected}\n{shown}");
            }
            press(&mut page, &mut memory, Key::Char('x'));
            let stopped = acts(press(&mut page, &mut memory, Key::Enter));
            assert_eq!(targets(&stopped), ["title-sh_kid", "title-kid"]);
            page.settle(
                &mut memory,
                Response::Ran(
                    page.generation,
                    stopped.into_iter().map(|act| (act, Ok(()))).collect(),
                ),
            );
            let again = acts(press(&mut page, &mut memory, Key::Char('r')));
            assert_eq!(targets(&again), ["title-kid", "title-sh_kid"]);
            page.settle(&mut memory, Response::Ran(page.generation, Vec::new()));
            press(&mut page, &mut memory, Key::Char('d'));
            assert!(text(&page, &memory, size).contains("Remove Alpha"));
            let removed = acts(press(&mut page, &mut memory, Key::Enter));
            assert_eq!(targets(&removed), ["title-sh_kid", "title-kid", "ses_a"]);
            page.settle(
                &mut memory,
                Response::Ran(
                    page.generation,
                    removed.into_iter().map(|act| (act, Ok(()))).collect(),
                ),
            );
            assert!(text(&page, &memory, size).contains("Removed from list: Alpha"));
            assert!(!text(&page, &memory, size).contains("Alpha · 2 running"));
            assert!(text(&page, &memory, size).contains("Beta · 1 running"));
            let restored = acts(press(&mut page, &mut memory, Key::Char('u')));
            assert!(
                matches!(&restored[..], [Act::Unarchive { session, .. }] if session == "ses_a")
            );
        }
    }

    #[test]
    fn a_shell_detail_keeps_its_exit_and_jumps_to_the_latest_output() {
        let (mut page, mut memory) = loaded(View::Tasks);
        press(&mut page, &mut memory, Key::End);
        press(&mut page, &mut memory, Key::Up);
        let Outcome::Send(Request::Tail(read)) = press(&mut page, &mut memory, Key::Enter) else {
            panic!("missing output request")
        };
        assert_eq!(read.row.id, "sh_lead");
        let lines = (1..=80)
            .map(|line| format!("line-{line}"))
            .collect::<Vec<_>>();
        inspectors::output(&mut page, &mut memory, read, &lines.join("\n"), false);
        assert!(text(&page, &memory, (80, 24)).contains("line-80"));
        press(&mut page, &mut memory, Key::PageUp);
        assert!(!text(&page, &memory, (80, 24)).contains("line-80"));
        press(&mut page, &mut memory, Key::End);
        let shown = text(&page, &memory, (80, 24));
        assert!(
            shown.contains("line-80") && shown.contains("killed"),
            "{shown}"
        );
    }

    #[test]
    fn loading_failure_empty_and_reconnect_read_truthfully() {
        let mut page = Page::open(View::Tasks);
        let mut memory = Memory::default();
        assert!(text(&page, &memory, (80, 24)).contains("Loading tasks…"));
        let Some(Request::Load { generation, .. }) = page.due() else {
            panic!("expected a load");
        };
        assert!(page.due().is_none());
        page.settle(
            &mut memory,
            Response::Loaded(generation, Err("offline".into())),
        );
        assert!(text(&page, &memory, (80, 24)).contains("Could not read tasks: offline"));
        page.disconnected();
        let Some(Request::Load { generation, .. }) = page.due() else {
            panic!("expected a reload");
        };
        page.settle(
            &mut memory,
            Response::Loaded(generation, Ok(Data::default())),
        );
        assert!(text(&page, &memory, (140, 42)).contains("No agents or shells yet"));
    }
}
