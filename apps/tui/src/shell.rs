use crate::wire::{Backoff, field, read};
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
}

const REFRESH_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub(crate) struct Family {
    view: String,
    root: String,
    standalone: bool,
}

pub(crate) type Known = Arc<Mutex<Option<Family>>>;

#[derive(Default)]
pub(crate) struct ShellSync {
    generation: u64,
    loading: Option<u64>,
    dirty: bool,
    next: Option<Instant>,
    retry: Backoff,
    asked: bool,
    reading_asked: bool,
    pub known: Known,
}

impl ShellSync {
    pub fn mark(&mut self) {
        self.dirty = true;
    }

    pub fn ask(&mut self) {
        self.invalidate();
        self.asked = true;
    }

    pub fn reading_asked(&self) -> bool {
        self.reading_asked
    }

    pub fn invalidate(&mut self) {
        self.asked |= self.loading.is_some() && self.reading_asked;
        self.mark();
        self.loading = None;
        self.next = None;
        self.retry.succeeded();
    }

    pub fn due(&mut self, now: Instant) -> Option<u64> {
        if !self.dirty || self.loading.is_some() || self.next.is_some_and(|at| now < at) {
            return None;
        }
        self.dirty = false;
        self.reading_asked = std::mem::take(&mut self.asked);
        self.next = Some(now + REFRESH_INTERVAL);
        self.generation = self.generation.wrapping_add(1);
        self.loading = Some(self.generation);
        Some(self.generation)
    }

    pub fn wake_at(&self) -> Option<Instant> {
        self.next.filter(|_| self.dirty && self.loading.is_none())
    }

    pub fn settle(&mut self, generation: u64) -> bool {
        if self.loading != Some(generation) {
            return false;
        }
        self.loading = None;
        true
    }

    pub fn failed(&mut self, now: Instant) {
        self.retry.failed(now);
        self.next = self.retry.at();
        self.dirty = true;
    }

    pub fn succeeded(&mut self) {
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

async fn root(client: &Client, mut info: Value) -> io::Result<Value> {
    let mut seen = BTreeSet::new();
    while let Some(parent) = field(&info, "parentID") {
        if !seen.insert(parent.to_owned()) {
            return Err(invalid());
        }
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

fn member_label(agent: Option<&str>, title: Option<&str>) -> String {
    let agent = match agent {
        Some("btw") => "BTW",
        Some(agent) => agent,
        None => "Subagent",
    };
    format!("{agent} · {}", title.unwrap_or_default())
}

pub(crate) async fn list(client: &Client, id: &str, known: &Known) -> io::Result<Vec<Shell>> {
    let cached = known
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .filter(|family| family.view == id);
    let family = match cached {
        Some(family) => family,
        None => {
            let info = root(client, session(client, id).await?).await?;
            let family = Family {
                view: id.to_owned(),
                root: field(&info, "id").ok_or_else(invalid)?.to_owned(),
                standalone: field(&info, "scope") == Some("standalone"),
            };
            *known.lock().unwrap_or_else(PoisonError::into_inner) = Some(family.clone());
            family
        }
    };
    if family.standalone {
        return walk(client, session(client, &family.root).await?).await;
    }
    let reply = read(
        client,
        "session.team.shell.list",
        Scope::Session(family.root.clone()),
        json!({}),
    )
    .await?;
    Ok(crate::wire::rows(&reply)
        .filter_map(|item| {
            let id = field(item, "id")?;
            let owner = field(item, "ownerID")?;
            let status = field(item, "status")?;
            Some(Shell {
                id: id.into(),
                owner: owner.into(),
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
        .collect())
}

async fn walk(client: &Client, root: Value) -> io::Result<Vec<Shell>> {
    let family = field(&root, "id").ok_or_else(invalid)?.to_owned();
    let mut places = BTreeMap::new();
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
        places.insert(parent_id.to_owned(), (place.clone(), label.clone()));
        at.entry((place.directory, place.workspace_id))
            .or_default()
            .insert(parent_id.to_owned(), label);
        let mut query = json!({"parentID":parent_id,"limit":200});
        let mut cursors = BTreeSet::new();
        loop {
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
                    label: label.clone(),
                    location: Some(location.clone()),
                    info: info.clone(),
                });
            }
        }
    }
    if let Ok(retained) = read(
        client,
        "session.team.shell.list",
        Scope::Session(family),
        json!({}),
    )
    .await
    {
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
            let Some((location, label)) = places.get(owner) else {
                continue;
            };
            shells.push(Shell {
                id: id.into(),
                owner: owner.into(),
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
    Ok(shells)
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
    let view = root(client, session(client, view).await?).await?;
    if root(client, owner).await?["id"] != view["id"] {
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
    use super::*;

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
