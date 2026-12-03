use super::{Emit, Thread, items, string};
use crate::Fault;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};

pub(super) struct Child {
    parent: String,
    assistant: String,
    call: String,
    model: String,
    pending: VecDeque<Update>,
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
    pub(super) fn parent(&self) -> &str {
        &self.parent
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
            model: string(&change["model"], "modelID")?.to_owned(),
            pending: VecDeque::from([Update {
                id: event.into(),
                time,
                activity: Some("started"),
                state: "pendingInit",
                result: None,
                message: None,
            }]),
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
    if activity.is_none()
        && child
            .pending
            .back()
            .is_some_and(|previous| previous.activity.is_none())
    {
        child.pending.pop_back();
    }
    child.pending.push_back(Update {
        id: event.into(),
        time,
        state,
        result,
        activity,
        message: message.map(str::to_owned),
    });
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
            !child.pending.is_empty() && (*id == changed || child.parent == changed)
        })
        .filter_map(|(id, child)| {
            let thread = threads.get(&child.parent)?;
            let turn = thread.steps.get(&child.assistant)?.turn.as_ref()?;
            let path = path(children, id)?;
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
        while let Some(update) = child.pending.pop_front() {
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
    }
}

fn path(children: &HashMap<String, Child>, id: &str) -> Option<String> {
    let mut ancestors = vec![id];
    let mut visited = HashSet::from([id]);
    let mut cursor = id;
    while let Some(child) = children.get(cursor) {
        cursor = &child.parent;
        if !visited.insert(cursor) {
            return None;
        }
        ancestors.push(cursor);
    }
    ancestors.reverse();
    Some(format!("/{}", ancestors.join("/")))
}
