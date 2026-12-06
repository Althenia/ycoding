use super::{
    Item, Projection, Step, Terminal, Thread, Turn, child, items, millis, sequence, string,
    turn_error,
};
use crate::Fault;
use serde_json::Value;
use std::collections::HashMap;

pub fn history(snapshot: &Value) -> Result<Vec<Value>, Fault> {
    let body = body(snapshot);
    let id = string(&body["session"], "id")?;
    Projection::default().prime(id, snapshot)
}

impl Projection {
    pub fn prime(&mut self, thread_id: &str, snapshot: &Value) -> Result<Vec<Value>, Fault> {
        let data = body(snapshot);
        let watermark = &data["watermark"];
        if string(&data["session"], "id")? != thread_id
            || string(watermark, "aggregateID")? != thread_id
            || string(watermark, "type")? != "log.synced"
        {
            return Err(Fault::invalid("native snapshot belongs to another session"));
        }
        let epoch = string(data, "sourceEpoch")?;
        let seq = watermark
            .get("seq")
            .filter(|value| !value.is_null())
            .map(sequence)
            .transpose()?;
        let rows = data["messages"]
            .as_array()
            .ok_or_else(|| Fault::invalid("invalid native snapshot messages"))?;
        let state = self.threads.entry(thread_id.to_owned()).or_default();
        if state
            .epoch
            .as_deref()
            .is_some_and(|previous| previous != epoch)
            || state.sequence > seq
        {
            return Err(Fault::invalid(
                "native snapshot precedes the projection fence",
            ));
        }
        state.merge(rows)?;
        state.epoch = Some(epoch.to_owned());
        state.sequence = seq;
        child::flush(
            &mut self.threads,
            &mut self.children,
            thread_id,
            &mut Vec::new(),
        );
        Ok(self.turns(thread_id))
    }
}

impl Thread {
    fn merge(&mut self, rows: &[Value]) -> Result<(), Fault> {
        let mut after = HashMap::<String, String>::new();
        for row in rows {
            let kind = string(row, "type")?;
            if !matches!(kind, "user" | "assistant" | "shell") {
                continue;
            }
            let id = string(row, "id")?;
            let created = millis(&row["time"]["created"])
                .ok_or_else(|| Fault::invalid("invalid native message timestamp"))?;
            let completed = millis(&row["time"]["completed"]);
            match kind {
                "user" => {
                    let item = items::user(id, row)?;
                    let root = if let Some(root) = self.inputs.get(id) {
                        root.clone()
                    } else {
                        self.user_turn(id, row, true)
                    };
                    let turn = self.snapshot_turn(&root, created);
                    turn.merge_item(item, true, &mut after);
                }
                "assistant" => {
                    let model = row["content"]
                        .as_array()
                        .ok_or_else(|| Fault::invalid("invalid native assistant content"))?;
                    let confirmed = self
                        .work_links
                        .get(id)
                        .and_then(|input| self.inputs.get(input))
                        .filter(|root| self.turns.contains_key(*root))
                        .cloned();
                    let unbound = self
                        .steps
                        .get(id)
                        .and_then(|step| step.turn.as_deref())
                        .is_none_or(|turn| turn == id);
                    let confirmed = confirmed.filter(|_| unbound);
                    if let Some(root) = &confirmed {
                        if let Some(fallback) = self.turns.remove(id) {
                            self.order.retain(|turn| turn != id);
                            let turn = self.snapshot_turn(root, created);
                            turn.items.extend(fallback.items);
                            if turn.terminal.is_none() {
                                turn.terminal = fallback.terminal;
                            }
                            for shell in self.shells.values_mut().filter(|turn| *turn == id) {
                                shell.clone_from(root);
                            }
                        }
                        let turn = self.snapshot_turn(root, created);
                        if turn.terminal.is_none() {
                            turn.terminal = Some(Terminal {
                                status: "completed",
                                completed: None,
                                error: None,
                            });
                        }
                    }
                    let step = self.steps.entry(id.to_owned()).or_insert_with(|| Step {
                        created,
                        turn: None,
                        tools: HashMap::new(),
                    });
                    if let Some(root) = confirmed {
                        step.turn = Some(root);
                    }
                    let root = step.turn.get_or_insert_with(|| id.to_owned()).clone();
                    let mut ordinal = 0;
                    let mut reasoning_ordinal = 0;
                    let mut contents = Vec::new();
                    for fragment in model {
                        match string(fragment, "type")? {
                            "text" => {
                                let value = items::text(
                                    items::text_id(id, ordinal),
                                    string(fragment, "text")?,
                                    &fragment["phase"],
                                );
                                contents.push(Item {
                                    value,
                                    completed: completed.is_some()
                                        || !fragment["time"]["completed"].is_null(),
                                });
                                ordinal += 1;
                            }
                            "reasoning" => {
                                if let Some(summary) = items::public_summary(fragment) {
                                    let id = items::reasoning_id(id, reasoning_ordinal);
                                    contents.push(Item {
                                        value: items::reasoning(&id, Some(summary)),
                                        completed: true,
                                    });
                                }
                                reasoning_ordinal += 1;
                            }
                            "tool" => {
                                if let Some(tool) = snapshot_tool(id, fragment, created)? {
                                    let call = string(fragment, "id")?;
                                    step.tools.insert(call.to_owned(), tool.0);
                                    contents.extend(tool.1);
                                }
                            }
                            _ => {}
                        }
                    }
                    let turn = self.snapshot_turn(&root, created);
                    for item in contents {
                        turn.merge_item(item.value, item.completed, &mut after);
                    }
                    if root == id
                        && turn.terminal.is_none()
                        && let Some(completed) = completed
                    {
                        if !row["error"].is_null() {
                            turn.terminal = Some(Terminal {
                                status: "failed",
                                completed: Some(completed),
                                error: Some(turn_error(&row["error"])?),
                            });
                        } else if row["finish"].is_string() && row["finish"] != "error" {
                            turn.terminal = Some(Terminal {
                                status: "completed",
                                completed: Some(completed),
                                error: None,
                            });
                        }
                    }
                }
                "shell" => {
                    let shell = string(row, "shellID")?;
                    let root = self
                        .shells
                        .entry(shell.to_owned())
                        .or_insert_with(|| shell.to_owned())
                        .clone();
                    let mut item = items::command(shell, row, &row["output"], created)?;
                    if item["type"] == "dynamicToolCall"
                        && let Some(cwd) = self
                            .turns
                            .get(&root)
                            .and_then(|turn| {
                                turn.items.iter().find(|item| item.value["id"] == shell)
                            })
                            .and_then(|item| item.value["cwd"].as_str())
                    {
                        let mut with_cwd = row.clone();
                        with_cwd["cwd"] = cwd.into();
                        item = items::command(shell, &with_cwd, &row["output"], created)?;
                    }
                    let turn = self.snapshot_turn(&root, created);
                    turn.merge_item(
                        item,
                        items::shell_turn_status(row) != "inProgress",
                        &mut after,
                    );
                    if root == shell
                        && turn.terminal.is_none()
                        && let Some(completed) = completed
                    {
                        let status = items::shell_turn_status(row);
                        if status != "inProgress" {
                            turn.terminal = Some(Terminal {
                                status,
                                completed: Some(completed),
                                error: None,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn snapshot_turn(&mut self, id: &str, created: i64) -> &mut Turn {
        self.record_turn(id, Some(created))
    }
}

impl Turn {
    fn merge_item(&mut self, value: Value, completed: bool, after: &mut HashMap<String, String>) {
        let Some(id) = value["id"].as_str().map(str::to_owned) else {
            return;
        };
        let previous = after.insert(self.id.clone(), id.clone());
        if let Some(existing) = self.items.iter_mut().find(|item| item.value["id"] == id) {
            if !existing.completed || completed {
                *existing = Item { value, completed };
            }
        } else {
            let index = previous
                .and_then(|id| self.items.iter().position(|item| item.value["id"] == id))
                .map_or(0, |index| index + 1);
            self.items.insert(index, Item { value, completed });
        }
    }
}

fn snapshot_tool(
    assistant: &str,
    fragment: &Value,
    created: i64,
) -> Result<Option<(items::Tool, Vec<Item>)>, Fault> {
    let name = string(fragment, "name")?;
    let state = &fragment["state"];
    let event = match string(state, "status")? {
        "running" => "session.tool.called",
        "completed" => "session.tool.success",
        "error" => "session.tool.failed",
        _ => return Ok(None),
    };
    let mut tool = items::Tool::new(
        name,
        millis(&fragment["time"]["created"]).unwrap_or(created),
    );
    tool.input = state["input"].clone();
    tool.progress = state["content"].clone();
    tool.ran = millis(&fragment["time"]["ran"]);
    tool.completed = millis(&fragment["time"]["completed"]);
    let mut contents = Vec::new();
    if name != "subagent" || event == "session.tool.failed" {
        let id = items::tool_id(assistant, string(fragment, "id")?);
        let completed = event != "session.tool.called";
        contents.push(Item {
            value: tool.wire(&id, event, state)?,
            completed,
        });
        let files = items::receipt(name, &state["structured"])?;
        if completed && !files.is_empty() {
            contents.push(Item {
                value: items::file_item(&format!("files:{id}"), files),
                completed: true,
            });
        }
    }
    Ok(Some((tool, contents)))
}

fn body(snapshot: &Value) -> &Value {
    snapshot.get("data").unwrap_or(snapshot)
}
