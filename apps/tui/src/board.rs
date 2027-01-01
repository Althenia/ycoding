use crate::{
    terminal,
    wire::{self, field},
};
use serde_json::{Value, json};
use ycoding_client::{Client, Scope};

fn apply_event(board: &mut Value, event: &Value) -> Option<bool> {
    let id = event_session(event).as_str()?;
    if !board["nodes"]
        .as_array()
        .is_some_and(|nodes| nodes.iter().any(|node| node["sessionID"] == id))
    {
        return None;
    }
    let kind = event["type"].as_str().unwrap_or("");
    if let Some(notice) = BlockedNotice::parse(event) {
        notice.insert(board);
    }
    let state = match kind {
        "session.execution.started" => Some("running"),
        "session.execution.succeeded" | "session.execution.interrupted" => Some("idle"),
        "session.execution.failed" => Some("failed"),
        "permission.asked" | "guardrail.asked" | "question.asked" | "form.created" => {
            Some("waiting")
        }
        "session.task.updated" => match event["data"]["change"]["type"].as_str() {
            Some(
                "started" | "resumed" | "unpaused" | "question_answered" | "question_timed_out",
            ) => Some("running"),
            Some("paused") => Some("paused"),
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
    Some(state.is_some())
}

fn event_session(event: &Value) -> &Value {
    let data = &event["data"];
    data.get("sessionID").unwrap_or(&data["form"]["sessionID"])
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
    changed: std::collections::HashSet<String>,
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
            changed: Default::default(),
        }
    }

    pub(crate) fn invalidate(&mut self) {
        self.read = None;
        self.changed.clear();
        self.dirty = true;
    }

    pub(crate) fn settle(&mut self, result: Result<Value, String>) {
        self.read = None;
        let changed = std::mem::take(&mut self.changed);
        let Ok(mut board) = result else {
            if !self.dirty {
                self.data = Value::Null;
            }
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
            if !changed.is_empty() {
                let live = self.data["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|node| {
                        let id = field(node, "sessionID")?;
                        changed.contains(id).then_some((id, node))
                    })
                    .collect::<std::collections::HashMap<_, _>>();
                for node in nodes.iter_mut() {
                    if let Some(newer) = field(node, "sessionID").and_then(|id| live.get(id)) {
                        node["state"] = newer["state"].clone();
                        if let Some(detail) = newer.get("detail") {
                            node["detail"] = detail.clone();
                        } else if let Some(object) = node.as_object_mut() {
                            object.remove("detail");
                        }
                    }
                }
            }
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
        let applied = apply_event(&mut self.data, event);
        if applied == Some(true)
            && self.read.is_some()
            && let Some(id) = event_session(event).as_str()
        {
            self.changed.insert(id.to_owned());
        }
        if applied.is_some()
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
        if kind == "session.task.updated"
            && change == Some("launched")
            && field(&event["data"]["change"], "parentID")
                .is_some_and(|parent| parent == self.owner || contains_node(&self.data, parent))
        {
            self.dirty = true;
        }
        if kind == "session.deleted" && applied.is_some() {
            self.invalidate();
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

pub(crate) const SWARM_BUCKETS: [&str; 7] = [
    "running", "waiting", "paused", "idle", "failed", "blocked", "finished",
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
            "paused" => "paused",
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pause_and_resume_refresh_the_correct_node_without_implying_completion() {
        let mut board = json!({"nodes":[{"sessionID":"ses_child","state":"running"},{"sessionID":"ses_other","state":"waiting"}]});
        for (change, state) in [
            ("paused", "paused"),
            ("unpaused", "running"),
            ("paused", "paused"),
            ("cancelled", "cancelled"),
        ] {
            assert_eq!(
                apply_event(
                    &mut board,
                    &json!({"type":"session.task.updated","data":{"sessionID":"ses_child","change":{"type":change}}})
                ),
                Some(true)
            );
            let rows = rail_rows(&board);
            assert_eq!(rows[0].state, state);
            assert_eq!(
                rows[0].bucket,
                if state == "cancelled" {
                    "finished"
                } else {
                    state
                }
            );
            assert_eq!(rows[1].state, "waiting");
        }
    }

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
    fn family_refresh_merges_new_roster_rows_without_rolling_back_live_tasks() {
        let mut swarm = RailSwarm::new(
            "proj_swarm".into(),
            "ses_master".into(),
            "ses_master".into(),
        );
        let mut board = json!({"groupID":"proj_swarm","nodes":[
            {"sessionID":"ses_master","role":"master","state":"running"},
            {"sessionID":"ses_worker","parentSessionID":"ses_master","role":"subagent","state":"running"}
        ]});
        swarm.dirty = false;
        swarm.settle(Ok(board.clone()));
        swarm.read = Some(1);
        swarm.event(&json!({"type":"session.task.updated","data":{
            "sessionID":"ses_worker","change":{"type":"completed"}
        }}));
        board["nodes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"sessionID":"ses_new","role":"member","state":"idle"}));
        swarm.settle(Ok(board));
        assert!(swarm.dirty && swarm.read.is_none());
        assert_eq!(swarm.data["nodes"][1]["state"], "completed");
        assert!(contains_node(&swarm.data, "ses_new"));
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
}
