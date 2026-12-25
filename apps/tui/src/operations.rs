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
    collections::{BTreeMap, BTreeSet, VecDeque},
    time::Duration,
};
use ycoding_client::{Client, Location, Scope};

pub(crate) const BATCH: usize = 30;
const STATES: [&str; 5] = ["All states", "Active", "Stopped", "Failed", "Completed"];
const KINDS: [&str; 3] = ["Agents and shells", "Agents", "Shells"];
const MACHINES: [&str; 2] = ["All machines", "This machine"];
const PAGES: usize = 50;
const TAIL_PAGES: usize = 64;

mod aside;

#[derive(Clone, Copy, PartialEq, Eq)]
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
    pub workspace: Option<String>,
    pub started: u64,
    pub ended: Option<u64>,
    pub pid: Option<u64>,
    pub exit: Option<i64>,
    pub run: Option<u64>,
}

impl Row {
    fn active(&self) -> bool {
        matches!(
            self.state.as_str(),
            "starting" | "running" | "waiting" | "supervising" | "cancelling"
        )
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
            .unwrap_or_else(|| id.to_owned())
    }

    fn project(&self, id: &str) -> String {
        if let Some(name) = self.names.get(id) {
            return safe(name);
        }
        self.sessions
            .iter()
            .find(|session| session.project == id)
            .map(|session| safe(basename(&session.directory)))
            .unwrap_or_else(|| id.to_owned())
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

    fn subtree(&self, row: &Row) -> Vec<Row> {
        let mut members = vec![row.id.clone()];
        let mut index = 0;
        while index < members.len() {
            let owner = members[index].clone();
            members.extend(
                self.rows
                    .iter()
                    .filter(|item| item.kind == Kind::Agent && item.owner == owner)
                    .map(|item| item.id.clone()),
            );
            index += 1;
        }
        let mut agents: Vec<Row> = members
            .iter()
            .rev()
            .filter_map(|id| {
                self.rows
                    .iter()
                    .find(|item| item.kind == Kind::Agent && &item.id == id)
            })
            .cloned()
            .collect();
        agents.extend(
            self.rows
                .iter()
                .filter(|item| item.kind == Kind::Shell && members.contains(&item.owner))
                .cloned(),
        );
        agents
    }
}

fn basename(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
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

pub(crate) enum Request {
    Load { generation: u64, limit: usize },
    Run(Vec<Act>),
    Tail(Box<Row>),
}

pub(crate) enum Response {
    Loaded(u64, Result<Data, String>),
    Ran(Vec<(Act, Result<(), String>)>),
    Tail(String, Result<String, String>),
}

pub(crate) async fn respond(client: &Client, view: Option<String>, request: Request) -> Response {
    match request {
        Request::Load { generation, limit } => {
            Response::Loaded(generation, load(client, view.as_deref(), limit).await)
        }
        Request::Run(acts) => Response::Ran(perform(client, acts).await),
        Request::Tail(row) => {
            let result = tail(client, &row).await;
            Response::Tail(row.id, result)
        }
    }
}

pub(crate) async fn perform(client: &Client, acts: Vec<Act>) -> Vec<(Act, Result<(), String>)> {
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

async fn tail(client: &Client, row: &Row) -> Result<String, String> {
    let mut place = json!({"directory":row.directory});
    if let Some(workspace) = &row.workspace {
        place["workspace"] = json!(workspace);
    }
    let mut cursor = 0;
    let mut text = String::new();
    let mut ansi = shell::EscapeState::default();
    for _ in 0..TAIL_PAGES {
        let page = wire::read(
            client,
            "shell.output",
            Scope::Location(row.location()),
            json!({"params":{"id":row.id},"query":{"location":place,"cursor":cursor,"limit":65536}}),
        )
        .await
        .map_err(|error| error.to_string())?;
        let body = &page["data"];
        let next = body["cursor"].as_u64().ok_or("Invalid shell output")?;
        shell::append_tail(
            &mut text,
            &ansi.plain(body["output"].as_str().ok_or("Invalid shell output")?),
        );
        let size = body["size"].as_u64().ok_or("Invalid shell output")?;
        if next <= cursor || next >= size {
            break;
        }
        cursor = next;
    }
    Ok(text)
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

fn number(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_f64().map(|number| number.max(0.0) as u64))
}

fn model(value: &Value) -> String {
    let (Some(provider), Some(id)) = (field(value, "providerID"), field(value, "id")) else {
        return "model unknown".into();
    };
    match field(value, "variant") {
        Some(variant) => format!("{provider}/{id} · {variant}"),
        None => format!("{provider}/{id}"),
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
        workspace: child.workspace.clone(),
        started: number(&task["time"]["created"]).unwrap_or_default(),
        ended: None,
        pid: None,
        exit: None,
        run: Some(number(&task["run"]).unwrap_or(1)),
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
                    "pid": info["pid"], "exit": info["exit"],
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
            Ok((tasks, _)) if tasks.is_empty() => continue,
            Ok((tasks, _)) => tasks,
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
            Ok((children, _)) => children,
            Err(error) => {
                unread.push(format!("Agents of {parent}: {error}"));
                continue;
            }
        };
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
            queue.push_back(child.id.clone());
            sessions.push(child);
            rows.push(row);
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
            for item in wire::rows(&reply) {
                let owner = field(item, "ownerID")
                    .and_then(|owner| sessions.iter().find(|session| session.id == owner));
                if let Some(row) = owner.and_then(|owner| shell_row(item, &id, owner)) {
                    rows.push(row);
                }
            }
        }
        Err(error) => unread.push(format!("Shells of {id}: {error}")),
    }
    (sessions, rows, unread)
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
    let mut roots: Vec<Session> = roots.iter().filter_map(parse_session).collect();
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
    let mut data = Data {
        more,
        ..Data::default()
    };
    let families = futures_util::stream::iter(roots)
        .map(|root| family(client, root))
        .buffered(4)
        .collect::<Vec<_>>()
        .await;
    for (sessions, rows, unread) in families {
        data.sessions.extend(sessions);
        data.rows.extend(rows);
        data.unread.extend(unread);
    }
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
    detail: Option<(Kind, String)>,
    project: Option<String>,
    machine: usize,
    state: usize,
    kind: usize,
    input: Option<String>,
    confirm: Option<(String, Vec<Act>)>,
    pub transcript: Option<String>,
    notes: Vec<(String, bool)>,
    tail: Option<(String, Result<String, String>)>,
    back: usize,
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

    pub(crate) fn mark(&mut self) {
        self.dirty = true;
    }

    pub(crate) fn disconnected(&mut self) {
        self.loading = None;
        self.dirty = true;
        if self.busy {
            self.busy = false;
            self.notes = vec![(
                "Connection lost; check the list before retrying".into(),
                true,
            )];
        }
    }

    pub(crate) fn refuse(&mut self) {
        self.busy = false;
        self.notes = vec![("Offline or read-only; nothing was sent".into(), true)];
    }

    pub(crate) fn due(&mut self) -> Option<Request> {
        if !self.dirty || self.loading.is_some() || self.busy {
            return None;
        }
        self.dirty = false;
        self.generation += 1;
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
                match result {
                    Ok(data) => {
                        self.data = Some(data);
                        self.error = None;
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            Response::Tail(id, result) => self.tail = Some((id, result)),
            Response::Ran(results) => {
                self.busy = false;
                self.notes.clear();
                let total = results.len();
                let mut done = 0;
                let mut verb = "Request";
                for (act, result) in results {
                    verb = act.verb();
                    match result {
                        Ok(()) => {
                            done += 1;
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
        let hidden = |row: &Row| {
            memory
                .removed
                .iter()
                .any(|removed| removed.kind == row.kind && removed.id == row.id)
        };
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
                Item::Row { index, .. } => {
                    let row = &data.rows[*index];
                    Some((row.kind, row.id.clone()))
                }
                Item::Lead(_) => None,
            })
            .collect()
    }

    fn current(&self, memory: &Memory) -> Option<(Kind, String)> {
        let keys = self.keys(&self.items(memory));
        self.selected
            .as_ref()
            .and_then(|selected| keys.iter().find(|key| *key == selected))
            .or_else(|| keys.first())
            .cloned()
    }

    pub(crate) fn key(&mut self, memory: &mut Memory, key: &Key, viewing: Option<&str>) -> Outcome {
        if let Some(text) = &mut self.input {
            match key {
                Key::Escape => self.input = None,
                Key::Backspace => {
                    text.pop();
                }
                Key::Char(value) => text.push(*value),
                Key::Paste(value) => text.push_str(value),
                Key::Enter if !text.trim().is_empty() => {
                    let text = text.trim().to_owned();
                    let row = self.detail.as_ref().and_then(|key| self.row(key)).cloned();
                    self.input = None;
                    if let Some(row) = row.filter(Row::active) {
                        return self.run(vec![Act::Steer(row, text)]);
                    }
                    self.notes = vec![("The agent is no longer active".into(), true)];
                }
                _ => {}
            }
            return Outcome::None;
        }
        if let Some((question, acts)) = self.confirm.take() {
            return match key {
                Key::Enter => self.run(acts),
                Key::Escape => Outcome::None,
                _ => {
                    self.confirm = Some((question, acts));
                    Outcome::None
                }
            };
        }
        match key {
            Key::Char('g') => {
                self.dirty = true;
                return match self.detail.as_ref().and_then(|key| self.row(key)) {
                    Some(row) if row.kind == Kind::Shell => {
                        Outcome::Send(Request::Tail(Box::new(row.clone())))
                    }
                    _ => Outcome::None,
                };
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
        self.busy = true;
        self.notes = vec![(format!("{}…", acts[0].verb()), false)];
        Outcome::Send(Request::Run(acts))
    }

    fn task_key(&mut self, memory: &mut Memory, key: &Key) -> Outcome {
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
                self.tail = None;
                if let Some(row) = self.row(&current)
                    && row.kind == Kind::Shell
                {
                    return Outcome::Send(Request::Tail(Box::new(row.clone())));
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
                let targets: Vec<Row> = if row.kind == Kind::Agent {
                    data.subtree(&row)
                } else {
                    vec![row.clone()]
                };
                let targets: Vec<Act> = targets
                    .into_iter()
                    .filter(Row::active)
                    .map(Act::Stop)
                    .collect();
                if targets.is_empty() {
                    self.notes = vec![("Nothing here is running".into(), false)];
                } else {
                    self.confirm = Some((
                        format!(
                            "Stop {} and what it owns ({} tasks)? enter stops · esc keeps",
                            truncate(&safe(&row.title), 30),
                            targets.len()
                        ),
                        targets,
                    ));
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
            Key::Escape => self.detail = None,
            Key::Up => self.back += 1,
            Key::PageUp => self.back += 10,
            Key::Down => self.back = self.back.saturating_sub(1),
            Key::PageDown => self.back = self.back.saturating_sub(10),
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
                self.input = Some(String::new());
            }
            Key::Char('u') => return self.undo(memory),
            Key::Char('x' | 'r' | 'd') => return self.act(key, row),
            _ => {}
        }
        Outcome::None
    }

    fn project_key(&mut self, memory: &mut Memory, key: &Key, viewing: Option<&str>) -> Outcome {
        let projects = self.data.as_ref().map(Data::projects).unwrap_or_default();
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
            Key::Char('o') => {
                if let Some(session) = data
                    .sessions
                    .iter()
                    .filter(|session| session.parent.is_none() && session.project == project)
                    .max_by_key(|session| session.updated)
                {
                    return Outcome::Open(session.id.clone());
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
                    self.confirm = Some((question, targets));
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
            Key::Char('d') => {
                let roots: Vec<String> = data
                    .sessions
                    .iter()
                    .filter(|session| {
                        session.parent.is_none()
                            && session.project == project
                            && !session.standalone
                    })
                    .map(|session| session.id.clone())
                    .collect();
                if let Some(viewing) = viewing
                    && data
                        .session(viewing)
                        .is_some_and(|session| session.project == project)
                {
                    self.notes = vec![(
                        format!("{name} holds the open Session; open another Session first"),
                        true,
                    )];
                    return Outcome::None;
                }
                let running = data
                    .rows
                    .iter()
                    .filter(|row| row.project == project && row.active())
                    .count();
                let question = format!(
                    "Remove {name}: stop {running} tasks, keep its files? enter removes · esc keeps"
                );
                let mut acts = stops(data, &project);
                acts.extend(roots.into_iter().map(|session| Act::Archive {
                    project: project.clone(),
                    name: name.clone(),
                    session,
                }));
                self.confirm = Some((question, acts));
            }
            _ => {}
        }
        Outcome::None
    }
}

pub(crate) fn settle_closed(memory: &mut Memory, response: Response) {
    if let Response::Ran(results) = response {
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
    let same = |left: &Row, right: &Row| left.kind == right.kind && left.id == right.id;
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
        Act::Remove(row) => memory.removed.push(row),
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

    pub(crate) fn heading(&self) -> &'static str {
        match (self.view, self.kind) {
            (View::Tasks, 1) => "Subagents",
            (View::Tasks, 2) => "Shells",
            _ => "Running",
        }
    }
}

pub(crate) fn render(page: &Page, memory: &Memory, size: (usize, usize), now: u64) -> Frame {
    let (width, height) = size;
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
    let title = match (&page.detail, page.view) {
        (Some((Kind::Agent, _)), _) => "Agent detail",
        (Some((Kind::Shell, _)), _) => "Shell detail",
        (None, View::Tasks) => page.heading(),
        (None, View::Projects) => "Projects · team and processes",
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
    if let Some((question, _)) = &page.confirm {
        put(&mut canvas, 2, note_row, right, question, WARNING, true);
    } else if let Some(text) = &page.input {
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
    if let Some(row) = page.detail.as_ref().and_then(|key| page.row(key)) {
        detail(&mut canvas, page, data, row, (right, bottom), now);
        let owned = match row.kind {
            _ if data.fixed(row) => "o open Session · esc",
            Kind::Agent => {
                "o open transcript · s steer · x stop · r restart · d remove · u undo · esc"
            }
            Kind::Shell => "o owner · x stop · r restart · d remove · u undo · End latest · esc",
        };
        put(&mut canvas, 2, footer, right, owned, QUIET, false);
        return canvas.frame(None);
    }
    match page.view {
        View::Tasks => {
            let selected = page
                .current(memory)
                .and_then(|key| page.row(&key))
                .filter(|_| width >= aside::FROM);
            let list = if selected.is_some() {
                right.saturating_sub(aside::WIDTH)
            } else {
                right
            };
            tasks(&mut canvas, page, memory, data, (list, bottom), now);
            if let Some(row) = selected {
                aside::draw(&mut canvas, data, row, (list + 2, right, bottom), now);
            }
            let more = if data.more { " · n more" } else { "" };
            let hint = format!(
                "↑↓ · enter detail · x stop · r restart · d remove · u undo · tab projects{more} · esc"
            );
            put(&mut canvas, 2, footer, right, &hint, QUIET, false);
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
    put(
        canvas,
        14,
        0,
        right,
        &format!(
            "{} · {} · {running} active",
            counted(agents, "agent"),
            counted(shells, "shell")
        ),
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
    let current = page.current(memory);
    let mut start = 0;
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for item in &items {
        let tall = if matches!(item, Item::Lead(_)) { 1 } else { 2 };
        spans.push((start, tall));
        start += tall;
    }
    let is_current = |item: &Item| match item {
        Item::Row { index, .. } => current
            .as_ref()
            .is_some_and(|key| key.0 == data.rows[*index].kind && key.1 == data.rows[*index].id),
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
                        &format!(
                            "◇ {} · lead session · {} · {}",
                            data.title(root),
                            crate::sheet_view::plural(
                                data.rows
                                    .iter()
                                    .filter(|row| row.root == *root && row.kind == Kind::Agent)
                                    .count(),
                                "agent"
                            ),
                            crate::sheet_view::plural(
                                data.rows
                                    .iter()
                                    .filter(|row| row.root == *root && row.kind == Kind::Shell)
                                    .count(),
                                "shell"
                            )
                        ),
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
                let word = format!("{} · {}", state_word(row), row.duration(now));
                let word_at = right.saturating_sub(word.chars().count());
                let indent = 2 + branch.chars().count();
                if let Some(y) = line(*offset) {
                    if active {
                        canvas.band(0, y, right, SELECTED);
                        put(canvas, 0, y, right, "▌", INFO, false);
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
                        &format!("{kind} · {}", safe(&row.title)),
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

fn detail(
    canvas: &mut Canvas,
    page: &Page,
    data: &Data,
    row: &Row,
    (right, bottom): (usize, usize),
    now: u64,
) {
    let (symbol, ink) = glyph(row);
    put(canvas, 2, 1, right, symbol, ink, false);
    put(
        canvas,
        4,
        1,
        right,
        &format!("{} · {}", state_word(row), row.duration(now)),
        ink,
        true,
    );
    let task = if row.kind == Kind::Agent {
        "Task"
    } else {
        "Command"
    };
    let mut fields = vec![
        (task, safe(&row.title)),
        ("Project", data.project(&row.project)),
        ("Session", data.title(&row.root)),
        ("Parent", data.title(&row.owner)),
        ("Worktree", safe(&row.directory)),
        ("Branch", data.branch(&row.directory)),
        ("Machine", "This machine".into()),
    ];
    if row.kind == Kind::Agent {
        fields.push(("Model", safe(&row.model)));
        fields.push((
            "Execution",
            row.run
                .map_or_else(|| "unknown".into(), |run| format!("Run {run} · {}", row.id)),
        ));
        for linked in data.rows.iter().filter(|item| item.owner == row.id) {
            let label = if linked.kind == Kind::Shell {
                "Process"
            } else {
                "Agent"
            };
            fields.push((
                label,
                format!("{} · {}", safe(&linked.title), state_word(linked)),
            ));
        }
    } else {
        fields.push(("Execution", row.id.clone()));
        fields.push((
            "PID",
            row.pid
                .map_or_else(|| "unknown".into(), |pid| pid.to_string()),
        ));
    }
    let mut y = 2;
    for (label, value) in fields {
        if y + 2 >= bottom {
            break;
        }
        put(canvas, 2, y, 13, label, QUIET, false);
        put(canvas, 13, y, right, &value, TEXT, false);
        y += 1;
    }
    put(canvas, 2, y, right, "Output", LABEL, true);
    y += 1;
    let output = match (&row.kind, &page.tail) {
        (Kind::Agent, _) if row.progress.is_empty() => {
            "No progress reported; o opens the live transcript".into()
        }
        (Kind::Agent, _) => safe_lines(&row.progress),
        (Kind::Shell, Some((id, Ok(text)))) if id == &row.id && text.is_empty() => {
            "No output".into()
        }
        (Kind::Shell, Some((id, Ok(text)))) if id == &row.id => safe_lines(text),
        (Kind::Shell, Some((id, Err(error)))) if id == &row.id => {
            format!("Output could not be read: {} · g retry", safe(error))
        }
        (Kind::Shell, _) => "Loading output…".into(),
    };
    let lines: Vec<&str> = output.lines().collect();
    let room = bottom.saturating_sub(y);
    let back = page.back.min(lines.len().saturating_sub(room));
    let end = lines.len() - back;
    for line in &lines[end.saturating_sub(room)..end] {
        put(canvas, 2, y, right, line, TEXT, false);
        y += 1;
    }
}

fn safe_lines(text: &str) -> String {
    text.lines().map(safe).collect::<Vec<_>>().join("\n")
}

fn projects(
    canvas: &mut Canvas,
    page: &Page,
    memory: &Memory,
    data: &Data,
    (right, bottom): (usize, usize),
    now: u64,
) {
    let mut cards: Vec<Vec<(String, Color, bool)>> = Vec::new();
    for project in data.projects() {
        let sessions: Vec<&Session> = data
            .sessions
            .iter()
            .filter(|session| session.parent.is_none() && session.project == project)
            .collect();
        let rows: Vec<&Row> = data
            .rows
            .iter()
            .filter(|row| row.project == project)
            .collect();
        let running = rows.iter().filter(|row| row.active()).count();
        let directory = data
            .sessions
            .iter()
            .find(|session| session.project == project)
            .map_or_else(String::new, |session| session.directory.clone());
        let mut card = vec![
            (
                format!("{} · {running} running", data.project(&project)),
                TEXT,
                true,
            ),
            (
                format!(
                    "This machine · {} · {}",
                    data.branch(&directory),
                    safe(&directory)
                ),
                QUIET,
                false,
            ),
            (
                format!(
                    "Sessions {}: {}",
                    sessions.len(),
                    sessions
                        .iter()
                        .take(3)
                        .map(|session| data.title(&session.id))
                        .collect::<Vec<_>>()
                        .join(" · ")
                ),
                QUIET,
                false,
            ),
        ];
        for row in rows.iter().take(3) {
            card.push((
                format!(
                    "{} {} · {} · {}",
                    glyph(row).0,
                    safe(&row.title),
                    state_word(row),
                    row.duration(now)
                ),
                glyph(row).1,
                false,
            ));
        }
        if rows.len() > 3 {
            card.push((
                format!("+{} more · enter shows all", rows.len() - 3),
                QUIET,
                false,
            ));
        }
        card.push((
            "enter Team   x Stop tasks   o Open   h Project Home".to_owned(),
            INFO,
            false,
        ));
        cards.push(card);
    }
    let chosen = page.card.min(cards.len().saturating_sub(1));
    let removed: Vec<&str> = memory.shelved.iter().map(|item| item.1.as_str()).collect();
    let mut top = 2;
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
        top = 3;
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
    let viewport = bottom.saturating_sub(top);
    let mut start = 0;
    let mut spans = Vec::new();
    for card in &cards {
        spans.push(start);
        start += card.len() + 1;
    }
    let scroll = (spans[chosen] + cards[chosen].len()).saturating_sub(viewport);
    for (index, card) in cards.iter().enumerate() {
        for (offset, (text, color, bold)) in card.iter().enumerate() {
            let at = spans[index] + offset;
            if at < scroll || at >= scroll + viewport {
                continue;
            }
            let y = top + at - scroll;
            if index == chosen {
                canvas.band(0, y, right, SELECTED);
                put(canvas, 0, y, right, "▌", INFO, false);
            }
            put(canvas, 2, y, right, text, *color, *bold);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            Outcome::Send(Request::Run(acts)) => acts,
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
            page.settle(&mut memory, Response::Ran(results));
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
            Response::Ran(sent.into_iter().map(|act| (act, Ok(()))).collect()),
        );
        assert!(!text(&page, &memory, (140, 42)).contains("title-sh_lead"));
        let undo = acts(press(&mut page, &mut memory, Key::Char('u')));
        assert!(matches!(&undo[..], [Act::Restore(row)] if row.id == "sh_lead"));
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
                Response::Ran(stopped.into_iter().map(|act| (act, Ok(()))).collect()),
            );
            let again = acts(press(&mut page, &mut memory, Key::Char('r')));
            assert_eq!(targets(&again), ["title-kid", "title-sh_kid"]);
            page.settle(&mut memory, Response::Ran(Vec::new()));
            press(&mut page, &mut memory, Key::Char('d'));
            assert!(text(&page, &memory, size).contains("Remove Alpha"));
            let removed = acts(press(&mut page, &mut memory, Key::Enter));
            assert_eq!(targets(&removed), ["title-sh_kid", "title-kid", "ses_a"]);
            page.settle(
                &mut memory,
                Response::Ran(removed.into_iter().map(|act| (act, Ok(()))).collect()),
            );
            assert!(text(&page, &memory, size).contains("Removed from list: Alpha"));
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
        assert!(matches!(
            press(&mut page, &mut memory, Key::Enter),
            Outcome::Send(Request::Tail(ref row)) if row.id == "sh_lead"
        ));
        let lines = (1..=80)
            .map(|line| format!("line-{line}"))
            .collect::<Vec<_>>();
        page.settle(
            &mut memory,
            Response::Tail("sh_lead".into(), Ok(lines.join("\n"))),
        );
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
