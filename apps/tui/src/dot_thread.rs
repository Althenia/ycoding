use crate::{
    chrome::{
        self, BACKGROUND, BAND, CHROME, DESTRUCTIVE_TEXT, ERROR, INFO, LABEL, SUBDUED, SUCCESS,
        TEXT, WARNING,
    },
    dialog::{FOCUSED, FOCUSED_TEXT, PANEL, style},
    session::App,
    switcher::DotThreadSummary,
    terminal::{self, Editor, Frame, Ink, Key, Line},
    wire::{self, field},
};
use crossterm::style::{Color, ContentStyle};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tokio::time::timeout;
use ycoding_client::{Client, Error, Location, Scope};

const APPROVAL_ACTIONS: [(&str, &str, bool); 4] = [
    ("accept", "Accept", false),
    ("acceptForSession", "Accept for session", false),
    ("decline", "Decline", true),
    ("cancel", "Cancel", true),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TurnItem {
    UserMessage {
        item_id: String,
        text: String,
    },
    AgentMessage {
        item_id: String,
        text: String,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Turn {
    pub turn_id: String,
    pub status: String,
    pub items: Vec<TurnItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QuestionOption {
    pub label: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Question {
    pub question_id: String,
    pub header: Option<String>,
    pub question: String,
    pub options: Vec<QuestionOption>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RequestKind {
    CommandApproval {
        reason: Option<String>,
        command: Option<String>,
        cwd: Option<String>,
    },
    FileChangeApproval {
        reason: Option<String>,
    },
    UserInput {
        questions: Vec<Question>,
    },
    Other(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingRequest {
    pub request_id: String,
    pub thread_id: String,
    pub turn_id: Option<String>,
    pub kind: RequestKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReadPayload {
    pub thread: Option<DotThreadSummary>,
    pub turns: Vec<Turn>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Load {
        thread_id: String,
        serial: u64,
    },
    ReadRequests {
        thread_id: String,
        serial: u64,
    },
    Send {
        thread_id: String,
        text: String,
        client_message_id: String,
        serial: u64,
    },
    Interrupt {
        thread_id: String,
        turn_id: String,
        serial: u64,
    },
    RespondApproval {
        thread_id: String,
        request_id: String,
        decision: &'static str,
        serial: u64,
    },
    RespondAnswers {
        thread_id: String,
        request_id: String,
        answers: BTreeMap<String, Vec<String>>,
        serial: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SendOutcome {
    Admitted {
        admission: String,
        turn_id: Option<String>,
    },
    Unknown(String),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RespondOutcome {
    Sent(String),
    Stale(String),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Loaded {
        thread_id: String,
        serial: u64,
        read: Result<ReadPayload, String>,
        requests: Result<Vec<PendingRequest>, String>,
    },
    Requests {
        thread_id: String,
        serial: u64,
        result: Result<Vec<PendingRequest>, String>,
    },
    Sent {
        thread_id: String,
        serial: u64,
        client_message_id: String,
        result: SendOutcome,
    },
    Interrupted {
        thread_id: String,
        serial: u64,
        result: Result<String, String>,
    },
    Responded {
        thread_id: String,
        serial: u64,
        request_id: String,
        result: RespondOutcome,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    None,
    Op(Op),
    Exit,
}

pub(crate) struct State {
    summary: DotThreadSummary,
    turns: Vec<Turn>,
    requests: Vec<PendingRequest>,
    loading: bool,
    sending: Option<String>,
    interrupting: bool,
    responding: Option<String>,
    scroll: usize,
    composer: Editor,
    request_action: usize,
    question_index: usize,
    option_index: usize,
    question_answers: BTreeMap<String, String>,
    answer_editor: Editor,
    feedback: Option<(String, bool)>,
    unknown_send: bool,
    read_error: Option<String>,
    serial: u64,
}

impl State {
    pub(crate) fn new(summary: DotThreadSummary, serial: u64) -> Self {
        Self {
            summary,
            turns: Vec::new(),
            requests: Vec::new(),
            loading: true,
            sending: None,
            interrupting: false,
            responding: None,
            scroll: 0,
            composer: Editor::tracked(),
            request_action: 0,
            question_index: 0,
            option_index: 0,
            question_answers: BTreeMap::new(),
            answer_editor: Editor::tracked(),
            feedback: None,
            unknown_send: false,
            read_error: None,
            serial,
        }
    }

    pub(crate) fn thread_id(&self) -> &str {
        &self.summary.thread_id
    }

    pub(crate) fn scroll_by(&mut self, up: bool, step: usize) {
        if up {
            self.scroll = self.scroll.saturating_add(step);
        } else {
            self.scroll = self.scroll.saturating_sub(step);
        }
    }

    pub(crate) fn active_turn_id(&self) -> Option<&str> {
        self.turns
            .iter()
            .rev()
            .find(|turn| turn.status == "inProgress")
            .map(|turn| turn.turn_id.as_str())
    }

    fn reset_request_inputs(&mut self) {
        self.request_action = 0;
        self.question_index = 0;
        self.option_index = 0;
        self.question_answers.clear();
        self.answer_editor.clear();
    }

    fn sync_requests(&mut self, requests: Vec<PendingRequest>) {
        let previous = self.requests.first().map(|req| req.request_id.clone());
        let next = requests.first().map(|req| req.request_id.clone());
        self.requests = requests;
        if previous != next {
            self.reset_request_inputs();
        }
    }
}

pub(crate) fn open(app: &mut App, summary: DotThreadSummary) -> Op {
    let serial = app
        .dot_thread
        .as_ref()
        .map_or(1, |state| state.serial.wrapping_add(1));
    let thread_id = summary.thread_id.clone();
    app.dot_thread = Some(State::new(summary, serial));
    Op::Load { thread_id, serial }
}

fn new_client_message_id() -> String {
    let hex = crate::launch::random_hex()
        .unwrap_or_else(|_| format!("{:032x}", crate::session::epoch_millis()));
    let variant = b"89ab"[(hex.as_bytes()[16] as char)
        .to_digit(16)
        .unwrap_or_default() as usize
        & 3] as char;
    format!(
        "{}-{}-4{}-{variant}{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32]
    )
}

pub(crate) fn parse_read(value: &Value) -> ReadPayload {
    let data = &value["data"];
    let thread = field(&data["thread"], "threadID").map(|thread_id| DotThreadSummary {
        thread_id: thread_id.to_owned(),
        kind: field(&data["thread"], "kind").unwrap_or("task").to_owned(),
        name: field(&data["thread"], "name")
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned),
        preview: field(&data["thread"], "preview")
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned),
        status: field(&data["thread"], "status").map(str::to_owned),
        updated_at: data["thread"]["updatedAt"].as_u64(),
    });
    let turns = data["turns"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|turn| {
                    let turn_id = field(turn, "turnID").unwrap_or_default().to_owned();
                    let status = field(turn, "status").unwrap_or("completed").to_owned();
                    let items = turn["items"]
                        .as_array()
                        .map(|entries| entries.iter().map(parse_turn_item).collect())
                        .unwrap_or_default();
                    Turn {
                        turn_id,
                        status,
                        items,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    ReadPayload { thread, turns }
}

fn parse_turn_item(item: &Value) -> TurnItem {
    let item_id = field(item, "itemID").unwrap_or_default().to_owned();
    match field(item, "type") {
        Some("userMessage") => TurnItem::UserMessage {
            item_id,
            text: item["text"].as_str().unwrap_or_default().to_owned(),
        },
        Some("agentMessage") => TurnItem::AgentMessage {
            item_id,
            text: item["text"].as_str().unwrap_or_default().to_owned(),
        },
        Some("commandExecution") => TurnItem::CommandExecution {
            item_id,
            command: item["command"].as_str().unwrap_or_default().to_owned(),
            exit_code: item["exitCode"].as_i64(),
        },
        Some("fileChange") => TurnItem::FileChange {
            item_id,
            paths: item["paths"]
                .as_array()
                .map(|paths| {
                    paths
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        },
        other => TurnItem::Other {
            item_id,
            item_type: field(item, "itemType")
                .or(other)
                .unwrap_or("other")
                .to_owned(),
        },
    }
}

pub(crate) fn parse_requests(value: &Value) -> Vec<PendingRequest> {
    let data = &value["data"];
    let fallback_thread = field(data, "threadID").unwrap_or_default();
    let Some(items) = data["requests"].as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|request| {
            let request_id = field(request, "requestID")?.to_owned();
            let thread_id = field(request, "threadID")
                .unwrap_or(fallback_thread)
                .to_owned();
            let turn_id = field(request, "turnID").map(str::to_owned);
            let kind = match field(request, "kind").unwrap_or("other") {
                "commandApproval" => RequestKind::CommandApproval {
                    reason: field(request, "reason").map(str::to_owned),
                    command: field(request, "command").map(str::to_owned),
                    cwd: field(request, "cwd").map(str::to_owned),
                },
                "fileChangeApproval" => RequestKind::FileChangeApproval {
                    reason: field(request, "reason").map(str::to_owned),
                },
                "userInput" => {
                    let questions = request["questions"]
                        .as_array()
                        .map(|list| {
                            list.iter()
                                .filter_map(|entry| {
                                    let question_id = field(entry, "questionID")?.to_owned();
                                    let header = field(entry, "header").map(str::to_owned);
                                    let question =
                                        entry["question"].as_str().unwrap_or_default().to_owned();
                                    let options = entry["options"]
                                        .as_array()
                                        .map(|opts| {
                                            opts.iter()
                                                .filter_map(|opt| {
                                                    let label = field(opt, "label")?.to_owned();
                                                    let description = field(opt, "description")
                                                        .map(str::to_owned);
                                                    Some(QuestionOption { label, description })
                                                })
                                                .collect()
                                        })
                                        .unwrap_or_default();
                                    Some(Question {
                                        question_id,
                                        header,
                                        question,
                                        options,
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    RequestKind::UserInput { questions }
                }
                other => RequestKind::Other(other.to_owned()),
            };
            Some(PendingRequest {
                request_id,
                thread_id,
                turn_id,
                kind,
            })
        })
        .collect()
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Next {
    let Some(state) = app.dot_thread.as_mut() else {
        return Next::None;
    };
    let thread_id = state.summary.thread_id.clone();
    let serial = state.serial;
    match key {
        Key::Ctrl('r') => {
            state.loading = true;
            state.unknown_send = false;
            state.feedback = Some(("Refreshing Dot thread…".into(), false));
            return Next::Op(Op::Load { thread_id, serial });
        }
        Key::PageUp => {
            state.scroll_by(true, size.1.saturating_sub(10).max(3));
            return Next::None;
        }
        Key::PageDown => {
            state.scroll_by(false, size.1.saturating_sub(10).max(3));
            return Next::None;
        }
        Key::Ctrl('g') => {
            if state.interrupting {
                return Next::None;
            }
            if let Some(turn_id) = state.active_turn_id().map(str::to_owned) {
                state.interrupting = true;
                state.feedback = Some(("Interrupting active turn…".into(), false));
                return Next::Op(Op::Interrupt {
                    thread_id,
                    turn_id,
                    serial,
                });
            }
            state.feedback = Some(("No active turn to interrupt".into(), false));
            return Next::None;
        }
        Key::Escape => {
            if let Some(turn_id) = state.active_turn_id().map(str::to_owned) {
                if !state.interrupting {
                    state.interrupting = true;
                    state.feedback = Some(("Interrupting active turn…".into(), false));
                    return Next::Op(Op::Interrupt {
                        thread_id,
                        turn_id,
                        serial,
                    });
                }
                return Next::None;
            }
            return Next::Exit;
        }
        _ => {}
    }

    if let Some(request) = state.requests.first().cloned() {
        return handle_request_key(state, &request, key);
    }

    match key {
        Key::Enter => {
            if state.sending.is_some() {
                return Next::None;
            }
            let text = state.composer.text();
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Next::None;
            }
            let client_message_id = new_client_message_id();
            state.sending = Some(client_message_id.clone());
            state.unknown_send = false;
            state.feedback = Some(("Sending message…".into(), false));
            Next::Op(Op::Send {
                thread_id,
                text: trimmed.to_owned(),
                client_message_id,
                serial,
            })
        }
        Key::Ctrl('j') | Key::Newline => {
            state.composer.insert("\n");
            Next::None
        }
        Key::Paste(text) => {
            state.composer.paste(text, false);
            Next::None
        }
        other => {
            state.composer.edit(other);
            Next::None
        }
    }
}

fn handle_request_key(state: &mut State, request: &PendingRequest, key: Key) -> Next {
    if state.responding.is_some() {
        return Next::None;
    }
    let thread_id = state.summary.thread_id.clone();
    let serial = state.serial;
    match &request.kind {
        RequestKind::CommandApproval { .. } | RequestKind::FileChangeApproval { .. } => match key {
            Key::Tab | Key::Right | Key::Down => {
                state.request_action = (state.request_action + 1) % APPROVAL_ACTIONS.len();
                Next::None
            }
            Key::BackTab | Key::Left | Key::Up => {
                state.request_action =
                    (state.request_action + APPROVAL_ACTIONS.len() - 1) % APPROVAL_ACTIONS.len();
                Next::None
            }
            Key::Enter => {
                let (decision, label, _) = APPROVAL_ACTIONS[state.request_action];
                state.responding = Some(request.request_id.clone());
                state.feedback = Some((format!("Submitting {label}…"), false));
                Next::Op(Op::RespondApproval {
                    thread_id,
                    request_id: request.request_id.clone(),
                    decision,
                    serial,
                })
            }
            _ => Next::None,
        },
        RequestKind::UserInput { questions } => {
            if questions.is_empty() {
                return Next::None;
            }
            let current_idx = state.question_index.min(questions.len() - 1);
            state.question_index = current_idx;
            let question = &questions[current_idx];
            let custom_row = question.options.len();
            if state.option_index > custom_row {
                state.option_index = custom_row;
            }
            match key {
                Key::Ctrl('n') => {
                    save_custom_answer(state, question);
                    state.question_index = (current_idx + 1) % questions.len();
                    load_question_editor(state, &questions[state.question_index]);
                    Next::None
                }
                Key::Ctrl('p') => {
                    save_custom_answer(state, question);
                    state.question_index = (current_idx + questions.len() - 1) % questions.len();
                    load_question_editor(state, &questions[state.question_index]);
                    Next::None
                }
                Key::Up => {
                    if state.option_index > 0 {
                        state.option_index -= 1;
                    }
                    Next::None
                }
                Key::Down => {
                    if state.option_index < custom_row {
                        state.option_index += 1;
                    }
                    Next::None
                }
                Key::Char(' ') if state.option_index < custom_row => {
                    let chosen = question.options[state.option_index].label.clone();
                    state
                        .question_answers
                        .insert(question.question_id.clone(), chosen);
                    state.answer_editor.clear();
                    state.feedback = None;
                    Next::None
                }
                Key::Enter => {
                    save_custom_answer(state, question);
                    let mut answers = BTreeMap::new();
                    for item in questions {
                        let Some(answer) = state
                            .question_answers
                            .get(&item.question_id)
                            .map(|value| value.trim().to_owned())
                            .filter(|value| !value.is_empty())
                        else {
                            state.feedback = Some((
                                "Select an option or type an answer for every question".into(),
                                true,
                            ));
                            return Next::None;
                        };
                        answers.insert(item.question_id.clone(), vec![answer]);
                    }
                    state.responding = Some(request.request_id.clone());
                    state.feedback = Some(("Submitting answer…".into(), false));
                    Next::Op(Op::RespondAnswers {
                        thread_id,
                        request_id: request.request_id.clone(),
                        answers,
                        serial,
                    })
                }
                Key::Paste(text) => {
                    state.option_index = custom_row;
                    state.answer_editor.paste(text, false);
                    save_custom_answer(state, question);
                    Next::None
                }
                other => {
                    if matches!(other, Key::Char(_) | Key::Backspace | Key::Delete) {
                        state.option_index = custom_row;
                    }
                    if state.option_index == custom_row {
                        state.answer_editor.edit(other);
                        save_custom_answer(state, question);
                    }
                    Next::None
                }
            }
        }
        RequestKind::Other(_) => Next::None,
    }
}

fn save_custom_answer(state: &mut State, question: &Question) {
    let typed = state.answer_editor.text();
    let trimmed = typed.trim();
    if !trimmed.is_empty() {
        state
            .question_answers
            .insert(question.question_id.clone(), trimmed.to_owned());
    }
}

fn load_question_editor(state: &mut State, question: &Question) {
    state.answer_editor.clear();
    if let Some(saved) = state.question_answers.get(&question.question_id) {
        if let Some(index) = question.options.iter().position(|opt| &opt.label == saved) {
            state.option_index = index;
            return;
        }
        state.option_index = question.options.len();
        state.answer_editor.replace(saved);
        return;
    }
    state.option_index = 0;
}

pub(crate) async fn perform(client: &Client, location: &Location, op: Op) -> Outcome {
    match op {
        Op::Load { thread_id, serial } => {
            let (read, requests) = tokio::join!(
                wire::read(
                    client,
                    "dots.thread.read",
                    Scope::Location(location.clone()),
                    json!({"params":{"threadID": thread_id}, "query": {}}),
                ),
                wire::read(
                    client,
                    "dots.thread.requests",
                    Scope::Location(location.clone()),
                    json!({"params":{"threadID": thread_id}}),
                ),
            );
            Outcome::Loaded {
                thread_id,
                serial,
                read: read
                    .map(|value| parse_read(&value))
                    .map_err(|error| error.to_string()),
                requests: requests
                    .map(|value| parse_requests(&value))
                    .map_err(|error| error.to_string()),
            }
        }
        Op::ReadRequests { thread_id, serial } => {
            let requests = wire::read(
                client,
                "dots.thread.requests",
                Scope::Location(location.clone()),
                json!({"params":{"threadID": thread_id}}),
            )
            .await;
            Outcome::Requests {
                thread_id,
                serial,
                result: requests
                    .map(|value| parse_requests(&value))
                    .map_err(|error| error.to_string()),
            }
        }
        Op::Send {
            thread_id,
            text,
            client_message_id,
            serial,
        } => {
            let call = client.call(
                "dots.thread.send",
                Scope::Location(location.clone()),
                wire::encode(json!({
                    "params": {"threadID": thread_id},
                    "payload": {
                        "text": text,
                        "clientMessageID": client_message_id,
                        "mode": "send",
                    },
                })),
            );
            let result = match timeout(Duration::from_secs(30), call).await {
                Err(_) => SendOutcome::Unknown("Send timed out before confirmation".into()),
                Ok(Err(Error::Unknown)) => SendOutcome::Unknown("Send outcome unknown".into()),
                Ok(Err(Error::Server { type_name, payload })) => {
                    SendOutcome::Failed(server_message(&type_name, payload))
                }
                Ok(Err(error)) => SendOutcome::Unknown(error.to_string()),
                Ok(Ok(domain)) => match wire::decode(domain) {
                    Ok(value) => {
                        let admission = field(&value["data"], "admission")
                            .unwrap_or("unknown")
                            .to_owned();
                        let turn_id = field(&value["data"], "turnID").map(str::to_owned);
                        if matches!(
                            admission.as_str(),
                            "started" | "steered" | "queued" | "duplicate"
                        ) {
                            SendOutcome::Admitted { admission, turn_id }
                        } else {
                            SendOutcome::Unknown(format!("Send outcome {admission}"))
                        }
                    }
                    Err(error) => SendOutcome::Unknown(error.to_string()),
                },
            };
            Outcome::Sent {
                thread_id,
                serial,
                client_message_id,
                result,
            }
        }
        Op::Interrupt {
            thread_id,
            turn_id,
            serial,
        } => {
            let call = client.call(
                "dots.thread.interrupt",
                Scope::Location(location.clone()),
                wire::encode(json!({
                    "params": {"threadID": thread_id},
                    "payload": {"turnID": turn_id},
                })),
            );
            let result = match timeout(Duration::from_secs(15), call).await {
                Err(_) => Err("Interrupt timed out".into()),
                Ok(Err(Error::Server { type_name, payload })) => {
                    Err(server_message(&type_name, payload))
                }
                Ok(Err(error)) => Err(error.to_string()),
                Ok(Ok(domain)) => wire::decode(domain)
                    .map(|value| {
                        field(&value["data"], "outcome")
                            .unwrap_or("requested")
                            .to_owned()
                    })
                    .map_err(|error| error.to_string()),
            };
            Outcome::Interrupted {
                thread_id,
                serial,
                result,
            }
        }
        Op::RespondApproval {
            thread_id,
            request_id,
            decision,
            serial,
        } => {
            let payload = json!({"decision": decision});
            respond_call(client, location, thread_id, request_id, payload, serial).await
        }
        Op::RespondAnswers {
            thread_id,
            request_id,
            answers,
            serial,
        } => {
            let payload = json!({"answers": answers});
            respond_call(client, location, thread_id, request_id, payload, serial).await
        }
    }
}

async fn respond_call(
    client: &Client,
    location: &Location,
    thread_id: String,
    request_id: String,
    payload: Value,
    serial: u64,
) -> Outcome {
    let call = client.call(
        "dots.thread.respond",
        Scope::Location(location.clone()),
        wire::encode(json!({
            "params": {"threadID": thread_id, "requestID": request_id},
            "payload": payload,
        })),
    );
    let result = match timeout(Duration::from_secs(15), call).await {
        Err(_) => RespondOutcome::Failed("Response timed out".into()),
        Ok(Err(Error::Server { type_name, payload })) => {
            let message = server_message(&type_name, payload);
            if type_name.contains("Conflict")
                || message.to_lowercase().contains("already answered")
                || message.to_lowercase().contains("no longer pending")
                || message.to_lowercase().contains("conflict")
            {
                RespondOutcome::Stale(message)
            } else {
                RespondOutcome::Failed(message)
            }
        }
        Ok(Err(error)) => RespondOutcome::Failed(error.to_string()),
        Ok(Ok(domain)) => match wire::decode(domain) {
            Ok(value) => RespondOutcome::Sent(
                field(&value["data"], "outcome")
                    .unwrap_or("sent")
                    .to_owned(),
            ),
            Err(error) => RespondOutcome::Failed(error.to_string()),
        },
    };
    Outcome::Responded {
        thread_id,
        serial,
        request_id,
        result,
    }
}

fn server_message(type_name: &str, payload: ycoding_client::Domain) -> String {
    wire::decode(payload)
        .ok()
        .and_then(|value| field(&value, "message").map(str::to_owned))
        .unwrap_or_else(|| type_name.to_owned())
}

pub(crate) fn apply(app: &mut App, outcome: Outcome) -> Option<Op> {
    let state = app.dot_thread.as_mut()?;
    match outcome {
        Outcome::Loaded {
            thread_id,
            serial,
            read,
            requests,
        } => {
            if state.serial != serial || state.summary.thread_id != thread_id {
                return None;
            }
            state.loading = false;
            match read {
                Ok(payload) => {
                    if let Some(thread) = payload.thread {
                        state.summary = thread;
                    }
                    state.turns = payload.turns;
                    state.read_error = None;
                }
                Err(error) => {
                    state.read_error = Some(error);
                }
            }
            if let Ok(list) = requests {
                state.sync_requests(list);
            }
            None
        }
        Outcome::Requests {
            thread_id,
            serial,
            result,
        } => {
            if state.serial != serial || state.summary.thread_id != thread_id {
                return None;
            }
            match result {
                Ok(list) => state.sync_requests(list),
                Err(error) => {
                    state.feedback = Some((format!("Could not refresh requests: {error}"), true));
                }
            }
            None
        }
        Outcome::Sent {
            thread_id,
            serial,
            client_message_id,
            result,
        } => {
            if state.serial != serial
                || state.summary.thread_id != thread_id
                || state.sending.as_deref() != Some(client_message_id.as_str())
            {
                return None;
            }
            state.sending = None;
            match result {
                SendOutcome::Admitted { admission, .. } => {
                    state.composer.clear();
                    state.unknown_send = false;
                    state.scroll = 0;
                    state.feedback = Some((format!("Message {admission}"), false));
                    Some(Op::Load { thread_id, serial })
                }
                SendOutcome::Unknown(reason) => {
                    state.unknown_send = true;
                    let prefix = if reason.to_lowercase().contains("unknown") {
                        reason
                    } else {
                        format!("Send outcome unknown ({reason})")
                    };
                    state.feedback = Some((
                        format!(
                            "{prefix} — press Ctrl+R to refresh before deciding whether to resend"
                        ),
                        true,
                    ));
                    None
                }
                SendOutcome::Failed(reason) => {
                    state.unknown_send = false;
                    state.feedback = Some((format!("Send failed: {reason}"), true));
                    None
                }
            }
        }
        Outcome::Interrupted {
            thread_id,
            serial,
            result,
        } => {
            if state.serial != serial || state.summary.thread_id != thread_id {
                return None;
            }
            state.interrupting = false;
            match result {
                Ok(outcome) => {
                    state.feedback = Some((format!("Interrupt {outcome}"), false));
                    Some(Op::Load { thread_id, serial })
                }
                Err(error) => {
                    state.feedback = Some((format!("Interrupt failed: {error}"), true));
                    None
                }
            }
        }
        Outcome::Responded {
            thread_id,
            serial,
            request_id,
            result,
        } => {
            if state.serial != serial || state.summary.thread_id != thread_id {
                return None;
            }
            state.responding = None;
            match result {
                RespondOutcome::Sent(_) => {
                    state
                        .requests
                        .retain(|request| request.request_id != request_id);
                    state.reset_request_inputs();
                    state.feedback = Some(("Response sent".into(), false));
                    Some(Op::Load { thread_id, serial })
                }
                RespondOutcome::Stale(_) => {
                    state
                        .requests
                        .retain(|request| request.request_id != request_id);
                    state.reset_request_inputs();
                    state.feedback = Some((
                        "Request is no longer pending — refreshing pending requests".into(),
                        true,
                    ));
                    Some(Op::ReadRequests { thread_id, serial })
                }
                RespondOutcome::Failed(error) => {
                    state.feedback = Some((format!("Response failed: {error}"), true));
                    None
                }
            }
        }
    }
}

pub(crate) fn frame(app: &App, size: (usize, usize)) -> Frame {
    let (width, height) = size;
    if width == 0 || height == 0 {
        return Frame {
            width,
            lines: Vec::new(),
            cursor: None,
        };
    }
    let Some(state) = app.dot_thread.as_ref() else {
        return Frame {
            width,
            lines: vec![chrome::empty(width); height],
            cursor: None,
        };
    };
    let inset = if width >= 12 { 3 } else { 1 };
    let content_width = width.saturating_sub(inset * 2).max(1);
    let now = app.presentation_time();
    let header = render_header(app, state, width, now);
    let footer = render_footer(state, width);
    let request_dock = render_request_dock(state, width, inset, content_width, height);
    let banner = render_banner(state, width, inset, content_width);

    let header_rows = header.len();
    let footer_rows = footer.len();
    let composer_rows = if height >= 14 { 4 } else { 2 };
    let fixed_bottom = request_dock.lines.len() + banner.len() + 1 + composer_rows + footer_rows;
    let transcript_rows = height.saturating_sub(header_rows + fixed_bottom);

    let all_transcript = render_transcript(state, width, inset, content_width);
    let max_scroll = all_transcript.len().saturating_sub(transcript_rows);
    let scroll = state.scroll.min(max_scroll);
    let start = max_scroll.saturating_sub(scroll);

    let mut lines = Vec::with_capacity(height);
    lines.extend(header);
    for line in all_transcript.into_iter().skip(start).take(transcript_rows) {
        lines.push(line);
    }
    while lines.len() < header_rows + transcript_rows {
        lines.push(chrome::empty(width));
    }

    let request_top = lines.len();
    lines.extend(request_dock.lines);
    lines.extend(banner);

    let rule_color = if state.active_turn_id().is_some() {
        INFO
    } else if !state.requests.is_empty() || state.unknown_send {
        WARNING
    } else {
        SUBDUED
    };
    lines.push(chrome::rule(width, rule_color));

    let composer_top = lines.len();
    let (composer_lines, composer_caret) =
        render_composer(state, width, inset, content_width, composer_rows);
    lines.extend(composer_lines);
    lines.extend(footer);
    lines.truncate(height);
    while lines.len() < height {
        lines.push(chrome::empty(width));
    }

    let cursor = if let Some((col, row)) = request_dock.cursor {
        let abs_row = request_top + row;
        (abs_row < height).then_some((col.min(width.saturating_sub(1)) as u16, abs_row as u16))
    } else if state.requests.is_empty() {
        composer_caret.and_then(|(col, row)| {
            let abs_row = composer_top + row;
            (abs_row < height).then_some((col.min(width.saturating_sub(1)) as u16, abs_row as u16))
        })
    } else {
        None
    };

    Frame {
        width,
        lines,
        cursor,
    }
}

fn render_header(app: &App, state: &State, width: usize, now: u64) -> Vec<Line> {
    let chrome_style = |fg, bold| style(fg, CHROME, bold);
    let (status_label, status_color, spinner) = if !app.online {
        ("Disconnected".to_owned(), WARNING, None)
    } else if state.read_error.is_some() {
        ("Read error · Ctrl+R".to_owned(), WARNING, None)
    } else if state.interrupting {
        ("Interrupting…".to_owned(), WARNING, None)
    } else if state.sending.is_some() {
        ("Sending…".to_owned(), INFO, None)
    } else if !state.requests.is_empty() {
        (
            format!("{} pending request", state.requests.len()),
            WARNING,
            None,
        )
    } else if state.active_turn_id().is_some() {
        let frames = &crate::projects::SPINNER;
        let glyph = if app.settings.animations() {
            frames[(now / 80 % frames.len() as u64) as usize]
        } else {
            frames[0]
        };
        ("Running".to_owned(), INFO, Some(glyph))
    } else if state.loading {
        ("Loading…".to_owned(), SUBDUED, None)
    } else {
        let label = state
            .summary
            .status
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(chrome::titlecase)
            .unwrap_or_else(|| "Ready".into());
        (label, SUCCESS, None)
    };
    let hint = "Ctrl+R refresh";
    let right_text = if width >= 72 {
        format!("{status_label}  ·  {hint}")
    } else {
        status_label
    };
    let spinner_width = spinner.map_or(0, |glyph| terminal::cell_width(glyph) + 1);
    let right_width = terminal::cell_width(&right_text) + spinner_width;
    let badge = state.summary.badge();
    let left_prefix_width = 1 + 2 + 1 + terminal::cell_width(badge) + 3;
    let title_budget = width.saturating_sub(left_prefix_width + right_width + 5);
    let title = terminal::trim_cells(
        &terminal::safe(&state.summary.display_title()),
        title_budget,
    );
    let used_left = left_prefix_width + terminal::cell_width(&title);
    let gap = width.saturating_sub(used_left + right_width + 2).max(1);
    let mut spans = vec![
        (chrome_style(TEXT, false), " ".into()),
        (chrome_style(SUCCESS, false), "▌▐".into()),
        (chrome_style(TEXT, false), " ".into()),
        (chrome_style(INFO, true), badge.into()),
        (chrome_style(LABEL, false), " · ".into()),
        (chrome_style(TEXT, true), title),
        (chrome_style(TEXT, false), " ".repeat(gap)),
    ];
    if let Some(glyph) = spinner {
        spans.push((chrome_style(status_color, false), format!("{glyph} ")));
    }
    spans.push((chrome_style(status_color, false), right_text));
    vec![
        chrome::line(Vec::new(), width, CHROME),
        chrome::line(spans, width, CHROME),
        chrome::line(Vec::new(), width, CHROME),
    ]
}

fn render_footer(state: &State, width: usize) -> Vec<Line> {
    let hints = if !state.requests.is_empty() {
        "Tab/←→ action · Enter confirm · ⌃r refresh · ⌃x l sessions · ⌃p commands"
    } else if state.active_turn_id().is_some() {
        "Esc/⌃g interrupt · ⌃r refresh · PgUp/PgDn scroll · ⌃x l sessions · ⌃p commands"
    } else {
        "Enter send · ⌃j newline · ⌃r refresh · Esc back · ⌃x l sessions · ⌃p commands"
    };
    let label = format!(
        "   Dot · {}   {}",
        state.summary.kind,
        terminal::trim_cells(hints, width.saturating_sub(18))
    );
    vec![
        chrome::line(Vec::new(), width, CHROME),
        chrome::line(vec![(style(SUBDUED, CHROME, false), label)], width, CHROME),
        chrome::line(Vec::new(), width, CHROME),
    ]
}

fn render_transcript(state: &State, width: usize, inset: usize, content_width: usize) -> Vec<Line> {
    let mut lines = Vec::new();
    if state.turns.is_empty() {
        lines.push(chrome::empty(width));
        if state.loading {
            lines.push(chrome::body("Loading Dot thread…", SUBDUED, inset, width));
        } else if let Some(error) = &state.read_error {
            for wrapped in crate::projects::wrap(error, content_width) {
                lines.push(chrome::body(&wrapped, WARNING, inset, width));
            }
            lines.push(chrome::body(
                "Press Ctrl+R to retry loading this Dot thread.",
                SUBDUED,
                inset,
                width,
            ));
        } else {
            lines.push(chrome::body(
                "No turns in this Dot thread yet.",
                SUBDUED,
                inset,
                width,
            ));
        }
        return lines;
    }

    for turn in &state.turns {
        for item in &turn.items {
            match item {
                TurnItem::UserMessage { text, .. } => {
                    lines.push(chrome::empty(width));
                    lines.push(canvas_spans(
                        width,
                        inset,
                        vec![(style(INFO, BACKGROUND, true), "┃ You".into())],
                    ));
                    for paragraph in text.split('\n') {
                        let safe = terminal::safe(paragraph);
                        let wrapped = if safe.is_empty() {
                            vec![String::new()]
                        } else {
                            crate::projects::wrap(&safe, content_width.saturating_sub(2).max(1))
                        };
                        for row in wrapped {
                            lines.push(canvas_spans(
                                width,
                                inset,
                                vec![
                                    (style(INFO, BACKGROUND, false), "┃ ".into()),
                                    (style(TEXT, BACKGROUND, false), row),
                                ],
                            ));
                        }
                    }
                }
                TurnItem::AgentMessage { text, .. } => {
                    lines.push(chrome::empty(width));
                    lines.push(canvas_spans(
                        width,
                        inset,
                        vec![(style(SUCCESS, BACKGROUND, true), "Dot".into())],
                    ));
                    for paragraph in text.split('\n') {
                        let safe = terminal::safe(paragraph);
                        let wrapped = if safe.is_empty() {
                            vec![String::new()]
                        } else {
                            crate::projects::wrap(&safe, content_width)
                        };
                        for row in wrapped {
                            lines.push(chrome::body(&row, TEXT, inset, width));
                        }
                    }
                }
                TurnItem::CommandExecution {
                    command, exit_code, ..
                } => {
                    let (badge, color) = match exit_code {
                        Some(0) => ("✓ exit 0".to_owned(), SUCCESS),
                        Some(code) => (format!("✗ exit {code}"), ERROR),
                        None => ("⋯ running".to_owned(), SUBDUED),
                    };
                    let cmd = terminal::trim_cells(
                        &terminal::safe(command),
                        content_width.saturating_sub(badge.len() + 4),
                    );
                    lines.push(canvas_spans(
                        width,
                        inset,
                        vec![
                            (style(LABEL, BACKGROUND, false), "$ ".into()),
                            (style(TEXT, BACKGROUND, false), cmd),
                            (style(SUBDUED, BACKGROUND, false), "  ".into()),
                            (style(color, BACKGROUND, false), badge),
                        ],
                    ));
                }
                TurnItem::FileChange { paths, .. } => {
                    let joined = terminal::safe(&paths.join(", "));
                    let summary = format!("Files changed ({}): {joined}", paths.len());
                    for row in crate::projects::wrap(&summary, content_width) {
                        lines.push(chrome::body(&row, SUBDUED, inset, width));
                    }
                }
                TurnItem::Other { item_type, .. } => {
                    let label = format!("· {}", terminal::safe(item_type));
                    lines.push(chrome::body(&label, LABEL, inset, width));
                }
            }
        }
        if turn.status == "inProgress" {
            lines.push(chrome::body("⋯ Turn in progress", INFO, inset, width));
        }
    }
    lines.push(chrome::empty(width));
    lines
}

struct RequestDock {
    lines: Vec<Line>,
    cursor: Option<(usize, usize)>,
}

fn render_request_dock(
    state: &State,
    width: usize,
    inset: usize,
    content_width: usize,
    terminal_height: usize,
) -> RequestDock {
    let Some(request) = state.requests.first() else {
        return RequestDock {
            lines: Vec::new(),
            cursor: None,
        };
    };
    let mut lines = Vec::new();
    let mut cursor = None;
    let heading = match &request.kind {
        RequestKind::CommandApproval { .. } => "Command approval",
        RequestKind::FileChangeApproval { .. } => "File change approval",
        RequestKind::UserInput { .. } => "Input requested",
        RequestKind::Other(kind) => kind.as_str(),
    };
    let count = if state.requests.len() > 1 {
        format!(" (1/{})", state.requests.len())
    } else {
        String::new()
    };
    let badge = " PENDING REQUEST ";
    let title = format!("{heading}{count}");
    let gap = content_width
        .saturating_sub(terminal::cell_width(&title) + terminal::cell_width(badge))
        .max(1);
    lines.push(panel_spans(
        width,
        inset,
        vec![
            (style(WARNING, PANEL, true), title),
            (style(TEXT, PANEL, false), " ".repeat(gap)),
            (style(TEXT, BAND, false), badge.into()),
        ],
    ));

    match &request.kind {
        RequestKind::CommandApproval {
            reason,
            command,
            cwd,
        } => {
            if let Some(command) = command {
                for row in crate::projects::wrap(
                    &format!("Command: {}", terminal::safe(command)),
                    content_width,
                ) {
                    lines.push(panel_line(width, inset, &row, TEXT, false));
                }
            }
            if let Some(cwd) = cwd {
                for row in crate::projects::wrap(
                    &format!("Directory: {}", terminal::safe(cwd)),
                    content_width,
                ) {
                    lines.push(panel_line(width, inset, &row, SUBDUED, false));
                }
            }
            if let Some(reason) = reason {
                for row in crate::projects::wrap(&terminal::safe(reason), content_width) {
                    lines.push(panel_line(width, inset, &row, SUBDUED, false));
                }
            }
            lines.push(panel_actions_row(width, inset, state.request_action));
        }
        RequestKind::FileChangeApproval { reason } => {
            if let Some(reason) = reason {
                for row in crate::projects::wrap(&terminal::safe(reason), content_width) {
                    lines.push(panel_line(width, inset, &row, SUBDUED, false));
                }
            }
            lines.push(panel_actions_row(width, inset, state.request_action));
        }
        RequestKind::UserInput { questions } => {
            if let Some(question) =
                questions.get(state.question_index.min(questions.len().saturating_sub(1)))
            {
                let prefix = if questions.len() > 1 {
                    format!("{} / {} · ", state.question_index + 1, questions.len())
                } else {
                    String::new()
                };
                let prompt_heading = match &question.header {
                    Some(header) => format!(
                        "{prefix}{}: {}",
                        terminal::safe(header),
                        terminal::safe(&question.question)
                    ),
                    None => format!("{prefix}{}", terminal::safe(&question.question)),
                };
                for row in crate::projects::wrap(&prompt_heading, content_width) {
                    lines.push(panel_line(width, inset, &row, TEXT, false));
                }
                let selected_saved = state.question_answers.get(&question.question_id);
                for (index, option) in question.options.iter().enumerate() {
                    let focused = state.option_index == index;
                    let checked = selected_saved.is_some_and(|value| value == &option.label);
                    let marker = if focused { "▸ " } else { "  " };
                    let box_mark = if checked { "[x] " } else { "[ ] " };
                    let desc = option
                        .description
                        .as_deref()
                        .map(|d| format!(" · {}", terminal::safe(d)))
                        .unwrap_or_default();
                    lines.push(panel_spans(
                        width,
                        inset,
                        vec![
                            (
                                style(if focused { INFO } else { SUBDUED }, PANEL, focused),
                                marker.into(),
                            ),
                            (
                                style(if checked { SUCCESS } else { TEXT }, PANEL, focused),
                                box_mark.into(),
                            ),
                            (style(TEXT, PANEL, focused), terminal::safe(&option.label)),
                            (style(SUBDUED, PANEL, false), desc),
                        ],
                    ));
                }
                let custom_focused = state.option_index == question.options.len();
                let (editor_lines, (caret_col, _)) = state
                    .answer_editor
                    .view(content_width.saturating_sub(10).max(1), 1);
                let typed = editor_lines.first().cloned().unwrap_or_default();
                let field_text = if typed.is_empty() {
                    "Type answer…".to_owned()
                } else {
                    typed
                };
                let field_color = if state.answer_editor.text().is_empty() {
                    SUBDUED
                } else {
                    TEXT
                };
                let row_index = lines.len();
                lines.push(panel_spans(
                    width,
                    inset,
                    vec![
                        (
                            style(
                                if custom_focused { INFO } else { SUBDUED },
                                PANEL,
                                custom_focused,
                            ),
                            if custom_focused {
                                "▸ Other: ".into()
                            } else {
                                "  Other: ".into()
                            },
                        ),
                        (style(field_color, BAND, false), field_text),
                    ],
                ));
                if custom_focused {
                    cursor = Some((inset + 9 + caret_col, row_index));
                }
                lines.push(panel_line(
                    width,
                    inset,
                    "↑↓ option · Space select · Enter send answer · ^N/^P question",
                    SUBDUED,
                    false,
                ));
            }
        }
        RequestKind::Other(kind) => {
            lines.push(panel_line(
                width,
                inset,
                &format!(
                    "Request kind `{}` cannot be answered from YCoding.",
                    terminal::safe(kind)
                ),
                WARNING,
                false,
            ));
        }
    }

    let cap = (terminal_height / 2).max(5);
    lines.truncate(cap);
    RequestDock { lines, cursor }
}

fn panel_actions_row(width: usize, inset: usize, selected: usize) -> Line {
    let mut spans = Vec::new();
    for (index, (_, label, destructive)) in APPROVAL_ACTIONS.iter().enumerate() {
        if index > 0 {
            spans.push((style(SUBDUED, PANEL, false), "  ".into()));
        }
        let focused = index == selected;
        let (fg, bg) = if focused {
            if *destructive {
                (DESTRUCTIVE_TEXT, ERROR)
            } else {
                (FOCUSED_TEXT, FOCUSED)
            }
        } else if *destructive {
            (ERROR, PANEL)
        } else {
            (TEXT, PANEL)
        };
        let prefix = if focused { "▸ " } else { "  " };
        spans.push((style(fg, bg, focused), format!("{prefix}{label} ")));
    }
    panel_spans(width, inset, spans)
}

fn render_banner(state: &State, width: usize, inset: usize, content_width: usize) -> Vec<Line> {
    let message = if state.unknown_send {
        Some((
            state
                .feedback
                .as_ref()
                .map(|(text, _)| text.as_str())
                .unwrap_or("Send outcome unknown — press Ctrl+R to refresh before deciding whether to resend"),
            WARNING,
        ))
    } else if let Some((text, warn)) = &state.feedback {
        Some((text.as_str(), if *warn { WARNING } else { SUBDUED }))
    } else {
        None
    };
    let Some((text, color)) = message else {
        return Vec::new();
    };
    crate::projects::wrap(&terminal::safe(text), content_width)
        .into_iter()
        .take(2)
        .map(|row| chrome::body(&row, color, inset, width))
        .collect()
}

fn render_composer(
    state: &State,
    width: usize,
    inset: usize,
    content_width: usize,
    rows: usize,
) -> (Vec<Line>, Option<(usize, usize)>) {
    let (draft_lines, (caret_col, caret_row)) = state.composer.view(content_width, rows);
    let empty = state.composer.text().is_empty();
    let mut lines = Vec::with_capacity(rows);
    for row in 0..rows {
        let text = if empty && row == 0 {
            terminal::trim_cells(
                "Message Dot thread… (Enter send · Ctrl+J newline)",
                content_width,
            )
        } else {
            draft_lines.get(row).cloned().unwrap_or_default()
        };
        let color = if empty && row == 0 { SUBDUED } else { TEXT };
        lines.push(panel_line(width, inset, &text, color, false));
    }
    (
        lines,
        Some((inset + caret_col, caret_row.min(rows.saturating_sub(1)))),
    )
}

fn canvas_spans(width: usize, inset: usize, mut content: Vec<(ContentStyle, String)>) -> Line {
    let mut spans = vec![(style(TEXT, BACKGROUND, false), " ".repeat(inset))];
    spans.append(&mut content);
    chrome::line(spans, width, BACKGROUND)
}

fn panel_spans(width: usize, inset: usize, mut content: Vec<(ContentStyle, String)>) -> Line {
    let mut spans = vec![(style(TEXT, PANEL, false), " ".repeat(inset))];
    spans.append(&mut content);
    let mut line = chrome::line(spans, width, PANEL);
    line.ink = Ink::Normal;
    line
}

fn panel_line(width: usize, inset: usize, text: &str, color: Color, bold: bool) -> Line {
    panel_spans(
        width,
        inset,
        vec![(style(color, PANEL, bold), text.to_owned())],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_summary() -> DotThreadSummary {
        DotThreadSummary {
            thread_id: "thr_smoke".into(),
            kind: "task".into(),
            name: Some("Fresh V native smoke test".into()),
            preview: None,
            status: Some("active".into()),
            updated_at: Some(1_796_400_500),
        }
    }

    fn text(frame: &Frame) -> String {
        frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn renders_all_turn_item_types_and_header_metadata() {
        let mut app = crate::browse::sample();
        let op = open(&mut app, sample_summary());
        let Op::Load { thread_id, serial } = op else {
            panic!("expected load op");
        };
        let read = parse_read(&json!({
            "data": {
                "thread": {
                    "threadID": "thr_smoke",
                    "kind": "task",
                    "name": "Fresh V native smoke test",
                    "status": "idle"
                },
                "turns": [
                    {
                        "turnID": "turn_1",
                        "status": "completed",
                        "items": [
                            {"type": "userMessage", "itemID": "i1", "text": "Run the smoke check"},
                            {"type": "commandExecution", "itemID": "i2", "command": "cargo test --quiet", "exitCode": 0},
                            {"type": "fileChange", "itemID": "i3", "paths": ["apps/tui/src/switcher.rs"]},
                            {"type": "other", "itemID": "i4", "itemType": "reasoning"},
                            {"type": "agentMessage", "itemID": "i5", "text": "All smoke checks passed."}
                        ]
                    }
                ]
            }
        }));
        apply(
            &mut app,
            Outcome::Loaded {
                thread_id,
                serial,
                read: Ok(read),
                requests: Ok(Vec::new()),
            },
        );
        let rendered = frame(&app, (100, 30));
        let content = text(&rendered);
        assert!(content.contains("Fresh V native smoke test"), "{content}");
        assert!(content.contains("Dot"), "{content}");
        assert!(content.contains("Run the smoke check"), "{content}");
        assert!(content.contains("cargo test --quiet"), "{content}");
        assert!(content.contains("apps/tui/src/switcher.rs"), "{content}");
        assert!(content.contains("reasoning"), "{content}");
        assert!(content.contains("All smoke checks passed."), "{content}");
        assert!(
            content.contains("Ctrl+R") || content.contains("⌃r"),
            "{content}"
        );
    }

    #[test]
    fn pending_approval_requires_explicit_user_action_and_handles_stale_conflict() {
        let mut app = crate::browse::sample();
        let Op::Load { thread_id, serial } = open(&mut app, sample_summary()) else {
            panic!("expected load op");
        };
        let requests = parse_requests(&json!({
            "data": {
                "threadID": "thr_smoke",
                "requests": [
                    {
                        "requestID": "req_17",
                        "threadID": "thr_smoke",
                        "turnID": "turn_2",
                        "kind": "commandApproval",
                        "reason": "Run deployment check",
                        "command": "rm -rf /tmp/smoke",
                        "cwd": "/srv/repo"
                    }
                ]
            }
        }));
        assert_eq!(requests.len(), 1);
        let follow = apply(
            &mut app,
            Outcome::Loaded {
                thread_id: thread_id.clone(),
                serial,
                read: Ok(ReadPayload {
                    thread: None,
                    turns: Vec::new(),
                }),
                requests: Ok(requests),
            },
        );
        assert!(follow.is_none(), "must never auto-approve pending requests");
        let content = text(&frame(&app, (100, 30)));
        assert!(content.contains("rm -rf /tmp/smoke"), "{content}");
        assert!(content.contains("Decline"), "{content}");

        assert_eq!(key(&mut app, Key::Tab, (100, 30)), Next::None);
        assert_eq!(key(&mut app, Key::Tab, (100, 30)), Next::None);
        let next = key(&mut app, Key::Enter, (100, 30));
        assert!(matches!(
            next,
            Next::Op(Op::RespondApproval {
                ref request_id,
                decision: "decline",
                ..
            }) if request_id == "req_17"
        ));

        let stale_follow = apply(
            &mut app,
            Outcome::Responded {
                thread_id,
                serial,
                request_id: "req_17".into(),
                result: RespondOutcome::Stale("Conflict".into()),
            },
        );
        assert!(matches!(stale_follow, Some(Op::ReadRequests { .. })));
    }

    #[test]
    fn pending_user_input_submits_explicit_question_answers() {
        let mut app = crate::browse::sample();
        let Op::Load { thread_id, serial } = open(&mut app, sample_summary()) else {
            panic!("expected load op");
        };
        let requests = parse_requests(&json!({
            "data": {
                "threadID": "thr_smoke",
                "requests": [
                    {
                        "requestID": "req_q1",
                        "threadID": "thr_smoke",
                        "kind": "userInput",
                        "questions": [
                            {
                                "questionID": "q_env",
                                "header": "Environment",
                                "question": "Which target?",
                                "options": [
                                    {"label": "staging", "description": "Safe test environment"},
                                    {"label": "production", "description": "Live traffic"}
                                ]
                            }
                        ]
                    }
                ]
            }
        }));
        apply(
            &mut app,
            Outcome::Loaded {
                thread_id,
                serial,
                read: Ok(ReadPayload {
                    thread: None,
                    turns: Vec::new(),
                }),
                requests: Ok(requests),
            },
        );
        assert_eq!(key(&mut app, Key::Char(' '), (100, 30)), Next::None);
        let next = key(&mut app, Key::Enter, (100, 30));
        assert!(matches!(
            next,
            Next::Op(Op::RespondAnswers {
                ref request_id,
                ref answers,
                ..
            }) if request_id == "req_q1" && answers.get("q_env") == Some(&vec!["staging".to_owned()])
        ));
    }

    #[test]
    fn send_handles_started_and_preserves_draft_on_unknown_without_auto_retry() {
        let mut app = crate::browse::sample();
        let Op::Load { thread_id, serial } = open(&mut app, sample_summary()) else {
            panic!("expected load op");
        };
        apply(
            &mut app,
            Outcome::Loaded {
                thread_id: thread_id.clone(),
                serial,
                read: Ok(ReadPayload {
                    thread: None,
                    turns: Vec::new(),
                }),
                requests: Ok(Vec::new()),
            },
        );
        for ch in "Check logs".chars() {
            assert_eq!(key(&mut app, Key::Char(ch), (100, 30)), Next::None);
        }
        let Next::Op(Op::Send {
            client_message_id,
            text: sent_text,
            ..
        }) = key(&mut app, Key::Enter, (100, 30))
        else {
            panic!("expected send op");
        };
        assert_eq!(sent_text, "Check logs");
        assert_eq!(client_message_id.len(), 36);

        let follow = apply(
            &mut app,
            Outcome::Sent {
                thread_id: thread_id.clone(),
                serial,
                client_message_id: client_message_id.clone(),
                result: SendOutcome::Unknown("Send timed out".into()),
            },
        );
        assert!(follow.is_none(), "must never auto-retry unknown send");
        assert_eq!(
            app.dot_thread.as_ref().unwrap().composer.text(),
            "Check logs"
        );
        let content = text(&frame(&app, (100, 30)));
        assert!(content.to_lowercase().contains("unknown"), "{content}");

        let Next::Op(Op::Send {
            client_message_id: second_id,
            ..
        }) = key(&mut app, Key::Enter, (100, 30))
        else {
            panic!("expected explicit manual resend");
        };
        let admitted_follow = apply(
            &mut app,
            Outcome::Sent {
                thread_id,
                serial,
                client_message_id: second_id,
                result: SendOutcome::Admitted {
                    admission: "started".into(),
                    turn_id: Some("turn_3".into()),
                },
            },
        );
        assert!(matches!(admitted_follow, Some(Op::Load { .. })));
        assert!(app.dot_thread.as_ref().unwrap().composer.text().is_empty());
    }

    #[test]
    fn interrupt_targets_in_progress_turn_and_esc_exits_when_idle() {
        let mut app = crate::browse::sample();
        let Op::Load { thread_id, serial } = open(&mut app, sample_summary()) else {
            panic!("expected load op");
        };
        apply(
            &mut app,
            Outcome::Loaded {
                thread_id: thread_id.clone(),
                serial,
                read: Ok(ReadPayload {
                    thread: None,
                    turns: vec![Turn {
                        turn_id: "turn_live".into(),
                        status: "inProgress".into(),
                        items: Vec::new(),
                    }],
                }),
                requests: Ok(Vec::new()),
            },
        );
        assert!(matches!(
            key(&mut app, Key::Escape, (100, 30)),
            Next::Op(Op::Interrupt { ref turn_id, .. }) if turn_id == "turn_live"
        ));
        assert!(app.dot_thread.is_some());

        apply(
            &mut app,
            Outcome::Loaded {
                thread_id,
                serial,
                read: Ok(ReadPayload {
                    thread: None,
                    turns: vec![Turn {
                        turn_id: "turn_live".into(),
                        status: "completed".into(),
                        items: Vec::new(),
                    }],
                }),
                requests: Ok(Vec::new()),
            },
        );
        assert_eq!(key(&mut app, Key::Escape, (100, 30)), Next::Exit);
    }

    #[test]
    fn switching_to_local_session_exits_dot_thread_view() {
        let mut app = crate::browse::sample();
        app.id = Some("ses_local".into());
        open(&mut app, sample_summary());
        assert!(app.dot_thread.is_some());
        let dot_screen = text(&crate::view::frame(&app, (100, 30)));
        assert!(
            dot_screen.contains("Fresh V native smoke test"),
            "{dot_screen}"
        );
        app.switch("ses_local".into());
        assert!(app.dot_thread.is_none());
        let local_screen = text(&crate::view::frame(&app, (100, 30)));
        assert!(
            !local_screen.contains("Fresh V native smoke test"),
            "{local_screen}"
        );
    }
}
