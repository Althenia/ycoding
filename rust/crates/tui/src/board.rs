use crate::{
    terminal::{self, Frame, Ink, Key, Line},
    wire,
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
    details_offset: usize,
    pub events: Option<Subscription>,
}

pub(crate) fn rows(board: &Value) -> Vec<String> {
    let nodes = board["nodes"].as_array().cloned().unwrap_or_default();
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
            self.details_offset = 0;
        }
        let length = if self.part == 0 {
            rows(&self.data).len()
        } else {
            self.feed.len()
        };
        let selected = if self.part == 0 {
            &mut self.selected
        } else if self.part == 2 {
            &mut self.details_offset
        } else {
            &mut self.feed_selected
        };
        match key {
            Key::Up | Key::Char('k') => *selected = selected.saturating_sub(1),
            Key::Down | Key::Char('j') => {
                *selected = selected.saturating_add(1).min(if self.part == 2 {
                    3
                } else {
                    length.saturating_sub(1)
                })
            }
            Key::Tab => self.part = (self.part + 1) % 3,
            Key::BackTab => self.part = (self.part + 2) % 3,
            Key::Char('f') | Key::End => {
                self.feed_selected = self.feed.len().saturating_sub(1);
                self.details_offset = 0;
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
        let Some(id) = event["data"]["sessionID"]
            .as_str()
            .or_else(|| event["data"]["form"]["sessionID"].as_str())
        else {
            return;
        };
        if !self.data["nodes"]
            .as_array()
            .is_some_and(|nodes| nodes.iter().any(|node| node["sessionID"] == id))
        {
            return;
        }
        let kind = event["type"].as_str().unwrap_or("");
        if kind == "coordination.subagent.request.blocked"
            && let (Some(event_id), Some(agent), Some(reason), Some(nodes)) = (
                event["id"].as_str(),
                event["data"]["agent"].as_str(),
                event["data"]["reason"].as_str(),
                self.data["nodes"].as_array_mut(),
            )
            && !nodes.iter().any(|node| node["sessionID"] == event_id)
        {
            let index = nodes
                .iter()
                .position(|node| node["sessionID"] == id)
                .map_or(nodes.len(), |index| index + 1);
            let detail = event["data"]["message"].as_str().map_or_else(
                || reason.to_owned(),
                |message| format!("{reason} · {message}"),
            );
            nodes.insert(index,json!({"sessionID":event_id,"parentSessionID":id,"title":agent,"role":"subagent","state":"blocked","detail":detail}));
        }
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
            && let Some(node) = self.data["nodes"]
                .as_array_mut()
                .and_then(|nodes| nodes.iter_mut().find(|node| node["sessionID"] == id))
        {
            node["state"] = json!(state);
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
        }
    }

    pub(crate) fn render(&self, size: (usize, usize)) -> Frame {
        let nodes = self.data["nodes"].as_array().cloned().unwrap_or_default();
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
        let blocked = nodes
            .iter()
            .filter(|node| node["state"] == "blocked")
            .count();
        let mut lines = vec![
            Line::new("Swarm board", Ink::Primary),
            Line::new(
                format!("ROSTER  {active} active · {waiting} waiting · {blocked} blocked"),
                Ink::Subdued,
            ),
        ];
        if let Some(error) = &self.error {
            lines.push(Line::new(error, Ink::Warning));
        } else if self.data.is_null() {
            lines.push(Line::new("Loading…", Ink::Subdued));
        } else {
            let rows = rows(&self.data);
            let limit = (size.1.saturating_sub(7) / 3).max(1);
            let start = self
                .selected
                .saturating_sub(limit / 2)
                .min(rows.len().saturating_sub(limit));
            for (index, row) in rows.into_iter().enumerate().skip(start).take(limit) {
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
        }
        lines.push(Line::new("FEED", Ink::Subdued));
        if self.feed.is_empty() {
            lines.push(Line::new("  No execution events yet", Ink::Subdued));
        }
        let limit = (size.1.saturating_sub(7) / 3).max(1);
        let start = self
            .feed_selected
            .saturating_sub(limit / 2)
            .min(self.feed.len().saturating_sub(limit));
        for (index, event) in self.feed.iter().enumerate().skip(start).take(limit) {
            lines.push(Line::new(
                format!(
                    "{} {}  {}",
                    if self.part == 1 && index == self.feed_selected {
                        "›"
                    } else {
                        " "
                    },
                    event["type"].as_str().unwrap_or(""),
                    event["data"]["sessionID"].as_str().unwrap_or("")
                ),
                Ink::Normal,
            ));
        }
        lines.push(Line::new("DETAILS", Ink::Subdued));
        if let Some(event) = self.feed.get(self.feed_selected) {
            for (label, value) in [
                ("Event", &event["id"]),
                ("Type", &event["type"]),
                ("Session", &event["data"]["sessionID"]),
                ("Time", &event["created"]),
            ]
            .into_iter()
            .skip(self.details_offset)
            {
                lines.push(Line::new(
                    format!(
                        "  {label}: {}",
                        value
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| value.to_string())
                    ),
                    Ink::Subdued,
                ));
            }
        } else {
            lines.push(Line::new("  Select an event", Ink::Subdued));
        }
        lines.push(Line::new(
            "tab part · ↑↓ move · f follow · enter open session · esc close",
            Ink::Subdued,
        ));
        lines.truncate(size.1);
        for line in &mut lines {
            line.text = terminal::trim_cells(&line.text, size.0);
        }
        Frame {
            width: size.0,
            lines,
            cursor: None,
        }
    }
}

pub(crate) async fn load(client: &Client, session: &str) -> Result<(Value, Subscription), String> {
    let groups = wire::read(client, "coordination.list", Scope::Machine, json!({}))
        .await
        .map_err(|e| e.to_string())?;
    for group in groups["data"].as_array().into_iter().flatten() {
        let Some(id) = group["id"].as_str() else {
            continue;
        };
        let board = wire::read(
            client,
            "coordination.board",
            Scope::Machine,
            json!({"params":{"groupID":id}}),
        )
        .await
        .map_err(|e| e.to_string())?;
        if board["data"]["nodes"]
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
            return Ok((board["data"].clone(), events));
        }
    }
    Err("No swarm board for this Session".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
        let frame = state.render((100, 24));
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
                .render((100, 18))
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
                .render((100, 18))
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
        let frame = board.render((100, 20));
        assert!(frame.lines.iter().any(|line| line.text.contains("worker")
            && line.text.contains("blocked")
            && line.text.contains("limit")));
        board.key(&Key::Down);
        assert_eq!(board.key(&Key::Enter), None);
    }
}
