use super::{
    App,
    destinations::fingerprint,
    inspection::{Item, List, Pick},
};
use crate::{chrome, message::duration, terminal, wire::field};
use serde_json::Value;
use std::{collections::BTreeMap, rc::Rc};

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
            Self::Budget => "Budget reached",
            Self::Failed => "Failed",
            Self::Interrupted => "Interrupted",
            Self::Unknown => "Unknown",
        }
    }
    fn separate(self) -> bool {
        matches!(self, Self::Failed | Self::Interrupted | Self::Unknown)
    }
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
    fn provenance(&self) -> String {
        let mut id = format!("{} / {}", self.message, self.part);
        if let Some(index) = self.nested {
            id.push_str(&format!(" / execute #{}", index + 1));
            if let Some(call) = field(self.record, "id") {
                id.push_str(" · ");
                id.push_str(call);
            }
        }
        id
    }
    fn term(&self) -> &str {
        let input = &self.record["input"];
        field(input, "search")
            .or_else(|| field(input, "messageID"))
            .unwrap_or("History")
    }
    fn key(&self) -> String {
        let mut key = if self.search() {
            String::from("search:")
        } else {
            String::from("read:")
        };
        if self.search() {
            key.extend(
                self.term()
                    .chars()
                    .flat_map(char::to_lowercase)
                    .map(|c| if c == 'ς' { 'σ' } else { c }),
            );
        } else {
            key.push_str(self.term());
        }
        key
    }
    fn search(&self) -> bool {
        field(&self.record["input"], "search").is_some()
    }
    fn error(&self) -> Option<&str> {
        let error = &self.record["error"];
        field(error, "message").or_else(|| error.as_str())
    }
    fn outcome(&self) -> &str {
        let result = &self.record["structured"];
        if self.state == State::Done {
            match result["found"].as_bool() {
                Some(true) => return "Found",
                Some(false) if field(result, "before").is_some() => return "Unfinished",
                Some(false) => return "No match",
                None => {}
            }
        }
        self.state.label()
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
    read: bool,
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
            self.read = !call.search();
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
        let label = if self.read {
            "Read session history"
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
            ("Running".to_owned(), chrome::INFO)
        } else if self.stopped > 0 {
            (format!("{} budget stops", self.stopped), chrome::WARNING)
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

#[derive(Default)]
pub(super) struct Reader {
    pub(super) target: Option<(String, String, Option<usize>)>,
    pub(super) term: Option<String>,
    pub(super) detail: Option<String>,
}
impl Reader {
    pub(super) fn list(&self, app: &App) -> List {
        let sequence = crate::recall::Sequence::new(app);
        let messages = (0..sequence.len())
            .map(|n| sequence.get(n))
            .collect::<Vec<_>>();
        let mut calls = Vec::new();
        let mut start = 0;
        let mut selected = None;
        visit(
            &messages,
            |_, _, call, join| {
                if !join {
                    start = calls.len();
                }
                if self.target.as_ref().is_some_and(|(id, part, nested)| {
                    id == call.message && part == call.part && *nested == call.nested
                }) {
                    selected = Some(start);
                }
                calls.push((start, call));
            },
            app.settings.grouping(),
        );
        let mut list = List::new("Session history");
        let mut seen = BTreeMap::new();
        let mut groups: Vec<Vec<Call<'_>>> = Vec::new();
        for (_, call) in calls
            .iter()
            .filter(|(at, _)| *at == selected.unwrap_or(start))
        {
            let at = seen.entry(call.key()).or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
            groups[*at].push(*call);
        }
        if self.target.is_some() && selected.is_none() {
            list.note = "This recorded activity is no longer loaded.".into();
            return list;
        }
        if groups.is_empty() {
            list.note = "No recorded history calls in this view.".into();
            return list;
        }
        let count = groups.iter().map(Vec::len).sum();
        let searches = groups.iter().filter(|group| group[0].search()).count();
        list.note = format!(
            "{} · {}",
            total(count, "call"),
            total(searches, "search term")
        );
        let mut terms = Vec::new();
        for group in groups {
            let first = group[0];
            let key = fingerprint(first.key().as_bytes());
            if let Some(current) = &self.term {
                if current != &key {
                    continue;
                }
                for call in group {
                    let reference = call.provenance();
                    if let Some(detail) = &self.detail {
                        if detail != &reference {
                            continue;
                        }
                        list.note = format!("{} · {}", call.term(), call.outcome());
                        list.items.push(Item::info(reference));
                        if let Some((from, to)) = call.span {
                            list.items
                                .push(Item::info(format!("Elapsed · {}", duration(to - from))));
                        }
                        let result = &call.record["structured"];
                        for (field_name, label) in [
                            ("messageID", "Message"),
                            ("role", "Role"),
                            ("lookup", "Lookup"),
                            ("stop", "Stop"),
                            ("reason", "Reason"),
                        ] {
                            if let Some(text) = field(result, field_name) {
                                list.items.push(Item::info(format!("{label} · {text}")));
                            }
                        }
                        if let Some(offset) = call.record["input"]["offset"].as_u64() {
                            list.items
                                .push(Item::info(format!("Offset · {offset} bytes")));
                        }
                        if let Some(error) = call.error() {
                            list.items.push(Item::info(terminal::trim_cells(
                                &terminal::safe(error),
                                256,
                            )));
                        }
                    } else {
                        let page = if call.record["input"]["before"].is_string() {
                            " · older"
                        } else {
                            ""
                        };
                        list.items.push(Item::new(
                            format!("{} · {}{page} · {reference}", call.term(), call.outcome()),
                            Pick::Call(reference),
                        ));
                    }
                }
                break;
            }
            terms.push(Item::new(
                format!(
                    "{}  ·  {}  ·  {}",
                    first.term(),
                    total(group.len(), "call"),
                    first.outcome()
                ),
                Pick::Term(key),
            ));
        }
        list.items.extend(terms);
        if self.term.is_none() {
            for (at, call) in calls
                .iter()
                .enumerate()
                .rev()
                .filter(|(i, (s, _))| *i == *s && *s != selected.unwrap_or(start))
                .map(|(i, (_, c))| (i, c))
            {
                let number = calls[at..].iter().take_while(|(s, _)| *s == at).count();
                list.items.push(Item::new(
                    format!("Other burst · {} · {}", total(number, "call"), call.term()),
                    Pick::Burst(call.message.into(), call.part.into(), call.nested),
                ));
            }
        }
        list
    }
}
