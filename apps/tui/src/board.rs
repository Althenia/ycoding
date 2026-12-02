use crate::{
    dialog::{self, CompactPanel, PANEL, Panel, SUBDUED, TEXT},
    terminal::{self, Ink, Key, Line},
    wire::{self, field},
};
use serde_json::{Value, json};
use ycoding_client::{Client, Scope, Subscription};

#[derive(Default)]
pub(crate) struct Board {
    pub data: Value,
    pub error: Option<String>,
    selected: usize,
    part: usize,
    feed: Vec<Value>,
    feed_selected: usize,
    detail_selected: usize,
    pub events: Option<Subscription>,
}

pub(crate) fn rows(board: &Value) -> Vec<String> {
    let nodes = board["nodes"].as_array().map_or(&[][..], Vec::as_slice);
    nodes
        .iter()
        .map(|node| {
            let mut depth = 0;
            let mut parent = node["parentSessionID"].as_str();
            while let Some(id) = parent.filter(|_| depth < nodes.len()) {
                depth += 1;
                parent = nodes
                    .iter()
                    .find(|item| item["sessionID"] == id)
                    .and_then(|item| item["parentSessionID"].as_str());
            }
            format!(
                "{}{}  {} · {}{}",
                "  ".repeat(depth),
                node["title"].as_str().unwrap_or(""),
                node["role"].as_str().unwrap_or(""),
                node["state"].as_str().unwrap_or(""),
                node["detail"]
                    .as_str()
                    .map(|value| format!(" · {value}"))
                    .unwrap_or_default()
            )
        })
        .collect()
}

impl Board {
    pub(crate) fn key(&mut self, key: &Key) -> Option<String> {
        if self.part == 1 && matches!(key, Key::Up | Key::Down | Key::Char('j' | 'k')) {
            self.detail_selected = 0;
        }
        let length = match self.part {
            0 => self.data["nodes"].as_array().map_or(0, Vec::len),
            1 => self.feed.len(),
            _ => self.details().len(),
        };
        let selected = if self.part == 0 {
            &mut self.selected
        } else if self.part == 2 {
            &mut self.detail_selected
        } else {
            &mut self.feed_selected
        };
        match key {
            Key::Up | Key::Char('k') => *selected = selected.saturating_sub(1),
            Key::Down | Key::Char('j') => {
                *selected = selected.saturating_add(1).min(length.saturating_sub(1));
            }
            Key::Tab => self.part = (self.part + 1) % 3,
            Key::BackTab => self.part = (self.part + 2) % 3,
            Key::Char('f') | Key::End => {
                self.feed_selected = self.feed.len().saturating_sub(1);
                self.detail_selected = 0;
            }
            Key::Enter if self.part == 0 => {
                if self.data["nodes"][self.selected]["state"] == "blocked" {
                    return None;
                }
                return self.data["nodes"][self.selected]["sessionID"]
                    .as_str()
                    .map(str::to_owned);
            }
            _ => {}
        }
        None
    }

    pub(crate) fn event(&mut self, event: &Value) {
        let Some((kind, inserted)) = apply_event(&mut self.data, event) else {
            return;
        };
        if inserted.is_some_and(|index| index <= self.selected) {
            self.selected += 1;
        }
        if !matches!(
            kind,
            "session.created"
                | "coordination.subagent.request.blocked"
                | "session.deleted"
                | "session.execution.started"
                | "session.execution.succeeded"
                | "session.execution.interrupted"
                | "session.execution.failed"
                | "session.task.updated"
                | "permission.asked"
                | "permission.replied"
                | "permission.cancelled"
                | "guardrail.asked"
                | "guardrail.replied"
                | "guardrail.cancelled"
                | "question.asked"
                | "question.replied"
                | "question.rejected"
                | "question.timed_out"
                | "form.created"
                | "form.replied"
                | "form.cancelled"
                | "form.timed_out"
        ) {
            return;
        }
        let following = self.feed_selected + 1 >= self.feed.len();
        self.feed.push(event.clone());
        if self.feed.len() > 200 {
            self.feed.remove(0);
            self.feed_selected = self.feed_selected.saturating_sub(1);
        }
        if following {
            self.feed_selected = self.feed.len().saturating_sub(1);
            self.detail_selected = 0;
        }
    }

    fn details(&self) -> Vec<(&'static str, &Value)> {
        let Some(event) = self.feed.get(self.feed_selected) else {
            return Vec::new();
        };
        let blocked = event["type"] == "coordination.subagent.request.blocked";
        [
            ("Event", &event["id"]),
            ("Type", &event["type"]),
            ("Session", event_session(event)),
            ("Time", &event["created"]),
            ("Reason", &event["data"]["reason"]),
            ("Message", &event["data"]["message"]),
        ]
        .into_iter()
        .take(if blocked { 6 } else { 4 })
        .filter(|(_, value)| value.is_string() || value.is_number())
        .collect()
    }

    pub(crate) fn panel(&self, viewport: (usize, usize)) -> CompactPanel {
        let size = (
            dialog::bounded_width(viewport.0, dialog::PANEL_WIDTH),
            dialog::bounded_height(viewport.1, viewport.1),
        );
        let heading = |part, label: &str| {
            if part == self.part {
                Line::new(format!("▸ {label}"), Ink::Primary)
            } else {
                Line::new(format!("  {label}"), Ink::Subdued)
            }
        };
        let padding = usize::from(size.1 >= 8);
        let mut lines = Vec::new();
        if padding > 0 {
            lines.push(Line::new("", Ink::Normal));
        }
        lines.push(Line::new("Swarm board", Ink::Primary));
        if let Some(error) = &self.error {
            lines.push(Line::new("Swarm unavailable", Ink::Warning));
            lines.push(Line::new(error, Ink::Warning));
        } else if let Some(nodes) = self.data["nodes"].as_array() {
            let active = nodes
                .iter()
                .filter(|n| {
                    matches!(
                        n["state"].as_str(),
                        Some("running" | "starting" | "supervising")
                    )
                })
                .count();
            let waiting = nodes.iter().filter(|n| n["state"] == "waiting").count();
            let blocked = nodes.iter().filter(|n| n["state"] == "blocked").count();
            lines.push(heading(
                0,
                &format!("ROSTER  {active} active · {waiting} waiting · {blocked} blocked"),
            ));
            let rows = rows(&self.data);
            let available = size.1.saturating_sub(5 + 2 * padding);
            let limit = (available / 3).max(1);
            let roster_size = rows.len().clamp(1, limit);
            let feed_size = self.feed.len().clamp(1, limit);
            let details_size = available.saturating_sub(roster_size + feed_size);
            if rows.is_empty() {
                lines.push(Line::new("  No sessions reported", Ink::Subdued));
            }
            let start = window_start(rows.len(), self.selected, roster_size);
            for (index, row) in rows.into_iter().enumerate().skip(start).take(roster_size) {
                lines.push(Line::new(
                    format!(
                        "{} {row}",
                        if self.part == 0 && index == self.selected {
                            "›"
                        } else {
                            " "
                        }
                    ),
                    Ink::Normal,
                ));
            }
            let following = self.feed_selected + 1 >= self.feed.len();
            lines.push(heading(
                1,
                if following {
                    "FEED  live"
                } else {
                    "FEED  paused · f follow"
                },
            ));
            if self.feed.is_empty() {
                lines.push(Line::new("  No execution events yet", Ink::Subdued));
            }
            let start = window_start(self.feed.len(), self.feed_selected, feed_size);
            for (index, event) in self.feed.iter().enumerate().skip(start).take(feed_size) {
                lines.push(Line::new(
                    format!(
                        "{} {}  {}",
                        if index == self.feed_selected {
                            "›"
                        } else {
                            " "
                        },
                        event["type"].as_str().unwrap_or(""),
                        event_session(event).as_str().unwrap_or("")
                    ),
                    Ink::Normal,
                ));
            }
            lines.push(heading(2, "DETAILS"));
            let details = self.details();
            if details.is_empty() && details_size > 0 {
                lines.push(Line::new("  Select an event", Ink::Subdued));
            }
            let start = window_start(details.len(), self.detail_selected, details_size);
            for (label, value) in details.into_iter().skip(start).take(details_size) {
                let value = value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned);
                lines.push(Line::new(format!("  {label}: {value}"), Ink::Subdued));
            }
        } else {
            lines.push(Line::new("Loading swarm…", Ink::Subdued));
        }
        lines.truncate(size.1.saturating_sub(1 + padding));
        let inset = if size.0 >= 20 { 3 } else { 0 };
        if size.1 > 0 {
            let hint = [
                "tab part · ↑↓ move · f follow · enter open session · esc close",
                "tab part · ↑↓ move · ↵ open · esc close",
                "tab · ↑↓ · ↵ · esc close",
                "esc close",
            ]
            .into_iter()
            .find(|hint| terminal::cell_width(hint) <= size.0.saturating_sub(inset))
            .unwrap_or("esc");
            lines.push(Line::new(hint, Ink::Subdued));
        }
        if padding > 0 && lines.len() < size.1 {
            lines.push(Line::new("", Ink::Normal));
        }
        let width = size.0;
        let lines = lines
            .into_iter()
            .enumerate()
            .map(|(index, line)| {
                let primary = line.ink == Ink::Primary;
                let color = match line.ink {
                    Ink::Subdued => SUBDUED,
                    Ink::Warning => crossterm::style::Color::Yellow,
                    _ => TEXT,
                };
                let close = index == padding && width >= 20 && size.1 > 1;
                let room = if close {
                    width.saturating_sub(8 + inset)
                } else {
                    width.saturating_sub(inset)
                };
                let text = terminal::trim_cells(&terminal::safe(&line.text), room);
                let mut cells = vec![(inset, text, dialog::style(color, PANEL, primary))];
                if close {
                    cells.push((
                        width - 7,
                        "esc".into(),
                        dialog::style(SUBDUED, PANEL, false),
                    ));
                }
                dialog::row(width, cells)
            })
            .collect();
        CompactPanel {
            panel: Panel {
                x: 0,
                y: 0,
                width,
                lines,
                cursor: None,
            }
            .centered(viewport),
            options: Vec::new(),
            close_row: if width >= 20 && size.1 > 1 {
                padding
            } else {
                usize::MAX
            },
        }
    }
}

pub(crate) fn apply_event<'a>(
    board: &mut Value,
    event: &'a Value,
) -> Option<(&'a str, Option<usize>)> {
    let id = event_session(event).as_str()?;
    if !board["nodes"]
        .as_array()
        .is_some_and(|nodes| nodes.iter().any(|node| node["sessionID"] == id))
    {
        return None;
    }
    let kind = event["type"].as_str().unwrap_or("");
    let inserted = BlockedNotice::parse(event).and_then(|notice| notice.insert(board));
    let state = match kind {
        "session.execution.started" => Some("running"),
        "session.execution.succeeded" | "session.execution.interrupted" => Some("idle"),
        "session.execution.failed" => Some("failed"),
        "permission.asked" | "guardrail.asked" | "question.asked" | "form.created" => {
            Some("waiting")
        }
        "session.task.updated" => match event["data"]["change"]["type"].as_str() {
            Some("started" | "resumed" | "question_answered" | "question_timed_out") => {
                Some("running")
            }
            Some("question_asked") => Some("waiting"),
            Some("supervising") => Some("supervising"),
            Some("cancel_requested") => Some("cancelling"),
            Some("cancelled") => Some("cancelled"),
            Some("completed") => Some("completed"),
            Some("failed") => Some("failed"),
            Some("lost") => Some("lost"),
            _ => None,
        },
        _ => None,
    };
    if let Some(state) = state
        && let Some(node) = board["nodes"]
            .as_array_mut()
            .and_then(|nodes| nodes.iter_mut().find(|node| node["sessionID"] == id))
    {
        node["state"] = json!(state);
        if let Some(question) = field(&event["data"]["change"]["question"], "text")
            && state == "waiting"
        {
            node["detail"] = json!(question);
        } else if state != "waiting"
            && let Some(node) = node.as_object_mut()
        {
            node.remove("detail");
        }
    }
    Some((kind, inserted))
}

fn event_session(event: &Value) -> &Value {
    let data = &event["data"];
    data.get("sessionID").unwrap_or(&data["form"]["sessionID"])
}

fn window_start(length: usize, selected: usize, viewport: usize) -> usize {
    selected
        .saturating_sub(viewport / 2)
        .min(length.saturating_sub(viewport))
}

pub(crate) async fn read_snapshot(client: &Client, group: &str) -> Result<Value, String> {
    wire::read(
        client,
        "coordination.board",
        Scope::Machine,
        json!({"params":{"groupID":group}}),
    )
    .await
    .map(|value| value["data"].clone())
    .map_err(|error| error.to_string())
}

#[derive(Clone)]
struct BlockedNotice {
    id: String,
    parent: String,
    agent: String,
    detail: String,
}

impl BlockedNotice {
    fn parse(event: &Value) -> Option<Self> {
        if event["type"] != "coordination.subagent.request.blocked" {
            return None;
        }
        let bounded =
            |text: &str, limit| terminal::safe(text).chars().take(limit).collect::<String>();
        let data = &event["data"];
        let reason = bounded(field(data, "reason")?, 96);
        let detail = field(data, "message").map_or_else(
            || reason.clone(),
            |message| format!("{reason} · {}", bounded(message, 1024)),
        );
        Some(Self {
            id: field(event, "id")
                .filter(|id| !id.is_empty() && id.len() <= 256)?
                .into(),
            parent: field(data, "sessionID")
                .filter(|id| !id.is_empty() && id.len() <= 256)?
                .into(),
            agent: bounded(field(data, "agent")?, 120),
            detail,
        })
    }

    fn insert(&self, board: &mut Value) -> Option<usize> {
        let nodes = board["nodes"].as_array_mut()?;
        if nodes.iter().any(|node| node["sessionID"] == self.id) {
            return None;
        }
        let parent = nodes
            .iter()
            .position(|node| node["sessionID"] == self.parent && node["state"] != "blocked")?;
        let siblings = nodes[parent + 1..]
            .iter()
            .take_while(|node| node["state"] == "blocked" && node["parentSessionID"] == self.parent)
            .count();
        let index = parent + 1 + siblings;
        nodes.insert(
            index,
            json!({
                "sessionID":self.id,"parentSessionID":self.parent,
                "title":self.agent,"role":"subagent","state":"blocked","detail":self.detail
            }),
        );
        Some(index)
    }
}

const RETAINED_BLOCKERS: usize = 200;

#[derive(Default)]
pub(crate) struct BlockedHistory {
    epoch: String,
    notices: std::collections::VecDeque<BlockedNotice>,
}

impl BlockedHistory {
    pub(crate) fn connect(&mut self, epoch: &str) {
        if self.epoch != epoch {
            self.epoch = epoch.into();
            self.notices.clear();
        }
    }

    pub(crate) fn remember(&mut self, event: &Value) -> bool {
        let Some(notice) = BlockedNotice::parse(event) else {
            return false;
        };
        if self.epoch.is_empty()
            || field(event, "sourceEpoch").is_some_and(|epoch| epoch != self.epoch)
            || field(&event["durable"], "aggregateID") != Some(notice.parent.as_str())
            || !event["durable"]["seq"].is_u64()
        {
            return false;
        }
        if !self.notices.iter().any(|stored| stored.id == notice.id) {
            if self.notices.len() >= RETAINED_BLOCKERS {
                self.notices.pop_front();
            }
            self.notices.push_back(notice);
        }
        true
    }

    pub(crate) fn restore(&self, swarm: &mut RailSwarm) {
        if let Some(nodes) = swarm.data["nodes"].as_array_mut() {
            nodes.retain(|node| node["state"] != "blocked");
        }
        for notice in &self.notices {
            notice.insert(&mut swarm.data);
        }
    }
}

pub(crate) struct RailSwarm {
    pub group: String,
    pub master: String,
    pub owner: String,
    pub data: Value,
    pub dirty: bool,
    pub read: Option<u64>,
}

impl RailSwarm {
    pub(crate) fn new(group: String, master: String, owner: String) -> Self {
        Self {
            group,
            master,
            owner,
            data: Value::Null,
            dirty: true,
            read: None,
        }
    }

    pub(crate) fn settle(&mut self, result: Result<Value, String>) {
        self.read = None;
        if self.dirty {
            return;
        }
        let Ok(mut board) = result else {
            self.data = Value::Null;
            return;
        };
        let valid = board["groupID"] == self.group
            && board["nodes"].as_array().is_some_and(|nodes| {
                nodes
                    .iter()
                    .any(|node| node["sessionID"] == self.master && node["role"] == "master")
                    && nodes.iter().any(|node| node["sessionID"] == self.owner)
            });
        if !valid {
            self.data = Value::Null;
            return;
        }
        if let Some(nodes) = board["nodes"].as_array_mut() {
            let current = nodes
                .iter()
                .filter_map(|node| field(node, "sessionID"))
                .map(str::to_owned)
                .collect::<std::collections::HashSet<_>>();
            nodes.extend(
                self.data["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|item| {
                        item["state"] == "blocked"
                            && field(item, "parentSessionID")
                                .is_some_and(|parent| current.contains(parent))
                    })
                    .cloned(),
            );
        }
        self.data = board;
    }

    pub(crate) fn event(&mut self, event: &Value) {
        let kind = field(event, "type").unwrap_or("");
        let settling = matches!(
            kind,
            "permission.replied"
                | "permission.cancelled"
                | "guardrail.replied"
                | "guardrail.cancelled"
                | "question.replied"
                | "question.rejected"
                | "question.timed_out"
                | "form.replied"
                | "form.cancelled"
                | "form.timed_out"
        );
        let known = apply_event(&mut self.data, event).is_some();
        if known
            && (settling
                || (self.read.is_some()
                    && matches!(
                        kind,
                        "session.execution.started"
                            | "session.execution.succeeded"
                            | "session.execution.interrupted"
                            | "session.execution.failed"
                            | "session.task.updated"
                            | "coordination.subagent.request.blocked"
                            | "permission.asked"
                            | "guardrail.asked"
                            | "question.asked"
                            | "form.created"
                    )))
        {
            self.dirty = true;
        }
        let change = field(&event["data"]["change"], "type");
        if (kind == "session.task.updated"
            && change == Some("launched")
            && field(&event["data"]["change"], "parentID")
                .is_some_and(|parent| parent == self.owner || contains_node(&self.data, parent)))
            || (kind == "session.deleted"
                && event_session(event)
                    .as_str()
                    .is_some_and(|session| contains_node(&self.data, session)))
        {
            self.dirty = true;
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RailRow<'a> {
    pub id: &'a str,
    pub depth: usize,
    pub title: &'a str,
    pub role: &'a str,
    pub state: &'a str,
    pub bucket: &'static str,
    pub detail: Option<&'a str>,
}

pub(crate) const SWARM_BUCKETS: [&str; 6] = [
    "running", "waiting", "idle", "failed", "blocked", "finished",
];

fn contains_node(board: &Value, id: &str) -> bool {
    board["nodes"]
        .as_array()
        .is_some_and(|nodes| nodes.iter().any(|node| node["sessionID"] == id))
}

pub(crate) fn rail_rows(board: &Value) -> Vec<RailRow<'_>> {
    use std::collections::{HashMap, HashSet};
    let Some(nodes) = board["nodes"].as_array() else {
        return Vec::new();
    };
    let known = nodes
        .iter()
        .filter_map(|node| field(node, "sessionID"))
        .collect::<HashSet<_>>();
    let mut children = HashMap::<Option<&str>, Vec<&Value>>::new();
    for node in nodes {
        let parent = field(node, "parentSessionID").filter(|id| known.contains(id));
        children.entry(parent).or_default().push(node);
    }
    for siblings in children.values_mut() {
        siblings.sort_by_key(|node| node["state"] == "blocked");
    }
    let mut stack = children
        .remove(&None)
        .unwrap_or_default()
        .into_iter()
        .rev()
        .map(|node| (node, 0usize))
        .collect::<Vec<_>>();
    let mut visited = HashSet::new();
    let mut rows = Vec::new();
    while let Some((node, depth)) = stack.pop() {
        let Some(id) = field(node, "sessionID").filter(|id| !id.is_empty() && visited.insert(*id))
        else {
            continue;
        };
        let state = field(node, "state").unwrap_or("");
        let bucket = match state {
            "starting" | "running" | "supervising" | "cancelling" => "running",
            "waiting" => "waiting",
            "failed" | "lost" => "failed",
            "completed" | "cancelled" => "finished",
            "blocked" => "blocked",
            _ => "idle",
        };
        rows.push(RailRow {
            id,
            depth,
            title: field(node, "title").unwrap_or(id),
            role: field(node, "role").unwrap_or(""),
            state,
            bucket,
            detail: field(node, "detail"),
        });
        stack.extend(
            children
                .remove(&Some(id))
                .unwrap_or_default()
                .into_iter()
                .rev()
                .map(|child| (child, depth + 1)),
        );
    }
    rows
}

pub(crate) async fn load(client: &Client, session: &str) -> Result<(Value, Subscription), String> {
    let groups = wire::read(client, "coordination.list", Scope::Machine, json!({}))
        .await
        .map_err(|e| e.to_string())?;
    for group in groups["data"].as_array().into_iter().flatten() {
        let Some(id) = group["id"].as_str() else {
            continue;
        };
        let board = read_snapshot(client, id).await?;
        if board["nodes"]
            .as_array()
            .is_some_and(|nodes| nodes.iter().any(|node| node["sessionID"] == session))
        {
            let events = client
                .subscribe(
                    "event.subscribe",
                    Scope::Global,
                    wire::encode(json!({"scope":{"global":{}}})),
                )
                .await
                .map_err(|error| error.to_string())?;
            return Ok((board, events));
        }
    }
    Err("No swarm board for this Session".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn swarm_retains_only_verified_same_epoch_blockers_across_routes_and_reconnect() {
        let mut history = BlockedHistory::default();
        history.connect("epoch-a");
        let event = |id: &str, parent: &str, epoch: &str| {
            json!({
                "id":id, "type":"coordination.subagent.request.blocked", "sourceEpoch":epoch,
                "durable":{"aggregateID":parent,"seq":1,"version":1},
                "data":{"sessionID":parent,"agent":"worker","reason":"limit","message":"No capacity"}
            })
        };
        assert!(history.remember(&event("event-home", "ses_master", "epoch-a")));
        assert!(history.remember(&event("event-home", "ses_master", "epoch-a")));
        assert!(history.remember(&event("event-other", "ses_elsewhere", "epoch-a")));
        assert!(!history.remember(&event("event-stale", "ses_master", "epoch-old")));
        let mut foreign = event("event-foreign", "ses_master", "epoch-a");
        foreign["durable"]["aggregateID"] = json!("ses_other");
        assert!(!history.remember(&foreign));
        let project = json!({"groupID":"project-a", "nodes":[
            {"sessionID":"ses_master","role":"master","state":"idle"},
            {"sessionID":"ses_member","role":"member","state":"idle","parentSessionID":"ses_master"}
        ]});
        let ids = |history: &BlockedHistory, owner: &str| {
            let mut swarm = RailSwarm::new("project-a".into(), "ses_master".into(), owner.into());
            swarm.dirty = false;
            swarm.settle(Ok(project.clone()));
            history.restore(&mut swarm);
            rail_rows(&swarm.data)
                .into_iter()
                .map(|row| row.id.to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(&history, "ses_master"),
            ["ses_master", "ses_member", "event-home"]
        );
        assert_eq!(
            ids(&history, "ses_member"),
            ["ses_master", "ses_member", "event-home"]
        );
        assert!(ids(&history, "ses_elsewhere").is_empty());
        history.connect("epoch-a");
        assert_eq!(
            ids(&history, "ses_master"),
            ["ses_master", "ses_member", "event-home"]
        );
        history.connect("epoch-b");
        assert_eq!(ids(&history, "ses_master"), ["ses_master", "ses_member"]);
    }

    #[test]
    fn swarm_rail_snapshot_checks_scope_and_rehydrates_ordered_blockers() {
        let board = json!({"groupID":"proj_swarm","nodes":[
            {"sessionID":"ses_member","parentSessionID":"ses_master","title":"Member","role":"member","state":"idle"},
            {"sessionID":"ses_worker","parentSessionID":"ses_member","title":"Worker","role":"subagent","state":"waiting"},
            {"sessionID":"ses_master","title":"Lead","role":"master","state":"running"}
        ]});
        let mut swarm = RailSwarm::new(
            "proj_swarm".into(),
            "ses_master".into(),
            "ses_member".into(),
        );
        swarm.dirty = false;
        let mut wrong = board.clone();
        wrong["groupID"] = json!("proj_other");
        swarm.settle(Ok(wrong));
        assert!(rail_rows(&swarm.data).is_empty());
        swarm.settle(Ok(board.clone()));
        swarm.event(&json!({"id":"evt_blocked","type":"coordination.subagent.request.blocked","data":{
            "sessionID":"ses_member","agent":"general","reason":"capacity","message":"Slots full"
        }}));
        let rows = rail_rows(&swarm.data);
        assert_eq!(
            rows.iter()
                .map(|row| (row.id, row.depth, row.bucket))
                .collect::<Vec<_>>(),
            [
                ("ses_master", 0, "running"),
                ("ses_member", 1, "idle"),
                ("ses_worker", 2, "waiting"),
                ("evt_blocked", 2, "blocked"),
            ]
        );
        assert_eq!(rows[3].detail, Some("capacity · Slots full"));
        swarm.read = Some(5);
        swarm.event(&json!({"type":"session.task.updated","data":{
            "sessionID":"ses_worker","change":{"type":"completed"}
        }}));
        assert!(swarm.dirty);
        swarm.settle(Ok(board.clone()));
        assert_eq!(rail_rows(&swarm.data)[2].state, "completed");
        swarm.dirty = false;
        swarm.settle(Ok(board));
        assert_eq!(rail_rows(&swarm.data)[3].id, "evt_blocked");
    }

    #[test]
    fn board_buffer_keeps_active_region_and_close_visible_without_color() {
        let size = (40, 12);
        let mut board = Board::default();
        let mut display =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 12)).unwrap();
        let mut render = |board: &Board| {
            let mut frame = terminal::Frame {
                width: size.0,
                lines: vec![Line::new("", Ink::Normal); size.1],
                cursor: None,
            };
            dialog::overlay(&mut frame, board.panel(size).panel);
            display
                .draw(|target| terminal::render_screen(target, &frame, true))
                .unwrap();
            let buffer = display.backend().buffer();
            (0..12)
                .map(|y| {
                    (0..40)
                        .map(|x| buffer.cell((x, y)).unwrap().symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let pending = render(&board);
        assert!(pending.contains("Loading swarm…"), "{pending}");
        assert!(!pending.contains("0 active"), "{pending}");
        board.data = json!({"nodes":[{"sessionID":"root","title":"Root","role":"master","state":"running"}]});
        board.event(&json!({"id":"evt_blocked","type":"coordination.subagent.request.blocked","created":12,"data":{"sessionID":"root","agent":"worker","reason":"limit","message":"No capacity"}}));
        assert!(render(&board).contains("▸ ROSTER"));
        board.key(&Key::Tab);
        assert!(render(&board).contains("▸ FEED"));
        board.key(&Key::Tab);
        for _ in 0..4 {
            board.key(&Key::Down);
        }
        let details = render(&board);
        assert!(details.contains("▸ DETAILS"), "{details}");
        assert!(details.contains("Reason: limit"), "{details}");
        assert!(details.contains("esc close"), "{details}");
        assert_eq!(board.key(&Key::Enter), None);
        board.key(&Key::BackTab);
        board.key(&Key::BackTab);
        assert_eq!(board.key(&Key::Enter).as_deref(), Some("root"));
    }

    #[test]
    fn board_roster_renders_session_titles_roles_and_states() {
        let board = json!({"groupID":"grp_test","nodes":[{"sessionID":"ses_root","title":"Coordinator","role":"master","state":"running"},{"sessionID":"ses_child","parentSessionID":"ses_root","title":"Worker","role":"subagent","state":"waiting"}],"tasks":[],"handoffs":[],"reviews":[]});
        let rows = rows(&board).join("\n");
        assert!(
            rows.contains("Coordinator") && rows.contains("master") && rows.contains("running")
        );
        assert!(rows.contains("Worker") && rows.contains("subagent") && rows.contains("waiting"));
        let mut state = Board {
            data: board,
            ..Board::default()
        };
        state.event(&json!({"id":"evt_test","type":"session.execution.started","created":2000,"data":{"sessionID":"ses_child"}}));
        let frame = state.panel((100, 24)).panel;
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("Worker") && line.text.contains("running"))
        );
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("session.execution.started"))
        );
        state.key(&Key::Down);
        assert_eq!(state.key(&Key::Enter).as_deref(), Some("ses_child"));
    }

    #[test]
    fn selected_roster_and_feed_remain_visible() {
        let mut board = Board {
            data: json!({"nodes":(0..20).map(|i|json!({"sessionID":format!("s{i}"),"title":format!("worker{i}"),"role":"worker","state":"idle"})).collect::<Vec<_>>(),"tasks":[]}),
            ..Board::default()
        };
        for _ in 0..15 {
            board.key(&Key::Down);
        }
        assert!(
            board
                .panel((100, 18))
                .panel
                .lines
                .iter()
                .any(|line| line.text.contains("worker15"))
        );
        for i in 0..20 {
            board.event(&json!({"id":format!("e{i}"),"type":"session.execution.started","data":{"sessionID":"s0"}}));
        }
        board.key(&Key::Tab);
        for _ in 0..12 {
            board.key(&Key::Up);
        }
        assert!(
            board
                .panel((100, 18))
                .panel
                .lines
                .iter()
                .any(|line| line.text.contains("e7"))
        );
    }

    #[test]
    fn blocked_request_appears_under_parent_and_cannot_open() {
        let mut board = Board {
            data: json!({"nodes":[{"sessionID":"root","title":"Root","role":"master","state":"running"}]}),
            ..Board::default()
        };
        board.event(&json!({"id":"evt_blocked","type":"coordination.subagent.request.blocked","data":{"sessionID":"root","agent":"worker","reason":"limit"}}));
        let frame = board.panel((100, 20)).panel;
        assert!(frame.lines.iter().any(|line| line.text.contains("worker")
            && line.text.contains("blocked")
            && line.text.contains("limit")));
        board.key(&Key::Down);
        assert_eq!(board.key(&Key::Enter), None);
    }
}
