use crate::{
    chrome::{ERROR, SUCCESS, WARNING},
    project_form::truncate_left,
    style::Color,
    terminal::{cell_width, trim_cells},
    wire::{Backoff, Recovery, field, read},
};
use futures_util::future::AbortHandle;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};
use ycoding_client::{Client, Location, Scope};

#[derive(Clone)]
pub(crate) struct Shell {
    pub id: String,
    pub owner: String,
    pub session: String,
    pub label: String,
    pub location: Option<Location>,
    pub info: Value,
}

impl Shell {
    pub fn command(&self) -> &str {
        field(&self.info, "command").unwrap_or_default()
    }
    pub fn status(&self) -> &str {
        field(&self.info, "status").unwrap_or("unknown")
    }
    pub fn state(&self) -> String {
        match self.info["exit"].as_f64() {
            Some(code) if self.status() != "running" => format!("{} {code}", self.status()),
            _ => self.status().to_owned(),
        }
    }
    pub fn tone(&self) -> Color {
        match self.status() {
            "running" => SUCCESS,
            "exited" if self.info["exit"].as_f64().is_none_or(|code| code == 0.0) => SUCCESS,
            "timeout" => WARNING,
            _ => ERROR,
        }
    }
    pub fn project(&self, info: &Value) -> String {
        crate::operations::project_name(info)
            .or_else(|| {
                field(&self.info, "cwd")
                    .or_else(|| {
                        self.location
                            .as_ref()
                            .map(|location| location.directory.as_str())
                    })
                    .and_then(|path| path.trim_end_matches('/').rsplit('/').next())
                    .filter(|name| !name.is_empty())
            })
            .unwrap_or("Unknown")
            .to_owned()
    }
    pub fn row(&self, now: u64, width: usize) -> String {
        let directory = field(&self.info, "cwd").map(str::to_owned).or_else(|| {
            self.location
                .as_ref()
                .map(|location| location.directory.to_string())
        });
        let tail = [self.state(), elapsed(&self.info, now)]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let room = width.saturating_sub(cell_width(&self.label) + cell_width(&tail) + 6);
        let path = directory.as_deref().map_or(0, cell_width);
        let command = trim_cells(
            self.command(),
            room.saturating_sub(path.min(24) + 3).clamp(8, 72),
        );
        let left = room.saturating_sub(cell_width(&command) + 3);
        [
            Some(self.label.clone()),
            Some(command),
            Some(tail),
            directory
                .filter(|_| left >= 8)
                .map(|path| truncate_left(&path, left)),
        ]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Filter {
    #[default]
    All,
    Running,
    Ended,
}

impl Filter {
    pub fn next(self) -> Self {
        match self {
            Self::All => Self::Running,
            Self::Running => Self::Ended,
            Self::Ended => Self::All,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Running => "running",
            Self::Ended => "ended",
        }
    }

    pub fn shows(self, shell: &Shell) -> bool {
        self == Self::All || (self == Self::Running) == (shell.status() == "running")
    }
}

const REFRESH_INTERVAL: Duration = Duration::from_millis(1010);
const MARKS: usize = 256;

#[derive(Clone)]
pub(crate) struct Family {
    view: String,
    root: String,
    standalone: bool,
}

pub(crate) type Known = Arc<Mutex<Option<Family>>>;

pub(crate) fn family_root(known: &Known, view: &str) -> Option<String> {
    known
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .filter(|family| family.view == view)
        .map(|family| family.root.clone())
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Coverage {
    #[default]
    Unread,
    Partial,
    History,
    Complete,
}

pub(crate) struct Listing {
    pub shells: Vec<Shell>,
    pub partial: bool,
    pub running_partial: bool,
}

impl From<Vec<Shell>> for Listing {
    fn from(shells: Vec<Shell>) -> Self {
        Self {
            shells,
            partial: false,
            running_partial: false,
        }
    }
}

#[derive(Default)]
pub(crate) struct ShellSync {
    generation: u64,
    loading: Option<u64>,
    dirty: bool,
    confirm_at: Option<Instant>,
    next: Option<Instant>,
    settled: Option<Instant>,
    read: Option<AbortHandle>,
    ended: VecDeque<(String, String, Option<u64>)>,
    deleted: VecDeque<String>,
    started: VecDeque<Shell>,
    retry: Backoff,
    asked: bool,
    reading_asked: bool,
    pub known: Known,
    pub retained_family: bool,
}

impl ShellSync {
    pub fn mark(&mut self) {
        self.dirty = true;
        self.confirm_at = None;
    }

    pub fn confirm_later(&mut self, now: Instant) {
        if self.dirty && self.confirm_at.is_none() {
            return;
        }
        self.dirty = true;
        self.confirm_at = self
            .settled
            .map(|last| (now + Duration::from_millis(750)).min(last + Duration::from_secs(10)));
    }

    pub fn ask(&mut self) {
        self.mark();
        self.asked = true;
        self.next = None;
        self.retry.succeeded();
    }

    pub fn reading_asked(&self) -> bool {
        self.reading_asked
    }

    pub fn invalidate(&mut self) {
        self.retained_family |= self
            .known
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some();
        self.mark();
        if self.loading.take().is_some() {
            self.asked |= self.reading_asked;
            self.settled = Some(Instant::now());
            if let Some(read) = self.read.take() {
                read.abort();
            }
        }
        self.next = None;
        self.retry.succeeded();
    }

    pub fn due(&mut self, now: Instant) -> Option<u64> {
        if !self.dirty || self.loading.is_some() || self.earliest().is_some_and(|at| now < at) {
            return None;
        }
        self.dirty = false;
        self.confirm_at = None;
        self.reading_asked = std::mem::take(&mut self.asked);
        self.next = None;
        self.started.clear();
        self.generation = self.generation.wrapping_add(1);
        self.loading = Some(self.generation);
        Some(self.generation)
    }

    pub fn wake_at(&self) -> Option<Instant> {
        self.earliest()
            .filter(|_| self.dirty && self.loading.is_none())
    }

    fn earliest(&self) -> Option<Instant> {
        self.next
            .max(self.confirm_at)
            .max(self.settled.map(|at| at + REFRESH_INTERVAL))
    }

    pub fn reading(&mut self, read: AbortHandle) {
        self.read = Some(read);
    }

    pub fn settle(&mut self, generation: u64, now: Instant) -> bool {
        if self.loading != Some(generation) {
            return false;
        }
        self.loading = None;
        self.read = None;
        self.settled = Some(now);
        true
    }

    pub fn observe_root(&mut self, view: &str, session: &Value) {
        if field(session, "id") == Some(view)
            && session["parentID"].is_null()
            && field(session, "scope") == Some("bound")
        {
            *self.known.lock().unwrap_or_else(PoisonError::into_inner) = Some(Family {
                view: view.into(),
                root: view.into(),
                standalone: false,
            });
        }
    }

    pub fn forget(&mut self) {
        self.known = Known::default();
        self.retained_family = false;
        self.ended.clear();
        self.deleted.clear();
        self.started.clear();
    }

    pub fn started(&mut self, shells: &mut Vec<Shell>, mut shell: Shell) {
        if self.deleted.contains(&shell.id) {
            return;
        }
        self.apply_end(&mut shell);
        if self.loading.is_some() {
            self.started.push_back(shell.clone());
            if self.started.len() > MARKS {
                self.started.pop_front();
            }
        }
        if !shells.iter().any(|row| row.id == shell.id) {
            shells.push(shell);
        }
    }

    pub fn ended(&mut self, shells: &mut [Shell], id: &str, status: &str, at: Option<u64>) {
        self.ended.push_back((id.into(), status.into(), at));
        if self.ended.len() > MARKS {
            self.ended.pop_front();
        }
        for shell in shells.iter_mut().filter(|shell| shell.id == id) {
            self.apply_end(shell);
        }
    }

    pub fn deleted(&mut self, shells: &mut Vec<Shell>, id: &str) {
        self.deleted.push_back(id.into());
        if self.deleted.len() > MARKS {
            self.deleted.pop_front();
        }
        shells.retain(|shell| shell.id != id);
    }

    pub fn confirm(&self, shown: Vec<Shell>, listing: &mut Listing) {
        let listed = listing
            .shells
            .iter()
            .map(|shell| shell.id.clone())
            .collect::<BTreeSet<_>>();
        if listing.running_partial {
            listing.shells.extend(
                shown
                    .into_iter()
                    .filter(|shell| !listed.contains(&shell.id))
                    .take(MARKS),
            );
        }
        for shell in &self.started {
            if !listing.shells.iter().any(|row| row.id == shell.id) {
                listing.shells.push(shell.clone());
            }
        }
        listing
            .shells
            .retain(|shell| !self.deleted.contains(&shell.id));
        for shell in &mut listing.shells {
            self.apply_end(shell);
        }
    }

    fn apply_end(&self, shell: &mut Shell) {
        if shell.status() == "running"
            && let Some((_, status, at)) = self.ended.iter().find(|(id, _, _)| *id == shell.id)
        {
            shell.info["status"] = json!(status);
            shell.info["time"]["completed"] = json!(at);
        }
    }

    pub fn failed(&mut self, now: Instant) {
        self.retry.failed(now);
        self.next = self.retry.at().filter(|_| !self.asked);
        self.mark();
    }

    pub fn succeeded(&mut self) {
        self.retained_family = false;
        self.retry.succeeded();
    }
}

pub(crate) fn elapsed(info: &Value, now: u64) -> String {
    let start = info["time"]["started"].as_u64().unwrap_or(now);
    let end = info["time"]["completed"].as_u64().unwrap_or(now);
    let secs = end.saturating_sub(start) / 1000;
    match secs {
        0 => String::new(),
        1..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m{:02}s", secs / 60, secs % 60),
        3600..=86399 if (secs % 3600) / 60 == 0 => format!("{}h", secs / 3600),
        3600..=86399 => format!("{}h {}m", secs / 3600, (secs % 3600) / 60),
        86400..=172799 => "~1 day".into(),
        172800..=604799 => format!("~{} days", secs / 86400),
        604800..=1209599 => "~1 week".into(),
        _ => format!("~{} weeks", secs / 604800),
    }
}

fn invalid() -> io::Error {
    io::Error::other("Shell is not available in this family")
}

async fn session(client: &Client, id: &str) -> io::Result<Value> {
    let mut reply = read(
        client,
        "session.get",
        Scope::Session(id.into()),
        json!({"params":{"sessionID":id}}),
    )
    .await?;
    if field(&reply["data"], "id") != Some(id) {
        return Err(invalid());
    }
    Ok(reply["data"].take())
}

async fn root(client: &Client, mut info: Value, recovery: &Recovery) -> io::Result<Value> {
    let mut seen = BTreeSet::new();
    while let Some(parent) = field(&info, "parentID") {
        if !seen.insert(parent.to_owned()) {
            return Err(invalid());
        }
        recovery.wait_for_shells().await;
        info = session(client, parent).await?;
    }
    Ok(info)
}

fn location(info: &Value) -> io::Result<Location> {
    Ok(Location {
        directory: field(&info["location"], "directory")
            .ok_or_else(invalid)?
            .into(),
        workspace_id: field(&info["location"], "workspaceID").map(str::to_owned),
    })
}

pub(crate) fn member_label(agent: Option<&str>, title: Option<&str>) -> String {
    let agent = match agent {
        Some("btw") => "BTW",
        Some(agent) => agent,
        None => "Subagent",
    };
    format!("{agent} · {}", title.unwrap_or_default())
}

fn session_name(title: Option<&str>) -> String {
    title
        .filter(|title| !title.trim().is_empty() && !crate::system::default_title(title))
        .unwrap_or("Untitled Session")
        .to_owned()
}

pub(crate) async fn list(
    client: &Client,
    id: &str,
    known: &Known,
    recovery: &Recovery,
) -> io::Result<Listing> {
    let cached = known
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .filter(|family| family.view == id);
    let family = match cached {
        Some(family) => family,
        None => {
            recovery.wait_for_shells().await;
            let info = root(client, session(client, id).await?, recovery).await?;
            let family = Family {
                view: id.to_owned(),
                root: field(&info, "id").ok_or_else(invalid)?.to_owned(),
                standalone: field(&info, "scope") == Some("standalone"),
            };
            *known.lock().unwrap_or_else(PoisonError::into_inner) = Some(family.clone());
            if family.standalone {
                return walk(client, info, recovery).await;
            }
            family
        }
    };
    recovery.wait_for_shells().await;
    if family.standalone {
        return walk(client, session(client, &family.root).await?, recovery).await;
    }
    let reply = read(
        client,
        "session.team.shell.list",
        Scope::Session(family.root.clone()),
        json!({}),
    )
    .await?;
    let shells = crate::wire::rows(&reply)
        .filter_map(|item| {
            let id = field(item, "id")?;
            let owner = field(item, "ownerID")?;
            let status = field(item, "status")?;
            Some(Shell {
                id: id.into(),
                owner: owner.into(),
                session: session_name(field(item, "ownerTitle")),
                label: if owner == family.root {
                    "Main chat".into()
                } else {
                    member_label(field(item, "ownerAgent"), field(item, "ownerTitle"))
                },
                location: None,
                info: json!({
                    "id": id,
                    "status": status,
                    "command": item["command"],
                    "cwd": item["cwd"],
                    "pid": item["pid"],
                    "exit": item["exit"],
                    "metadata": {"sessionID": owner},
                    "time": {"started": item["startedAt"], "completed": item["completedAt"]},
                }),
            })
        })
        .collect();
    let partial = reply["truncated"] == true;
    Ok(Listing {
        shells,
        partial,
        running_partial: running_partial(&reply),
    })
}

pub(crate) fn running_partial(reply: &Value) -> bool {
    reply["running_truncated"]
        .as_bool()
        .unwrap_or(reply["truncated"] == true)
}

async fn walk(client: &Client, root: Value, recovery: &Recovery) -> io::Result<Listing> {
    let family = field(&root, "id").ok_or_else(invalid)?.to_owned();
    let mut places = BTreeMap::new();
    let mut names = BTreeMap::new();
    let mut members = VecDeque::from([root]);
    let mut seen = BTreeSet::new();
    let mut at = BTreeMap::<(String, Option<String>), BTreeMap<String, String>>::new();
    while let Some(parent) = members.pop_front() {
        let parent_id = field(&parent, "id").ok_or_else(invalid)?;
        if !seen.insert(parent_id.to_owned()) {
            continue;
        }
        let place = location(&parent)?;
        let label = if field(&parent, "parentID").is_none() {
            "Main chat".into()
        } else {
            member_label(field(&parent, "agent"), field(&parent, "title"))
        };
        let name = session_name(field(&parent, "title"));
        names.insert(parent_id.to_owned(), name.clone());
        places.insert(parent_id.to_owned(), (place.clone(), name, label.clone()));
        at.entry((place.directory, place.workspace_id))
            .or_default()
            .insert(parent_id.to_owned(), label);
        let mut query = json!({"parentID":parent_id,"limit":200});
        let mut cursors = BTreeSet::new();
        loop {
            recovery.wait().await;
            let result = read(
                client,
                "session.list",
                Scope::Machine,
                json!({"query":query}),
            )
            .await?;
            let page = &result["data"];
            for item in page["data"].as_array().ok_or_else(invalid)? {
                let Some(child) = field(item, "id") else {
                    continue;
                };
                if field(item, "parentID") != Some(parent_id) || seen.contains(child) {
                    continue;
                }
                recovery.wait().await;
                let verified = session(client, child).await?;
                if field(&verified, "parentID") == Some(parent_id) {
                    members.push_back(verified);
                }
            }
            let Some(next) = field(&page["cursor"], "next") else {
                break;
            };
            if !cursors.insert(next.to_owned()) {
                return Err(invalid());
            }
            query["cursor"] = json!(next);
        }
    }
    let mut shells = Vec::new();
    for ((directory, workspace_id), owners) in at {
        let location = Location {
            directory,
            workspace_id,
        };
        recovery.wait().await;
        let result = read(
            client,
            "shell.list",
            Scope::Location(location.clone()),
            json!({"query":{}}),
        )
        .await?;
        for info in result["data"].as_array().ok_or_else(invalid)? {
            let (Some(id), Some(owner)) =
                (field(info, "id"), field(&info["metadata"], "sessionID"))
            else {
                continue;
            };
            if let Some(label) = owners.get(owner) {
                shells.push(Shell {
                    id: id.into(),
                    owner: owner.into(),
                    session: names
                        .get(owner)
                        .cloned()
                        .unwrap_or_else(|| session_name(None)),
                    label: label.clone(),
                    location: Some(location.clone()),
                    info: info.clone(),
                });
            }
        }
    }
    recovery.wait().await;
    let retained = read(
        client,
        "session.team.shell.list",
        Scope::Session(family),
        json!({}),
    )
    .await;
    let partial = retained
        .as_ref()
        .map_or(true, |reply| reply["truncated"] == true);
    let running_partial = retained.as_ref().map_or(true, running_partial);
    if let Ok(retained) = retained {
        for item in crate::wire::rows(&retained) {
            let (Some(id), Some(owner), Some(status)) = (
                field(item, "id"),
                field(item, "ownerID"),
                field(item, "status"),
            ) else {
                continue;
            };
            if status == "running" || shells.iter().any(|shell| shell.id == id) {
                continue;
            }
            let Some((location, name, label)) = places.get(owner) else {
                continue;
            };
            shells.push(Shell {
                id: id.into(),
                owner: owner.into(),
                session: name.clone(),
                label: label.clone(),
                location: Some(location.clone()),
                info: json!({
                    "id": id,
                    "status": status,
                    "command": item["command"],
                    "cwd": item["cwd"],
                    "pid": item["pid"],
                    "exit": item["exit"],
                    "metadata": {"sessionID": owner},
                    "time": {"started": item["startedAt"], "completed": item["completedAt"]},
                }),
            });
        }
    }
    Ok(Listing {
        shells,
        partial,
        running_partial,
    })
}

pub(crate) async fn verify(
    client: &Client,
    view: &str,
    shell: &Shell,
) -> io::Result<(Value, Location)> {
    let owner = session(client, &shell.owner).await?;
    let place = location(&owner)?;
    if shell.location.as_ref().is_some_and(|known| *known != place) {
        return Err(invalid());
    }
    let direct = Recovery::default();
    let view = root(client, session(client, view).await?, &direct).await?;
    if root(client, owner, &direct).await?["id"] != view["id"] {
        return Err(invalid());
    }
    let mut result = read(
        client,
        "shell.get",
        Scope::Location(place.clone()),
        json!({"params":{"id":shell.id},"query":{}}),
    )
    .await?;
    let info = result["data"].take();
    if field(&info, "id") != Some(&shell.id)
        || field(&info["metadata"], "sessionID") != Some(&shell.owner)
    {
        return Err(invalid());
    }
    Ok((info, place))
}

pub(crate) struct Output {
    pub info: Value,
    pub text: String,
    pub cursor: u64,
    pub more: bool,
}

pub(crate) async fn output(
    client: &Client,
    view: &str,
    shell: &Shell,
    cursor: u64,
) -> io::Result<Output> {
    let (info, location) = verify(client, view, shell).await?;
    let mut place = json!({"directory":location.directory});
    if let Some(workspace) = &location.workspace_id {
        place["workspace"] = json!(workspace);
    }
    let page = read(
        client,
        "shell.output",
        Scope::Location(location),
        json!({"params":{"id":shell.id},"query":{"location":place,"cursor":cursor,"limit":65536}}),
    )
    .await?;
    let page = &page["data"];
    let next = page["cursor"].as_u64().ok_or_else(invalid)?;
    let size = page["size"].as_u64().ok_or_else(invalid)?;
    Ok(Output {
        info,
        text: page["output"].as_str().ok_or_else(invalid)?.into(),
        cursor: next,
        more: next > cursor && next < size,
    })
}

#[derive(Clone, Copy, Default)]
pub(crate) enum EscapeState {
    #[default]
    Text,
    Escape,
    Csi,
    String,
    Terminator,
}

impl EscapeState {
    // A CSI or OSC may straddle output pages. Consume control payloads without
    // printing them or interpreting them on the user's terminal.
    pub fn plain(&mut self, raw: &str) -> String {
        let mut output = String::new();
        for ch in raw.chars() {
            *self = match (*self, ch) {
                (Self::String, '\x07') | (Self::Terminator, '\\') => Self::Text,
                (Self::String | Self::Terminator, '\x1b') => Self::Terminator,
                (Self::String | Self::Terminator, _) => Self::String,
                (_, '\x1b') => Self::Escape,
                (Self::Escape, '[') | (Self::Text, '\u{9b}') => Self::Csi,
                (Self::Escape, ']' | 'P' | '_' | '^' | 'X') => Self::String,
                (Self::Escape, _) => Self::Text,
                (Self::Csi, '@'..='~') => Self::Text,
                (Self::Csi, _) => Self::Csi,
                (Self::Text, '\r') => Self::Text,
                (Self::Text, ch) => {
                    output.push(ch);
                    Self::Text
                }
            };
        }
        output
    }
}

pub(crate) fn append_tail(text: &mut String, page: &str) {
    const LIMIT: usize = 256 * 1024;
    text.push_str(page);
    if text.len() <= LIMIT {
        return;
    }
    let mut start = text.len() - LIMIT;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    if let Some(newline) = text[start..]
        .find('\n')
        .filter(|n| *n > 0 && *n < LIMIT / 2)
    {
        start += newline + 1;
    }
    text.drain(..start);
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_stream_of_applied_changes_needs_one_trailing_confirmation_but_unknown_work_cannot_wait() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut sync = ShellSync::default();
        sync.mark();
        let first = sync.due(start).unwrap();
        assert!(sync.settle(first, start));
        for n in 1..=20 {
            let now = at(n * 400);
            sync.confirm_later(now);
            assert!(sync.due(now).is_none());
        }
        assert!(sync.due(at(8_749)).is_none());
        let final_read = sync.due(at(8_750)).unwrap();
        assert!(sync.settle(final_read, at(8_755)));
        assert!(sync.due(at(12_000)).is_none());
        sync.confirm_later(at(12_000));
        sync.mark();
        sync.confirm_later(at(12_001));
        assert!(sync.due(at(12_001)).is_some());
    }

    #[test]
    fn confirmation_does_not_starve_or_erase_backoff_or_an_explicit_refresh() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut sync = ShellSync::default();
        sync.mark();
        let first = sync.due(start).unwrap();
        assert!(sync.settle(first, start));
        for n in 0..=25 {
            sync.confirm_later(at(n * 400));
        }
        let capped = sync.due(at(10_000)).unwrap();
        assert!(sync.settle(capped, at(10_000)));
        sync.failed(at(10_000));
        sync.confirm_later(at(10_100));
        assert!(sync.due(at(11_011)).is_none());
        sync.ask();
        sync.confirm_later(at(11_020));
        assert!(sync.due(at(11_020)).is_some());
    }

    #[test]
    fn a_delayed_reply_moves_the_next_read_a_full_gap_past_it() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut sync = ShellSync::default();
        sync.mark();
        let first = sync.due(start).unwrap();
        sync.mark();
        assert!(sync.due(at(5_000)).is_none());
        assert!(sync.settle(first, at(5_000)));
        assert!(sync.due(at(6_009)).is_none());
        assert_eq!(sync.wake_at(), Some(at(6_010)));
        assert!(sync.due(at(6_010)).is_some());
    }

    #[test]
    fn a_session_change_cancels_the_read_in_flight_and_a_retry_follows_it() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut sync = ShellSync::default();
        sync.mark();
        let first = sync.due(start).unwrap();
        let (read, _registration) = AbortHandle::new_pair();
        sync.reading(read.clone());
        sync.ask();
        assert!(!read.is_aborted());
        assert!(sync.due(at(60_000)).is_none());
        sync.invalidate();
        assert!(read.is_aborted());
        assert!(!sync.settle(first, at(1)));
        assert!(sync.due(Instant::now()).is_none());
        assert!(
            sync.due(Instant::now() + Duration::from_millis(1_010))
                .is_some()
        );
    }

    #[test]
    fn an_error_backs_off_and_never_beats_the_gap() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut sync = ShellSync::default();
        sync.mark();
        let first = sync.due(start).unwrap();
        assert!(sync.settle(first, at(10)));
        sync.failed(at(10));
        assert!(sync.due(at(1_019)).is_none());
        sync.invalidate();
        assert_eq!(sync.wake_at(), Some(at(1_020)));
        assert!(sync.due(at(1_020)).is_some());
    }

    #[test]
    fn a_shell_row_adds_the_exit_code_only_when_one_was_reported() {
        for (status, exit, shown) in [
            ("exited", Some(2), "· exited 2 ·"),
            ("exited", Some(0), "· exited 0 ·"),
            ("exited", None, "· exited ·"),
            ("killed", None, "· killed ·"),
            ("running", Some(0), "· running ·"),
        ] {
            let shell = super::Shell {
                id: "sh_one".into(),
                owner: "ses_task_one".into(),
                session: "Release plan".into(),
                label: "Main chat".into(),
                location: None,
                info: serde_json::json!({
                    "command": "cargo test",
                    "status": status,
                    "exit": exit,
                    "cwd": "/srv/app",
                    "time": {"started": 1_000, "completed": 13_000},
                }),
            };
            let row = shell.row(62_000, 96);
            assert!(row.contains(shown), "{status} {exit:?}: {row}");
        }
    }

    #[compio::test]
    async fn a_listed_shell_names_its_session_by_title_never_by_id() {
        let (client, mut peer) = crate::testing::peer().await;
        let item = |id: &str, owner: &str, title: &str| serde_json::json!({"id":id,"ownerID":owner,"ownerAgent":"build","ownerTitle":title,"command":"ls","status":"exited","startedAt":1,"completedAt":2});
        let listed = serde_json::json!({"data":[
            item("sh_root", "ses_root", "Release plan"),
            item("sh_new", "ses_new", "New session - 2026-12-26T00:36:25.441Z"),
            item("sh_blank", "ses_blank", "")
        ], "truncated": false});
        let known = super::Known::default();
        let recovery = crate::wire::Recovery::default();
        let (shells, ()) =
            futures_util::join!(super::list(&client, "ses_root", &known, &recovery), async {
                peer.answer(serde_json::json!({"data":{
                "id":"ses_root","projectID":"prj","scope":"bound","title":"Release plan",
                "location":{"directory":"/repo"},"time":{"created":1,"updated":1},
                "cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}
            }}))
            .await;
                peer.answer(listed).await;
            });
        assert_eq!(
            shells
                .unwrap()
                .shells
                .iter()
                .map(|shell| shell.session.clone())
                .collect::<Vec<_>>(),
            ["Release plan", "Untitled Session", "Untitled Session"]
        );
        client.shutdown().await.unwrap();
    }

    #[test]
    fn a_shell_row_names_its_owner_elapsed_time_and_directory() {
        let shell = super::Shell {
            id: "sh_one".into(),
            owner: "ses_task_one".into(),
            session: "Release plan".into(),
            label: "Main chat".into(),
            location: None,
            info: serde_json::json!({
                "command": "cargo test",
                "status": "running",
                "cwd": "/srv/app",
                "time": {"started": 1_000},
            }),
        };
        assert_eq!(
            shell.row(62_000, 96),
            "Main chat · cargo test · running · 1m01s · /srv/app"
        );
    }

    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn shell_output_strips_fragmented_sgr_and_osc_across_pages() {
        let mut ansi = EscapeState::default();
        assert_eq!(ansi.plain("one\x1b[3"), "one");
        assert_eq!(ansi.plain("1m two\x1b]0;title"), " two");
        assert_eq!(ansi.plain("\x1b\\\r\nthree"), "\nthree");
    }

    #[test]
    fn shell_output_tail_resumes_on_line_and_utf8_boundaries() {
        let mut text = "🦀".repeat(65536);
        append_tail(&mut text, "\nending");
        assert!(text.ends_with("\nending"));
        assert!(text.len() <= 256 * 1024);
        let mut text = "x".repeat(256 * 1024);
        append_tail(&mut text, "start\nend");
        assert!(text.is_char_boundary(0));
    }
}
