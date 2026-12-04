use super::{Emit, Thread, items, string};
use crate::Fault;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub(super) struct Child {
    parent: String,
    assistant: String,
    call: String,
    model: String,
    updates: Vec<Update>,
    projected: usize,
}

struct Update {
    id: String,
    time: i64,
    activity: Option<&'static str>,
    state: &'static str,
    result: Option<&'static str>,
    message: Option<String>,
}

impl Child {
    pub(super) fn forget_parent(&mut self, parent: &str) {
        if self.parent == parent {
            self.projected = 0;
        }
    }
}

pub(super) fn update(
    children: &mut HashMap<String, Child>,
    id: &str,
    event: &str,
    change: &Value,
    time: i64,
) -> Result<(), Fault> {
    let kind = string(change, "type")?;
    if kind == "launched" {
        let parent = string(change, "parentID")?;
        if parent == id {
            return Err(Fault::invalid("native task cannot be its own parent"));
        }
        let child = Child {
            parent: parent.to_owned(),
            assistant: string(change, "parentAssistantMessageID")?.to_owned(),
            call: string(change, "toolCallID")?.to_owned(),
            model: string(&change["model"], "id")?.to_owned(),
            updates: vec![Update {
                id: event.into(),
                time,
                activity: Some("started"),
                state: "pendingInit",
                result: None,
                message: None,
            }],
            projected: 0,
        };
        children.entry(id.into()).or_insert(child);
        return Ok(());
    }
    let Some(child) = children.get_mut(id) else {
        return Ok(());
    };
    let (state, result, activity, message) = match kind {
        "started" | "backgrounded" => ("running", None, None, None),
        "resumed" | "question_answered" => ("running", None, Some("interacted"), None),
        "progressed" => ("running", None, None, change["progress"]["text"].as_str()),
        "question_asked" => (
            "running",
            None,
            Some("interacted"),
            change["question"]["text"].as_str(),
        ),
        "cancelled" => (
            "interrupted",
            Some("interrupted"),
            Some("interrupted"),
            None,
        ),
        "completed" => (
            "completed",
            Some("completed"),
            Some("completed"),
            change["excerpt"].as_str(),
        ),
        "failed" => (
            "errored",
            Some("failed"),
            Some("completed"),
            Some(string(change, "error")?),
        ),
        "lost" => (
            "errored",
            Some("failed"),
            Some("completed"),
            change["excerpt"].as_str(),
        ),
        _ => return Ok(()),
    };
    let update = Update {
        id: event.into(),
        time,
        state,
        result,
        activity,
        message: message.map(str::to_owned),
    };
    if activity.is_none()
        && let Some(previous) = child
            .updates
            .last_mut()
            .filter(|last| last.activity.is_none())
    {
        if previous.state != update.state || previous.message != update.message {
            *previous = update;
            child.projected = child.projected.min(child.updates.len() - 1);
        }
    } else {
        child.updates.push(update);
    }
    Ok(())
}

pub(super) fn flush(
    threads: &mut HashMap<String, Thread>,
    children: &mut HashMap<String, Child>,
    changed: &str,
    frames: &mut Vec<Value>,
) {
    let mut ready = children
        .iter()
        .filter(|(id, child)| {
            child.projected < child.updates.len() && (*id == changed || child.parent == changed)
        })
        .filter_map(|(id, child)| {
            let thread = threads.get(&child.parent)?;
            let turn = thread
                .steps
                .get(&child.assistant)
                .and_then(|step| step.turn.as_ref())
                .or_else(|| {
                    thread
                        .work_links
                        .get(&child.assistant)
                        .and_then(|input| thread.inputs.get(input))
                })?;
            let path = path(threads, children, id)?;
            Some((id.clone(), turn.clone(), path))
        })
        .collect::<Vec<_>>();
    ready.sort_by(|a, b| a.0.cmp(&b.0));
    for (id, turn, path) in ready {
        let Some(child) = children.get_mut(&id) else {
            continue;
        };
        let Some(turn) = threads
            .get_mut(&child.parent)
            .and_then(|thread| thread.turns.get_mut(&turn))
        else {
            continue;
        };
        let call = items::tool_id(&child.assistant, &child.call);
        for update in &child.updates[child.projected..] {
            let out = &mut Emit {
                thread: &child.parent,
                time: update.time,
                frames,
            };
            let item = json!({"type":"collabAgentToolCall","id":format!("child:{}:{call}:{id}", call.len()),"tool":"spawnAgent",
                "senderThreadId":child.parent,"receiverThreadIds":[id],"model":child.model,
                "status":update.result.unwrap_or("inProgress"),"agentsStates":{(&id):{"status":update.state,"message":update.message}}});
            turn.put(item, update.result.is_some(), out);
            if let Some(kind) = update.activity {
                turn.put(json!({"type":"subAgentActivity","id":update.id,"agentThreadId":id,"agentPath":path,
                    "kind":kind,"model":(kind == "started").then_some(&child.model)}), true, out);
            }
        }
        child.projected = child.updates.len();
    }
}

fn path(
    threads: &HashMap<String, Thread>,
    children: &HashMap<String, Child>,
    id: &str,
) -> Option<String> {
    let mut ancestors = Vec::new();
    let mut visited = HashSet::from([id]);
    let mut cursor = id;
    let base = loop {
        if let Some(path) = threads
            .get(cursor)
            .and_then(|thread| thread.agent_path.as_deref())
        {
            break path;
        }
        let Some(child) = children.get(cursor) else {
            break "/root";
        };
        ancestors.push(cursor);
        cursor = &child.parent;
        if !visited.insert(cursor) {
            return None;
        }
    };
    ancestors.reverse();
    let suffix = crate::lifecycle::subagent_path(ancestors);
    Some(format!("{base}{}", suffix.strip_prefix("/root")?))
}
