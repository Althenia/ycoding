use std::cmp::Reverse;
use std::collections::BTreeMap;

use serde_json::Value;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DotThreadSummary {
    pub thread_id: String,
    pub kind: String,
    pub name: Option<String>,
    pub preview: Option<String>,
    pub status: Option<String>,
    pub updated_at: Option<u64>,
}

impl DotThreadSummary {
    pub fn title(&self) -> &str {
        if let Some(name) = self
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return name;
        }
        if let Some(preview) = self
            .preview
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return preview;
        }
        if self.kind == "root" {
            return "Root Dot thread";
        }
        &self.thread_id
    }

    pub fn matches_search(&self, query: &str) -> bool {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return true;
        }
        let matches = |value: &str| value.to_lowercase().contains(&needle);
        matches(self.title())
            || matches(&self.thread_id)
            || matches(&self.kind)
            || self.name.as_deref().is_some_and(matches)
            || self.preview.as_deref().is_some_and(matches)
            || self.status.as_deref().is_some_and(matches)
    }

    pub fn status_label(&self) -> Option<&'static str> {
        match self.status.as_deref() {
            Some("active") => Some("Active"),
            Some("waiting-approval") => Some("Waiting on approval"),
            Some("waiting-input") => Some("Waiting on input"),
            Some("idle") => Some("Idle"),
            Some("not-loaded") => Some("Not loaded"),
            Some("error") => Some("Error"),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DotTurn {
    pub turn_id: String,
    pub status: Option<String>,
    pub items: Vec<DotTurnItem>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DotTurnItem {
    UserMessage {
        item_id: String,
        text: String,
        truncated: bool,
    },
    AgentMessage {
        item_id: String,
        text: String,
        truncated: bool,
    },
    CommandExecution {
        item_id: String,
        command: String,
        exit_code: Option<i64>,
    },
    FileChange {
        item_id: String,
        paths: Vec<String>,
    },
    Other {
        item_id: String,
        item_type: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DotQuestionOption {
    pub label: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DotRequestQuestion {
    pub question_id: String,
    pub question: String,
    pub header: Option<String>,
    pub options: Vec<DotQuestionOption>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DotPendingRequest {
    pub request_id: String,
    pub thread_id: String,
    pub turn_id: Option<String>,
    pub kind: String,
    pub reason: Option<String>,
    pub command: Option<String>,
    pub cwd: Option<String>,
    pub questions: Vec<DotRequestQuestion>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DotSendOutcome {
    Pending,
    Confirmed {
        admission: String,
        turn_id: Option<String>,
    },
    Unknown,
    Failed(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DotSendResult {
    pub admission: String,
    pub turn_id: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DotThreadReadResult {
    pub thread: DotThreadSummary,
    pub turns: Vec<DotTurn>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DotRespondOutcome {
    Sent,
    Unknown,
    Stale,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DotThreadView {
    pub revision: u64,
    pub thread_id: String,
    pub thread: Option<DotThreadSummary>,
    pub turns: Vec<DotTurn>,
    pub requests: Vec<DotPendingRequest>,
    pub loading: bool,
    pub sending: bool,
    pub interrupting: bool,
    pub responding_request_id: Option<String>,
    pub send_attempt: u64,
    pub send_outcome: Option<DotSendOutcome>,
    pub error: Option<String>,
    pub notice: Option<String>,
}

impl DotThreadView {
    pub fn title(&self) -> &str {
        self.thread
            .as_ref()
            .map_or(self.thread_id.as_str(), DotThreadSummary::title)
    }

    pub fn active_turn_id(&self) -> Option<&str> {
        self.turns
            .iter()
            .rev()
            .find(|turn| turn.status.as_deref() == Some("inProgress"))
            .map(|turn| turn.turn_id.as_str())
    }
}

pub fn valid_thread_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.chars().any(|ch| ch.is_control() || ch.is_whitespace())
}

pub fn valid_decision(decision: &str) -> bool {
    matches!(
        decision,
        "accept" | "acceptForSession" | "decline" | "cancel"
    )
}

pub fn valid_answers(answers: &BTreeMap<String, Vec<String>>) -> bool {
    !answers.is_empty()
        && answers.iter().all(|(key, values)| {
            !key.is_empty()
                && key.len() <= 256
                && !values.is_empty()
                && values.len() <= 16
                && values.iter().all(|value| value.len() <= 4000)
        })
}

pub fn sort_threads(threads: &mut [DotThreadSummary]) {
    threads.sort_by(|left, right| sort_key(left).cmp(&sort_key(right)));
}

fn sort_key(thread: &DotThreadSummary) -> (u8, Reverse<Option<u64>>, bool, bool, &str) {
    let has_name = thread
        .name
        .as_deref()
        .is_some_and(|name| !name.trim().is_empty());
    let is_root = thread.kind == "root";
    let tier = match thread.status.as_deref() {
        Some("waiting-approval" | "waiting-input") => 0,
        Some("active") => 1,
        _ if has_name || is_root => 2,
        _ => 3,
    };
    (
        tier,
        Reverse(thread.updated_at),
        !has_name,
        !is_root,
        thread.thread_id.as_str(),
    )
}

fn non_empty_str<'a>(value: &'a Value, key: &str) -> Result<&'a str, &'static str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or("Invalid Dot thread payload.")
}

fn optional_str(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn optional_u64(value: &Value, key: &str) -> Option<u64> {
    let field = value.get(key)?;
    if let Some(number) = field.as_u64() {
        return Some(number);
    }
    field
        .as_f64()
        .filter(|number| number.is_finite() && *number >= 0.0)
        .map(|number| number.floor() as u64)
}

fn parse_summary(value: &Value) -> Result<DotThreadSummary, &'static str> {
    let thread_id = non_empty_str(value, "threadID")?.to_owned();
    let kind = non_empty_str(value, "kind")?.to_owned();
    Ok(DotThreadSummary {
        thread_id,
        kind,
        name: optional_str(value, "name"),
        preview: optional_str(value, "preview"),
        status: optional_str(value, "status"),
        updated_at: optional_u64(value, "updatedAt"),
    })
}

pub fn parse_threads(response: &Value) -> Result<Vec<DotThreadSummary>, &'static str> {
    let data = response
        .get("data")
        .ok_or("Dot threads response did not contain data.")?;
    let items = data
        .get("threads")
        .and_then(Value::as_array)
        .ok_or("Dot threads response did not contain a threads list.")?;
    let mut threads = Vec::with_capacity(items.len());
    for item in items {
        let summary = parse_summary(item)?;
        if !threads
            .iter()
            .any(|existing: &DotThreadSummary| existing.thread_id == summary.thread_id)
        {
            threads.push(summary);
        }
    }
    sort_threads(&mut threads);
    Ok(threads)
}

fn parse_turn_item(value: &Value) -> Result<DotTurnItem, &'static str> {
    let item_id = non_empty_str(value, "itemID")?.to_owned();
    let kind = non_empty_str(value, "type")?;
    match kind {
        "userMessage" => Ok(DotTurnItem::UserMessage {
            item_id,
            text: value
                .get("text")
                .and_then(Value::as_str)
                .ok_or("Invalid userMessage item.")?
                .to_owned(),
            truncated: value
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }),
        "agentMessage" => Ok(DotTurnItem::AgentMessage {
            item_id,
            text: value
                .get("text")
                .and_then(Value::as_str)
                .ok_or("Invalid agentMessage item.")?
                .to_owned(),
            truncated: value
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }),
        "commandExecution" => {
            let exit_code = match value.get("exitCode") {
                None | Some(Value::Null) => None,
                Some(number) => number.as_i64().or_else(|| {
                    number
                        .as_f64()
                        .filter(|v| v.is_finite() && v.fract() == 0.0)
                        .map(|v| v as i64)
                }),
            };
            Ok(DotTurnItem::CommandExecution {
                item_id,
                command: value
                    .get("command")
                    .and_then(Value::as_str)
                    .ok_or("Invalid commandExecution item.")?
                    .to_owned(),
                exit_code,
            })
        }
        "fileChange" => {
            let paths = value
                .get("paths")
                .and_then(Value::as_array)
                .ok_or("Invalid fileChange item.")?
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            Ok(DotTurnItem::FileChange { item_id, paths })
        }
        "other" => Ok(DotTurnItem::Other {
            item_id,
            item_type: optional_str(value, "itemType").unwrap_or_else(|| "other".into()),
        }),
        other => Ok(DotTurnItem::Other {
            item_id,
            item_type: other.to_owned(),
        }),
    }
}

pub fn parse_thread_read(response: &Value) -> Result<DotThreadReadResult, &'static str> {
    let data = response
        .get("data")
        .ok_or("Dot thread read response did not contain data.")?;
    let thread = parse_summary(
        data.get("thread")
            .ok_or("Dot thread read response did not contain thread metadata.")?,
    )?;
    let raw_turns = data
        .get("turns")
        .and_then(Value::as_array)
        .ok_or("Dot thread read response did not contain turns.")?;
    let mut turns = Vec::with_capacity(raw_turns.len());
    for raw_turn in raw_turns {
        let turn_id = non_empty_str(raw_turn, "turnID")?.to_owned();
        let status = optional_str(raw_turn, "status");
        let raw_items = raw_turn
            .get("items")
            .and_then(Value::as_array)
            .ok_or("Invalid Dot turn items.")?;
        let items = raw_items
            .iter()
            .map(parse_turn_item)
            .collect::<Result<Vec<_>, _>>()?;
        turns.push(DotTurn {
            turn_id,
            status,
            items,
        });
    }
    Ok(DotThreadReadResult {
        thread,
        turns,
        next_cursor: optional_str(data, "nextCursor"),
    })
}

pub fn parse_requests(response: &Value) -> Result<Vec<DotPendingRequest>, &'static str> {
    let data = response
        .get("data")
        .ok_or("Dot pending requests response did not contain data.")?;
    let raw_requests = data
        .get("requests")
        .and_then(Value::as_array)
        .ok_or("Dot pending requests response did not contain requests.")?;
    let mut requests = Vec::with_capacity(raw_requests.len());
    for raw in raw_requests {
        let questions = raw
            .get("questions")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|question| {
                        let question_id = non_empty_str(question, "questionID").ok()?.to_owned();
                        let text = non_empty_str(question, "question").ok()?.to_owned();
                        let header = optional_str(question, "header");
                        let options = question
                            .get("options")
                            .and_then(Value::as_array)
                            .map(|items| {
                                items
                                    .iter()
                                    .filter_map(|option| {
                                        Some(DotQuestionOption {
                                            label: non_empty_str(option, "label").ok()?.to_owned(),
                                            description: optional_str(option, "description"),
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        Some(DotRequestQuestion {
                            question_id,
                            question: text,
                            header,
                            options,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        requests.push(DotPendingRequest {
            request_id: non_empty_str(raw, "requestID")?.to_owned(),
            thread_id: non_empty_str(raw, "threadID")?.to_owned(),
            turn_id: optional_str(raw, "turnID"),
            kind: non_empty_str(raw, "kind")?.to_owned(),
            reason: optional_str(raw, "reason"),
            command: optional_str(raw, "command"),
            cwd: optional_str(raw, "cwd"),
            questions,
        });
    }
    Ok(requests)
}

pub fn parse_send(response: &Value) -> Result<DotSendResult, &'static str> {
    let data = response
        .get("data")
        .ok_or("Dot thread send response did not contain data.")?;
    let admission = non_empty_str(data, "admission")?;
    if !matches!(
        admission,
        "started" | "steered" | "queued" | "duplicate" | "unknown"
    ) {
        return Err("Dot thread send returned an unexpected admission status.");
    }
    Ok(DotSendResult {
        admission: admission.to_owned(),
        turn_id: optional_str(data, "turnID"),
    })
}

pub fn parse_interrupt(response: &Value) -> Result<String, &'static str> {
    let data = response
        .get("data")
        .ok_or("Dot thread interrupt response did not contain data.")?;
    let outcome = non_empty_str(data, "outcome")?;
    if !matches!(outcome, "interrupted" | "unknown") {
        return Err("Dot thread interrupt returned an unexpected outcome.");
    }
    Ok(outcome.to_owned())
}

pub fn parse_respond(response: &Value) -> Result<DotRespondOutcome, &'static str> {
    let data = response
        .get("data")
        .ok_or("Dot thread respond response did not contain data.")?;
    match non_empty_str(data, "outcome")? {
        "sent" => Ok(DotRespondOutcome::Sent),
        "unknown" => Ok(DotRespondOutcome::Unknown),
        _ => Err("Dot thread respond returned an unexpected outcome."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_threads_orders_active_and_named_newest_threads_prominently() {
        let payload = json!({
            "data": {
                "dotID": "dot_1",
                "rootThreadID": "thr_root",
                "threads": [
                    {
                        "threadID": "thr_unnamed",
                        "kind": "task",
                        "status": "idle",
                        "updatedAt": 1796400100
                    },
                    {
                        "threadID": "thr_root",
                        "kind": "root",
                        "status": "idle",
                        "updatedAt": 1796400200
                    },
                    {
                        "threadID": "thr_renewal",
                        "kind": "task",
                        "name": "Renewal Notice report summary design",
                        "status": "idle",
                        "updatedAt": 1796400400
                    },
                    {
                        "threadID": "thr_smoke",
                        "kind": "task",
                        "name": "Fresh V native smoke test",
                        "preview": "Run native smoke verification",
                        "status": "active",
                        "updatedAt": 1796400500
                    }
                ],
                "tasks": []
            }
        });
        let threads = parse_threads(&payload).expect("parse threads");
        assert_eq!(
            threads
                .iter()
                .map(|thread| thread.thread_id.as_str())
                .collect::<Vec<_>>(),
            ["thr_smoke", "thr_renewal", "thr_root", "thr_unnamed"]
        );
        assert_eq!(threads[0].title(), "Fresh V native smoke test");
        assert_eq!(threads[1].title(), "Renewal Notice report summary design");
        assert_eq!(threads[2].title(), "Root Dot thread");
        assert!(threads[0].matches_search("smoke"));
        assert!(threads[1].matches_search("RENEWAL"));
        assert!(!threads[0].matches_search("renewal"));
        assert!(threads[2].matches_search(""));
    }

    #[test]
    fn parse_thread_read_decodes_all_turn_item_variants() {
        let payload = json!({
            "data": {
                "thread": {
                    "threadID": "thr_smoke",
                    "kind": "task",
                    "name": "Fresh V native smoke test",
                    "status": "active",
                    "updatedAt": 1796400500
                },
                "turns": [
                    {
                        "turnID": "turn_1",
                        "status": "completed",
                        "items": [
                            {"itemID": "i1", "type": "userMessage", "text": "Hello Dot"},
                            {"itemID": "i2", "type": "commandExecution", "command": "cargo test", "exitCode": 0},
                            {"itemID": "i3", "type": "fileChange", "paths": ["apps/desktop/src/ui.rs"]},
                            {"itemID": "i4", "type": "agentMessage", "text": "All passed", "truncated": true},
                            {"itemID": "i5", "type": "other", "itemType": "reasoning"}
                        ]
                    },
                    {
                        "turnID": "turn_2",
                        "status": "inProgress",
                        "items": [
                            {"itemID": "i6", "type": "userMessage", "text": "Continue"}
                        ]
                    }
                ]
            }
        });
        let read = parse_thread_read(&payload).expect("parse thread read");
        assert_eq!(read.thread.thread_id, "thr_smoke");
        assert_eq!(read.turns.len(), 2);
        assert_eq!(read.turns[0].items.len(), 5);
        assert_eq!(
            read.turns[0].items[1],
            DotTurnItem::CommandExecution {
                item_id: "i2".into(),
                command: "cargo test".into(),
                exit_code: Some(0),
            }
        );
        assert_eq!(
            read.turns[0].items[2],
            DotTurnItem::FileChange {
                item_id: "i3".into(),
                paths: vec!["apps/desktop/src/ui.rs".into()],
            }
        );
        assert_eq!(
            read.turns[0].items[4],
            DotTurnItem::Other {
                item_id: "i5".into(),
                item_type: "reasoning".into(),
            }
        );
        let view = DotThreadView {
            turns: read.turns,
            ..DotThreadView::default()
        };
        assert_eq!(view.active_turn_id(), Some("turn_2"));
    }

    #[test]
    fn parse_requests_and_responses_decode_approvals_and_user_input() {
        let payload = json!({
            "data": {
                "threadID": "thr_smoke",
                "requests": [
                    {
                        "requestID": "req_cmd",
                        "threadID": "thr_smoke",
                        "turnID": "turn_2",
                        "kind": "command-approval",
                        "reason": "Run tests",
                        "command": "cargo test -p ycoding-desktop",
                        "cwd": "/repo"
                    },
                    {
                        "requestID": "req_input",
                        "threadID": "thr_smoke",
                        "kind": "user-input",
                        "questions": [
                            {
                                "questionID": "q1",
                                "header": "Target",
                                "question": "Which target?",
                                "options": [
                                    {"label": "desktop", "description": "Desktop crate"}
                                ]
                            }
                        ]
                    }
                ]
            }
        });
        let requests = parse_requests(&payload).expect("parse requests");
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].kind, "command-approval");
        assert_eq!(
            requests[0].command.as_deref(),
            Some("cargo test -p ycoding-desktop")
        );
        assert_eq!(requests[1].questions.len(), 1);
        assert_eq!(requests[1].questions[0].options[0].label, "desktop");

        let sent = parse_send(&json!({"data":{"admission":"started","turnID":"turn_3"}}))
            .expect("parse send");
        assert_eq!(sent.admission, "started");
        assert_eq!(sent.turn_id.as_deref(), Some("turn_3"));
        let unknown = parse_send(&json!({"data":{"admission":"unknown"}})).expect("parse unknown");
        assert_eq!(unknown.admission, "unknown");
        assert_eq!(unknown.turn_id, None);

        assert_eq!(
            parse_interrupt(&json!({"data":{"outcome":"interrupted"}})).expect("parse interrupt"),
            "interrupted"
        );
        assert_eq!(
            parse_respond(&json!({"data":{"outcome":"sent"}})).expect("parse respond"),
            DotRespondOutcome::Sent
        );
        assert_eq!(
            parse_respond(&json!({"data":{"outcome":"unknown"}})).expect("parse respond unknown"),
            DotRespondOutcome::Unknown
        );
    }
}
