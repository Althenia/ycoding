use super::{
    App,
    destinations::fingerprint,
    inspection::{Item, List, Pick},
};
use crate::{chrome, message::duration, terminal, wire::field};
use serde_json::Value;
use std::{
    collections::{BTreeMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    rc::Rc,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Done,
    Running,
    Reused,
    Budget,
    Failed,
    Interrupted,
    Unknown,
}

impl State {
    fn label(self) -> &'static str {
        match self {
            Self::Done => "Completed",
            Self::Running => "Running",
            Self::Reused => "Reused",
            Self::Budget => "Limit reached",
            Self::Failed => "Failed",
            Self::Interrupted => "Interrupted",
            Self::Unknown => "Unknown",
        }
    }
    fn separate(self) -> bool {
        matches!(self, Self::Failed | Self::Interrupted | Self::Unknown)
    }
}

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum NestedId {
    Invocation(String),
    Index(usize),
}

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct CallKey {
    message: String,
    part: String,
    nested: Option<NestedId>,
}

const MAX_TERM_CELLS: usize = 256;
const MAX_ID_CELLS: usize = 512;
const MAX_DETAIL_CELLS: usize = 512;
pub(super) const CACHE_BYTES: usize = 256 * 1024;

fn bounded_text(raw: &str, max_cells: usize) -> String {
    terminal::trim_cells(&terminal::safe(raw), max_cells)
}

fn opt_string_bytes(value: &Option<String>) -> usize {
    value.as_ref().map_or(0, String::capacity)
}

#[derive(Clone, Copy)]
struct Call<'a> {
    message: &'a str,
    part: &'a str,
    nested: Option<usize>,
    record: &'a Value,
    state: State,
    span: Option<(u64, u64)>,
}

impl Call<'_> {
    fn search(&self) -> bool {
        field(&self.record["input"], "search").is_some()
    }
    fn nested_id(&self) -> Option<&str> {
        self.nested.and_then(|_| field(self.record, "id"))
    }
    fn input_message_id(&self) -> Option<&str> {
        field(&self.record["input"], "messageID")
    }
    fn term_raw(&self) -> &str {
        field(&self.record["input"], "search").unwrap_or_default()
    }
    fn key(&self) -> String {
        if self.search() {
            let mut key = String::from("search:");
            key.extend(
                self.term_raw()
                    .chars()
                    .flat_map(char::to_lowercase)
                    .map(|c| if c == 'ς' { 'σ' } else { c }),
            );
            key
        } else if let Some(msg_id) = self.input_message_id() {
            format!("read:{msg_id}")
        } else {
            String::from("history:")
        }
    }
    fn error(&self) -> Option<&str> {
        let error = &self.record["error"];
        field(error, "message").or_else(|| error.as_str())
    }
    fn outcome(&self) -> &'static str {
        let result = &self.record["structured"];
        let has_before = field(result, "before").is_some();
        match self.state {
            State::Done => match result["found"].as_bool() {
                Some(true) if !self.search() => "Message read",
                Some(true) => "Found",
                Some(false) if has_before => "Unfinished",
                Some(false) => "No match",
                None => "Completed",
            },
            State::Reused => match result["found"].as_bool() {
                Some(true) => "Reused hit",
                Some(false) if has_before => "Unfinished",
                Some(false) => "Reused miss",
                None => "Unknown",
            },
            State::Budget => "Limit reached",
            State::Running => "Running",
            State::Failed => "Failed",
            State::Interrupted => "Interrupted",
            State::Unknown => "Unknown",
        }
    }
}

pub(crate) fn history_input(input: &Value) -> bool {
    input["action"] == "history"
}

fn nested_call(call: &Value) -> bool {
    (field(call, "name") == Some("session_control")
        || matches!(
            field(call, "tool"),
            Some("session_control" | "tools.session_control")
        ))
        && history_input(&call["input"])
}

fn display_state(record: &Value) -> State {
    match field(record, "status") {
        Some("completed") if record["structured"]["stop"] == "budget" => State::Budget,
        Some("completed") if record["structured"]["lookup"] == "reused" => State::Reused,
        Some("completed") => State::Done,
        Some("streaming" | "running" | "pending") => State::Running,
        Some("cancelled" | "interrupted") => State::Interrupted,
        Some("error" | "failed") => State::Failed,
        _ => State::Unknown,
    }
}

fn span(value: &Value) -> Option<(u64, u64)> {
    let time = &value["time"];
    let from = time["ran"].as_u64().or_else(|| time["created"].as_u64())?;
    let to = time["completed"].as_u64()?;
    (to >= from).then_some((from, to))
}

fn visit<'a>(
    messages: &[&'a Value],
    mut emit: impl FnMut(usize, usize, Call<'a>, bool),
    grouping: bool,
) {
    let mut join = false;
    for (index, &message) in messages.iter().enumerate() {
        let Some(id) = field(message, "id").filter(|_| message["type"] == "assistant") else {
            join = false;
            continue;
        };
        let Some(parts) = message["content"].as_array() else {
            join = false;
            continue;
        };
        if !message["retry"].is_null() || !message["error"].is_null() || parts.is_empty() {
            join = false;
        }
        for (position, part) in parts.iter().enumerate() {
            let Some(part_id) = field(part, "id").filter(|_| part["type"] == "tool") else {
                join = false;
                continue;
            };
            let state = &part["state"];
            if part["name"] == "session_control" && history_input(&state["input"]) {
                let status = display_state(state);
                emit(
                    index,
                    position,
                    Call {
                        message: id,
                        part: part_id,
                        nested: None,
                        record: state,
                        state: status,
                        span: span(part),
                    },
                    join && !status.separate(),
                );
                join = grouping && !status.separate();
                continue;
            }
            let Some(calls) = state["structured"]["toolCalls"]
                .as_array()
                .filter(|_| part["name"] == "execute")
            else {
                join = false;
                continue;
            };
            let dedicated = !calls.is_empty()
                && calls.iter().all(nested_call)
                && !display_state(state).separate()
                && state["structured"]["error"] != true;
            if !dedicated {
                join = false;
            }
            for (nested, call) in calls.iter().enumerate() {
                if !nested_call(call) {
                    join = false;
                    continue;
                }
                let status = display_state(call);
                emit(
                    index,
                    position,
                    Call {
                        message: id,
                        part: part_id,
                        nested: Some(nested),
                        record: call,
                        state: status,
                        span: span(call),
                    },
                    join && !status.separate(),
                );
                join = grouping && !status.separate();
            }
            join &= dedicated;
        }
        join &= message["finish"] == "tool-calls"
            && message["error"].is_null()
            && message["retry"].is_null()
            && message["reroutes"].as_array().is_none_or(Vec::is_empty);
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Summary {
    count: usize,
    running: usize,
    stopped: usize,
    reused: usize,
    elapsed: Option<(u64, u64)>,
    issue: Option<(&'static str, String)>,
    has_read: bool,
    has_search: bool,
    pub(crate) nested: Option<usize>,
}

impl Summary {
    fn add(&mut self, call: Call<'_>) {
        self.elapsed = match (self.elapsed, call.span) {
            (_, span) if self.count == 0 => span,
            (Some((start, end)), Some((from, to))) => Some((start.min(from), end.max(to))),
            _ => None,
        };
        if self.count == 0 {
            self.nested = call.nested;
        }
        if call.search() {
            self.has_search = true;
        } else {
            self.has_read = true;
        }
        self.count += 1;
        self.running += usize::from(call.state == State::Running);
        self.stopped += usize::from(call.state == State::Budget);
        self.reused += usize::from(call.state == State::Reused);
        if call.state.separate() {
            self.issue = Some((
                call.state.label(),
                terminal::trim_cells(&terminal::safe(call.error().unwrap_or_default()), 120),
            ));
        }
    }
    pub(crate) fn text(&self) -> (String, String, crate::style::Color) {
        if let Some((kind, reason)) = &self.issue {
            let cause = if reason.is_empty() {
                String::new()
            } else {
                format!(" · {reason}")
            };
            return (
                format!("Session history · {kind}{cause}"),
                String::new(),
                chrome::ERROR,
            );
        }
        let only_stopped = self.running == 0 && self.stopped == self.count && self.count > 0;
        let mixed = self.has_read && self.has_search;
        let label = if only_stopped {
            if self.has_read {
                "History lookup"
            } else {
                "History search"
            }
        } else if mixed {
            "Session history"
        } else if self.has_read {
            if self.running > 0 {
                "Reading session history"
            } else {
                "Read session history"
            }
        } else if self.running > 0 {
            "Searching session history"
        } else {
            "Searched session history"
        };
        let mut name = format!("{label} · {}", total(self.count, "call"));
        if let Some((start, end)) = self.elapsed {
            name.push_str(&format!(" · {}", duration(end - start)));
        }
        let (mut status, ink) = if self.running > 0 {
            let mut text = String::from("Running");
            if self.stopped > 0 {
                text.push_str(&format!(" · {} limited", self.stopped));
            }
            (text, chrome::INFO)
        } else if only_stopped {
            let text = if self.count == 1 {
                "Limit reached".to_owned()
            } else {
                format!("{} limited", self.stopped)
            };
            (text, chrome::WARNING)
        } else if self.stopped > 0 {
            (format!("{} limited", self.stopped), chrome::WARNING)
        } else {
            ("Done".to_owned(), chrome::SUCCESS)
        };
        if self.reused > 0 {
            status.push_str(&format!(" · {} reused", self.reused));
        }
        (name, status, ink)
    }
}

#[derive(Default, Clone, PartialEq, Eq)]
pub(crate) struct Rows(BTreeMap<usize, Vec<Summary>>);
impl Rows {
    pub(crate) fn at(&self, part: usize) -> Option<&[Summary]> {
        self.0.get(&part).map(Vec::as_slice)
    }
    pub(crate) fn bytes(&self) -> usize {
        self.0
            .values()
            .map(|items| {
                size_of::<(usize, Vec<Summary>)>()
                    + items.capacity() * size_of::<Summary>()
                    + items
                        .iter()
                        .filter_map(|item| item.issue.as_ref())
                        .map(|(_, s)| s.capacity())
                        .sum::<usize>()
            })
            .sum()
    }
}

pub(crate) fn project(messages: &[&Value], grouping: bool) -> Vec<Option<Rc<Rows>>> {
    let mut rows = vec![None; messages.len()];
    let mut last: Option<(usize, usize)> = None;
    visit(
        messages,
        |index, position, call, join| {
            let part = &messages[index]["content"][position];
            if call.nested.is_some()
                && (display_state(&part["state"]).separate()
                    || part["state"]["structured"]["error"] == true
                    || part["state"]["structured"]["toolCalls"]
                        .as_array()
                        .is_some_and(|calls| !calls.iter().all(nested_call)))
            {
                last = None;
                return;
            }
            let slot = Rc::make_mut(rows[index].get_or_insert_with(|| Rc::new(Rows::default())))
                .0
                .entry(position)
                .or_default();
            if let Some((m, p)) = last.filter(|_| join) {
                let previous = Rc::make_mut(rows[m].as_mut().unwrap())
                    .0
                    .get_mut(&p)
                    .unwrap()
                    .last_mut()
                    .unwrap();
                previous.add(call);
            } else {
                let mut summary = Summary::default();
                summary.add(call);
                slot.push(summary);
                last = Some((index, position));
            }
        },
        grouping,
    );
    rows
}

fn total(n: usize, kind: &str) -> String {
    format!("{n} {kind}{}", if n == 1 { "" } else { "s" })
}

fn message_sig(message: Option<&Value>) -> u64 {
    let Some(message) = message else {
        return 0;
    };
    let mut hasher = DefaultHasher::new();
    field(message, "id").hash(&mut hasher);
    field(message, "type").hash(&mut hasher);
    field(message, "finish").hash(&mut hasher);
    let parts = message["content"].as_array();
    parts.map(Vec::len).hash(&mut hasher);
    if let Some(last) = parts.and_then(|items| items.last()) {
        field(last, "id").hash(&mut hasher);
        let state = &last["state"];
        field(state, "status").hash(&mut hasher);
        let structured = &state["structured"];
        field(structured, "stop").hash(&mut hasher);
        field(structured, "lookup").hash(&mut hasher);
        structured["found"].as_bool().hash(&mut hasher);
        structured["toolCalls"]
            .as_array()
            .map(Vec::len)
            .hash(&mut hasher);
    }
    hasher.finish()
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct SourceStamp {
    transcript_revision: u64,
    messages_len: usize,
    first_sig: u64,
    last_sig: u64,
    recall_revision: u64,
    recall_len: usize,
    grouping: bool,
}

impl SourceStamp {
    pub(super) fn capture(app: &App) -> Self {
        let messages = &app.transcript.messages;
        let entries = &app.recall.entries;
        Self {
            transcript_revision: app.transcript.revision(),
            messages_len: messages.len(),
            first_sig: message_sig(messages.first()),
            last_sig: message_sig(messages.last()),
            recall_revision: app.recall.revision(),
            recall_len: entries.len(),
            grouping: app.settings.grouping(),
        }
    }
}

struct Entry {
    message: String,
    part: String,
    nested_index: Option<usize>,
    nested_id: Option<String>,
    is_search: bool,
    term_display: String,
    term_key: String,
    input_message_id: Option<String>,
    input_before: bool,
    input_offset: Option<u64>,
    state: State,
    outcome: &'static str,
    span: Option<(u64, u64)>,
    matched_message_id: Option<String>,
    role: Option<String>,
    lookup: Option<String>,
    stop: Option<String>,
    reason: Option<String>,
    structured_has_before: bool,
    structured_next: Option<u64>,
    error: Option<String>,
}

impl Entry {
    fn from_call(call: Call<'_>) -> Self {
        let input = &call.record["input"];
        let result = &call.record["structured"];
        Self {
            message: bounded_text(call.message, MAX_ID_CELLS),
            part: bounded_text(call.part, MAX_ID_CELLS),
            nested_index: call.nested,
            nested_id: call.nested_id().map(|id| bounded_text(id, MAX_ID_CELLS)),
            is_search: call.search(),
            term_display: bounded_text(call.term_raw(), MAX_TERM_CELLS),
            term_key: fingerprint(call.key().as_bytes()),
            input_message_id: call
                .input_message_id()
                .map(|id| bounded_text(id, MAX_ID_CELLS)),
            input_before: field(input, "before").is_some(),
            input_offset: input["offset"].as_u64(),
            state: call.state,
            outcome: call.outcome(),
            span: call.span,
            matched_message_id: field(result, "messageID").map(|id| bounded_text(id, MAX_ID_CELLS)),
            role: field(result, "role").map(|role| bounded_text(role, MAX_ID_CELLS)),
            lookup: field(result, "lookup").map(|lookup| bounded_text(lookup, MAX_ID_CELLS)),
            stop: field(result, "stop").map(|stop| bounded_text(stop, MAX_ID_CELLS)),
            reason: field(result, "reason").map(|reason| bounded_text(reason, MAX_DETAIL_CELLS)),
            structured_has_before: field(result, "before").is_some(),
            structured_next: result["next"].as_u64(),
            error: call.error().map(|err| bounded_text(err, MAX_DETAIL_CELLS)),
        }
    }

    fn bytes(&self) -> usize {
        size_of::<Self>()
            + self.message.capacity()
            + self.part.capacity()
            + opt_string_bytes(&self.nested_id)
            + self.term_display.capacity()
            + self.term_key.capacity()
            + opt_string_bytes(&self.input_message_id)
            + opt_string_bytes(&self.matched_message_id)
            + opt_string_bytes(&self.role)
            + opt_string_bytes(&self.lookup)
            + opt_string_bytes(&self.stop)
            + opt_string_bytes(&self.reason)
            + opt_string_bytes(&self.error)
    }

    fn call_key(&self) -> CallKey {
        CallKey {
            message: self.message.clone(),
            part: self.part.clone(),
            nested: self.nested_index.map(|index| match &self.nested_id {
                Some(id) => NestedId::Invocation(id.clone()),
                None => NestedId::Index(index),
            }),
        }
    }

    fn matches_key(&self, key: &CallKey) -> bool {
        self.message == key.message
            && self.part == key.part
            && match (&key.nested, self.nested_index, &self.nested_id) {
                (None, None, _) => true,
                (Some(NestedId::Invocation(id)), Some(_), Some(actual)) => id == actual,
                (Some(NestedId::Index(index)), Some(actual), None) => *index == actual,
                _ => false,
            }
    }

    fn overview_label(&self) -> &str {
        if self.is_search {
            if self.term_display.is_empty() {
                "History search"
            } else {
                &self.term_display
            }
        } else if self.input_message_id.is_some() {
            "Message lookup"
        } else {
            "History"
        }
    }

    fn attempt_reference(&self) -> String {
        let mut id = self.part.clone();
        if let Some(index) = self.nested_index {
            id.push_str(&format!(" · execute #{}", index + 1));
        }
        id
    }
}

struct Group {
    calls: Vec<Entry>,
}

pub(super) struct Snapshot {
    groups: Vec<Group>,
}

impl Snapshot {
    pub(super) fn scan(app: &App) -> Self {
        let sequence = crate::recall::Sequence::new(app);
        let messages = (0..sequence.len())
            .map(|n| sequence.get(n))
            .collect::<Vec<_>>();
        let mut groups: Vec<Group> = Vec::new();
        visit(
            &messages,
            |_, _, call, join| {
                let entry = Entry::from_call(call);
                if join && let Some(group) = groups.last_mut() {
                    group.calls.push(entry);
                } else {
                    groups.push(Group { calls: vec![entry] });
                }
            },
            app.settings.grouping(),
        );
        Self { groups }
    }

    pub(super) fn bytes(&self) -> usize {
        size_of::<Self>()
            + self.groups.capacity() * size_of::<Group>()
            + self
                .groups
                .iter()
                .map(|group| {
                    group.calls.capacity() * size_of::<Entry>()
                        + group.calls.iter().map(Entry::bytes).sum::<usize>()
                })
                .sum::<usize>()
    }

    pub(super) fn latest_group_key(&self) -> Option<CallKey> {
        self.groups
            .last()
            .and_then(|group| group.calls.first())
            .map(Entry::call_key)
    }

    pub(super) fn resolve_raw_target(&self, raw: (String, String, Option<usize>)) -> CallKey {
        let (message, part, nested) = raw;
        let message = bounded_text(&message, MAX_ID_CELLS);
        let part = bounded_text(&part, MAX_ID_CELLS);
        let nested = nested.map(|index| {
            self.groups
                .iter()
                .flat_map(|group| &group.calls)
                .find(|entry| {
                    entry.message == message
                        && entry.part == part
                        && entry.nested_index == Some(index)
                })
                .and_then(|entry| entry.nested_id.clone())
                .map_or(NestedId::Index(index), NestedId::Invocation)
        });
        CallKey {
            message,
            part,
            nested,
        }
    }

    fn find_group(&self, key: &CallKey) -> Option<usize> {
        self.groups
            .iter()
            .position(|group| group.calls.iter().any(|entry| entry.matches_key(key)))
    }
}

fn aggregate_outcomes(entries: &[&Entry]) -> String {
    let mut counts: Vec<(&'static str, usize)> = Vec::new();
    for entry in entries {
        if let Some((_, count)) = counts.iter_mut().find(|(label, _)| *label == entry.outcome) {
            *count += 1;
        } else {
            counts.push((entry.outcome, 1));
        }
    }
    let multiple = counts.len() > 1;
    counts
        .into_iter()
        .map(|(label, count)| {
            if multiple && count > 1 {
                format!("{label} ×{count}")
            } else {
                label.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Clone, Default, Eq, PartialEq)]
pub(super) struct Reader {
    pub(super) target: Option<CallKey>,
    pub(super) term: Option<String>,
    pub(super) detail: Option<CallKey>,
    pub(super) other_groups_open: bool,
}

impl Reader {
    pub(super) fn inside(&self) -> bool {
        self.term.is_some() || self.detail.is_some()
    }

    pub(super) fn list(&self, snapshot: &Snapshot) -> List {
        let mut list = List::new("Session history");
        let selected_index = match &self.target {
            Some(target) => snapshot.find_group(target),
            None => snapshot.groups.len().checked_sub(1),
        };
        let Some(selected_index) = selected_index else {
            list.note = if self.target.is_some() {
                "This recorded activity is no longer loaded.".into()
            } else {
                "No recorded history calls in this view.".into()
            };
            return list;
        };
        let selected = &snapshot.groups[selected_index];
        let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
        let mut terms: Vec<Vec<&Entry>> = Vec::new();
        for entry in &selected.calls {
            let at = *seen.entry(entry.term_key.as_str()).or_insert_with(|| {
                terms.push(Vec::new());
                terms.len() - 1
            });
            terms[at].push(entry);
        }

        if let Some(current_term) = &self.term {
            let Some(group) = terms
                .iter()
                .find(|group| group[0].term_key == *current_term)
            else {
                list.note = "This recorded activity is no longer loaded.".into();
                return list;
            };
            if let Some(detail_key) = &self.detail {
                let Some(entry) = group
                    .iter()
                    .copied()
                    .find(|entry| entry.matches_key(detail_key))
                else {
                    list.note = "This recorded activity is no longer loaded.".into();
                    return list;
                };
                list.note = format!("{} · {}", entry.overview_label(), entry.outcome);
                if entry.state == State::Budget {
                    list.items
                        .push(Item::warning("History lookup limit reached"));
                    list.items
                        .push(Item::info("No new scan ran for this call."));
                }
                list.items
                    .push(Item::info(format!("Source message · {}", entry.message)));
                list.items
                    .push(Item::info(format!("Tool part · {}", entry.part)));
                if let Some(index) = entry.nested_index {
                    if let Some(call_id) = &entry.nested_id {
                        list.items
                            .push(Item::info(format!("Nested invocation · {call_id}")));
                    }
                    list.items
                        .push(Item::info(format!("Execute call · #{}", index + 1)));
                }
                if let Some((from, to)) = entry.span {
                    list.items
                        .push(Item::info(format!("Elapsed · {}", duration(to - from))));
                }
                if let Some(msg_id) = &entry.input_message_id {
                    list.items
                        .push(Item::info(format!("Requested message · {msg_id}")));
                }
                if entry.input_before {
                    list.items.push(Item::info("Page · older"));
                }
                if let Some(offset) = entry.input_offset {
                    list.items
                        .push(Item::info(format!("Offset · {offset} bytes")));
                }
                for (value, label) in [
                    (entry.matched_message_id.as_deref(), "Message"),
                    (entry.role.as_deref(), "Role"),
                    (entry.lookup.as_deref(), "Lookup"),
                    (entry.stop.as_deref(), "Stop"),
                    (entry.reason.as_deref(), "Reason"),
                ] {
                    if let Some(text) = value {
                        list.items.push(Item::info(format!("{label} · {text}")));
                    }
                }
                if entry.structured_has_before {
                    list.items.push(Item::info("Older page · available"));
                }
                if let Some(next) = entry.structured_next {
                    list.items
                        .push(Item::info(format!("Next offset · {next} bytes")));
                }
                if let Some(error) = &entry.error {
                    list.items.push(Item::info(format!("Error · {error}")));
                }
                return list;
            }
            list.note = format!(
                "{} · {} · {}",
                group[0].overview_label(),
                total(group.len(), "call"),
                aggregate_outcomes(group)
            );
            for entry in group {
                let page = if entry.input_before { " · older" } else { "" };
                list.items.push(Item::new(
                    format!(
                        "{} · {}{page} · {}",
                        entry.overview_label(),
                        entry.outcome,
                        entry.attempt_reference()
                    ),
                    Pick::Call(entry.call_key()),
                ));
            }
            return list;
        }

        let count = selected.calls.len();
        let searches = terms.iter().filter(|group| group[0].is_search).count();
        let reads = terms
            .iter()
            .filter(|group| !group[0].is_search && group[0].input_message_id.is_some())
            .count();
        list.note = match (searches, reads) {
            (0, r) if r > 0 => format!(
                "Selected group · {} · {}",
                total(count, "call"),
                total(r, "message read")
            ),
            (s, r) if r > 0 => format!(
                "Selected group · {} · {} · {}",
                total(count, "call"),
                total(s, "search term"),
                total(r, "message read")
            ),
            (s, _) => format!(
                "Selected group · {} · {}",
                total(count, "call"),
                total(s, "search term")
            ),
        };
        for group in &terms {
            let first = group[0];
            list.items.push(Item::new(
                format!(
                    "{} · {} · {}",
                    first.overview_label(),
                    total(group.len(), "call"),
                    aggregate_outcomes(group)
                ),
                Pick::Term(first.term_key.clone()),
            ));
        }
        let other_count = snapshot.groups.len().saturating_sub(1);
        if other_count > 0 {
            let arrow = if self.other_groups_open { "▾" } else { "▸" };
            list.items.push(Item::new(
                format!("{arrow} Other groups · {other_count} · loaded"),
                Pick::OtherGroups,
            ));
            if self.other_groups_open {
                for (index, group) in snapshot.groups.iter().enumerate().rev() {
                    if index == selected_index {
                        continue;
                    }
                    let Some(first) = group.calls.first() else {
                        continue;
                    };
                    let refs = group.calls.iter().collect::<Vec<_>>();
                    list.items.push(Item::new(
                        format!(
                            "{} · {} · {}",
                            first.overview_label(),
                            total(group.calls.len(), "call"),
                            aggregate_outcomes(&refs)
                        ),
                        Pick::Group(first.call_key()),
                    ));
                }
            }
        }
        list
    }
}
