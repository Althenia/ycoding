mod child;
mod items;
mod snapshot;

use crate::Fault;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};

pub use snapshot::history;

#[derive(Default)]
pub struct Projection {
    threads: HashMap<String, Thread>,
    children: HashMap<String, child::Child>,
}

#[derive(Default)]
struct Thread {
    agent_path: Option<String>,
    epoch: Option<String>,
    sequence: Option<u64>,
    recent: VecDeque<String>,
    status: Option<Value>,
    pending: HashMap<String, Value>,
    inputs: HashMap<String, String>,
    steps: HashMap<String, Step>,
    work_links: HashMap<String, String>,
    shells: HashMap<String, String>,
    execution: Option<Execution>,
    current_step: Option<String>,
    turns: HashMap<String, Turn>,
    order: Vec<String>,
}

#[derive(Default)]
struct Execution {
    app_turn: Option<String>,
    last_step: Option<String>,
    continuation: Option<String>,
}

struct Step {
    created: i64,
    turn: Option<String>,
    tools: HashMap<String, items::Tool>,
}

struct Turn {
    id: String,
    created: Option<i64>,
    terminal: Option<Terminal>,
    items: Vec<Item>,
}

struct Terminal {
    status: &'static str,
    completed: Option<i64>,
    error: Option<Value>,
}

struct Item {
    value: Value,
    completed: bool,
}

struct Emit<'a> {
    thread: &'a str,
    time: i64,
    frames: &'a mut Vec<Value>,
}

impl Projection {
    pub fn set_agent_path(&mut self, thread: &str, path: String) {
        self.threads
            .entry(thread.to_owned())
            .or_default()
            .agent_path = Some(path);
    }

    pub fn forget(&mut self, id: &str) {
        self.threads.remove(id);
        self.children.remove(id);
        for child in self.children.values_mut() {
            child.forget_parent(id);
        }
    }

    pub fn turns(&self, thread_id: &str) -> Vec<Value> {
        self.threads
            .get(thread_id)
            .map_or_else(Vec::new, Thread::turns)
    }

    pub fn live_decision_turn(
        &self,
        thread_id: &str,
        tool: Option<(&str, &str)>,
    ) -> Option<(&str, Option<String>)> {
        let thread = self.threads.get(thread_id)?;
        let execution = thread.execution.as_ref()?;
        let linked = |assistant: &str| {
            let turn = thread.steps.get(assistant)?.turn.as_deref()?;
            (turn != assistant || execution.app_turn.as_deref() == Some(turn)).then_some(turn)
        };
        let (turn, item) = if let Some((assistant, call)) = tool {
            if thread.current_step.as_deref() != Some(assistant) {
                return None;
            }
            let tracked = thread.steps.get(assistant)?.tools.get(call)?;
            if tracked.ran.is_none() || tracked.completed.is_some() {
                return None;
            }
            (linked(assistant)?, Some(items::tool_id(assistant, call)))
        } else {
            let turn = execution
                .app_turn
                .as_deref()
                .or_else(|| linked(execution.last_step.as_deref()?))?;
            (turn, None)
        };
        thread
            .turns
            .get(turn)?
            .terminal
            .is_none()
            .then_some((turn, item))
    }

    pub fn event(&mut self, thread_id: &str, event: &Value) -> Result<Vec<Value>, Fault> {
        let name = string(event, "type")?;
        if name == "log.synced" {
            if string(event, "aggregateID")? != thread_id {
                return Err(Fault::invalid(
                    "native sync marker belongs to another session",
                ));
            }
            return Ok(Vec::new());
        }
        let data = &event["data"];
        let durable = event.get("durable").filter(|value| !value.is_null());
        if (durable.is_some() && string(&event["durable"], "aggregateID")? != thread_id)
            || data
                .get("sessionID")
                .is_some_and(|id| id.as_str() != Some(thread_id))
        {
            return Err(Fault::invalid("native event belongs to another session"));
        }
        let epoch = string(event, "sourceEpoch")?;
        let id = string(event, "id")?;
        let time = millis(&event["created"])
            .ok_or_else(|| Fault::invalid("invalid native event timestamp"))?;
        let state = self.threads.entry(thread_id.to_owned()).or_default();
        if state
            .epoch
            .as_deref()
            .is_some_and(|previous| previous != epoch)
        {
            return Err(Fault::invalid("native event source changed"));
        }
        let seq = durable.map(|d| sequence(&d["seq"])).transpose()?;
        if seq.is_some_and(|seq| state.sequence.is_some_and(|previous| previous >= seq))
            || (seq.is_none() && state.recent.iter().any(|previous| previous == id))
        {
            return Ok(Vec::new());
        }
        let mut frames = Vec::new();
        let out = &mut Emit {
            thread: thread_id,
            time,
            frames: &mut frames,
        };
        if name == "session.task.updated" {
            child::update(&mut self.children, thread_id, id, &data["change"], time)?;
        } else {
            state.event(name, id, data, out)?;
        }
        state.epoch.get_or_insert_with(|| epoch.to_owned());
        if let Some(seq) = seq {
            state.sequence = Some(seq);
        } else {
            if state.recent.len() == 1024 {
                state.recent.pop_front();
            }
            state.recent.push_back(id.to_owned());
        }
        child::flush(
            &mut self.threads,
            &mut self.children,
            thread_id,
            &mut frames,
        );
        Ok(frames)
    }
}

impl Thread {
    fn event(
        &mut self,
        name: &str,
        id: &str,
        data: &Value,
        out: &mut Emit<'_>,
    ) -> Result<(), Fault> {
        match name {
            "session.input.admitted" => {
                if data["input"]["type"] == "user" {
                    self.pending.insert(
                        string(data, "inputID")?.to_owned(),
                        data["input"]["data"].clone(),
                    );
                }
            }
            "session.input.withdrawn" => {
                self.pending.remove(string(data, "inputID")?);
            }
            "session.input.promoted" => {
                let id = string(data, "inputID")?;
                if let Some(user) = self.pending.remove(id) {
                    let item = items::user(id, &user)?;
                    let turn = self.user_turn(id, &user, false);
                    if let Some(execution) = self.execution.as_mut()
                        && execution.app_turn.is_none()
                    {
                        let same_turn = execution
                            .last_step
                            .as_ref()
                            .and_then(|step| self.steps.get(step))
                            .and_then(|step| step.turn.as_ref())
                            == Some(&turn);
                        if !same_turn {
                            execution.last_step = None;
                            execution.continuation = None;
                        }
                    }
                    self.start(&turn, out.time, out).put(item, true, out);
                } else if let Some(execution) = self.execution.as_mut()
                    && execution.app_turn.is_none()
                {
                    execution.last_step = None;
                    execution.continuation = None;
                }
            }
            "session.input.consumed" => {
                let ids = data["inputIDs"]
                    .as_array()
                    .ok_or_else(|| Fault::invalid("invalid consumed input IDs"))?;
                let mut roots = ids
                    .iter()
                    .map(|id| id.as_str().and_then(|id| self.inputs.get(id)));
                if let (Some(Some(root)), Some(step)) = (
                    roots.next(),
                    self.current_step
                        .as_ref()
                        .and_then(|id| self.steps.get_mut(id)),
                ) && roots.all(|id| id == Some(root))
                    && step.turn.is_none()
                    && self
                        .turns
                        .get(root)
                        .is_some_and(|turn| turn.terminal.is_none())
                {
                    step.turn = Some(root.clone());
                }
            }
            "session.work.completed" => {
                self.work_links.insert(
                    string(data, "assistantMessageID")?.to_owned(),
                    string(data, "inputID")?.to_owned(),
                );
            }
            "session.execution.started" => {
                let app_turn = bound_turn(data)?;
                if let Some(id) = &app_turn {
                    self.start(id, out.time, out);
                }
                self.execution = Some(Execution {
                    app_turn,
                    ..Execution::default()
                });
                self.current_step = None;
            }
            "session.execution.succeeded"
            | "session.execution.failed"
            | "session.execution.interrupted" => {
                let error = if name.ends_with(".failed") {
                    Some(turn_error(&data["error"])?)
                } else {
                    None
                };
                let status = match name {
                    "session.execution.failed" => "failed",
                    "session.execution.interrupted" => "interrupted",
                    _ => "completed",
                };
                let app_turn = bound_turn(data)?;
                let execution = self.execution.take();
                let bound = app_turn.or_else(|| {
                    execution
                        .as_ref()
                        .and_then(|execution| execution.app_turn.clone())
                });
                let terminal = Terminal {
                    status,
                    completed: Some(out.time),
                    error,
                };
                if let Some(id) = bound {
                    self.record_turn(&id, None).settle(terminal, out);
                } else if let Some(step) = execution.and_then(|execution| execution.last_step)
                    && let Some((id, created)) = self.resolve_step(&step)
                {
                    self.start(&id, created, out).settle(terminal, out);
                }
                self.current_step = None;
            }
            "session.step.started" => {
                let id = string(data, "assistantMessageID")?;
                self.current_step = Some(id.to_owned());
                let continuation = self.execution.as_mut().and_then(|execution| {
                    execution.last_step = Some(id.to_owned());
                    execution
                        .app_turn
                        .clone()
                        .or_else(|| execution.continuation.take())
                });
                self.steps.entry(id.to_owned()).or_insert(Step {
                    created: out.time,
                    turn: continuation,
                    tools: HashMap::new(),
                });
            }
            "session.step.ended" | "session.step.failed" => {
                let id = string(data, "assistantMessageID")?;
                if self.current_step.as_deref() == Some(id) {
                    self.current_step = None;
                    if let Some(execution) = self.execution.as_mut() {
                        execution.continuation = if data["finish"] == "tool-calls" {
                            self.steps
                                .get(id)
                                .and_then(|step| step.turn.clone())
                                .filter(|turn| turn != id)
                        } else {
                            None
                        };
                    }
                }
            }
            "session.text.started" | "session.text.delta" | "session.text.ended" => {
                self.text(name, data, out)?
            }
            "session.reasoning.ended" => self.summary(data, out)?,
            "session.tool.input.started"
            | "session.tool.called"
            | "session.tool.progress"
            | "session.tool.success"
            | "session.tool.failed" => self.tool(name, data, out)?,
            "session.shell.started" | "session.shell.ended" => self.shell(name, data, out)?,
            "session.file-change.recorded" => {
                let change = &data["change"];
                let item = items::file_item(
                    id,
                    vec![items::file_change(
                        string(change, "path")?,
                        string(change, "patch")?,
                        "update",
                    )],
                );
                let turn = self.start(id, out.time, out);
                turn.put(item, true, out);
                turn.diff(out);
                turn.settle(
                    Terminal {
                        status: "completed",
                        completed: Some(out.time),
                        error: None,
                    },
                    out,
                );
            }
            "session.status" | "session.idle" => {
                let status = if name == "session.idle" {
                    "idle"
                } else {
                    string(&data["status"], "type")?
                };
                let status = match status {
                    "idle" => json!({"type":"idle"}),
                    "busy" | "retry" => json!({"type":"active","activeFlags":[]}),
                    _ => return Ok(()),
                };
                if self.status.as_ref() != Some(&status) {
                    out.frames.push(notification(
                        "thread/status/changed",
                        json!({"threadId":out.thread,"status":status}),
                    ));
                    self.status = Some(status);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn user_turn(&mut self, id: &str, user: &Value, history: bool) -> String {
        let root = user["metadata"]["appServerTurnID"]
            .as_str()
            .and_then(|turn| self.inputs.get(turn).filter(|root| root.as_str() == turn))
            .filter(|turn| {
                self.turns
                    .get(turn.as_str())
                    .is_some_and(|turn| history || turn.terminal.is_none())
            })
            .map_or_else(|| id.to_owned(), Clone::clone);
        self.inputs.insert(id.to_owned(), root.clone());
        root
    }

    fn resolve_step(&mut self, id: &str) -> Option<(String, i64)> {
        let step = self.steps.get_mut(id)?;
        let turn = step.turn.get_or_insert_with(|| id.to_owned());
        Some((turn.clone(), step.created))
    }

    fn start(&mut self, id: &str, created: i64, out: &mut Emit<'_>) -> &mut Turn {
        use std::collections::hash_map::Entry;
        match self.turns.entry(id.to_owned()) {
            Entry::Occupied(turn) => turn.into_mut(),
            Entry::Vacant(slot) => {
                self.order.push(id.to_owned());
                let turn = slot.insert(Turn::new(id, Some(created)));
                out.frames.push(notification(
                    "turn/started",
                    json!({"threadId":out.thread,"turn":turn.wire()}),
                ));
                turn
            }
        }
    }

    fn record_turn(&mut self, id: &str, created: Option<i64>) -> &mut Turn {
        self.turns.entry(id.to_owned()).or_insert_with(|| {
            self.order.push(id.to_owned());
            Turn::new(id, created)
        })
    }

    fn turns(&self) -> Vec<Value> {
        self.order
            .iter()
            .filter_map(|id| self.turns.get(id))
            .map(Turn::wire)
            .collect()
    }

    fn text(&mut self, name: &str, data: &Value, out: &mut Emit<'_>) -> Result<(), Fault> {
        let assistant = string(data, "assistantMessageID")?;
        let ordinal = sequence(&data["ordinal"])?;
        let id = items::text_id(assistant, ordinal);
        if name == "session.text.delta" {
            let delta = string(data, "delta")?;
            if let Some(turn) = self
                .steps
                .get(assistant)
                .and_then(|step| step.turn.as_ref())
                .and_then(|id| self.turns.get_mut(id))
                && let Some(item) = turn
                    .items
                    .iter_mut()
                    .find(|item| item.value["id"] == id && !item.completed)
            {
                let mut text = string(&item.value, "text")?.to_owned();
                text.push_str(delta);
                item.value["text"] = json!(text);
                out.frames.push(notification(
                    "item/agentMessage/delta",
                    json!({"threadId":out.thread,"turnId":turn.id,"itemId":id,"delta":delta}),
                ));
            }
            return Ok(());
        }
        let completed = name == "session.text.ended";
        let text = if completed { string(data, "text")? } else { "" };
        if let Some((turn, created)) = self.resolve_step(assistant) {
            self.start(&turn, created, out).put(
                items::text(id, text, &data["phase"]),
                completed,
                out,
            );
        }
        Ok(())
    }

    fn summary(&mut self, data: &Value, out: &mut Emit<'_>) -> Result<(), Fault> {
        let Some(summary) = items::public_summary(data) else {
            return Ok(());
        };
        let assistant = string(data, "assistantMessageID")?;
        let id = items::reasoning_id(assistant, sequence(&data["ordinal"])?);
        let Some((turn, created)) = self.resolve_step(assistant) else {
            return Ok(());
        };
        let turn = self.start(&turn, created, out);
        if turn.items.iter().any(|item| item.value["id"] == id) {
            return Ok(());
        }
        turn.put(items::reasoning(&id, None), false, out);
        out.frames.push(notification(
            "item/reasoning/summaryPartAdded",
            json!({
                "threadId":out.thread,"turnId":turn.id,"itemId":id,"summaryIndex":0
            }),
        ));
        out.frames.push(notification(
            "item/reasoning/summaryTextDelta",
            json!({
                "threadId":out.thread,"turnId":turn.id,"itemId":id,"summaryIndex":0,"delta":summary
            }),
        ));
        turn.put(items::reasoning(&id, Some(summary)), true, out);
        Ok(())
    }

    fn tool(&mut self, name: &str, data: &Value, out: &mut Emit<'_>) -> Result<(), Fault> {
        let assistant = string(data, "assistantMessageID")?;
        let call = string(data, "callID")?;
        let Some(step) = self.steps.get_mut(assistant) else {
            return Ok(());
        };
        if name == "session.tool.input.started" {
            step.tools.insert(
                call.to_owned(),
                items::Tool::new(string(data, "name")?, out.time),
            );
            return Ok(());
        }
        let Some(tool) = step.tools.get_mut(call) else {
            return Ok(());
        };
        if name == "session.tool.called" {
            tool.input = data["input"].clone();
            tool.ran = Some(out.time);
        } else if name == "session.tool.progress" {
            tool.progress.clone_from(&data["content"]);
        } else {
            tool.completed = Some(out.time);
        }
        let completed = tool.completed.is_some();
        let child_spawn = tool.name == "subagent";
        if child_spawn && name != "session.tool.failed" {
            return Ok(());
        }
        if name == "session.tool.progress" && (tool.ran.is_none() || completed) {
            return Ok(());
        }
        let id = items::tool_id(assistant, call);
        let item = tool.wire(&id, name, data)?;
        let files = if name == "session.tool.success" {
            items::receipt(&tool.name, &data["structured"])?
        } else {
            Vec::new()
        };
        if let Some((turn, created)) = self.resolve_step(assistant) {
            let turn = self.start(&turn, created, out);
            turn.put(item, completed, out);
            if !files.is_empty() {
                turn.put(items::file_item(&format!("files:{id}"), files), true, out);
                turn.diff(out);
            }
        }
        Ok(())
    }

    fn shell(&mut self, name: &str, data: &Value, out: &mut Emit<'_>) -> Result<(), Fault> {
        let shell = &data["shell"];
        let id = string(shell, "id")?;
        let created = millis(&shell["time"]["started"]).unwrap_or(out.time);
        let cmd = items::command(id, shell, &data["output"], created)?;
        let ended = name == "session.shell.ended";
        let call = shell["toolCallID"]
            .as_str()
            .or_else(|| shell["metadata"]["toolCallID"].as_str());
        let related = call.and_then(|call| {
            let mut owners = self
                .steps
                .iter()
                .filter(|(_, step)| step.tools.contains_key(call));
            let sender = owners.next()?.0;
            owners.next().is_none().then(|| sender.clone())
        });
        let turn_id = if let Some(turn) = self.shells.get(id) {
            turn.clone()
        } else if let Some((turn, _)) = related
            .as_deref()
            .and_then(|assistant| self.resolve_step(assistant))
        {
            turn
        } else {
            id.to_owned()
        };
        self.shells.insert(id.to_owned(), turn_id.clone());
        let turn = self.start(&turn_id, created, out);
        turn.put(cmd, ended, out);
        if ended && turn_id == id {
            let completed = millis(&shell["time"]["completed"]).unwrap_or(out.time);
            turn.settle(
                Terminal {
                    status: items::shell_turn_status(shell),
                    completed: Some(completed),
                    error: None,
                },
                out,
            );
        }
        Ok(())
    }
}

impl Turn {
    fn new(id: &str, created: Option<i64>) -> Self {
        Self {
            id: id.to_owned(),
            created,
            terminal: None,
            items: Vec::new(),
        }
    }

    fn wire(&self) -> Value {
        let terminal = self.terminal.as_ref();
        json!({
            "id":self.id, "items":self.items.iter().map(|item| &item.value).collect::<Vec<_>>(),
            "itemsView":"full", "status":terminal.map_or("inProgress", |t| t.status),
            "error":terminal.and_then(|t| t.error.as_ref()), "startedAt":self.created.map(|time| time.div_euclid(1000)),
            "completedAt":terminal.and_then(|t| t.completed.map(|time| time.div_euclid(1000))),
            "durationMs":terminal.and_then(|t| t.completed?.checked_sub(self.created?)).filter(|d| *d >= 0)
        })
    }

    fn put(&mut self, value: Value, completed: bool, out: &mut Emit<'_>) {
        let id = &value["id"];
        let existing = self.items.iter_mut().find(|item| &item.value["id"] == id);
        if let Some(item) = existing {
            if item.completed && value["type"] != "collabAgentToolCall"
                || item.value == value && item.completed == completed
            {
                return;
            }
            item.value = value.clone();
            item.completed = completed;
        } else {
            self.items.push(Item {
                value: value.clone(),
                completed,
            });
        }
        let method = if completed {
            "item/completed"
        } else {
            "item/started"
        };
        let time = if completed {
            "completedAtMs"
        } else {
            "startedAtMs"
        };
        out.frames.push(notification(
            method,
            json!({"threadId":out.thread,"turnId":self.id,"item":value,(time):out.time}),
        ));
    }

    fn settle(&mut self, terminal: Terminal, out: &mut Emit<'_>) {
        if self.terminal.is_some() {
            return;
        }
        if let Some(error) = &terminal.error {
            out.frames.push(notification(
                "error",
                json!({"threadId":out.thread,"turnId":self.id,"error":error,"willRetry":false}),
            ));
        }
        self.terminal = Some(terminal);
        out.frames.push(notification(
            "turn/completed",
            json!({"threadId":out.thread,"turn":self.wire()}),
        ));
    }

    fn diff(&self, out: &mut Emit<'_>) {
        let diff = self
            .items
            .iter()
            .filter(|i| i.value["type"] == "fileChange")
            .flat_map(|i| i.value["changes"].as_array().into_iter().flatten())
            .filter_map(|change| change["diff"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        out.frames.push(notification(
            "turn/diff/updated",
            json!({"threadId":out.thread,"turnId":self.id,"diff":diff}),
        ));
    }
}

fn string<'a>(value: &'a Value, key: &'static str) -> Result<&'a str, Fault> {
    value[key].as_str().ok_or_else(|| Fault::invalid(key))
}

fn millis(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        value
            .as_f64()
            .filter(|n| n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0)
            .map(|n| n as i64)
    })
}

fn sequence(value: &Value) -> Result<u64, Fault> {
    millis(value)
        .and_then(|seq| u64::try_from(seq).ok())
        .filter(|seq| *seq <= 9_007_199_254_740_991)
        .ok_or_else(|| Fault::invalid("invalid native event sequence or ordinal"))
}

fn bound_turn(data: &Value) -> Result<Option<String>, Fault> {
    data.get("appServerTurnID")
        .filter(|value| !value.is_null())
        .map(|value| {
            value
                .as_str()
                .filter(|id| id.starts_with("msg_") && id.len() > 4)
                .map(str::to_owned)
                .ok_or_else(|| Fault::invalid("invalid native app-server turn ID"))
        })
        .transpose()
}

fn turn_error(error: &Value) -> Result<Value, Fault> {
    Ok(json!({"message":string(error, "message")?}))
}

fn notification(method: &str, params: Value) -> Value {
    json!({"method":method,"params":params})
}
