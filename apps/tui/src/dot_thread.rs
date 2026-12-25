use crate::style::{Color, ContentStyle};
use crate::{
    actions::{Variant, toast},
    chrome::{
        self, BAND, CHROME, DRAFT, ERROR, INFO, LABEL, PLACEHOLDER, SUBDUED, SUCCESS, TEXT, WARNING,
    },
    dialog::{self, Layout, PANEL, Panel, SELECTED, Select, SelectOption, View, style},
    launch::VERSION,
    message::{self, Receipt},
    rail::{self, DotRailInfo},
    session::{App, Modal},
    switcher::{DotThreadSummary, paint, parse_dot_threads, short_thread_id},
    terminal::{self, Editor, Frame, Ink, Key, Line},
    wire::{self, field},
};
use compio::time::timeout;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, Instant},
};
use ycoding_client::{Client, Error, Location, Scope};

const LIST_TITLE: &str = "Dot threads";
const UNNAMED_DOT_TAIL: usize = 5;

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
    ListThreads,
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
    Listed(Result<Vec<DotThreadSummary>, String>),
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ListNext {
    None,
    Refresh,
    Open(DotThreadSummary),
}

const RETRY_BASE: Duration = Duration::from_millis(250);
const RETRY_MAX: Duration = Duration::from_secs(3);

fn retry_backoff(retries: u32) -> Duration {
    let shift = retries.min(4);
    (RETRY_BASE * (1u32 << shift)).min(RETRY_MAX)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingSend {
    client_message_id: String,
    text: String,
    in_flight: bool,
    retry_at: Option<Instant>,
    retries: u32,
}

pub(crate) struct State {
    summary: DotThreadSummary,
    turns: Vec<Turn>,
    requests: Vec<PendingRequest>,
    loading: bool,
    outbox: VecDeque<PendingSend>,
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
            outbox: VecDeque::new(),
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

    pub(crate) fn moving(&self) -> bool {
        !self.outbox.is_empty() || self.active_turn_id().is_some()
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
    app.voice.reset();
    app.dot_thread = Some(State::new(summary, serial));
    Op::Load { thread_id, serial }
}

pub(crate) fn open_list(app: &mut App) -> Op {
    app.modal = Modal::DotThreads(Select::default());
    app.switcher.dot_threads_loading = true;
    app.switcher.dot_threads_error = None;
    if let Some(current) = app
        .dot_thread
        .as_ref()
        .map(|state| state.thread_id().to_owned())
    {
        let index = listed_threads(app, "")
            .iter()
            .position(|(thread, _)| thread.thread_id == current)
            .unwrap_or_default();
        if let Modal::DotThreads(select) = &mut app.modal {
            select.selected = index;
        }
    }
    Op::ListThreads
}

fn listed_threads<'a>(app: &'a App, filter: &str) -> Vec<(&'a DotThreadSummary, &'static str)> {
    let query = filter.trim().to_lowercase();
    let tier = |thread: &DotThreadSummary| -> u8 {
        if thread.kind == "root" {
            return 0;
        }
        let named = thread
            .name
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty());
        let active = thread.status.as_deref() == Some("active");
        match (named, active) {
            (true, true) => 1,
            (true, false) => 2,
            (false, true) => 3,
            (false, false) => 4,
        }
    };
    let matches = |thread: &DotThreadSummary| -> bool {
        if query.is_empty() {
            return true;
        }
        thread.display_title().to_lowercase().contains(&query)
            || thread.thread_id.to_lowercase().contains(&query)
            || thread
                .preview
                .as_deref()
                .is_some_and(|preview| preview.to_lowercase().contains(&query))
    };

    let mut pinned = Vec::new();
    let mut recent = Vec::new();
    let mut archived = Vec::new();
    for thread in &app.switcher.dot_threads {
        if !matches(thread) {
            continue;
        }
        if app.settings.dot_thread_archived(&thread.thread_id) {
            archived.push(thread);
        } else if let Some(at) = app.settings.dot_thread_pinned_at(&thread.thread_id) {
            pinned.push((at, thread));
        } else {
            recent.push(thread);
        }
    }
    pinned.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.thread_id.cmp(&b.1.thread_id))
    });
    let sort_unpinned = |items: &mut Vec<&DotThreadSummary>| {
        items.sort_by(|a, b| {
            tier(a)
                .cmp(&tier(b))
                .then_with(|| b.updated_at.unwrap_or(0).cmp(&a.updated_at.unwrap_or(0)))
                .then_with(|| a.thread_id.cmp(&b.thread_id))
        });
    };
    sort_unpinned(&mut recent);
    sort_unpinned(&mut archived);
    if query.is_empty() {
        let mut unnamed = 0usize;
        recent.retain(|thread| {
            if tier(thread) < 4 {
                return true;
            }
            if unnamed < UNNAMED_DOT_TAIL {
                unnamed += 1;
                return true;
            }
            false
        });
    }

    let mut out = Vec::with_capacity(pinned.len() + recent.len() + archived.len());
    out.extend(pinned.into_iter().map(|(_, thread)| (thread, "Pinned")));
    out.extend(recent.into_iter().map(|thread| (thread, "Recent")));
    out.extend(archived.into_iter().map(|thread| (thread, "Archived")));
    out
}

pub(crate) fn list_options(app: &App, filter: &str, now: u64) -> Vec<SelectOption> {
    listed_threads(app, filter)
        .into_iter()
        .map(|(thread, category)| {
            let mut desc = thread.description(now);
            if category == "Archived" {
                desc = format!("Archived · {desc}");
            }
            SelectOption {
                title: thread.display_title(),
                description: Some(desc),
                category: category.into(),
                keywords: String::new(),
                footer: String::new(),
                current: app
                    .dot_thread
                    .as_ref()
                    .is_some_and(|active| active.thread_id() == thread.thread_id),
            }
        })
        .collect()
}

pub(crate) fn list_panel(app: &App, select: &Select, size: (usize, usize)) -> Panel {
    let now = app
        .transcript
        .clock
        .unwrap_or_else(|| app.presentation_time());
    let filter = select.filter.text();
    let options = list_options(app, &filter, now);
    let view = View::new(&options, "");
    let mut panel = dialog::select_panel(LIST_TITLE, select, &options, &view, size, Layout::Dialog);
    let width = panel.width;
    let blank = || dialog::row(width, Vec::new());
    let room = dialog::bounded_height(size.1, panel.lines.len() + 4);
    if options.is_empty() {
        let message = if app.switcher.dot_threads_loading {
            "Loading Dot threads…".to_owned()
        } else if let Some(error) = &app.switcher.dot_threads_error {
            format!("Unavailable: {}", terminal::safe(error))
        } else if !filter.trim().is_empty() {
            "No matching Dot threads".to_owned()
        } else {
            "No Dot threads available — enable Dots via /dots or press Ctrl+R".to_owned()
        };
        panel.lines.truncate(dialog::LIST_TOP);
        panel.lines.extend([
            blank(),
            dialog::row(
                width,
                vec![(
                    4,
                    terminal::trim_cells(&message, width.saturating_sub(8)),
                    style(SUBDUED, PANEL, false),
                )],
            ),
            blank(),
        ]);
    } else {
        let listed = listed_threads(app, &filter);
        let mut rows = vec![None];
        for (at, category) in view.categories.iter().enumerate() {
            rows.extend(if at == 0 {
                [None; 2].as_slice()
            } else {
                [None; 3].as_slice()
            });
            rows.extend(
                view.order
                    .iter()
                    .copied()
                    .filter(|index| options[*index].category == *category)
                    .map(Some),
            );
        }
        let viewport = dialog::viewport(Layout::Dialog, size, &view);
        for line in 0..viewport {
            let Some(Some(index)) = rows.get(select.offset + line).copied() else {
                continue;
            };
            let Some(target) = panel.lines.get_mut(dialog::LIST_TOP + line) else {
                continue;
            };
            let Some((thread, category)) = listed.get(index) else {
                continue;
            };
            let gutter = if thread.status.as_deref() == Some("active") {
                let frames = &crate::projects::SPINNER;
                let glyph = if app.settings.animations() {
                    frames[crate::ink::step(now) % frames.len()]
                } else {
                    frames[0]
                };
                Some((glyph, INFO))
            } else if *category == "Pinned" {
                Some(("★", SUCCESS))
            } else if *category == "Archived" {
                Some(("○", LABEL))
            } else {
                None
            };
            let Some((glyph, ink)) = gutter else {
                continue;
            };
            paint(target, width, |column, cell| {
                if column != 3 {
                    return;
                }
                cell.1 = glyph.into();
                cell.0.foreground_color = Some(ink);
                cell.0.attributes = ContentStyle::default().attributes;
            });
        }
    }
    let mut room = room;
    if !options.is_empty()
        && filter.trim().is_empty()
        && options.iter().all(|option| option.category != "Archived")
    {
        room = dialog::bounded_height(size.1, panel.lines.len() + 7);
        panel.lines.extend([
            blank(),
            dialog::row(
                width,
                vec![(
                    4,
                    crate::chrome::small_caps("Archived"),
                    style(LABEL, PANEL, true),
                )],
            ),
            dialog::row(
                width,
                vec![(
                    4,
                    "No archived threads.".into(),
                    style(SUBDUED, PANEL, false),
                )],
            ),
        ]);
    }
    let key_color = if options.is_empty() { SUBDUED } else { TEXT };
    let mut hint_cells = Vec::new();
    let mut at = 6;
    for (shortcut, label) in [
        ("ctrl+f", "pin/unpin"),
        ("ctrl+a", "archive/unarchive"),
        ("ctrl+r", "refresh"),
    ] {
        let next = at + terminal::cell_width(shortcut) + 1;
        hint_cells.push((at, shortcut.into(), style(key_color, PANEL, false)));
        hint_cells.push((next, label.into(), style(SUBDUED, PANEL, false)));
        at = next + terminal::cell_width(label) + 2;
    }
    panel
        .lines
        .extend([dialog::row(width, hint_cells), blank(), blank()]);
    panel.lines.truncate(room);
    panel.centered(size)
}

pub(crate) fn list_key(app: &mut App, key: Key, size: (usize, usize)) -> ListNext {
    let Modal::DotThreads(select) = &app.modal else {
        return ListNext::None;
    };
    let filter = select.filter.text();
    let selected_thread = listed_threads(app, &filter)
        .get(select.selected)
        .map(|(thread, _)| (*thread).clone());
    match key {
        Key::Ctrl('r') => {
            app.switcher.dot_threads_loading = true;
            app.switcher.dot_threads_error = None;
            return ListNext::Refresh;
        }
        Key::Ctrl('f') => {
            let Some(thread) = selected_thread else {
                return ListNext::None;
            };
            let now = app
                .transcript
                .clock
                .unwrap_or_else(|| app.presentation_time());
            match app.settings.toggle_dot_thread_pin(&thread.thread_id, now) {
                Ok(pinned) => {
                    toast(
                        app,
                        Variant::Info,
                        None,
                        if pinned {
                            "Pinned Dot thread"
                        } else {
                            "Unpinned Dot thread"
                        },
                        2500,
                    );
                    keep_list_selection(app, &thread.thread_id);
                }
                Err(error) => {
                    toast(
                        app,
                        Variant::Error,
                        None,
                        format!("Could not update pin: {error}"),
                        4000,
                    );
                }
            }
            return ListNext::None;
        }
        Key::Ctrl('a') => {
            let Some(thread) = selected_thread else {
                return ListNext::None;
            };
            let now = app
                .transcript
                .clock
                .unwrap_or_else(|| app.presentation_time());
            match app
                .settings
                .toggle_dot_thread_archive(&thread.thread_id, now)
            {
                Ok(archived) => {
                    toast(
                        app,
                        Variant::Info,
                        None,
                        if archived {
                            "Archived Dot thread"
                        } else {
                            "Unarchived Dot thread"
                        },
                        2500,
                    );
                    keep_list_selection(app, &thread.thread_id);
                }
                Err(error) => {
                    toast(
                        app,
                        Variant::Error,
                        None,
                        format!("Could not update archive: {error}"),
                        4000,
                    );
                }
            }
            return ListNext::None;
        }
        _ => {}
    }

    let now = app
        .transcript
        .clock
        .unwrap_or_else(|| app.presentation_time());
    let options = list_options(app, &filter, now);
    let view = View::new(&options, "");
    let viewport = dialog::viewport(Layout::Dialog, size, &view);
    let Modal::DotThreads(select) = &mut app.modal else {
        return ListNext::None;
    };
    match select.bound_key(key, &app.keymap, &view, viewport) {
        dialog::Outcome::Close => {
            app.modal = Modal::None;
            ListNext::None
        }
        dialog::Outcome::Submit(index) => {
            let filter = select.filter.text();
            let chosen = listed_threads(app, &filter)
                .get(index)
                .map(|(thread, _)| (*thread).clone());
            match chosen {
                Some(summary) => {
                    app.modal = Modal::None;
                    ListNext::Open(summary)
                }
                None => ListNext::None,
            }
        }
        dialog::Outcome::None => ListNext::None,
    }
}

fn keep_list_selection(app: &mut App, thread_id: &str) {
    let Modal::DotThreads(select) = &app.modal else {
        return;
    };
    let filter = select.filter.text();
    let index = listed_threads(app, &filter)
        .iter()
        .position(|(thread, _)| thread.thread_id == thread_id)
        .unwrap_or_default();
    if let Modal::DotThreads(select) = &mut app.modal {
        select.selected = index;
    }
}

pub(crate) fn list_click(
    app: &mut App,
    size: (usize, usize),
    (row, col): (usize, usize),
) -> Option<Key> {
    let Modal::DotThreads(select) = &app.modal else {
        return None;
    };
    let now = app
        .transcript
        .clock
        .unwrap_or_else(|| app.presentation_time());
    let options = list_options(app, &select.filter.text(), now);
    let view = View::new(&options, "");
    let panel = list_panel(app, select, size);
    if !(panel.x..panel.x + panel.width).contains(&col)
        || !(panel.y..panel.y + panel.lines.len()).contains(&row)
    {
        return None;
    }
    let index = select.hit(
        &view,
        row - panel.y,
        dialog::viewport(Layout::Dialog, size, &view),
    )?;
    if let Modal::DotThreads(select) = &mut app.modal {
        select.selected = index;
    }
    Some(Key::Enter)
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

pub(crate) fn disconnected(app: &mut App) {
    let Some(state) = app.dot_thread.as_mut() else {
        return;
    };
    for pending in &mut state.outbox {
        pending.in_flight = false;
        pending.retry_at = None;
    }
}

pub(crate) fn retry_at(app: &App) -> Option<Instant> {
    let front = app.dot_thread.as_ref()?.outbox.front()?;
    front.retry_at.filter(|_| app.online && !front.in_flight)
}

pub(crate) fn due(app: &mut App, now: Instant) -> Option<Op> {
    if !app.online {
        return None;
    }
    let state = app.dot_thread.as_mut()?;
    let front = state.outbox.front_mut()?;
    if front.in_flight || front.retry_at.is_some_and(|at| now < at) {
        return None;
    }
    front.in_flight = true;
    Some(Op::Send {
        thread_id: state.summary.thread_id.clone(),
        text: front.text.clone(),
        client_message_id: front.client_message_id.clone(),
        serial: state.serial,
    })
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Next {
    let online = app.online;
    let Some(state) = app.dot_thread.as_mut() else {
        return Next::None;
    };
    let thread_id = state.summary.thread_id.clone();
    let serial = state.serial;
    match key {
        Key::Ctrl('f') => {
            let now = app
                .transcript
                .clock
                .unwrap_or_else(|| app.presentation_time());
            match app.settings.toggle_dot_thread_pin(&thread_id, now) {
                Ok(pinned) => {
                    toast(
                        app,
                        Variant::Info,
                        None,
                        if pinned {
                            "Pinned Dot thread"
                        } else {
                            "Unpinned Dot thread"
                        },
                        2500,
                    );
                }
                Err(error) => {
                    toast(
                        app,
                        Variant::Error,
                        None,
                        format!("Could not update pin: {error}"),
                        4000,
                    );
                }
            }
            return Next::None;
        }
        Key::Ctrl('a') => {
            let now = app
                .transcript
                .clock
                .unwrap_or_else(|| app.presentation_time());
            match app.settings.toggle_dot_thread_archive(&thread_id, now) {
                Ok(archived) => {
                    toast(
                        app,
                        Variant::Info,
                        None,
                        if archived {
                            "Archived Dot thread"
                        } else {
                            "Unarchived Dot thread"
                        },
                        2500,
                    );
                }
                Err(error) => {
                    toast(
                        app,
                        Variant::Error,
                        None,
                        format!("Could not update archive: {error}"),
                        4000,
                    );
                }
            }
            return Next::None;
        }
        Key::Ctrl('r') => {
            state.loading = true;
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
            let text = state.composer.text();
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Next::None;
            }
            let client_message_id = new_client_message_id();
            let trimmed = trimmed.to_owned();
            state.composer.clear();
            state.scroll = 0;
            state.feedback = None;
            let dispatch = online && state.outbox.is_empty();
            state.outbox.push_back(PendingSend {
                client_message_id: client_message_id.clone(),
                text: trimmed.clone(),
                in_flight: dispatch,
                retry_at: None,
                retries: 0,
            });
            if dispatch {
                Next::Op(Op::Send {
                    thread_id,
                    text: trimmed,
                    client_message_id,
                    serial,
                })
            } else {
                Next::None
            }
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
        Op::ListThreads => {
            let result = wire::read(
                client,
                "dots.threads",
                Scope::Location(location.clone()),
                json!({}),
            )
            .await
            .map(|value| parse_dot_threads(&value))
            .map_err(|error| error.to_string());
            Outcome::Listed(result)
        }
        Op::Load { thread_id, serial } => {
            let (read, requests) = futures_util::join!(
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
                    if type_name == "ycoding.v5.ServiceUnavailableError" {
                        SendOutcome::Unknown(server_message(&type_name, payload))
                    } else {
                        SendOutcome::Failed(server_message(&type_name, payload))
                    }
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
    if let Outcome::Listed(result) = outcome {
        app.switcher.dot_threads_loading = false;
        match result {
            Ok(threads) => {
                app.switcher.dot_threads = threads;
                app.switcher.dot_threads_error = None;
            }
            Err(error) => {
                app.switcher.dot_threads_error = Some(error);
            }
        }
        return None;
    }
    let state = app.dot_thread.as_mut()?;
    match outcome {
        Outcome::Listed(_) => unreachable!(),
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
                || state
                    .outbox
                    .front()
                    .is_none_or(|pending| pending.client_message_id != client_message_id)
            {
                return None;
            }
            match result {
                SendOutcome::Admitted { .. } => {
                    state.outbox.pop_front();
                    state.scroll = 0;
                    state.feedback = None;
                    Some(Op::Load { thread_id, serial })
                }
                SendOutcome::Unknown(_) | SendOutcome::Failed(_) => {
                    if let Some(front) = state.outbox.front_mut() {
                        front.in_flight = false;
                        front.retries = front.retries.saturating_add(1);
                        front.retry_at =
                            Some(Instant::now() + retry_backoff(front.retries.saturating_sub(1)));
                    }
                    state.feedback = None;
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
    let now = app
        .transcript
        .clock
        .unwrap_or_else(|| app.presentation_time());
    let pinned = app
        .settings
        .dot_thread_pinned_at(state.thread_id())
        .is_some();
    let archived = app.settings.dot_thread_archived(state.thread_id());
    let (status_label, status_color, spinner) = dot_status(app, state, now);

    let header = render_header(
        state,
        width,
        pinned,
        archived,
        &status_label,
        status_color,
        spinner,
    );
    let footer = render_footer(state, width, pinned, archived);

    let sidebar_visible = app.rail.open || (!app.rail.hidden && width >= 120);
    let placement = sidebar_visible.then_some(if width >= 120 {
        rail::Placement::Docked
    } else {
        rail::Placement::Overlay
    });
    let rail_cols = placement.map_or(0, |place| rail::columns(place, width));
    let main = match placement {
        Some(rail::Placement::Docked) => width.saturating_sub(rail_cols),
        _ => width,
    };
    let columns = Columns::new(main);

    let request_dock =
        render_request_dock(state, main, columns.inset, columns.content_width, height);
    let banner = render_banner(state, main, columns.inset, columns.content_width);

    let header_rows = header.len();
    let footer_rows = footer.len();
    let composer_rows = if height >= 14 { 5 } else { 2 };
    let fixed_bottom = request_dock.lines.len() + banner.len() + 1 + composer_rows + footer_rows;
    let transcript_rows = height.saturating_sub(header_rows + fixed_bottom);

    let theme = crate::history::theme(app);
    let still = app.transcript.still || !app.settings.animations();
    let all_transcript = render_transcript(state, columns, theme, now, still);
    let max_scroll = all_transcript.len().saturating_sub(transcript_rows);
    let scroll = state.scroll.min(max_scroll);
    let start = max_scroll.saturating_sub(scroll);

    let mut lines = Vec::with_capacity(height);
    lines.extend(header);
    for line in all_transcript.into_iter().skip(start).take(transcript_rows) {
        lines.push(line);
    }
    while lines.len() < header_rows + transcript_rows {
        lines.push(chrome::empty(main));
    }

    let request_top = lines.len();
    lines.extend(request_dock.lines);
    lines.extend(banner);

    let rule_color = if state.active_turn_id().is_some() {
        INFO
    } else if !state.requests.is_empty() {
        WARNING
    } else {
        ERROR
    };
    lines.push(chrome::rule(main, rule_color));

    let composer_top = lines.len();
    let (composer_lines, composer_caret) = render_composer(
        state,
        main,
        columns.inset,
        columns.content_width,
        composer_rows,
    );
    lines.extend(composer_lines);

    if let Some(place) = placement {
        let body_rows = lines.len().saturating_sub(header_rows);
        let updated_text = state.summary.relative_updated(now);
        let short_id = short_thread_id(state.thread_id());
        let (messages, activities) = count_transcript_stats(&state.turns);
        let req_headings: Vec<String> = state.requests.iter().map(request_heading).collect();
        let info = DotRailInfo {
            title: &state.summary.display_title(),
            kind: &state.summary.kind,
            status: &status_label,
            status_color,
            thread_id: &short_id,
            updated: updated_text.as_deref(),
            pinned,
            archived,
            turns: state.turns.len(),
            messages,
            activities,
            active_turn: state.active_turn_id().is_some(),
            requests: &req_headings,
        };
        let rendered_rail = rail::render_dot(&info, rail_cols, rail::width(width), body_rows);
        for (index, rail_line) in rendered_rail.lines.into_iter().enumerate() {
            let row_idx = header_rows + index;
            if let Some(line) = lines.get_mut(row_idx) {
                *line = match place {
                    rail::Placement::Docked => rail::join(line.clone(), rail_line, main),
                    rail::Placement::Overlay => rail::cover(line, width, rail_line, rail_cols),
                };
            }
        }
    }

    lines.extend(footer);
    lines.truncate(height);
    while lines.len() < height {
        lines.push(chrome::empty(width));
    }

    let cursor = if let Some((col, row)) = request_dock.cursor {
        let abs_row = request_top + row;
        (abs_row < height).then_some((col.min(main.saturating_sub(1)) as u16, abs_row as u16))
    } else if state.requests.is_empty() {
        composer_caret.and_then(|(col, row)| {
            let abs_row = composer_top + row;
            (abs_row < height).then_some((col.min(main.saturating_sub(1)) as u16, abs_row as u16))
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

fn dot_status(app: &App, state: &State, now: u64) -> (String, Color, Option<&'static str>) {
    if !app.online {
        ("disconnected".to_owned(), WARNING, None)
    } else if state.read_error.is_some() {
        ("read error · Ctrl+R".to_owned(), WARNING, None)
    } else if state.interrupting {
        ("interrupting…".to_owned(), WARNING, None)
    } else if !state.outbox.is_empty() {
        let still = app.transcript.still || !app.settings.animations();
        (
            "sending…".to_owned(),
            SUBDUED,
            Some(message::sending_spinner(now, still)),
        )
    } else if !state.requests.is_empty() {
        (format!("{} pending", state.requests.len()), WARNING, None)
    } else if state.active_turn_id().is_some() {
        let frames = &crate::projects::SPINNER;
        let glyph = if app.settings.animations() {
            frames[crate::ink::step(now) % frames.len()]
        } else {
            frames[0]
        };
        ("running".to_owned(), INFO, Some(glyph))
    } else if state.loading {
        ("loading…".to_owned(), SUBDUED, None)
    } else {
        let label = state
            .summary
            .status
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "idle")
            .map(|s| s.to_lowercase())
            .unwrap_or_else(|| "ready".into());
        let color = if label == "error" { ERROR } else { SUCCESS };
        (label, color, None)
    }
}

fn render_header(
    state: &State,
    width: usize,
    pinned: bool,
    archived: bool,
    status_label: &str,
    status_color: Color,
    spinner: Option<&'static str>,
) -> Vec<Line> {
    let chrome_style = |fg, bold| style(fg, CHROME, bold);
    let spinner_width = spinner.map_or(0, |glyph| terminal::cell_width(glyph) + 1);
    let right_width = terminal::cell_width(status_label) + spinner_width;

    let version = format!("v{VERSION}");
    let mut meta_parts = vec![state.summary.badge().to_owned()];
    if pinned {
        meta_parts.push("pinned".into());
    }
    if archived {
        meta_parts.push("archived".into());
    }
    let meta = meta_parts.join(" · ");

    let left_fixed =
        1 + 2 + 1 + terminal::cell_width(&version) + 2 + terminal::cell_width(&meta) + 3;
    let title_budget = width.saturating_sub(left_fixed + right_width + 4);
    let title = terminal::trim_cells(
        &terminal::safe(&state.summary.display_title()),
        title_budget,
    );
    let used_left = left_fixed + terminal::cell_width(&title);
    let gap = width.saturating_sub(used_left + right_width + 3).max(1);

    let mut spans = vec![
        (chrome_style(TEXT, false), " ".into()),
        (chrome_style(SUCCESS, false), "▌▐".into()),
        (chrome_style(TEXT, false), " ".into()),
        (chrome_style(TEXT, false), version),
        (chrome_style(SUBDUED, false), "  ".into()),
        (chrome_style(INFO, false), meta),
        (chrome_style(LABEL, false), " · ".into()),
        (chrome_style(TEXT, false), title),
        (chrome_style(TEXT, false), " ".repeat(gap)),
    ];
    if let Some(glyph) = spinner {
        spans.push((chrome_style(status_color, false), format!("{glyph} ")));
    }
    spans.push((chrome_style(status_color, false), status_label.to_owned()));
    vec![
        chrome::line(Vec::new(), width, CHROME),
        chrome::line(spans, width, CHROME),
        chrome::line(Vec::new(), width, CHROME),
    ]
}

fn render_footer(state: &State, width: usize, pinned: bool, archived: bool) -> Vec<Line> {
    let chrome_style = |fg, bold| style(fg, CHROME, bold);
    let mut left_spans = vec![
        (chrome_style(TEXT, false), "   ".into()),
        (chrome_style(SUBDUED, false), "dot".into()),
        (chrome_style(SUBDUED, false), "  ".into()),
        (chrome_style(SUBDUED, false), state.summary.kind.clone()),
    ];
    if pinned {
        left_spans.push((chrome_style(SUBDUED, false), "  ".into()));
        left_spans.push((style(SUCCESS, CHROME, true), " pinned".into()));
    }
    if archived {
        left_spans.push((chrome_style(SUBDUED, false), "  ".into()));
        left_spans.push((style(WARNING, CHROME, true), " archived".into()));
    }
    let left_width: usize = left_spans
        .iter()
        .map(|(_, text)| terminal::cell_width(text))
        .sum();

    let all_hints: Vec<(&str, &str)> = if !state.requests.is_empty() {
        vec![
            ("Tab", "action"),
            ("Enter", "confirm"),
            ("⌃r", "refresh"),
            ("⌃x k", "threads"),
            ("⌃p", "commands"),
        ]
    } else if state.active_turn_id().is_some() {
        vec![
            ("Esc", "interrupt"),
            ("⌃r", "refresh"),
            ("⌃x k", "threads"),
            ("⌃p", "commands"),
        ]
    } else {
        vec![
            ("⌃f", if pinned { "unpin" } else { "pin" }),
            ("⌃a", if archived { "unarchive" } else { "archive" }),
            ("⌃r", "refresh"),
            ("⌃x k", "threads"),
            ("⌃p", "commands"),
        ]
    };

    let available_right = width.saturating_sub(left_width + 5);
    let mut chosen = Vec::new();
    let mut right_width = 0usize;
    for pair in all_hints.into_iter().rev() {
        let entry_width = terminal::cell_width(pair.0)
            + 1
            + terminal::cell_width(pair.1)
            + if chosen.is_empty() { 0 } else { 2 };
        if right_width + entry_width > available_right && !chosen.is_empty() {
            break;
        }
        right_width += entry_width;
        chosen.push(pair);
    }
    chosen.reverse();

    let gap = width.saturating_sub(left_width + right_width + 3).max(1);
    left_spans.push((chrome_style(TEXT, false), " ".repeat(gap)));
    for (index, (key, label)) in chosen.into_iter().enumerate() {
        if index > 0 {
            left_spans.push((chrome_style(SUBDUED, false), "  ".into()));
        }
        left_spans.push((chrome_style(TEXT, false), key.into()));
        left_spans.push((chrome_style(SUBDUED, false), format!(" {label}")));
    }

    vec![
        chrome::line(Vec::new(), width, CHROME),
        chrome::line(left_spans, width, CHROME),
        chrome::line(Vec::new(), width, CHROME),
    ]
}

fn count_transcript_stats(turns: &[Turn]) -> (usize, usize) {
    let mut messages = 0usize;
    let mut activities = 0usize;
    for turn in turns {
        for item in &turn.items {
            match item {
                TurnItem::UserMessage { .. } | TurnItem::AgentMessage { .. } => messages += 1,
                TurnItem::CommandExecution { .. } | TurnItem::FileChange { .. } => activities += 1,
                TurnItem::Other { item_type, .. } => {
                    if !is_tool_output_kind(item_type) {
                        activities += 1;
                    }
                }
            }
        }
    }
    (messages, activities)
}

fn is_tool_output_kind(kind: &str) -> bool {
    matches!(
        kind,
        "functionCallOutput" | "mcpToolCallOutput" | "customToolCallOutput" | "toolOutput"
    )
}

fn activity_bucket(kind: &str) -> (&'static str, String) {
    match kind {
        "mcpToolCall" => ("mcp", "MCP tool".into()),
        "functionCall" | "dynamicToolCall" | "customToolCall" => ("tool", "Tool call".into()),
        "reasoning" => ("reasoning", "Reasoning".into()),
        "webSearch" => ("search", "Web search".into()),
        "plan" | "planUpdate" => ("plan", "Plan update".into()),
        "viewImageToolCall" => ("image", "View image".into()),
        other => ("other", humanize_identifier(other)),
    }
}

fn humanize_identifier(raw: &str) -> String {
    let clean = terminal::safe(raw);
    if clean.is_empty() {
        return "Activity".into();
    }
    let mut out = String::with_capacity(clean.len() + 4);
    for (index, ch) in clean.chars().enumerate() {
        if ch == '_' || ch == '-' {
            out.push(' ');
            continue;
        }
        if index > 0 && ch.is_uppercase() && !out.ends_with(' ') {
            out.push(' ');
            out.push(ch.to_ascii_lowercase());
            continue;
        }
        if index == 0 {
            out.push(ch.to_ascii_uppercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn pluralized_activity(bucket: &str, singular: &str, count: usize) -> (String, String) {
    if count <= 1 {
        return (singular.to_owned(), String::new());
    }
    match bucket {
        "mcp" => ("MCP tools".into(), format!("{count} calls")),
        "tool" => ("Tool calls".into(), format!("{count} calls")),
        "reasoning" => ("Reasoning".into(), crate::sheet_view::plural(count, "step")),
        "search" => ("Web searches".into(), format!("{count} queries")),
        _ => (singular.to_owned(), format!("×{count}")),
    }
}

#[derive(Clone, Copy)]
struct Columns {
    width: usize,
    inset: usize,
    content_width: usize,
    msg_width: usize,
}

impl Columns {
    fn new(width: usize) -> Self {
        let inset = if width >= 12 { 3 } else { 1 };
        Self {
            width,
            inset,
            content_width: width.saturating_sub(inset * 2).max(1),
            msg_width: width.saturating_sub(4).max(1),
        }
    }
}

fn render_transcript(
    state: &State,
    columns: Columns,
    theme: &str,
    now: u64,
    still: bool,
) -> Vec<Line> {
    let Columns {
        width,
        inset,
        content_width,
        msg_width,
    } = columns;
    let mut lines = Vec::new();
    if state.turns.is_empty() && state.outbox.is_empty() {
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

    let user_receipt = Receipt {
        label: "✓✓".into(),
        color: INFO,
        retry: false,
    };

    for turn in &state.turns {
        let turn_active = turn.status == "inProgress";
        let last_agent = turn
            .items
            .iter()
            .rposition(|item| matches!(item, TurnItem::AgentMessage { .. }));
        let mut pending_other: Option<(&'static str, String, usize)> = None;
        let flush_other = |pending: &mut Option<(&'static str, String, usize)>,
                           lines: &mut Vec<Line>| {
            let Some((bucket, singular, count)) = pending.take() else {
                return;
            };
            let (label, detail) = pluralized_activity(bucket, &singular, count);
            let status = if turn_active {
                ("running", INFO)
            } else {
                ("completed", SUBDUED)
            };
            let marker = if turn_active {
                ("..", INFO)
            } else {
                ("✓", SUCCESS)
            };
            lines.extend(message::dot_activity(
                marker, &label, &detail, status, msg_width, now, still,
            ));
        };

        for (index, item) in turn.items.iter().enumerate() {
            match item {
                TurnItem::Other { item_type, .. } => {
                    if is_tool_output_kind(item_type) {
                        if pending_other.is_none() {
                            pending_other = Some(("tool", "Tool output".into(), 1));
                        }
                        continue;
                    }
                    let (bucket, singular) = activity_bucket(item_type);
                    match &mut pending_other {
                        Some((current_bucket, _, count)) if *current_bucket == bucket => {
                            *count += 1;
                        }
                        _ => {
                            flush_other(&mut pending_other, &mut lines);
                            pending_other = Some((bucket, singular, 1));
                        }
                    }
                }
                TurnItem::UserMessage { text, .. } => {
                    flush_other(&mut pending_other, &mut lines);
                    lines.extend(message::user(
                        text,
                        &[],
                        &[],
                        &user_receipt,
                        msg_width,
                        theme,
                        now,
                        still,
                    ));
                }
                TurnItem::AgentMessage { text, .. } => {
                    flush_other(&mut pending_other, &mut lines);
                    let footer = (Some(index) == last_agent).then(|| {
                        if turn_active {
                            "Dot · running".to_owned()
                        } else {
                            format!("Dot · {}", turn.status)
                        }
                    });
                    lines.extend(message::dot_assistant(
                        text,
                        footer.as_deref(),
                        msg_width,
                        theme,
                    ));
                }
                TurnItem::CommandExecution {
                    command, exit_code, ..
                } => {
                    flush_other(&mut pending_other, &mut lines);
                    let (marker, status) = match exit_code {
                        Some(0) => (("✓", SUCCESS), ("exit 0".to_owned(), SUCCESS)),
                        Some(code) => (("✗", ERROR), (format!("exit {code}"), ERROR)),
                        None => (("..", INFO), ("running".to_owned(), INFO)),
                    };
                    lines.extend(message::dot_activity(
                        marker,
                        "Shell",
                        &terminal::safe(command),
                        (&status.0, status.1),
                        msg_width,
                        now,
                        still,
                    ));
                }
                TurnItem::FileChange { paths, .. } => {
                    flush_other(&mut pending_other, &mut lines);
                    let label = if paths.len() == 1 {
                        "Captured changes · 1 file".to_owned()
                    } else {
                        format!("Captured changes · {} files", paths.len())
                    };
                    let detail = terminal::safe(&paths.join(", "));
                    lines.extend(message::dot_activity(
                        ("✓", SUCCESS),
                        &label,
                        &detail,
                        ("changed", SUBDUED),
                        msg_width,
                        now,
                        still,
                    ));
                }
            }
        }
        flush_other(&mut pending_other, &mut lines);
        if turn_active {
            lines.extend(message::dot_activity(
                ("..", INFO),
                "Dot",
                "Turn in progress",
                ("running", INFO),
                msg_width,
                now,
                still,
            ));
        }
    }
    let sending_receipt = Receipt {
        label: message::sending_spinner(now, still).into(),
        color: SUBDUED,
        retry: false,
    };
    for pending in &state.outbox {
        lines.extend(message::user(
            &pending.text,
            &[],
            &[],
            &sending_receipt,
            msg_width,
            theme,
            now,
            still,
        ));
    }
    lines.push(chrome::empty(width));
    lines
}

fn request_heading(request: &PendingRequest) -> String {
    match &request.kind {
        RequestKind::CommandApproval { .. } => "Command approval".into(),
        RequestKind::FileChangeApproval { .. } => "File change approval".into(),
        RequestKind::UserInput { .. } => "Input requested".into(),
        RequestKind::Other(kind) => humanize_identifier(kind),
    }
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
    let heading = request_heading(request);
    let count = if state.requests.len() > 1 {
        format!(" ({}/{})", 1, state.requests.len())
    } else {
        String::new()
    };
    let badge = " LIVE REQUEST ";
    let title = format!("{heading}{count}");
    let gap = content_width
        .saturating_sub(terminal::cell_width(&title) + terminal::cell_width(badge))
        .max(1);
    lines.push(panel_line(width, inset, "", PANEL, false));
    lines.push(panel_spans(
        width,
        inset,
        vec![
            (style(WARNING, PANEL, true), title),
            (style(TEXT, PANEL, false), " ".repeat(gap)),
            (style(TEXT, BAND, false), badge.into()),
        ],
    ));
    lines.push(panel_line(width, inset, "", PANEL, false));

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
            lines.push(panel_line(width, inset, "", PANEL, false));
            lines.push(panel_actions_row(width, inset, state.request_action));
            lines.push(panel_line(
                width,
                inset,
                "Enter confirm   Tab action   ⌃r refresh",
                SUBDUED,
                false,
            ));
        }
        RequestKind::FileChangeApproval { reason } => {
            if let Some(reason) = reason {
                for row in crate::projects::wrap(&terminal::safe(reason), content_width) {
                    lines.push(panel_line(width, inset, &row, SUBDUED, false));
                }
            }
            lines.push(panel_line(width, inset, "", PANEL, false));
            lines.push(panel_actions_row(width, inset, state.request_action));
            lines.push(panel_line(
                width,
                inset,
                "Enter confirm   Tab action   ⌃r refresh",
                SUBDUED,
                false,
            ));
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
                lines.push(panel_line(width, inset, "", PANEL, false));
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
                lines.push(panel_line(width, inset, "", PANEL, false));
                lines.push(panel_line(
                    width,
                    inset,
                    "Enter send   ↑↓ option   Space select   ^N/^P field",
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
                (ERROR, SELECTED)
            } else {
                (INFO, SELECTED)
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
    let Some((text, warn)) = &state.feedback else {
        return Vec::new();
    };
    let color = if *warn { WARNING } else { SUBDUED };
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
    let lead = usize::from(rows >= 4);
    let editor_rows = rows.saturating_sub(lead).max(1);
    let (draft_lines, (caret_col, caret_row)) = state.composer.view(content_width, editor_rows);
    let empty = state.composer.text().is_empty();
    let mut lines = Vec::with_capacity(rows);
    if lead > 0 {
        lines.push(chrome::empty(width));
    }
    for row in 0..editor_rows {
        if empty && row == 0 {
            lines.push(chrome::body(
                &terminal::trim_cells("Message Dot thread…", content_width),
                PLACEHOLDER,
                inset,
                width,
            ));
        } else if let Some(text) = draft_lines.get(row) {
            lines.push(chrome::body(text, DRAFT, inset, width));
        } else {
            lines.push(chrome::empty(width));
        }
    }
    (
        lines,
        Some((
            inset + caret_col,
            lead + caret_row.min(editor_rows.saturating_sub(1)),
        )),
    )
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
                            {"type": "other", "itemID": "i4b", "itemType": "mcpToolCall"},
                            {"type": "other", "itemID": "i4c", "itemType": "mcpToolCall"},
                            {"type": "other", "itemID": "i4d", "itemType": "functionCallOutput"},
                            {"type": "agentMessage", "itemID": "i5", "text": "**Pass.** All `smoke` checks passed."}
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
        let rendered = frame(&app, (140, 36));
        let content = text(&rendered);
        assert!(content.contains("Fresh V native smoke test"), "{content}");
        assert!(content.contains("DOT"), "{content}");
        assert!(content.contains("DOT THREAD"), "{content}");
        assert!(content.contains("ACTIVITY"), "{content}");
        assert!(content.contains("Run the smoke check"), "{content}");
        assert!(content.contains("✓✓"), "{content}");
        assert!(content.contains("cargo test --quiet"), "{content}");
        assert!(content.contains("apps/tui/src/switcher.rs"), "{content}");
        assert!(content.contains("Reasoning"), "{content}");
        assert!(content.contains("MCP tools"), "{content}");
        assert!(content.contains("2 calls"), "{content}");
        assert!(!content.contains("mcpToolCall"), "{content}");
        assert!(!content.contains("functionCallOutput"), "{content}");
        assert!(content.contains("Pass."), "{content}");
        assert!(!content.contains("**Pass.**"), "{content}");
        assert!(content.contains("smoke"), "{content}");
        assert!(!content.contains("`smoke`"), "{content}");
        assert!(
            content.contains("Ctrl+R") || content.contains("⌃r"),
            "{content}"
        );
    }

    #[test]
    fn dot_threads_dialog_separates_pins_and_archives_cloud_threads() {
        let now_secs = 1_796_400_620u64;
        let now_ms = now_secs * 1000;
        let mut app = crate::browse::sample();
        app.transcript.clock = Some(now_ms);
        let op = open_list(&mut app);
        assert_eq!(op, Op::ListThreads);
        apply(
            &mut app,
            Outcome::Listed(Ok(vec![
                DotThreadSummary {
                    thread_id: "thr_root".into(),
                    kind: "root".into(),
                    name: None,
                    preview: None,
                    status: Some("idle".into()),
                    updated_at: Some(now_secs - 300),
                },
                DotThreadSummary {
                    thread_id: "thr_smoke".into(),
                    kind: "task".into(),
                    name: Some("Fresh V native smoke test".into()),
                    preview: None,
                    status: Some("active".into()),
                    updated_at: Some(now_secs - 60),
                },
                DotThreadSummary {
                    thread_id: "thr_old".into(),
                    kind: "task".into(),
                    name: Some("Old audit".into()),
                    preview: None,
                    status: Some("idle".into()),
                    updated_at: Some(now_secs - 3600),
                },
            ])),
        );

        let initial = list_options(&app, "", now_ms);
        assert_eq!(initial.len(), 3);
        assert_eq!(initial[0].title, "Dot root");
        assert_eq!(initial[0].category, "Recent");
        assert_eq!(initial[1].title, "Fresh V native smoke test");

        let size = (110, 40);
        assert_eq!(list_key(&mut app, Key::Down, size), ListNext::None);
        assert_eq!(list_key(&mut app, Key::Ctrl('f'), size), ListNext::None);
        let after_pin = list_options(&app, "", now_ms);
        assert_eq!(after_pin[0].title, "Fresh V native smoke test");
        assert_eq!(after_pin[0].category, "Pinned");

        assert_eq!(list_key(&mut app, Key::Ctrl('a'), size), ListNext::None);
        let after_archive = list_options(&app, "", now_ms);
        let archived = after_archive
            .iter()
            .find(|opt| opt.title == "Fresh V native smoke test")
            .unwrap();
        assert_eq!(archived.category, "Archived");
        assert!(
            archived
                .description
                .as_deref()
                .is_some_and(|d| d.starts_with("Archived · "))
        );

        assert_eq!(list_key(&mut app, Key::Ctrl('a'), size), ListNext::None);
        let after_unarchive = list_options(&app, "", now_ms);
        assert_eq!(after_unarchive[0].title, "Fresh V native smoke test");
        assert_eq!(after_unarchive[0].category, "Pinned");

        let Modal::DotThreads(select) = &app.modal else {
            panic!("expected dot threads modal");
        };
        let panel = list_panel(&app, select, size);
        let panel_text = panel
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(panel_text.contains("Dot threads"), "{panel_text}");
        assert!(
            panel_text.contains(&crate::chrome::small_caps("Pinned")),
            "{panel_text}"
        );
        assert!(panel_text.contains("No archived threads."), "{panel_text}");
        assert!(panel_text.contains("ctrl+f"), "{panel_text}");
        assert!(panel_text.contains("ctrl+a"), "{panel_text}");

        assert!(matches!(
            list_key(&mut app, Key::Enter, size),
            ListNext::Open(ref summary) if summary.thread_id == "thr_smoke"
        ));
        assert!(matches!(app.modal, Modal::None));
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
    fn send_releases_draft_shows_optimistic_spinner_and_auto_retries_transient_failure() {
        let mut app = crate::browse::sample();
        app.online = true;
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
        assert!(app.dot_thread.as_ref().unwrap().composer.text().is_empty());

        app.transcript.still = false;
        app.transcript.clock = Some(250);
        let sending_view = text(&frame(&app, (100, 30)));
        assert!(sending_view.contains("Check logs"), "{sending_view}");
        assert!(sending_view.contains(".●."), "{sending_view}");

        let follow = apply(
            &mut app,
            Outcome::Sent {
                thread_id: thread_id.clone(),
                serial,
                client_message_id: client_message_id.clone(),
                result: SendOutcome::Unknown("Send timed out".into()),
            },
        );
        assert!(follow.is_none());
        let retry_view = text(&frame(&app, (100, 30)));
        assert!(retry_view.contains("Check logs"), "{retry_view}");
        assert!(
            !retry_view.to_lowercase().contains("unknown"),
            "{retry_view}"
        );
        assert!(
            !retry_view.to_lowercase().contains("failed"),
            "{retry_view}"
        );

        assert!(due(&mut app, Instant::now()).is_none());
        let Some(Op::Send {
            client_message_id: retry_id,
            text: retry_text,
            ..
        }) = due(&mut app, Instant::now() + Duration::from_secs(1))
        else {
            panic!("expected automatic retry after backoff");
        };
        assert_eq!(retry_id, client_message_id);
        assert_eq!(retry_text, "Check logs");

        for ch in "Second message".chars() {
            assert_eq!(key(&mut app, Key::Char(ch), (100, 30)), Next::None);
        }
        assert_eq!(key(&mut app, Key::Enter, (100, 30)), Next::None);
        assert!(app.dot_thread.as_ref().unwrap().composer.text().is_empty());

        let admitted_follow = apply(
            &mut app,
            Outcome::Sent {
                thread_id: thread_id.clone(),
                serial,
                client_message_id: retry_id,
                result: SendOutcome::Admitted {
                    admission: "started".into(),
                    turn_id: Some("turn_3".into()),
                },
            },
        );
        assert!(matches!(admitted_follow, Some(Op::Load { .. })));

        let Some(Op::Send {
            text: second_text, ..
        }) = due(&mut app, Instant::now())
        else {
            panic!("expected second queued message to dispatch");
        };
        assert_eq!(second_text, "Second message");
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
