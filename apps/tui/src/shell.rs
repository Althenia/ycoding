use crate::wire::{field, read};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io,
};
use ycoding_client::{Client, Location, Scope};

#[derive(Clone)]
pub(crate) struct Shell {
    pub id: String,
    pub owner: String,
    pub label: String,
    pub location: Location,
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

#[derive(Default)]
pub(crate) struct ShellSync {
    generation: u64,
    loading: Option<u64>,
    dirty: bool,
}

impl ShellSync {
    pub fn mark(&mut self) {
        self.dirty = true;
    }

    pub fn invalidate(&mut self) {
        self.mark();
        self.loading = None;
    }

    pub fn due(&mut self) -> Option<u64> {
        if !self.dirty || self.loading.is_some() {
            return None;
        }
        self.dirty = false;
        self.generation = self.generation.wrapping_add(1);
        self.loading = Some(self.generation);
        Some(self.generation)
    }

    pub fn settle(&mut self, generation: u64) -> bool {
        if self.loading != Some(generation) {
            return false;
        }
        self.loading = None;
        true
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

pub(crate) async fn list(client: &Client, id: &str) -> io::Result<Vec<Shell>> {
    let root = root(client, session(client, id).await?).await?;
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
            let agent = match field(&parent, "agent") {
                Some("btw") => "BTW",
                Some(agent) => agent,
                None => "Subagent",
            };
            format!("{agent} · {}", field(&parent, "title").unwrap_or_default())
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
                    location: location.clone(),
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
                location: location.clone(),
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

pub(crate) async fn verify(client: &Client, view: &str, shell: &Shell) -> io::Result<Value> {
    let owner = session(client, &shell.owner).await?;
    if location(&owner)? != shell.location {
        return Err(invalid());
    }
    let view = root(client, session(client, view).await?).await?;
    if root(client, owner).await?["id"] != view["id"] {
        return Err(invalid());
    }
    let mut result = read(
        client,
        "shell.get",
        Scope::Location(shell.location.clone()),
        json!({"params":{"id":shell.id},"query":{}}),
    )
    .await?;
    let info = result["data"].take();
    if field(&info, "id") != Some(&shell.id)
        || field(&info["metadata"], "sessionID") != Some(&shell.owner)
    {
        return Err(invalid());
    }
    Ok(info)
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
    let info = verify(client, view, shell).await?;
    let mut place = json!({"directory":shell.location.directory});
    if let Some(workspace) = &shell.location.workspace_id {
        place["workspace"] = json!(workspace);
    }
    let page = read(
        client,
        "shell.output",
        Scope::Location(shell.location.clone()),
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
