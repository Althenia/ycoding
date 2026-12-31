use std::{collections::BTreeMap, time::Instant};

use serde_json::Value;
use ycoding_client::live_deltas::{
    DeltaKey, DeltaPart, LIVE_METADATA, LiveOverlay, Offer, REREAD_EVERY, delta_offset,
};

use crate::ui;

const MAX_ORDINAL_PARTS: usize = 64;

fn event_parts(value: &Value) -> Option<(&str, &str, &Value)> {
    let event = value
        .get("event")
        .filter(|event| event.is_object())
        .unwrap_or(value);
    let raw_kind = event
        .get("type")
        .or_else(|| event.get("typeName"))
        .and_then(Value::as_str)?;
    let kind = raw_kind.strip_suffix(".1").unwrap_or(raw_kind);
    let payload = event
        .get("properties")
        .or_else(|| event.get("data"))
        .or_else(|| event.get("payload"))
        .unwrap_or(event);
    let session_id = payload
        .get("sessionID")
        .or_else(|| payload.get("session_id"))
        .or_else(|| {
            value
                .get("durable")
                .or_else(|| event.get("durable"))
                .and_then(|durable| {
                    durable
                        .get("aggregateID")
                        .or_else(|| durable.get("aggregate_id"))
                })
        })
        .and_then(Value::as_str)?;

    Some((kind, session_id, payload))
}

pub(crate) fn is_fragment(value: &Value) -> bool {
    matches!(
        event_parts(value),
        Some((
            "session.text.delta"
                | "session.reasoning.delta"
                | "session.tool.input.delta"
                | "session.tool.progress",
            _,
            _
        ))
    )
}

pub(crate) fn settles_fragment(value: &Value, selected: &str) -> bool {
    let Some((kind, session, _)) = event_parts(value) else {
        return false;
    };
    session == selected
        && matches!(
            kind,
            "session.text.ended"
                | "session.reasoning.ended"
                | "session.tool.input.ended"
                | "session.tool.called"
                | "session.tool.success"
                | "session.tool.failed"
                | "session.step.ended"
                | "session.step.failed"
                | "session.execution.succeeded"
                | "session.execution.failed"
                | "session.execution.interrupted"
        )
}

#[derive(Default)]
pub(crate) struct TranscriptOverlay {
    inner: LiveOverlay,
    active_messages: BTreeMap<String, BTreeMap<String, Vec<DeltaKey>>>,
    tool_names: BTreeMap<(String, String, String), String>,
    tool_executed: BTreeMap<(String, String, String), bool>,
    waiting: BTreeMap<String, String>,
    gap: bool,
    reread: Option<Instant>,
}

const WAITING_FOR_SPACE: &str = "waiting_for_space";

impl TranscriptOverlay {
    pub(crate) fn has_live_messages(&self, session: &str) -> bool {
        self.waiting.contains_key(session)
            || self
                .active_messages
                .get(session)
                .is_some_and(|messages| !messages.is_empty())
    }

    pub(crate) fn observe_event(&mut self, value: &Value, selected: Option<&str>) -> bool {
        let Some((kind, session_id, payload)) = event_parts(value) else {
            return false;
        };
        if selected != Some(session_id) {
            return false;
        }
        let offset = delta_offset(
            value
                .get("event")
                .filter(|event| event.is_object())
                .unwrap_or(value),
        );
        match kind {
            "session.status" => match payload["status"]["message"]
                .as_str()
                .filter(|_| payload["status"]["type"] == "retry")
            {
                Some(text) => {
                    self.waiting
                        .insert(session_id.to_owned(), text.to_owned())
                        .as_deref()
                        != Some(text)
                }
                None => self.waiting.remove(session_id).is_some(),
            },
            "session.text.delta" | "session.reasoning.delta" => {
                let (Some(message_id), Some(ordinal), Some(delta)) = (
                    payload.get("assistantMessageID").and_then(Value::as_str),
                    payload.get("ordinal").and_then(Value::as_u64),
                    payload.get("delta").and_then(Value::as_str),
                ) else {
                    return false;
                };
                let part = if kind == "session.text.delta" {
                    DeltaPart::Text(ordinal as usize)
                } else {
                    DeltaPart::Reasoning(ordinal as usize)
                };
                self.apply_fragment(session_id, message_id, part, offset, delta)
            }
            "session.tool.input.started" => {
                if let (Some(message_id), Some(call_id), Some(name)) = (
                    payload.get("assistantMessageID").and_then(Value::as_str),
                    payload.get("callID").and_then(Value::as_str),
                    payload.get("name").and_then(Value::as_str),
                ) {
                    let key = (
                        session_id.to_owned(),
                        message_id.to_owned(),
                        call_id.to_owned(),
                    );
                    self.tool_names.insert(key.clone(), name.to_owned());
                    if let Some(executed) = payload.get("executed").and_then(Value::as_bool) {
                        self.tool_executed.insert(key, executed);
                    }
                }
                false
            }
            "session.tool.input.delta" => {
                let Some(message_id) = payload.get("assistantMessageID").and_then(Value::as_str)
                else {
                    return false;
                };
                let Some(call_id) = payload.get("callID").and_then(Value::as_str) else {
                    return false;
                };
                let Some(delta) = payload.get("delta").and_then(Value::as_str) else {
                    return false;
                };
                self.apply_fragment(
                    session_id,
                    message_id,
                    DeltaPart::ToolInput(call_id.to_owned()),
                    offset,
                    delta,
                )
            }
            "session.tool.progress" => {
                let Some(message_id) = payload.get("assistantMessageID").and_then(Value::as_str)
                else {
                    return false;
                };
                let Some(call_id) = payload.get("callID").and_then(Value::as_str) else {
                    return false;
                };
                if let Some(executed) = payload.get("executed").and_then(Value::as_bool) {
                    self.tool_executed.insert(
                        (
                            session_id.to_owned(),
                            message_id.to_owned(),
                            call_id.to_owned(),
                        ),
                        executed,
                    );
                }
                let key = (
                    session_id.to_owned(),
                    message_id.to_owned(),
                    call_id.to_owned(),
                );
                if self
                    .tool_names
                    .get(&key)
                    .is_some_and(|name| matches!(name.as_str(), "execute" | "image_gen"))
                    && crate::video::calls(&payload["structured"]).next().is_some()
                {
                    self.tool_names.insert(key.clone(), "video_gen".into());
                }
                if self
                    .tool_names
                    .get(&key)
                    .is_some_and(|name| name == "execute")
                    && crate::workspace::image_calls(&payload["structured"])
                        .next()
                        .is_some()
                {
                    self.tool_names.insert(key.clone(), "image_gen".into());
                }
                let progress =
                    tool_progress_text(payload, self.tool_names.get(&key).map(String::as_str));
                self.apply_fragment(
                    session_id,
                    message_id,
                    DeltaPart::ToolProgress(call_id.to_owned()),
                    None,
                    &progress,
                )
            }
            "session.text.ended" => {
                if let (Some(message_id), Some(ordinal)) = (
                    payload.get("assistantMessageID").and_then(Value::as_str),
                    payload.get("ordinal").and_then(Value::as_u64),
                ) {
                    self.inner.settle_part(
                        session_id,
                        message_id,
                        DeltaPart::Text(ordinal as usize),
                    );
                }
                false
            }
            "session.reasoning.ended" => {
                if let (Some(message_id), Some(ordinal)) = (
                    payload.get("assistantMessageID").and_then(Value::as_str),
                    payload.get("ordinal").and_then(Value::as_u64),
                ) {
                    self.inner.settle_part(
                        session_id,
                        message_id,
                        DeltaPart::Reasoning(ordinal as usize),
                    );
                }
                false
            }
            "session.tool.input.ended" | "session.tool.called" => {
                if let (Some(message_id), Some(call_id)) = (
                    payload.get("assistantMessageID").and_then(Value::as_str),
                    payload.get("callID").and_then(Value::as_str),
                ) {
                    self.inner
                        .settle_tool_input(session_id, message_id, call_id);
                }
                false
            }
            "session.tool.success" | "session.tool.failed" => {
                if let (Some(message_id), Some(call_id)) = (
                    payload.get("assistantMessageID").and_then(Value::as_str),
                    payload.get("callID").and_then(Value::as_str),
                ) {
                    self.inner.settle_tool(session_id, message_id, call_id);
                    let key = (
                        session_id.to_owned(),
                        message_id.to_owned(),
                        call_id.to_owned(),
                    );
                    self.tool_names.remove(&key);
                    self.tool_executed.remove(&key);
                }
                false
            }
            "session.step.ended" | "session.step.failed" => {
                if let Some(message_id) = payload.get("assistantMessageID").and_then(Value::as_str)
                {
                    self.settle_message(session_id, message_id);
                }
                false
            }
            "session.execution.succeeded"
            | "session.execution.failed"
            | "session.execution.interrupted" => {
                if let Some(messages) = self.active_messages.remove(session_id) {
                    for message_id in messages.into_keys() {
                        self.inner.settle_message(session_id, &message_id);
                    }
                }
                self.tool_names.retain(|(sid, _, _), _| sid != session_id);
                self.tool_executed
                    .retain(|(sid, _, _), _| sid != session_id);
                false
            }
            _ => false,
        }
    }

    pub(crate) fn reconcile_snapshot(&mut self, session_id: &str, raw_messages: &[Value]) {
        for message in raw_messages {
            if message.get("type").and_then(Value::as_str) != Some("assistant") {
                continue;
            }
            let Some(message_id) = message.get("id").and_then(Value::as_str) else {
                continue;
            };
            let completed = message
                .get("time")
                .and_then(|time| time.get("completed"))
                .is_some_and(|value| !value.is_null());
            if completed {
                self.settle_message(session_id, message_id);
                continue;
            }
            self.resume_live(session_id, message_id, message);
            let live = &message["metadata"][LIVE_METADATA];
            let mut settled_parts = Vec::new();
            if let Some(content) = message.get("content").and_then(Value::as_array) {
                let mut text_ordinal = 0usize;
                let mut reasoning_ordinal = 0usize;
                let last_index = content.len().saturating_sub(1);
                for (index, item) in content.iter().enumerate() {
                    match item.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let running = live["text"].get(text_ordinal.to_string()).is_some();
                            if !running && index < last_index {
                                settled_parts.push(DeltaPart::Text(text_ordinal));
                            } else if let Some(written) = item["text"].as_str() {
                                self.inner.resume(
                                    session_id,
                                    message_id,
                                    DeltaPart::Text(text_ordinal),
                                    written,
                                );
                            }
                            text_ordinal += 1;
                        }
                        Some("reasoning") => {
                            let done = item
                                .get("time")
                                .and_then(|time| time.get("completed"))
                                .is_some_and(|value| !value.is_null());
                            let running = live["reasoning"]
                                .get(reasoning_ordinal.to_string())
                                .is_some();
                            if !running && (done || index < last_index) {
                                settled_parts.push(DeltaPart::Reasoning(reasoning_ordinal));
                            } else if let Some(written) = item["text"].as_str() {
                                self.inner.resume(
                                    session_id,
                                    message_id,
                                    DeltaPart::Reasoning(reasoning_ordinal),
                                    written,
                                );
                            }
                            reasoning_ordinal += 1;
                        }
                        Some("tool") => {
                            if let Some(call_id) = item.get("id").and_then(Value::as_str) {
                                let key = (
                                    session_id.to_owned(),
                                    message_id.to_owned(),
                                    call_id.to_owned(),
                                );
                                if let Some(name) = item["name"].as_str() {
                                    let name = if name == "execute"
                                        && crate::video::calls(&live["tool"][call_id]["structured"])
                                            .next()
                                            .is_some()
                                    {
                                        "video_gen"
                                    } else if name == "execute"
                                        && crate::workspace::image_calls(
                                            &live["tool"][call_id]["structured"],
                                        )
                                        .next()
                                        .is_some()
                                    {
                                        "image_gen"
                                    } else {
                                        name
                                    };
                                    self.tool_names
                                        .entry(key.clone())
                                        .or_insert_with(|| name.to_owned());
                                }
                                let status = item
                                    .get("state")
                                    .and_then(|state| state.get("status"))
                                    .and_then(Value::as_str);
                                match status {
                                    Some("running") => {
                                        settled_parts.push(DeltaPart::ToolInput(call_id.into()));
                                    }
                                    Some("completed" | "error") => {
                                        settled_parts.push(DeltaPart::ToolInput(call_id.into()));
                                        settled_parts.push(DeltaPart::ToolProgress(call_id.into()));
                                        self.tool_names.remove(&key);
                                        self.tool_executed.remove(&key);
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            self.inner
                .reconcile_snapshot_message(session_id, message_id, false, settled_parts);
        }
    }

    /// Takes what a snapshot reports for a reply still being written.
    fn resume_live(&mut self, session_id: &str, message_id: &str, message: &Value) {
        let live = &message["metadata"][LIVE_METADATA];
        if !live.is_object() {
            return;
        }
        self.inner.resume_message(session_id, message_id, message);
        for (kind, part) in [
            ("text", DeltaPart::Text as fn(usize) -> DeltaPart),
            ("reasoning", DeltaPart::Reasoning as fn(usize) -> DeltaPart),
        ] {
            let mut ordinals: Vec<usize> = live[kind]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(ordinal, _)| ordinal.parse().ok())
                .collect();
            ordinals.sort_unstable();
            for ordinal in ordinals {
                self.register(session_id, message_id, part(ordinal));
            }
        }
        for (call, tool) in live["tool"].as_object().into_iter().flatten() {
            if tool.get("input").is_some() {
                self.register(session_id, message_id, DeltaPart::ToolInput(call.clone()));
            }
            let progress = DeltaPart::ToolProgress(call.clone());
            let key = DeltaKey::new(session_id, message_id, progress.clone());
            if (tool.get("content").is_some() || tool.get("structured").is_some())
                && !self.inner.holds(&key)
            {
                if tool.get("input").is_some()
                    && message["content"].as_array().is_some_and(|parts| {
                        parts.iter().any(|part| {
                            part["type"] == "tool"
                                && part["id"] == call.as_str()
                                && part["name"] == "execute"
                                && part["state"]["status"] == "streaming"
                        })
                    })
                {
                    continue;
                }
                let name = message["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|part| part["type"] == "tool" && part["id"] == call.as_str())
                    .and_then(|part| part["name"].as_str());
                let text = tool_progress_text(tool, name);
                self.apply_fragment(session_id, message_id, progress, None, &text);
            }
        }
    }

    /// Whether words are missing before a delta and the Session is due to be read again.
    pub(crate) fn take_reread(&mut self) -> bool {
        let due = std::mem::take(&mut self.gap)
            && self
                .reread
                .is_none_or(|read| read.elapsed() >= REREAD_EVERY);
        if due {
            self.reread = Some(Instant::now());
        }
        due
    }

    pub(crate) fn changes_wait(&self, value: &Value) -> bool {
        matches!(
            event_parts(value),
            Some(("session.status", session, payload))
                if payload["status"]["type"] == "retry" || self.waiting.contains_key(session)
        )
    }

    pub(crate) fn apply_to_messages(&self, session_id: &str, messages: &mut Vec<ui::Message>) {
        messages.retain(|message| message.id != WAITING_FOR_SPACE);
        self.apply_fragments(session_id, messages);
        if let Some(text) = self.waiting.get(session_id) {
            messages.push(ui::Message {
                id: WAITING_FOR_SPACE.into(),
                created: 0,
                streaming: true,
                author: "Assistant".into(),
                text: String::new(),
                from_user: false,
                delivery: ui::DeliveryStatus::Sent,
                parts: vec![ui::MessagePart::Text(text.clone())],
                rating: None,
            });
        }
    }

    fn apply_fragments(&self, session_id: &str, messages: &mut Vec<ui::Message>) {
        let Some(message_ids) = self.active_messages.get(session_id) else {
            return;
        };
        for (message_id, order) in message_ids {
            let mut buffers = order
                .iter()
                .filter_map(|key| self.inner.buffer(key).map(|content| (&key.part, content)))
                .peekable();
            if buffers.peek().is_none() {
                continue;
            }
            let position = if let Some(index) = messages.iter().rposition(|m| m.id == *message_id) {
                index
            } else {
                messages.push(ui::Message {
                    id: message_id.clone(),
                    created: 0,
                    streaming: true,
                    author: "Assistant".into(),
                    text: String::new(),
                    from_user: false,
                    delivery: ui::DeliveryStatus::Sent,
                    parts: Vec::new(),
                    rating: None,
                });
                messages.len() - 1
            };
            let message = &mut messages[position];
            message.streaming = true;
            for (part, content) in buffers {
                match part {
                    DeltaPart::Text(ordinal) => {
                        apply_text_part(&mut message.parts, *ordinal, content);
                    }
                    DeltaPart::Reasoning(ordinal) => {
                        apply_reasoning_part(&mut message.parts, *ordinal, content);
                    }
                    DeltaPart::ToolInput(call_id) => {
                        let key = (session_id.to_owned(), message_id.clone(), call_id.clone());
                        let name = self.tool_names.get(&key).map_or("tool", String::as_str);
                        let executed = self.tool_executed.get(&key).copied();
                        apply_tool_input(&mut message.parts, call_id, name, executed, content);
                    }
                    DeltaPart::ToolProgress(call_id) => {
                        let key = (session_id.to_owned(), message_id.clone(), call_id.clone());
                        let name = self.tool_names.get(&key).map_or("tool", String::as_str);
                        let executed = self.tool_executed.get(&key).copied();
                        apply_tool_progress(&mut message.parts, call_id, name, executed, content);
                    }
                }
            }
            message.text.clear();
            let mut separator = "";
            for part in &message.parts {
                if let ui::MessagePart::Text(text) | ui::MessagePart::Reply { text, .. } = part {
                    message.text.push_str(separator);
                    message.text.push_str(text);
                    separator = "\n";
                }
            }
        }
    }

    pub(crate) fn clear_session(&mut self, session_id: &str) {
        self.inner.clear_session(session_id);
        self.active_messages.remove(session_id);
        self.waiting.remove(session_id);
        self.tool_names.retain(|(sid, _, _), _| sid != session_id);
        self.tool_executed
            .retain(|(sid, _, _), _| sid != session_id);
    }

    pub(crate) fn clear_all(&mut self) {
        self.inner.clear_all();
        self.active_messages.clear();
        self.waiting.clear();
        self.tool_names.clear();
        self.tool_executed.clear();
    }

    fn apply_fragment(
        &mut self,
        session_id: &str,
        message_id: &str,
        part: DeltaPart,
        offset: Option<usize>,
        delta: &str,
    ) -> bool {
        let shown = if matches!(part, DeltaPart::ToolProgress(_)) {
            let Some(_) = self
                .inner
                .apply_delta(session_id, message_id, part.clone(), delta, true)
            else {
                return false;
            };
            true
        } else {
            match self
                .inner
                .offer(session_id, message_id, part.clone(), offset, delta)
            {
                Offer::Grown => true,
                Offer::Gap => {
                    self.gap = true;
                    false
                }
                Offer::Known | Offer::Settled => return false,
            }
        };
        self.register(session_id, message_id, part);
        shown
    }

    fn register(&mut self, session_id: &str, message_id: &str, part: DeltaPart) {
        if self
            .active_messages
            .get(session_id)
            .and_then(|messages| messages.get(message_id))
            .is_some_and(|order| order.iter().rev().any(|key| key.part == part))
        {
            return;
        }
        let order = self
            .active_messages
            .entry(session_id.to_owned())
            .or_default()
            .entry(message_id.to_owned())
            .or_default();
        order.retain(|key| self.inner.holds(key));
        order.push(DeltaKey::new(session_id, message_id, part));
    }

    fn settle_message(&mut self, session_id: &str, message_id: &str) {
        self.inner.settle_message(session_id, message_id);
        if let Some(messages) = self.active_messages.get_mut(session_id) {
            messages.remove(message_id);
            if messages.is_empty() {
                self.active_messages.remove(session_id);
            }
        }
        self.tool_names
            .retain(|(sid, mid, _), _| sid != session_id || mid != message_id);
        self.tool_executed
            .retain(|(sid, mid, _), _| sid != session_id || mid != message_id);
    }
}

fn apply_text_part(parts: &mut Vec<ui::MessagePart>, ordinal: usize, content: &str) {
    if ordinal >= MAX_ORDINAL_PARTS {
        return;
    }
    let mut seen = 0usize;
    for part in parts.iter_mut() {
        if let ui::MessagePart::Text(existing) | ui::MessagePart::Reply { text: existing, .. } =
            part
        {
            if seen == ordinal {
                content.clone_into(existing);
                return;
            }
            seen += 1;
        }
    }
    while seen < ordinal {
        parts.push(ui::MessagePart::Text(String::new()));
        seen += 1;
    }
    parts.push(ui::MessagePart::Text(content.to_owned()));
}

fn apply_reasoning_part(parts: &mut Vec<ui::MessagePart>, ordinal: usize, content: &str) {
    if ordinal >= MAX_ORDINAL_PARTS {
        return;
    }
    let mut seen = 0usize;
    for part in parts.iter_mut() {
        if let ui::MessagePart::Reasoning(existing) = part {
            if seen == ordinal {
                existing.text = content.to_owned();
                return;
            }
            seen += 1;
        }
    }
    while seen < ordinal {
        parts.push(ui::MessagePart::Reasoning(ui::ReasoningPart {
            text: String::new(),
            created: None,
            completed: None,
        }));
        seen += 1;
    }
    parts.push(ui::MessagePart::Reasoning(ui::ReasoningPart {
        text: content.to_owned(),
        created: None,
        completed: None,
    }));
}

fn apply_tool_input(
    parts: &mut Vec<ui::MessagePart>,
    call_id: &str,
    name: &str,
    executed: Option<bool>,
    content: &str,
) {
    let safe = if matches!(name, "image_gen" | "video_gen" | "execute")
        || name == "tool"
            && (content.contains("image_gen")
                || content.contains("video_gen")
                || content.contains("jobID")
                || content.contains("ycoding-attachment://")
                || serde_json::from_str::<Value>(content)
                    .ok()
                    .is_none_or(|input| {
                        input.get("prompt").is_some() || input.get("code").is_some()
                    }))
    {
        String::new()
    } else if matches!(name, "shell" | "bash") {
        serde_json::from_str::<Value>(content)
            .ok()
            .filter(Value::is_object)
            .map(|value| crate::workspace::display_tool_input(name, &value))
            .unwrap_or_default()
    } else {
        crate::view::safe_text(content)
    };
    for part in parts.iter_mut() {
        if let ui::MessagePart::Tool {
            id,
            input,
            executed: existing_executed,
            ..
        } = part
            && id == call_id
        {
            *input = safe;
            if executed.is_some() {
                *existing_executed = executed;
            }
            return;
        }
    }
    parts.push(ui::MessagePart::Tool {
        id: call_id.to_owned(),
        name: name.to_owned(),
        status: "streaming".into(),
        input: safe,
        content: Vec::new(),
        executed,
        time: ui::ToolTime::default(),
        structured: None,
        result: None,
        error: None,
    });
}

fn image_route(progress: &str) -> Option<&'static str> {
    match progress {
        "Generating with GPT Image · ChatGPT subscription" => Some("GPT Image · ChatGPT"),
        "Generating with Nano Banana · Antigravity CLI subscription" => {
            Some("Nano Banana · Antigravity")
        }
        _ => None,
    }
}

fn apply_tool_progress(
    parts: &mut Vec<ui::MessagePart>,
    call_id: &str,
    name: &str,
    executed: Option<bool>,
    content: &str,
) {
    let route = image_route(content);
    let image_progress = |action: &str| match route {
        Some(route) => format!("{action} · {route}"),
        None => action.to_owned(),
    };
    let lines = if name == "image_gen" {
        vec![image_progress("Creating image…")]
    } else if content.is_empty() {
        Vec::new()
    } else {
        vec![content.to_owned()]
    };
    for part in parts.iter_mut() {
        if let ui::MessagePart::Tool {
            id,
            status,
            input,
            name: existing_name,
            content: existing,
            executed: existing_executed,
            structured,
            result,
            error,
            ..
        } = part
            && id == call_id
        {
            if status == "streaming" || status == "pending" {
                *status = "running".into();
            }
            if executed.is_some() {
                *existing_executed = executed;
            }
            if name != "video_gen" && existing_name == "image_gen" && !existing.is_empty() {
                if route.is_some()
                    && matches!(existing[0].as_str(), "Creating image…" | "Editing image…")
                {
                    existing[0] = image_progress(&existing[0]);
                }
                return;
            }
            if matches!(name, "image_gen" | "video_gen") {
                input.clear();
                *existing_name = name.to_owned();
                *structured = None;
                *result = None;
                *error = None;
            }
            *existing = lines;
            return;
        }
    }
    parts.push(ui::MessagePart::Tool {
        id: call_id.to_owned(),
        name: name.to_owned(),
        status: "running".into(),
        input: String::new(),
        content: lines,
        executed,
        time: ui::ToolTime::default(),
        structured: None,
        result: None,
        error: None,
    });
}

fn tool_progress_text(payload: &Value, name: Option<&str>) -> String {
    let structured = &payload["structured"];
    if name == Some("video_gen")
        || structured.get("video").is_some()
        || crate::video::calls(structured).next().is_some()
    {
        return crate::video::progress(structured).unwrap_or_else(|| "Preparing video…".into());
    }
    if crate::workspace::image_calls(&payload["structured"])
        .next()
        .is_some()
    {
        return payload["content"][0]["text"]
            .as_str()
            .filter(|progress| image_route(progress).is_some())
            .unwrap_or("Creating image…")
            .into();
    }
    let mut lines = Vec::new();
    if let Some(items) = payload.get("content").and_then(Value::as_array) {
        for item in items {
            match item.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(text) = item.get("text").and_then(Value::as_str) {
                        lines.push(text.to_owned());
                    }
                }
                Some("file") => {
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("Attachment");
                    let mime = item.get("mime").and_then(Value::as_str).unwrap_or("");
                    lines.push(format!("Attachment: {name} ({mime})"));
                }
                _ => {}
            }
        }
    }
    if lines.is_empty()
        && let Some(structured) = payload.get("structured")
        && let Some(map) = structured.as_object()
        && !map.is_empty()
    {
        lines.push(crate::view::safe_text(&structured.to_string()));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_wait_for_disk_space_is_shown_once_until_the_session_moves_on() {
        let mut overlay = TranscriptOverlay::default();
        let status = |status: Value| json!({"type":"session.status","data":{"sessionID":"ses_a","status":status}});
        let waiting = "Waiting: less than 256 MB free on this disk.";
        overlay.observe_event(
            &status(json!({"type":"retry","attempt":0,"message":waiting,"next":1})),
            Some("ses_a"),
        );
        let mut messages = Vec::new();
        overlay.apply_to_messages("ses_a", &mut messages);
        overlay.apply_to_messages("ses_a", &mut messages);
        assert_eq!(messages.len(), 1, "the reason must be on screen once");
        overlay.observe_event(&status(json!({"type":"busy"})), Some("ses_a"));
        overlay.apply_to_messages("ses_a", &mut messages);
        assert!(messages.is_empty());
    }

    #[test]
    fn review_desktop_coalesced_parts_keep_first_seen_order_across_publications() {
        let mut overlay = TranscriptOverlay::default();
        let mut messages = Vec::new();
        for (kind, ordinal, delta) in [
            ("session.reasoning.delta.1", 0, "Checking"),
            ("session.text.delta.1", 0, "First"),
            ("session.reasoning.delta.1", 0, " inputs"),
            ("session.reasoning.delta.1", 1, "Verifying"),
            ("session.text.delta.1", 1, "Second"),
        ] {
            let event = json!({"type":kind,"data":{"sessionID":"ses_1","assistantMessageID":"msg_1","ordinal":ordinal,"delta":delta}});
            assert!(overlay.observe_event(&event, Some("ses_1")));
        }
        for _ in 0..2 {
            overlay.apply_to_messages("ses_1", &mut messages);
            assert_eq!(messages.len(), 1);
            let parts = &messages[0].parts;
            assert!(
                matches!(parts.as_slice(), [
                ui::MessagePart::Reasoning(check), ui::MessagePart::Text(first),
                ui::MessagePart::Reasoning(verify), ui::MessagePart::Text(second),
            ] if check.text == "Checking inputs" && first == "First" && verify.text == "Verifying" && second == "Second"),
                "{parts:?}"
            );
            assert_eq!(messages[0].text, "First\nSecond");
        }
    }

    #[test]
    fn stream_performance_background_fragments_do_not_occupy_the_selected_overlay() {
        let mut overlay = TranscriptOverlay::default();
        let fragment = |id| json!({"type":"session.text.delta.1","data":{"sessionID":id,"assistantMessageID":"msg_1","ordinal":0,"delta":"part"}});
        assert!(overlay.observe_event(&fragment("selected"), Some("selected")));
        assert!(!overlay.observe_event(&fragment("other"), Some("selected")));
        assert!(!overlay.has_live_messages("other"));
        let mut messages = Vec::new();
        overlay.apply_to_messages("selected", &mut messages);
        assert_eq!(messages[0].text, "part");
    }

    #[test]
    fn shell_activity_is_safe_before_and_after_the_input_finishes_streaming() {
        let mut parts = Vec::new();
        for input in [
            r#"{"command":"bun run build private_"#,
            r#"{"command":"bun run build private_path","workdir":"private_folder"}"#,
        ] {
            apply_tool_input(&mut parts, "call_1", "shell", None, input);
            assert!(!format!("{parts:?}").contains("private_"));
        }
        assert!(
            matches!(&parts[..], [ui::MessagePart::Tool { input, .. }] if input.contains("Build project"))
        );
    }

    #[test]
    fn generated_image_resume_hides_partial_tool_input_and_progress_without_a_start_event() {
        for (name, status) in [
            ("image_gen", "running"),
            ("execute", "streaming"),
            ("execute", "running"),
        ] {
            let mut snapshot = live_snapshot(json!({"tool":{"call_1":{
                "input":"private-partial", "content":[{"type":"text", "text":"private-result"}],
                "structured":{}
            }}}));
            if name == "execute" && status == "running" {
                snapshot[0]["metadata"][LIVE_METADATA]["tool"]["call_1"]["structured"] =
                    json!({"toolCalls":[{"name":"image_gen","status":"running"}]});
            }
            snapshot[0]["content"] = json!([{"type":"tool", "id":"call_1", "name":name,
                "state":{"status":status, "input":"private-partial"}}]);
            let mut overlay = TranscriptOverlay::default();
            overlay.reconcile_snapshot("ses_1", &snapshot);
            let mut messages = Vec::new();
            overlay.apply_to_messages("ses_1", &mut messages);
            assert!(!messages.is_empty());
            let body = crate::view::transcript_body(&messages[0], false);
            assert!(!body.contains("private-"));
            if status == "running" {
                assert!(body.contains("Creating image"));
            }
        }
        let mut parts = Vec::new();
        apply_tool_progress(
            &mut parts,
            "draw",
            "image_gen",
            Some(false),
            "Generating with Nano Banana · Antigravity CLI subscription",
        );
        assert!(
            matches!(&parts[..], [ui::MessagePart::Tool {content,..}] if content[0].contains("Nano Banana · Antigravity"))
        );
        let mut unknown = Vec::new();
        apply_tool_input(&mut unknown, "other", "tool", None, r#"{"cmd":"ls"}"#);
        assert!(
            matches!(&unknown[..], [ui::MessagePart::Tool {input,..}] if input == r#"{"cmd":"ls"}"#)
        );
    }

    #[test]
    fn generated_video_direct_and_code_mode_progress_use_only_structured_estimates() {
        use crate::ui_state_tests::{CLIP, video_receipt};
        for name in ["video_gen", "execute"] {
            let mut overlay = TranscriptOverlay::default();
            let mut messages = Vec::new();
            let video = video_receipt(CLIP, 2, "submitting");
            let structured = if name == "execute" {
                json!({"toolCalls":[{"id":"inner","index":0,"name":"video_gen","tool":"video_gen","status":"running",
                    "input":{"prompt":"private-brief"},"structured":{"video":video}}]})
            } else {
                json!({"video":video})
            };
            for (kind, mut data) in [
                (
                    "session.tool.input.started",
                    json!({"name":name,"executed":false}),
                ),
                (
                    "session.tool.input.delta",
                    json!({"delta":r#"{"prompt":"private-brief","code":"private-script"}"#}),
                ),
                (
                    "session.tool.progress",
                    json!({"structured":structured,"content":[{"type":"text","text":"private-echo 94%"}]}),
                ),
            ] {
                data["sessionID"] = json!("ses_art");
                data["assistantMessageID"] = json!("msg_art");
                data["callID"] = json!("clip");
                overlay.observe_event(&json!({"type":kind,"data":data}), Some("ses_art"));
                overlay.apply_to_messages("ses_art", &mut messages);
                assert!(!format!("{messages:?}").contains("private-"));
            }
            let text = crate::view::transcript_body(&messages[0], false);
            for field in [
                "Submitting",
                "Flow",
                "Omni Flash 1.2",
                "3 s",
                "360p",
                "16:9",
                "7 credits estimated",
            ] {
                assert!(text.contains(field), "missing {field}");
            }
            assert!(!text.contains('%') && !text.contains("vid_") && !text.contains("confirmed"));
        }
    }

    #[test]
    fn generated_video_code_mode_shows_the_estimate_after_an_earlier_image_call() {
        use crate::ui_state_tests::{CLIP, video_receipt};
        let calls = json!([{"name":"image_gen","id":"first","index":0,"tool":"image_gen","status":"running"}]);
        let mut both = calls.clone();
        both[0]["status"] = json!("completed");
        both.as_array_mut().unwrap().push(json!({"name":"video_gen","id":"next","index":1,"tool":"video_gen","status":"running",
            "structured":{"video":video_receipt(CLIP,1,"queued")},"input":{"prompt":"private-brief"}}));
        let mut overlay = TranscriptOverlay::default();
        let mut messages = Vec::new();
        for (kind, mut data) in [
            (
                "session.tool.input.started",
                json!({"name":"execute","executed":false}),
            ),
            (
                "session.tool.progress",
                json!({"structured":{"toolCalls":calls}}),
            ),
            (
                "session.tool.progress",
                json!({"structured":{"toolCalls":both},"content":[{"type":"text","text":"private-echo 96%"}]}),
            ),
        ] {
            data["sessionID"] = json!("ses_art");
            data["assistantMessageID"] = json!("msg_art");
            data["callID"] = json!("code");
            overlay.observe_event(&json!({"type":kind,"data":data}), Some("ses_art"));
            overlay.apply_to_messages("ses_art", &mut messages);
        }
        let body = crate::view::transcript_body(&messages[0], false);
        assert!(body.contains("7 credits estimated") && body.contains("Omni Flash 1.2"));
        assert!(!body.contains("private-") && !body.contains("96%") && !body.contains("vid_"));
        assert!(ui::image_targets(&messages).is_empty());
    }

    #[test]
    fn generated_image_progress_is_indeterminate_and_hides_prompts_even_before_settlement() {
        for name in ["image_gen", "execute"] {
            let mut overlay = TranscriptOverlay::default();
            let mut messages = Vec::new();
            for (kind, mut data) in [
                (
                    "session.tool.input.started",
                    json!({"name":name,"executed":false}),
                ),
                (
                    "session.tool.input.delta",
                    json!({"delta":r#"{"code":"return tools.image_gen({prompt: 'private-script'})","prompt":"private-brief"}"#}),
                ),
                (
                    "session.tool.progress",
                    json!({"structured":{"toolCalls":[{"name":"image_gen", "tool":"image_gen", "status":"running", "input":{"prompt":"private-inner"}}]}, "content":[{"type":"text", "text":"private-echo 80%"}]}),
                ),
            ] {
                data["sessionID"] = json!("ses_art");
                data["assistantMessageID"] = json!("msg_art");
                data["callID"] = json!("draw");
                overlay.observe_event(&json!({"type":kind, "data":data}), Some("ses_art"));
                overlay.apply_to_messages("ses_art", &mut messages);
                assert!(!format!("{messages:?}").contains("private-"));
            }
            let text = crate::view::transcript_body(&messages[0], false);
            assert!(text.contains("image") && text.contains("running") && !text.contains('%'));
            assert!(ui::image_targets(&messages).is_empty());
        }
    }

    #[test]
    fn deltas_project_text_reasoning_tool_input_and_progress_into_messages() {
        let mut overlay = TranscriptOverlay::default();
        let mut messages = Vec::new();

        assert!(overlay.observe_event(
            &json!({
                "type": "session.text.delta",
                "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0, "delta": "Hello "}
            }),
            Some("ses_1")
        ));
        assert!(overlay.observe_event(
            &json!({
                "type": "session.text.delta",
                "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0, "delta": "world"}
            }),
            Some("ses_1")
        ));
        assert!(overlay.observe_event(
            &json!({
                "type": "session.reasoning.delta",
                "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0, "delta": "Checking state"}
            }),
            Some("ses_1")
        ));
        assert!(!overlay.observe_event(
            &json!({
                "type": "session.tool.input.started",
                "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "callID": "call_1", "name": "read_file"}
            }),
            Some("ses_1")
        ));
        assert!(overlay.observe_event(
            &json!({
                "type": "session.tool.input.delta",
                "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "callID": "call_1", "delta": "{\"path\":\"a.rs\"}"}
            }),
            Some("ses_1")
        ));
        assert!(overlay.observe_event(
            &json!({
                "type": "session.tool.progress",
                "data": {
                    "sessionID": "ses_1",
                    "assistantMessageID": "msg_1",
                    "callID": "call_1",
                    "structured": {},
                    "content": [{"type": "text", "text": "reading 50%"}]
                }
            }),
            Some("ses_1")
        ));

        overlay.apply_to_messages("ses_1", &mut messages);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].id, "msg_1");
        assert!(messages[0].streaming);
        assert_eq!(messages[0].text, "Hello world");
        assert!(matches!(
            &messages[0].parts[0],
            ui::MessagePart::Text(text) if text == "Hello world"
        ));
        assert!(matches!(
            &messages[0].parts[1],
            ui::MessagePart::Reasoning(part) if part.text == "Checking state"
        ));
        assert!(matches!(
            &messages[0].parts[2],
            ui::MessagePart::Tool { id, name, status, input, content, .. }
                if id == "call_1"
                    && name == "read_file"
                    && status == "running"
                    && input == "{\"path\":\"a.rs\"}"
                    && content == &vec!["reading 50%".to_owned()]
        ));
    }

    #[test]
    fn late_deltas_after_durable_boundaries_including_empty_text_are_ignored() {
        let mut overlay = TranscriptOverlay::default();

        assert!(!overlay.observe_event(
            &json!({
                "type": "session.text.ended",
                "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0, "text": ""}
            }),
            Some("ses_1")
        ));
        assert!(!overlay.observe_event(
            &json!({
                "type": "session.text.delta",
                "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0, "delta": "late fragment"}
            }),
            Some("ses_1")
        ));

        assert!(!overlay.observe_event(
            &json!({
                "type": "session.tool.called",
                "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "callID": "call_1", "input": {}, "executed": true}
            }),
            Some("ses_1")
        ));
        assert!(!overlay.observe_event(
            &json!({
                "type": "session.tool.input.delta",
                "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "callID": "call_1", "delta": "late input"}
            }),
            Some("ses_1")
        ));
        assert!(overlay.observe_event(
            &json!({
                "type": "session.tool.progress",
                "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "callID": "call_1", "structured": {}, "content": [{"type": "text", "text": "active"}]}
            }),
            Some("ses_1")
        ));
        assert!(!overlay.observe_event(
            &json!({
                "type": "session.tool.success",
                "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "callID": "call_1", "structured": {}, "content": [], "executed": true}
            }),
            Some("ses_1")
        ));
        assert!(!overlay.observe_event(
            &json!({
                "type": "session.tool.progress",
                "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "callID": "call_1", "structured": {}, "content": [{"type": "text", "text": "late progress"}]}
            }),
            Some("ses_1")
        ));

        let mut messages = Vec::new();
        overlay.apply_to_messages("ses_1", &mut messages);
        assert!(messages.is_empty());
    }

    #[test]
    fn a_corrected_answer_and_its_draft_each_appear_once_after_a_reconnect() {
        let answers = [("msg_draft", "Ports are eighty"), ("msg_fixed", "[80]")];
        let delta = |id: &str, text: &str| {
            json!({
                "type": "session.text.delta",
                "data": {"sessionID": "ses_1", "assistantMessageID": id, "ordinal": 0, "delta": text}
            })
        };
        let shown = |overlay: &TranscriptOverlay, mut messages: Vec<ui::Message>| {
            overlay.apply_to_messages("ses_1", &mut messages);
            messages
                .into_iter()
                .map(|message| (message.id.to_string(), message.text.to_string()))
                .collect::<Vec<_>>()
        };
        let expected = answers
            .map(|(id, text)| (id.to_owned(), text.to_owned()))
            .to_vec();
        let mut overlay = TranscriptOverlay::default();
        for (id, text) in answers {
            assert!(overlay.observe_event(&delta(id, text), Some("ses_1")));
        }
        assert_eq!(shown(&overlay, Vec::new()), expected);

        overlay.reconcile_snapshot(
            "ses_1",
            &answers.map(|(id, text)| {
                json!({
                    "id": id,
                    "type": "assistant",
                    "time": {"created": 1, "completed": 2},
                    "content": [{"type": "text", "text": text}]
                })
            }),
        );
        for (id, text) in answers {
            assert!(!overlay.observe_event(&delta(id, text), Some("ses_1")));
        }
        let stored = answers
            .map(|(id, text)| ui::Message {
                id: id.into(),
                created: 1,
                streaming: false,
                author: "Agent".into(),
                text: text.into(),
                from_user: false,
                delivery: ui::DeliveryStatus::Sent,
                parts: vec![ui::MessagePart::Text(text.into())],
                rating: None,
            })
            .to_vec();
        assert_eq!(shown(&overlay, stored), expected);
    }

    fn live_fragment(kind: &str, offset: u64, delta: &str) -> Value {
        json!({
            "type": kind,
            "metadata": {"ycoding.offset": offset},
            "data": {"sessionID": "ses_1", "assistantMessageID": "msg_live", "ordinal": 0, "callID": "call_1", "delta": delta}
        })
    }

    fn live_snapshot(live: Value) -> [Value; 1] {
        [json!({
            "id": "msg_live",
            "type": "assistant",
            "time": {"created": 1},
            "metadata": {"ycoding.live": live},
            "content": [{"type": "reasoning", "text": ""}, {"type": "text", "text": ""}]
        })]
    }

    fn words(overlay: &TranscriptOverlay) -> (String, String) {
        let mut messages = Vec::new();
        overlay.apply_to_messages("ses_1", &mut messages);
        let mut thinking = String::new();
        let mut text = String::new();
        for part in messages.iter().flat_map(|message| &message.parts) {
            match part {
                ui::MessagePart::Reasoning(part) => thinking.push_str(&part.text),
                ui::MessagePart::Text(part) => text.push_str(part),
                _ => {}
            }
        }
        (thinking, text)
    }

    #[test]
    fn a_reply_opened_mid_way_shows_everything_so_far_and_each_later_word_once() {
        let mut overlay = TranscriptOverlay::default();
        overlay.observe_event(
            &live_fragment("session.text.delta", 11, "gamma "),
            Some("ses_1"),
        );
        assert_eq!(words(&overlay), (String::new(), String::new()));
        assert!(overlay.take_reread());
        overlay.observe_event(
            &live_fragment("session.text.delta", 17, "delta"),
            Some("ses_1"),
        );
        assert!(!overlay.take_reread());

        overlay.reconcile_snapshot(
            "ses_1",
            &live_snapshot(json!({"reasoning": {"0": "Weighing"}, "text": {"0": "Alpha beta "}})),
        );
        assert_eq!(
            words(&overlay),
            ("Weighing".into(), "Alpha beta gamma delta".into())
        );
        assert!(!overlay.observe_event(
            &live_fragment("session.text.delta", 11, "gamma "),
            Some("ses_1")
        ));
        assert!(overlay.observe_event(
            &live_fragment("session.reasoning.delta", 8, " options"),
            Some("ses_1")
        ));
        assert_eq!(words(&overlay).0, "Weighing options");
    }

    #[test]
    fn running_tool_output_returns_and_an_older_snapshot_never_replaces_newer_output() {
        let progress =
            |text: &str| json!({"content": [{"type": "text", "text": text}], "structured": {}});
        let shown = |overlay: &TranscriptOverlay| {
            let mut messages = Vec::new();
            overlay.apply_to_messages("ses_1", &mut messages);
            messages
                .iter()
                .flat_map(|message| &message.parts)
                .find_map(|part| match part {
                    ui::MessagePart::Tool { content, .. } => Some(content.join("\n")),
                    _ => None,
                })
                .unwrap_or_default()
        };
        let snapshot = live_snapshot(json!({"tool": {"call_1": progress("one")}}));
        let mut overlay = TranscriptOverlay::default();
        overlay.reconcile_snapshot("ses_1", &snapshot);
        assert_eq!(shown(&overlay), "one");

        let mut newer = progress("one two");
        newer["sessionID"] = json!("ses_1");
        newer["assistantMessageID"] = json!("msg_live");
        newer["callID"] = json!("call_1");
        overlay.observe_event(
            &json!({"type": "session.tool.progress", "data": newer}),
            Some("ses_1"),
        );
        overlay.reconcile_snapshot("ses_1", &snapshot);
        assert_eq!(shown(&overlay), "one two");
    }

    #[test]
    fn reconcile_snapshot_settles_completed_messages_and_preserves_active_streaming_parts() {
        let mut overlay = TranscriptOverlay::default();
        assert!(overlay.observe_event(
            &json!({
                "type": "session.text.delta",
                "data": {"sessionID": "ses_1", "assistantMessageID": "msg_done", "ordinal": 0, "delta": "draft"}
            }),
            Some("ses_1")
        ));
        assert!(overlay.observe_event(
            &json!({
                "type": "session.text.delta",
                "data": {"sessionID": "ses_1", "assistantMessageID": "msg_live", "ordinal": 1, "delta": "still streaming"}
            }),
            Some("ses_1")
        ));

        overlay.reconcile_snapshot(
            "ses_1",
            &[
                json!({
                    "id": "msg_done",
                    "type": "assistant",
                    "time": {"created": 1, "completed": 2},
                    "content": [{"type": "text", "text": "canonical"}]
                }),
                json!({
                    "id": "msg_live",
                    "type": "assistant",
                    "time": {"created": 3},
                    "content": [{"type": "text", "text": "first"}, {"type": "text", "text": ""}]
                }),
            ],
        );

        assert!(!overlay.observe_event(
            &json!({
                "type": "session.text.delta",
                "data": {"sessionID": "ses_1", "assistantMessageID": "msg_done", "ordinal": 0, "delta": "late"}
            }),
            Some("ses_1")
        ));

        let mut messages = vec![ui::Message {
            id: "msg_live".into(),
            created: 3,
            streaming: true,
            author: "Agent".into(),
            text: "first".into(),
            from_user: false,
            delivery: ui::DeliveryStatus::Sent,
            parts: vec![
                ui::MessagePart::Text("first".into()),
                ui::MessagePart::Text(String::new()),
            ],
            rating: None,
        }];
        overlay.apply_to_messages("ses_1", &mut messages);
        assert_eq!(messages[0].text, "first\nstill streaming");
    }
}
