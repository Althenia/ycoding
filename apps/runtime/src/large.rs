use crate::{convert, message};
use ycoding_core::{
    session::readable::{self, Needle, Part},
    ycoding_schema::{
        DomainDecode, JsonObject, JsonValue, LosslessString, llm::ToolContent, model,
        prompt::FileAttachment, session_error, session_message,
    },
};
use ycoding_protocol::v5;

use session_message::{AssistantContent, AssistantTool, Info, ToolState};
use ycoding_core::ycoding_store::session::Message;

/// Bytes of text a shortened message still shows.
const HEAD: u64 = 4 * 1024;
/// Bytes shown in front of a match.
const BEFORE_MATCH: u64 = 1024;
const METADATA_BYTES: usize = 16 * 1024;
const ATTACHMENTS: usize = 64;
const PREVIEW_PARTS: usize = 64;
/// Metadata that tells a client how, or whether, to show a message.
const MARKS: [&str; 10] = [
    "contextSource",
    "compactionCheckpoint",
    "decisionInputID",
    "liveControl",
    "source",
    "dots",
    "autonomy",
    "goalDecision",
    "review",
    "instruction",
];

/// A place in a nested value.
enum Level<'a> {
    Object(std::slice::Iter<'a, (LosslessString, JsonValue)>),
    Array(std::slice::Iter<'a, JsonValue>),
}

fn slice(part: Part, revision: &str) -> v5::SessionMessageResultSlice {
    v5::SessionMessageResultSlice {
        offset: part.offset(),
        next: part.next(),
        text: convert::text(&part.text),
        total: part.total,
        revision: revision.to_owned(),
        found: None,
        found_end: None,
    }
}

/// One part of a message: about `limit` bytes from byte `offset` and at least one character, or
/// the bytes around the next match. Only that part is copied.
pub fn part(
    info: &Info,
    revision: &str,
    offset: u64,
    limit: u64,
    search: Option<&Needle>,
) -> v5::SessionMessageResultSlice {
    let found = search.and_then(|needle| needle.find(info, offset));
    let offset = found.map_or(offset, |(start, _)| start.saturating_sub(BEFORE_MATCH));
    let limit = found.map_or(limit, |(_, end)| limit.max(end - offset));
    let mut read = Part::new(offset, limit);
    readable::read(info, &mut read);
    v5::SessionMessageResultSlice {
        found: found.map(|(start, _)| start),
        found_end: found.map(|(_, end)| end),
        ..slice(read, revision)
    }
}

/// One part of a stored message as JSON. Copies that part only.
pub fn record(
    row: &Message,
    revision: &str,
    offset: u64,
    limit: u64,
) -> v5::SessionMessageResultSlice {
    let mut read = Part::new(offset, limit);
    readable::record(&mut read, row);
    slice(read, revision)
}

/// Names the message a record belongs to without its content.
pub fn named(row: &Message) -> Result<v5::SessionMessageInfo, message::Unrepresentable> {
    let id = session_message::Id::new(row.id.clone())
        .map_err(|_| message::Unrepresentable("message ID"))?;
    let created = DomainDecode::decode(&JsonValue::Number(row.time_created as f64))
        .map_err(|_| message::Unrepresentable("message time"))?;
    message::message(&Info::System(session_message::System {
        id,
        metadata: None,
        time: session_message::BaseTime { created },
        text: LosslessString::default(),
    }))
}

/// One message as it goes on the wire: whole, or shortened when it takes more than `limit` bytes.
pub fn row(
    info: &Info,
    limit: u64,
) -> Result<(v5::SessionMessageInfo, bool), message::Unrepresentable> {
    use prost::Message as _;
    if !longer(info, limit) {
        let whole = message::message(info)?;
        if whole.encoded_len() as u64 <= limit {
            return Ok((whole, false));
        }
    }
    Ok((shortened(info, limit)?, true))
}

/// Keeps the kind and the marks of a message, so clients show or hide it like the original.
pub fn shortened(
    info: &Info,
    limit: u64,
) -> Result<v5::SessionMessageInfo, message::Unrepresentable> {
    use prost::Message as _;
    let budget = limit.min(ycoding_protocol::limits::INLINE_BODY_BYTES);
    if let Info::Assistant(message) = info {
        let mut identity = Room(budget);
        identity.texts([message.id.as_lossless(), &message.agent]);
        identity.model(&message.model);
        if identity.0 == 0 {
            return Err(message::Unrepresentable("assistant identity byte limit"));
        }
    }
    for bare in [false, true] {
        let short = message::message(&preview(info, bare))?;
        if short.encoded_len() as u64 <= budget {
            return Ok(short);
        }
    }
    Err(message::Unrepresentable("shortened message byte limit"))
}

/// Whether a client shows this message and may offer to read it in parts.
pub fn readable(info: &Info) -> bool {
    match info {
        Info::User(_) | Info::Assistant(_) | Info::Shell(_) | Info::Skill(_) => true,
        Info::Synthetic(message) => {
            let mark = |key: &str| {
                message
                    .metadata
                    .as_ref()
                    .and_then(|data| data.get(&key.into()))
            };
            let source = matches!(
                mark("contextSource"),
                Some(JsonValue::String(source))
                    if matches!(source.as_str(), Some("session-state" | "team-view"))
            );
            !source && mark("compactionCheckpoint").is_none() && mark("decisionInputID").is_none()
        }
        Info::AgentSelected(_) | Info::ModelSelected(_) | Info::System(_) | Info::Compaction(_) => {
            false
        }
    }
}

/// Whether a message takes more than `limit` bytes on the wire at the very least. Copies nothing.
fn longer(info: &Info, limit: u64) -> bool {
    let mut room = Room(limit);
    room.message(info);
    room.0 == 0
}

/// What is left of a byte limit after counting the least a value takes on the wire.
struct Room(u64);

impl Room {
    fn take(&mut self, bytes: usize) {
        self.0 = self.0.saturating_sub(bytes as u64);
    }

    fn text(&mut self, text: &LosslessString) {
        self.take(text_bytes(text));
    }

    fn texts<'a>(&mut self, texts: impl IntoIterator<Item = &'a LosslessString>) {
        texts.into_iter().for_each(|text| self.text(text));
    }

    fn object(&mut self, object: &JsonObject) {
        self.nested(Level::Object(object.iter()));
    }

    fn objects<'a>(&mut self, objects: impl IntoIterator<Item = &'a JsonObject>) {
        objects.into_iter().for_each(|object| self.object(object));
    }

    fn value(&mut self, value: &JsonValue) {
        self.nested(Level::Array(std::slice::from_ref(value).iter()));
    }

    fn nested(&mut self, level: Level<'_>) {
        let mut open = vec![level];
        while self.0 > 0
            && let Some(level) = open.last_mut()
        {
            let next = match level {
                Level::Object(entries) => entries.next().map(|(key, value)| {
                    self.text(key);
                    value
                }),
                Level::Array(items) => items.next(),
            };
            match next {
                None => drop(open.pop()),
                Some(JsonValue::Null | JsonValue::Bool(_)) => self.take(2),
                Some(JsonValue::Number(_)) => self.take(9),
                Some(JsonValue::String(text)) => {
                    self.take(2);
                    self.text(text);
                }
                Some(JsonValue::Object(object)) => {
                    self.take(2);
                    open.push(Level::Object(object.iter()));
                }
                Some(JsonValue::Array(items)) => {
                    self.take(2);
                    open.push(Level::Array(items.iter()));
                }
            }
        }
    }

    fn model(&mut self, model: &model::Ref) {
        self.texts([&model.id, &model.provider_id.0]);
        self.texts(&model.variant);
        self.texts(model.profile.iter().map(|profile| &profile.0));
    }

    fn tool(&mut self, tool: &AssistantTool) {
        self.texts([&tool.id, &tool.name]);
        self.objects(
            tool.provider_state
                .iter()
                .chain(&tool.provider_result_state),
        );
        let (input, structured, content, result) = match &tool.state {
            ToolState::Streaming(state) => return self.text(&state.input),
            ToolState::Running(state) => (&state.input, &state.structured, &state.content, &None),
            ToolState::Completed(state) => (
                &state.input,
                &state.structured,
                &state.content,
                &state.result,
            ),
            ToolState::Error(state) => {
                self.texts([&state.error.r#type, &state.error.message]);
                (
                    &state.input,
                    &state.structured,
                    &state.content,
                    &state.result,
                )
            }
        };
        self.objects([input, structured]);
        self.take(content.len().saturating_mul(8));
        for item in content {
            if self.0 == 0 {
                return;
            }
            match item {
                ToolContent::Text(item) => self.text(&item.text),
                ToolContent::File(item) => {
                    self.texts([&item.uri, &item.mime].into_iter().chain(&item.name));
                }
            }
        }
        if let Some(result) = result {
            self.value(result);
        }
    }

    fn message(&mut self, info: &Info) {
        match info {
            Info::AgentSelected(message) => self.objects(&message.metadata),
            Info::ModelSelected(message) => self.objects(&message.metadata),
            Info::User(message) => {
                self.objects(&message.metadata);
                self.text(&message.text);
                for file in message.files.iter().flatten() {
                    self.texts(attachment(file));
                }
                for agent in message.agents.iter().flatten() {
                    self.text(&agent.name);
                }
            }
            Info::Synthetic(message) => {
                self.objects(&message.metadata);
                self.texts([&message.text].into_iter().chain(&message.description));
            }
            Info::System(message) => {
                self.objects(&message.metadata);
                self.text(&message.text);
            }
            Info::Skill(message) => {
                self.objects(&message.metadata);
                self.texts([&message.text].into_iter().chain(&message.directory));
            }
            Info::Shell(message) => {
                self.objects(&message.metadata);
                self.text(&message.command);
                self.texts(message.output.iter().map(|output| &output.output));
            }
            Info::Assistant(message) => {
                self.objects(&message.metadata);
                self.text(&message.agent);
                self.model(&message.model);
                for error in message
                    .error
                    .iter()
                    .chain(message.retry.iter().map(|retry| &retry.error))
                {
                    self.texts([&error.r#type, &error.message]);
                }
                for reroute in message.reroutes.iter().flatten() {
                    self.take(8);
                    self.model(&reroute.from);
                    self.model(&reroute.model);
                    self.texts([&reroute.error.r#type, &reroute.error.message]);
                    if self.0 == 0 {
                        return;
                    }
                }
                if let Some(snapshot) = &message.snapshot {
                    self.texts(
                        snapshot
                            .start
                            .iter()
                            .chain(&snapshot.end)
                            .map(|id| id.as_lossless()),
                    );
                    self.texts(&snapshot.unavailable);
                    for path in snapshot.files.iter().flatten() {
                        self.take(2);
                        self.text(path.as_lossless());
                        if self.0 == 0 {
                            return;
                        }
                    }
                }
                for item in message.skill_deactivations.iter().flatten() {
                    self.texts([&item.skill, &item.reason]);
                    if self.0 == 0 {
                        return;
                    }
                }
                self.take(message.content.len().saturating_mul(8));
                for part in &message.content {
                    match part {
                        AssistantContent::Text(part) => {
                            self.text(&part.text);
                            for item in part.breaks.iter().flatten() {
                                self.take(4);
                                self.text(item.after.as_lossless());
                                if self.0 == 0 {
                                    return;
                                }
                            }
                        }
                        AssistantContent::Reasoning(part) => {
                            self.text(&part.text);
                            self.objects(&part.state);
                        }
                        AssistantContent::Tool(tool) => self.tool(tool),
                    }
                    if self.0 == 0 {
                        return;
                    }
                }
            }
            Info::Compaction(message) => {
                self.objects(&compaction(message).metadata);
                use session_message::Compaction;
                match message {
                    Compaction::RunningV1(value) => self.texts([&value.summary, &value.recent]),
                    Compaction::CompletedV1(value) => self.texts([&value.summary, &value.recent]),
                    Compaction::FailedV1(value) => self.text(&value.error.message),
                    Compaction::Pending(value) => {
                        self.texts(value.summary.iter().chain(&value.recent));
                    }
                    Compaction::Running(value) => {
                        self.texts(value.summary.iter().chain(&value.recent));
                    }
                    Compaction::Completed(value) => {
                        self.texts(value.summary.iter().chain(&value.recent));
                    }
                    Compaction::Failed(value) => {
                        self.text(&value.error.message);
                        self.texts(value.summary.iter().chain(&value.recent));
                    }
                }
            }
        }
    }
}

fn attachment(file: &FileAttachment) -> impl Iterator<Item = &LosslessString> {
    [&file.content.digest.0, &file.content.path, &file.mime]
        .into_iter()
        .chain(&file.name)
        .chain(&file.description)
}

fn compaction(message: &session_message::Compaction) -> &session_message::CompactionBase {
    use session_message::Compaction;
    match message {
        Compaction::Pending(value) => &value.base,
        Compaction::RunningV1(value) => &value.base,
        Compaction::Running(value) => &value.base,
        Compaction::CompletedV1(value) => &value.base,
        Compaction::Completed(value) => &value.base,
        Compaction::FailedV1(value) => &value.base,
        Compaction::Failed(value) => &value.base,
    }
}

fn head(text: &LosslessString) -> LosslessString {
    let mut read = Part::new(0, HEAD);
    readable::lossless(&mut read, text);
    noted(read)
}

fn noted(read: Part) -> LosslessString {
    let shown = read.text.len() as u64;
    let mut text = read.text;
    if shown < read.total {
        text.push_str(&format!(
            "\n\n[Shortened: this message is too large to load at once. {shown} of {} bytes are shown.]",
            read.total
        ));
    }
    text.into()
}

fn metadata(data: &Option<JsonObject>, bare: bool) -> Option<JsonObject> {
    let data = data.as_ref()?;
    let mut left = if bare { 0 } else { METADATA_BYTES };
    let mut kept = JsonObject::new();
    for (key, value) in data.iter() {
        let bytes = key.heap_bytes() + value.heap_bytes();
        let mark = key.as_str().is_some_and(|key| MARKS.contains(&key));
        if bytes <= left {
            left -= bytes;
            kept.insert(key.clone(), value.clone());
        } else if mark {
            let small = value.heap_bytes() <= 256;
            kept.insert(
                key.clone(),
                if small {
                    value.clone()
                } else {
                    JsonValue::Bool(true)
                },
            );
        }
    }
    Some(kept)
}

/// The first attachments that take no more than `METADATA_BYTES` together.
fn first<T: Clone>(
    items: &Option<Vec<T>>,
    bare: bool,
    bytes: impl Fn(&T) -> usize,
) -> Option<Vec<T>> {
    let mut left = METADATA_BYTES;
    items.as_ref().filter(|_| !bare).map(|items| {
        items
            .iter()
            .take(ATTACHMENTS)
            .take_while(|item| {
                let bytes = bytes(item);
                let fits = bytes <= left;
                left = left.saturating_sub(bytes);
                fits
            })
            .cloned()
            .collect()
    })
}

fn text_bytes(text: &LosslessString) -> usize {
    text.as_str().map_or_else(|| text.len() * 2, str::len)
}

fn prefix(text: &LosslessString, left: &mut usize) -> LosslessString {
    if let Some(value) = text.as_str() {
        let end = value.floor_char_boundary(*left);
        *left = if end < value.len() { 0 } else { *left - end };
        return value[..end].into();
    }
    let mut units = 0;
    for ch in char::decode_utf16(text.code_units()) {
        let ch = ch.unwrap_or(char::REPLACEMENT_CHARACTER);
        if ch.len_utf8() > *left {
            *left = 0;
            break;
        }
        *left -= ch.len_utf8();
        units += ch.len_utf16();
    }
    LosslessString::from_utf16(text.code_units().take(units).collect())
}

fn tool_preview(tool: &AssistantTool, left: &mut usize) -> Option<AssistantContent> {
    if tool.name.as_str() == Some("goal")
        || (tool.name.as_str() == Some("skill")
            && matches!(&tool.state, ToolState::Completed(state)
                if state.structured.get(&"alreadyActive".into()) == Some(&JsonValue::Bool(true))))
    {
        return None;
    }
    *left = left.checked_sub(text_bytes(&tool.name) + text_bytes(&tool.id))?;
    let status = |details: &JsonObject| {
        let mut kept = JsonObject::new();
        for (key, value) in details.iter() {
            let show = match (tool.name.as_str(), key.as_str(), value) {
                (Some("shell" | "bash"), Some("exit"), JsonValue::Number(_))
                | (Some("shell" | "bash"), Some("timeout" | "memoryLimit"), JsonValue::Bool(_)) => {
                    true
                }
                (Some("shell" | "bash"), Some("shellID"), JsonValue::String(id)) => id
                    .as_str()
                    .and_then(|id| id.strip_prefix("sh_"))
                    .is_some_and(|id| {
                        !id.is_empty()
                            && id.len() <= 125
                            && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
                    }),
                (Some("subagent" | "task"), Some("status"), JsonValue::String(status)) => matches!(
                    status.as_str(),
                    Some("running" | "completed" | "failed" | "cancelled")
                ),
                _ => false,
            };
            if show {
                kept.insert(key.clone(), value.clone());
            }
        }
        kept
    };
    let state = match &tool.state {
        ToolState::Streaming(_) => ToolState::Streaming(session_message::ToolStateStreaming {
            input: LosslessString::default(),
        }),
        ToolState::Running(state) => ToolState::Running(session_message::ToolStateRunning {
            input: JsonObject::new(),
            structured: status(&state.structured),
            content: Vec::new(),
        }),
        ToolState::Completed(state) => ToolState::Completed(session_message::ToolStateCompleted {
            input: JsonObject::new(),
            structured: status(&state.structured),
            content: Vec::new(),
            result: None,
        }),
        ToolState::Error(state) => ToolState::Error(session_message::ToolStateError {
            input: JsonObject::new(),
            structured: status(&state.structured),
            content: Vec::new(),
            error: session_error::Error {
                r#type: prefix(&state.error.r#type, &mut 128),
                message: LosslessString::default(),
            },
            result: None,
        }),
    };
    Some(AssistantContent::Tool(Box::new(AssistantTool {
        id: tool.id.clone(),
        name: tool.name.clone(),
        executed: tool.executed,
        provider_state: None,
        provider_result_state: None,
        state,
        time: tool.time.clone(),
    })))
}

fn assistant_preview(
    message: &session_message::Assistant,
    bare: bool,
) -> session_message::Assistant {
    let mut marks = metadata(&message.metadata, bare).unwrap_or_default();
    marks.insert("ycoding.shortened".into(), JsonValue::Bool(true));
    let open = message.time.completed.is_none();
    let live = "ycoding.live".into();
    marks.remove(&live);
    let live_text = if open
        && let Some(JsonValue::Object(parts)) =
            message.metadata.as_ref().and_then(|data| data.get(&live))
        && let Some(JsonValue::Object(text)) = parts.get(&"text".into())
    {
        Some(text)
    } else {
        None
    };
    let mut content = Vec::new();
    let mut details = if bare { HEAD as usize } else { METADATA_BYTES };
    for (index, part) in message.content.iter().enumerate().rev() {
        if content.len() == PREVIEW_PARTS {
            break;
        }
        if let AssistantContent::Tool(tool) = part
            && let Some(summary) = tool_preview(tool, &mut details)
        {
            content.push((index, summary));
        }
    }
    let texts = message
        .content
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            AssistantContent::Text(text) => Some((index, text)),
            _ => None,
        });
    let after_tool = message
        .content
        .iter()
        .rposition(|part| matches!(part, AssistantContent::Tool(_)))
        .map_or(0, |index| index + 1);
    let mut parts = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    let mut count = texts.clone().count();
    for (index, text) in texts.rev() {
        count -= 1;
        if (open && count >= PREVIEW_PARTS) || (!open && text.text.is_empty()) {
            continue;
        }
        let priority = match text.phase.as_ref().and_then(LosslessString::as_str) {
            Some("commentary") => 3,
            _ if index < after_tool => 2,
            Some("final_answer") => 0,
            _ => 1,
        };
        if parts[priority].len() < PREVIEW_PARTS {
            parts[priority].push((index, count, text));
        }
    }
    let mut left = HEAD as usize;
    let mut breaks_left = PREVIEW_PARTS;
    let mut fragments = JsonObject::new();
    for (index, ordinal, part) in parts.into_iter().flatten().take(PREVIEW_PARTS) {
        if let Some(live_text) = live_text {
            let key = ordinal.to_string().into();
            if let Some(JsonValue::String(delta)) = live_text.get(&key) {
                fragments.insert(key, JsonValue::String(prefix(delta, &mut left)));
            }
        }
        let text = prefix(&part.text, &mut left);
        if !open && text.is_empty() {
            continue;
        }
        let breaks = part.breaks.as_ref().filter(|_| !bare).map(|breaks| {
            let end = text.len() as i64;
            let kept: Vec<_> = breaks
                .iter()
                .take(breaks_left)
                .filter(|item| item.offset.get() <= end && item.after.as_lossless().len() <= 128)
                .cloned()
                .collect();
            breaks_left -= kept.len();
            kept
        });
        content.push((
            index,
            AssistantContent::Text(session_message::AssistantText {
                text,
                phase: part.phase.clone(),
                breaks,
                time: part.time.clone(),
            }),
        ));
    }
    if !fragments.is_empty() {
        let mut kept = JsonObject::new();
        kept.insert("text".into(), JsonValue::Object(fragments));
        marks.insert(live, JsonValue::Object(kept));
    }
    content.sort_unstable_by_key(|(index, _)| *index);
    session_message::Assistant {
        id: message.id.clone(),
        metadata: Some(marks),
        time: message.time.clone(),
        agent: message.agent.clone(),
        model: message.model.clone(),
        content: content.into_iter().map(|(_, part)| part).collect(),
        skill_deactivations: None,
        snapshot: None,
        finish: message.finish.clone(),
        cost: message.cost,
        tokens: message.tokens.clone(),
        diagnostics: message.diagnostics.as_ref().filter(|_| !bare).cloned(),
        error: message.error.as_ref().map(|error| session_error::Error {
            r#type: prefix(&error.r#type, &mut 128),
            message: head(&error.message),
        }),
        retry: None,
        reroutes: None,
        rating: message.rating,
    }
}

fn preview(info: &Info, bare: bool) -> Info {
    let marks = |data| metadata(data, bare);
    match info {
        Info::User(message) => Info::User(session_message::User {
            id: message.id.clone(),
            metadata: marks(&message.metadata),
            time: message.time.clone(),
            text: head(&message.text),
            files: first(&message.files, bare, |file| {
                attachment(file).map(LosslessString::heap_bytes).sum()
            }),
            agents: first(&message.agents, bare, |agent| agent.name.heap_bytes()),
        }),
        Info::Synthetic(message) => Info::Synthetic(session_message::Synthetic {
            id: message.id.clone(),
            metadata: marks(&message.metadata),
            time: message.time.clone(),
            text: head(&message.text),
            description: message.description.as_ref().map(head),
        }),
        Info::System(message) => Info::System(session_message::System {
            id: message.id.clone(),
            metadata: marks(&message.metadata),
            time: message.time.clone(),
            text: head(&message.text),
        }),
        Info::Skill(message) => Info::Skill(session_message::Skill {
            id: message.id.clone(),
            metadata: marks(&message.metadata),
            time: message.time.clone(),
            skill: message.skill.clone(),
            name: message.name.clone(),
            text: head(&message.text),
            directory: message.directory.as_ref().map(head),
            conflicts: None,
            skill_deactivations: None,
        }),
        Info::Shell(message) => Info::Shell(session_message::Shell {
            id: message.id.clone(),
            metadata: marks(&message.metadata),
            time: message.time.clone(),
            shell_id: message.shell_id.clone(),
            command: head(&message.command),
            status: message.status,
            exit: message.exit,
            output: message.output.as_ref().map(|output| {
                ycoding_core::ycoding_schema::shell::Output {
                    output: head(&output.output),
                    cursor: output.cursor,
                    size: output.size,
                    truncated: true,
                }
            }),
        }),
        Info::Assistant(message) => Info::Assistant(Box::new(assistant_preview(message, bare))),
        Info::AgentSelected(message) => Info::AgentSelected(session_message::AgentSelected {
            metadata: marks(&message.metadata),
            id: message.id.clone(),
            time: message.time.clone(),
            agent: message.agent.clone(),
        }),
        Info::ModelSelected(message) => Info::ModelSelected(session_message::ModelSelected {
            metadata: marks(&message.metadata),
            id: message.id.clone(),
            time: message.time.clone(),
            model: message.model.clone(),
            previous: message.previous.clone(),
        }),
        Info::Compaction(message) => {
            let base = compaction(message);
            let mut marks = JsonObject::new();
            marks.insert("compactionCheckpoint".into(), JsonValue::Bool(true));
            Info::System(session_message::System {
                id: base.id.clone(),
                metadata: Some(marks),
                time: base.time.clone(),
                text: "[Internal record, shortened]".into(),
            })
        }
    }
}

#[cfg(test)]
mod heap {
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        cell::Cell,
    };

    std::thread_local! {
        static LIVE: Cell<isize> = const { Cell::new(0) };
        static PEAK: Cell<isize> = const { Cell::new(0) };
    }

    struct Measured;

    #[global_allocator]
    static MEASURED: Measured = Measured;

    fn changed(bytes: isize) {
        let _ = LIVE.try_with(|live| {
            live.set(live.get() + bytes);
            let _ = PEAK.try_with(|peak| peak.set(peak.get().max(live.get())));
        });
    }

    unsafe impl GlobalAlloc for Measured {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            changed(layout.size() as isize);
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, place: *mut u8, layout: Layout) {
            changed(-(layout.size() as isize));
            unsafe { System.dealloc(place, layout) }
        }

        unsafe fn realloc(&self, place: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            changed(size as isize);
            let next = unsafe { System.realloc(place, layout, size) };
            changed(-(layout.size() as isize));
            next
        }
    }

    /// The most bytes `work` held at once on this thread.
    pub fn peak(work: impl FnOnce()) -> usize {
        let before = LIVE.get();
        PEAK.set(before);
        work();
        usize::try_from(PEAK.get() - before).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_core::ycoding_schema::{DomainDecode, DomainEncode, parse_json};

    /// The row the store keeps for a message.
    fn stored(info: &Info) -> Message {
        let JsonValue::Object(all) = info.encode() else {
            unreachable!()
        };
        let mut data = JsonObject::new();
        for (key, value) in all.iter() {
            if !matches!(key.as_str(), Some("id" | "type")) {
                data.insert(key.clone(), value.clone());
            }
        }
        let Some(JsonValue::String(kind)) = all.get(&"type".into()) else {
            unreachable!()
        };
        Message {
            id: info.id().as_lossless().clone(),
            session_id: "ses_one".into(),
            type_: kind.clone(),
            seq: 1,
            time_created: 1,
            time_updated: 1,
            data: JsonValue::Object(data),
        }
    }

    fn part(info: &Info, offset: u64, limit: u64) -> v5::SessionMessageResultSlice {
        super::part(info, "one", offset, limit, None)
    }

    fn utf8(part: &v5::SessionMessageResultSlice) -> &str {
        let Some(v5::lossless_string::Encoding::Utf8(text)) = &part.text.encoding else {
            panic!("a part is UTF-8")
        };
        text
    }

    fn info(json: &str) -> Info {
        Info::decode(&parse_json(json).unwrap()).unwrap()
    }

    fn joined(info: &Info, limit: u64) -> (String, u64) {
        let (mut text, mut at, mut total) = (String::new(), Some(0), 0);
        while let Some(offset) = at {
            let part = part(info, offset, limit);
            assert_eq!(part.offset, offset);
            text.push_str(&convert::readable(&convert::domain(&part.text).unwrap()));
            (at, total) = (part.next, part.total);
        }
        (text, total)
    }

    fn assistant(parts: &str) -> Info {
        info(&format!(
            r#"{{"id":"msg_mixed","type":"assistant","time":{{"created":1,"completed":10}},"agent":"build","model":{{"id":"m","providerID":"p"}},"finish":"stop","content":[{parts}]}}"#
        ))
    }

    fn assistant_wire(message: &Info) -> v5::SessionMessageAssistant {
        use prost::Message as _;
        let (short, cut) = row(message, 65_536).unwrap();
        assert!(cut);
        let bytes = short.encode_to_vec();
        assert!(bytes.len() <= 65_536);
        ycoding_protocol::validate_binary("ycoding.v5.Session_Message_Info", &bytes).unwrap();
        let decoded = v5::SessionMessageInfo::decode(bytes.as_slice()).unwrap();
        let Some(v5::session_message_info::Kind::Value8(assistant)) = decoded.kind else {
            panic!("a preview must still be an assistant")
        };
        assert_eq!(assistant.id, convert::text("msg_mixed"));
        assert_eq!(assistant.time.completed, Some(10.0));
        assert_eq!(assistant.finish, Some(1));
        assistant
    }

    #[test]
    fn assistant_preview_keeps_only_authored_prose_with_its_original_phase_and_breaks() {
        use v5::session_message_assistant_content_item::Kind;
        let filler = "x".repeat(80_000);
        let message = assistant(&format!(
            r#"
                {{"type":"text","phase":"commentary","text":"Checking."}},
                {{"type":"reasoning","text":"PRIVATE_THOUGHT","state":{{"signature":"PRIVATE_STATE"}}}},
                {{"type":"tool","id":"call_shell","name":"shell","executed":true,"time":{{"created":2,"ran":3,"completed":5}},
                 "providerState":{{"private":"PROVIDER_INPUT"}},"providerResultState":{{"private":"PROVIDER_RESULT"}},
                 "state":{{"status":"completed","input":{{"command":"echo __file__ TOOL_ARGUMENT"}},"structured":{{"note":"TOOL_STRUCTURE"}},
                    "content":[{{"type":"text","text":"```ycoding-ui\nTOOL_OUTPUT\n```{filler}"}}],"result":"TOOL_RESULT"}}}},
                {{"type":"text","phase":"final_answer","text":"Done 🌍.","breaks":[{{"offset":4,"after":"msg_note"}}],"time":{{"created":6,"completed":8}}}},
                {{"type":"text","text":"More detail."}}"#
        ));
        let short = assistant_wire(&message);
        let items = &short.content.items;
        let visible: Vec<_> = items
            .iter()
            .filter_map(|item| match &item.kind {
                Some(Kind::Value1(part)) => {
                    Some((part.phase, convert::domain(&part.text).unwrap()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            visible,
            [
                (Some(1), "Checking.".into()),
                (Some(2), "Done 🌍.".into()),
                (None, "More detail.".into())
            ]
        );
        assert_eq!(items.len(), 4);
        let (Some(Kind::Value3(tool)), Some(Kind::Value1(answer))) =
            (&items[1].kind, &items[2].kind)
        else {
            panic!("preview changed the order or kind of visible parts")
        };
        assert_eq!(tool.name, convert::text("shell"));
        assert_eq!(tool.id, convert::text("call_shell"));
        assert_eq!(tool.executed, Some(true));
        assert_eq!(
            (tool.time.created, tool.time.ran, tool.time.completed),
            (2.0, Some(3.0), Some(5.0))
        );
        assert!(matches!(
            tool.state.kind,
            Some(v5::session_message_assistant_tool_state::Kind::Value3(_))
        ));
        let time = answer.time.as_ref().unwrap();
        assert_eq!((time.created, time.completed), (6.0, Some(8.0)));
        let breaks = &answer.breaks.as_ref().unwrap().items;
        assert_eq!(breaks.len(), 1);
        assert_eq!(
            (breaks[0].offset, &breaks[0].after),
            (4, &convert::text("msg_note"))
        );
        assert!(
            short
                .metadata
                .as_ref()
                .unwrap()
                .entries
                .iter()
                .any(|entry| entry.key == convert::text("ycoding.shortened")
                    && entry.value.kind == Some(v5::value::Kind::Boolean(true)))
        );
        let shown = format!("{short:?}");
        for forbidden in [
            "TOOL_",
            "PRIVATE_",
            "PROVIDER_",
            "__file__",
            "ycoding-ui",
            "Shortened:",
        ] {
            assert!(!shown.contains(forbidden), "preview contained {forbidden}");
        }
        let (readable, _) = joined(&message, 4096);
        assert!(!readable.contains("PRIVATE_"));
        assert!(
            readable.contains("echo __file__ TOOL_ARGUMENT") && readable.contains("TOOL_OUTPUT")
        );
        let hit = super::part(
            &message,
            "rev_mixed",
            0,
            4096,
            Some(&Needle::new("done 🌍").unwrap()),
        );
        assert_eq!(hit.revision, "rev_mixed");
        assert_eq!(hit.found, Some(readable.find("Done 🌍").unwrap() as u64));
        assert_eq!(
            hit.found_end,
            Some(hit.found.unwrap() + "Done 🌍".len() as u64)
        );
        let raw = record(&stored(&message), "rev_mixed", 0, 1 << 20);
        assert_eq!(raw.revision, "rev_mixed");
        assert_eq!(info(utf8(&raw)), message);
    }

    #[test]
    fn readable_slices_count_only_public_paragraphs_and_keep_the_complete_record() {
        let message = assistant(
            r#"{"type":"reasoning","text":"PRIVATE BEFORE"},
               {"type":"text","phase":"commentary","text":"ก🌍"},
               {"type":"reasoning","text":"PRIVATE BETWEEN"},
               {"type":"text","phase":"final_answer","text":"Done."},
               {"type":"reasoning","text":"PRIVATE AFTER"}"#,
        );
        for limit in [1, 2, 3, 5, 48 * 1024] {
            assert_eq!(joined(&message, limit), ("ก🌍\n\nDone.".into(), 14));
        }
        let visible = Needle::new("done").unwrap();
        let hit = super::part(&message, "rev", 0, 1, Some(&visible));
        assert_eq!((hit.found, hit.found_end), (Some(9), Some(13)));
        assert_eq!(utf8(&hit), "ก🌍\n\nDone");
        assert_eq!(visible.find(&message, 10), None);
        assert_eq!(Needle::new("private").unwrap().find(&message, 0), None);
        let only = assistant(r#"{"type":"reasoning","text":"PRIVATE ONLY"}"#);
        let empty = part(&only, 0, 1);
        assert_eq!((utf8(&empty), empty.total, empty.next), ("", 0, None));
        for original in [message, only] {
            let raw = record(&stored(&original), "rev", 0, 1 << 20);
            assert_eq!(info(utf8(&raw)), original);
        }
    }

    #[test]
    fn assistant_preview_has_no_reply_for_tool_only_steps_and_preserves_each_status() {
        use v5::{
            session_message_assistant_content_item::Kind,
            session_message_assistant_tool_state::Kind as State,
        };
        let filler = "q".repeat(80_000);
        let message = assistant(&format!(
            r#"
                {{"type":"tool","id":"call_secret","name":"goal","time":{{"created":1}},"state":{{"status":"streaming","input":"HIDDEN"}}}},
                {{"type":"tool","id":"call_again","name":"skill","time":{{"created":2}},"state":{{"status":"completed","input":{{"id":"HIDDEN"}},"structured":{{"alreadyActive":true}},"content":[]}}}},
                {{"type":"tool","id":"call_a","name":"shell","time":{{"created":3}},"state":{{"status":"streaming","input":"ARGUMENT{filler}"}}}},
                {{"type":"tool","id":"call_b","name":"shell","time":{{"created":4}},"state":{{"status":"running","input":{{}},"structured":{{}},"content":[{{"type":"text","text":"RAW_OUTPUT"}}]}}}},
                {{"type":"tool","id":"call_c","name":"read","time":{{"created":5}},"state":{{"status":"completed","input":{{}},"structured":{{}},"content":[],"result":"RAW_RESULT"}}}},
                {{"type":"tool","id":"call_d","name":"write","time":{{"created":6}},"state":{{"status":"error","input":{{}},"structured":{{}},"content":[],"error":{{"type":"WriteError","message":"RAW_ERROR{filler}"}}}}}}"#
        ));
        let short = assistant_wire(&message);
        let calls = short
            .content
            .items
            .iter()
            .map(|item| {
                let Some(Kind::Value3(tool)) = &item.kind else {
                    panic!("tool-only Step became assistant prose")
                };
                let status = match &tool.state.kind {
                    Some(State::Value1(_)) => "streaming",
                    Some(State::Value2(_)) => "running",
                    Some(State::Value3(_)) => "completed",
                    Some(State::Value4(_)) => "error",
                    None => panic!("missing tool status"),
                };
                (
                    convert::domain(&tool.id).unwrap(),
                    convert::domain(&tool.name).unwrap(),
                    status,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            calls,
            [
                ("call_a".into(), "shell".into(), "streaming"),
                ("call_b".into(), "shell".into(), "running"),
                ("call_c".into(), "read".into(), "completed"),
                ("call_d".into(), "write".into(), "error")
            ]
        );
        assert!(!format!("{short:?}").contains("HIDDEN"));
        let (text, _) = joined(&message, 8192);
        assert!(!text.contains("HIDDEN"));
        for token in ["ARGUMENT", "RAW_OUTPUT", "RAW_RESULT", "RAW_ERROR"] {
            assert!(text.contains(token));
        }
    }

    #[test]
    fn assistant_preview_reserves_the_byte_budget_for_the_answer_after_heavy_parts() {
        use v5::session_message_assistant_content_item::Kind;
        let filler = "b".repeat(2 << 20);
        let answer = "ก".repeat(2048);
        ycoding_protocol::validate_binary(
            "ycoding.v5.LosslessString",
            &prost::Message::encode_to_vec(&convert::text("ready")),
        )
        .unwrap();
        for phase in ["", r#""phase":"final_answer","#] {
            let message = assistant(&format!(
                r#"
                    {{"type":"text","phase":"commentary","text":"{filler}"}},
                    {{"type":"tool","id":"call_shell","name":"shell","time":{{"created":2}},"state":{{"status":"completed","input":{{"command":"{filler}"}},"structured":{{}},"content":[]}}}},
                    {{"type":"text",{phase}"text":"{answer}","breaks":[{{"offset":2000,"after":"msg_later"}}]}}"#
            ));
            let mut preview = None;
            let peak = heap::peak(|| preview = Some(assistant_wire(&message)));
            assert!(peak < 1 << 20, "assistant preview allocated {peak} bytes");
            let short = preview.unwrap();
            let parts = short
                .content
                .items
                .iter()
                .filter_map(|part| match &part.kind {
                    Some(Kind::Value1(text)) => Some(text),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let texts = parts
                .iter()
                .map(|part| convert::domain(&part.text).unwrap().to_utf8().unwrap())
                .collect::<String>();
            assert!(
                texts.len() <= 4096 && texts.ends_with(&"ก".repeat(1365)),
                "final text must use the 4096-byte budget without splitting UTF-8"
            );
            let last = parts.last().unwrap();
            assert_eq!(last.phase, (!phase.is_empty()).then_some(2));
            assert!(
                last.breaks
                    .as_ref()
                    .is_none_or(|breaks| breaks.items.is_empty())
            );
        }
    }

    #[test]
    fn assistant_preview_keeps_small_messages_exact_and_does_not_copy_private_payloads() {
        use prost::Message as _;
        let original =
            assistant(r#"{"type":"text","phase":"final_answer","text":"**Read** `__file__`"}"#);
        let (whole, cut) = row(&original, 65_536).unwrap();
        assert!(!cut);
        assert_eq!(whole, message::message(&original).unwrap());
        let filler = "r".repeat(2 << 20);
        let message = assistant(&format!(
            r#"{{"type":"reasoning","text":"PRIVATE{filler}","state":{{"signature":"PRIVATE"}}}}"#
        ));
        let short = shortened(&message, 65_536).unwrap();
        assert!(short.encoded_len() <= 65_536);
        let Some(v5::session_message_info::Kind::Value8(part)) = short.kind else {
            panic!("wrong kind")
        };
        assert!(
            part.content.items.is_empty(),
            "private-only Step must have no visible reply"
        );
        assert!(!format!("{part:?}").contains("PRIVATE"));
    }

    #[test]
    fn assistant_preview_bounds_wide_steps_while_retaining_explicit_final_text() {
        use v5::session_message_assistant_content_item::Kind;
        let many = r#"{"type":"tool","id":"old","name":"read","time":{"created":1},"state":{"status":"running","input":{},"structured":{},"content":[]}},"#.repeat(10_000);
        let stale = "b".repeat(8_192);
        let message = assistant(&format!(
            r#"{many}
            {{"type":"tool","id":"last","name":"shell","time":{{"created":1}},"state":{{"status":"completed","input":{{}},"structured":{{"exit":7,"timeout":false,"note":"RAW_OUTPUT"}},"content":[]}}}},
            {{"type":"text","text":"Read `__file__` \ud800🌍","phase":"final_answer"}},
            {{"type":"text","text":"{stale}"}},
            {{"type":"text","text":"{stale}","phase":"commentary"}}"#
        ));
        let mut output = None;
        let peak = heap::peak(|| output = Some(row(&message, 65_536).unwrap()));
        assert!(
            peak < 1 << 20,
            "preview of many calls allocated {peak} bytes"
        );
        let (wire, cut) = output.unwrap();
        assert!(cut);
        use prost::Message as _;
        assert!(wire.encoded_len() <= 65_536);
        let Some(v5::session_message_info::Kind::Value8(projected)) = &wire.kind else {
            panic!("expected assistant")
        };
        let items = &projected.content.items;
        let tool = items
            .iter()
            .find_map(|item| match &item.kind {
                Some(Kind::Value3(tool)) if tool.id == convert::text("last") => Some(tool),
                _ => None,
            })
            .expect("the newest shell call");
        let Some(v5::session_message_assistant_tool_state::Kind::Value3(completed)) =
            &tool.state.kind
        else {
            panic!("expected completed shell")
        };
        assert!(
            completed
                .structured
                .entries
                .iter()
                .any(|entry| entry.key == convert::text("exit")
                    && entry.value.kind == Some(v5::value::Kind::Number(7.0)))
        );
        assert!(!format!("{tool:?}").contains("RAW_OUTPUT"));
        let original = parse_json(r#""Read `__file__` \ud800🌍""#).unwrap();
        assert!(items.iter().any(|item| matches!(&item.kind, Some(Kind::Value1(answer)) if answer.phase == Some(2) && JsonValue::String(convert::domain(&answer.text).unwrap()) == original)));
    }

    #[test]
    fn assistant_preview_preserves_live_text_ordinals_without_exposing_private_deltas() {
        use v5::session_message_assistant_content_item::Kind;
        let output = "t".repeat(80_000);
        let message = info(&format!(
            r#"{{"id":"msg_live","type":"assistant","time":{{"created":1}},"agent":"build","model":{{"id":"m","providerID":"p"}},
            "metadata":{{"ycoding.live":{{"text":{{"1":"Partial"}},"tool":{{"t":{{"input":"RAW_TOOL"}}}},"reasoning":{{"0":"PRIVATE_THOUGHT"}}}}}},
            "content":[{{"type":"text","phase":"commentary","text":"{output}"}},
            {{"type":"reasoning","text":"PRIVATE"}},
            {{"type":"tool","id":"t","name":"read","state":{{"status":"streaming","input":"RAW_TOOL"}},"time":{{"created":1}}}},
            {{"type":"text","phase":"final_answer","text":""}}]}}"#
        ));
        let (projected, cut) = row(&message, 65_536).unwrap();
        assert!(cut);
        let Some(v5::session_message_info::Kind::Value8(assistant)) = &projected.kind else {
            panic!("expected assistant")
        };
        assert_eq!(assistant.time.completed, None);
        let texts = assistant
            .content
            .items
            .iter()
            .filter_map(|part| match &part.kind {
                Some(Kind::Value1(text)) => Some(text.phase),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(texts, [Some(1), Some(2)]);
        let shown = format!("{assistant:?}");
        assert!(!shown.contains("PRIVATE") && !shown.contains("RAW_TOOL"));
        let live = &assistant
            .metadata
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .find(|entry| entry.key == convert::text("ycoding.live"))
            .unwrap()
            .value;
        let expected = parse_json(r#"{"text":{"1":"Partial"}}"#).unwrap();
        assert_eq!(live, &convert::json_to_value(&expected));
    }

    #[test]
    fn parts_of_an_assistant_message_join_to_its_whole_text_in_reading_order() {
        let message = info(
            r#"{"id":"msg_1","type":"assistant","time":{"created":1,"completed":2},"agent":"build",
            "model":{"id":"m","providerID":"p"},"content":[
            {"type":"text","text":"สวัสดี 🌍"},{"type":"text","text":""},
            {"type":"tool","id":"call","name":"read","time":{"created":1},"state":{"status":"completed",
            "input":{"path":"a\"ก\n","list":[1,true,null,{"deep":"x"}],"empty":{}},"structured":{},
            "content":[{"type":"text","text":"file text"}]}}]}"#,
        );
        let expected = "สวัสดี 🌍\n\nread {\"path\":\"a\\\"ก\\n\",\"list\":[1,true,null,{\"deep\":\"x\"}],\"empty\":{}}\n\nfile text";
        for limit in [1, 2, 3, 5, 7, 64, 4096] {
            let (text, total) = joined(&message, limit);
            assert_eq!(text, expected, "{limit}");
            assert_eq!(total, expected.len() as u64);
        }
        let inside = part(&message, 1, 4);
        assert_eq!((inside.offset, inside.next), (0, Some(3)));
        let past = part(&message, 10_000, 8);
        assert_eq!((past.offset, past.next), (expected.len() as u64, None));
    }

    #[test]
    fn a_part_opens_around_its_match_and_goes_back_and_on_without_a_gap() {
        let filler = "ก".repeat(700_000);
        let message = info(&format!(
            r#"{{"id":"msg_1","type":"user","time":{{"created":1}},"text":"{filler}NEEDLE{filler}needle"}}"#
        ));
        let needle = Needle::new("needle").unwrap();
        let find = |offset| super::part(&message, "two", offset, 4096, Some(&needle));
        let text = |part: &v5::SessionMessageResultSlice| {
            convert::readable(&convert::domain(&part.text).unwrap())
        };
        let hit = find(0);
        let (start, end) = (hit.found.unwrap(), hit.found_end.unwrap());
        assert_eq!(
            (start, end, hit.revision.as_str()),
            (2_100_000, 2_100_006, "two")
        );
        let shown = text(&hit);
        assert_eq!(
            &shown[(start - hit.offset) as usize..(end - hit.offset) as usize],
            "NEEDLE"
        );
        let previous = part(&message, hit.offset.saturating_sub(4096), 4096);
        assert_eq!(previous.next, Some(hit.offset));
        let again = text(&part(&message, hit.offset, 4096));
        assert!(shown.starts_with(&again) && again.contains("NEEDLE"));
        let second = find(start + 1);
        assert_eq!(second.found, Some(4_200_006));
        assert_eq!(find(4_200_007).found, None);
    }

    #[test]
    fn a_whole_record_is_read_in_parts_and_is_the_same_message_again() {
        let message = info(
            r#"{"id":"msg_1","type":"assistant","time":{"created":1,"completed":2},"agent":"build",
            "model":{"id":"m","providerID":"p"},"metadata":{"note":"\"ก\n"},"content":[
            {"type":"reasoning","text":"why 🌍"},
            {"type":"tool","id":"call","name":"read","time":{"created":1},"state":{"status":"completed",
            "input":{"list":[1,true,null]},"structured":{"kept":1.5},"content":[],"result":{"rows":["x"]}}}]}"#,
        );
        for limit in [1, 7, 4096] {
            let (mut json, mut at) = (String::new(), Some(0));
            while let Some(offset) = at {
                let part = record(&stored(&message), "one", offset, limit);
                json.push_str(&convert::readable(&convert::domain(&part.text).unwrap()));
                at = part.next;
            }
            assert_eq!(info(&json), message);
        }
    }

    #[test]
    fn invalid_characters_in_keys_and_values_survive_a_record_read_in_parts() {
        let long = "x".repeat(4095);
        let message = info(&format!(
            r#"{{"id":"msg_1","type":"assistant","time":{{"created":1,"completed":2}},"agent":"build",
            "model":{{"id":"m","providerID":"p"}},"content":[
            {{"type":"text","text":"a\ud800b \udc00\ud83c\udf0d{long}\ud83c\udf0d{long}\ud800"}},
            {{"type":"tool","id":"call","name":"read","time":{{"created":1}},"state":{{"status":"completed",
            "input":{{"key\udfff":"\ud800","key\ufffd":"\ufffd","{long}\ud800":1}},"structured":{{}},"content":[]}}}}]}}"#
        ));
        let mut whole = Part::new(0, u64::MAX);
        readable::record(&mut whole, &stored(&message));
        let whole = whole.text;
        assert!(whole.contains(r#""key\udfff":"\ud800""#));
        for limit in [1, 5, 4096] {
            let (mut json, mut at) = (String::new(), Some(0));
            while let Some(offset) = at {
                let part = record(&stored(&message), "one", offset, limit);
                json.push_str(&convert::readable(&convert::domain(&part.text).unwrap()));
                at = part.next;
            }
            assert!(json == whole, "parts of {limit} bytes differ");
            assert_eq!(info(&json), message);
        }
    }

    #[test]
    fn calls_no_client_shows_are_in_no_preview_part_or_match_context_but_stay_in_the_record() {
        let filler = "x".repeat(200_000);
        let message = info(&format!(
            r#"{{"id":"msg_1","type":"assistant","time":{{"created":1,"completed":2}},"agent":"build",
            "model":{{"id":"m","providerID":"p"}},"content":[
            {{"type":"reasoning","text":"a thought"}},
            {{"type":"tool","id":"a","name":"goal","time":{{"created":1}},"state":{{"status":"completed","input":{{"text":"HIDDEN"}},"structured":{{}},"content":[{{"type":"text","text":"HIDDEN"}}]}}}},
            {{"type":"tool","id":"b","name":"goal","time":{{"created":1}},"state":{{"status":"streaming","input":"HIDDEN"}}}},
            {{"type":"tool","id":"c","name":"skill","time":{{"created":1}},"state":{{"status":"completed","input":{{"id":"HIDDEN"}},"structured":{{"alreadyActive":true}},"content":[]}}}},
            {{"type":"tool","id":"d","name":"skill","time":{{"created":1}},"state":{{"status":"completed","input":{{"id":"fresh"}},"structured":{{}},"content":[]}}}},
            {{"type":"text","text":"needle {filler}"}}]}}"#
        ));
        let (short, cut) = row(&message, 65_536).unwrap();
        assert!(cut);
        let Some(v5::session_message_info::Kind::Value8(assistant)) = &short.kind else {
            panic!("the row stays an assistant message: {:?}", short.kind)
        };
        use v5::session_message_assistant_content_item::Kind;
        assert_eq!(assistant.content.items.len(), 2);
        let (Some(Kind::Value3(tool)), Some(Kind::Value1(answer))) = (
            &assistant.content.items[0].kind,
            &assistant.content.items[1].kind,
        ) else {
            panic!("a visible skill followed by assistant text")
        };
        assert_eq!(tool.id, convert::text("d"));
        assert_eq!(tool.name, convert::text("skill"));
        assert!(
            convert::domain(&answer.text)
                .unwrap()
                .as_str()
                .unwrap()
                .starts_with("needle xxx")
        );
        assert!(!format!("{assistant:?}").contains("HIDDEN"));
        let first = part(&message, 0, 4096);
        let preview = utf8(&first);
        assert!(preview.starts_with("skill {\"id\":\"fresh\"}\n\nneedle xxx"));
        let (text, total) = joined(&message, 4096);
        assert_eq!(text.len() as u64, total);
        assert!(!text.contains("HIDDEN") && !text.contains("goal"));
        let hit = super::part(
            &message,
            "one",
            0,
            4096,
            Some(&Needle::new("needle").unwrap()),
        );
        let around = convert::readable(&convert::domain(&hit.text).unwrap());
        assert!(around.starts_with("skill {\"id\":\"fresh\"}\n\nneedle xxx"));
        assert!(!around.contains("a thought") && !around.contains("HIDDEN"));
        let record = record(&stored(&message), "one", 0, 1 << 20);
        assert_eq!(utf8(&record).matches("HIDDEN").count(), 4);
        assert_eq!(utf8(&record).matches("a thought").count(), 1);
    }

    /// Reads a whole record in parts and returns it with the most memory one part took.
    fn pieces(row: &Message, limit: u64) -> (String, usize) {
        let (mut json, mut at, mut most) = (String::new(), Some(0), 0);
        while let Some(offset) = at {
            let mut piece = None;
            most = most.max(heap::peak(|| {
                piece = Some(record(row, "one", offset, limit));
            }));
            let piece = piece.unwrap();
            json.push_str(utf8(&piece));
            at = piece.next;
        }
        (json, most)
    }

    #[test]
    fn a_wide_record_with_a_long_run_of_invalid_characters_is_read_without_a_copy() {
        let wide = (0..1_000_000)
            .map(|number| JsonValue::Number(f64::from(number)))
            .collect();
        let run = LosslessString::from_utf16(vec![0xdfff; 1 << 20]);
        let row = Message {
            id: "msg_1".into(),
            session_id: "ses_one".into(),
            type_: "synthetic".into(),
            seq: 1,
            time_created: 1,
            time_updated: 1,
            data: JsonValue::Object(object(vec![
                ("list".into(), JsonValue::Array(wide)),
                (run.clone(), JsonValue::String(run)),
            ])),
        };
        let (json, most) = pieces(&row, 1 << 20);
        let JsonValue::Object(read) = parse_json(&json).unwrap() else {
            panic!("a record is an object")
        };
        assert_eq!(
            read.get(&"id".into()),
            Some(&JsonValue::String("msg_1".into()))
        );
        let JsonValue::Object(stored) = &row.data else {
            unreachable!()
        };
        for (key, value) in stored.iter() {
            assert!(read.get(key) == Some(value));
        }
        assert!(most < 8 << 20, "a part of 1 MiB took {most} bytes");
        let before = row.data.heap_bytes();
        assert!(before > 32 << 20 && most < before / 4);
    }

    #[test]
    fn shortened_messages_keep_what_decides_whether_they_are_shown() {
        let huge = "ก".repeat(200_000);
        let user = info(&format!(
            r#"{{"id":"msg_1","type":"user","time":{{"created":1}},"text":"{huge}"}}"#
        ));
        let checkpoint = info(&format!(
            r#"{{"id":"msg_2","type":"synthetic","time":{{"created":1}},"text":"{huge}","metadata":{{"filler":"{huge}","compactionCheckpoint":{{"revision":1,"note":"{huge}"}}}}}}"#
        ));
        let limit = 65_536;
        let (short, cut) = row(&user, limit).unwrap();
        assert!(cut && readable(&user));
        let Some(v5::session_message_info::Kind::Value3(short)) = short.kind else {
            panic!("the row stays a user message")
        };
        let text = convert::readable(&convert::domain(&short.text).unwrap());
        assert!(text.starts_with("กกก") && text.len() < 5_000 && text.contains("600000 bytes"));

        let (short, cut) = row(&checkpoint, limit).unwrap();
        assert!(cut && !readable(&checkpoint));
        use prost::Message as _;
        assert!(short.encoded_len() < limit as usize);
        let Some(v5::session_message_info::Kind::Value4(short)) = short.kind else {
            panic!("the row stays a synthetic message")
        };
        let entries = short.metadata.unwrap().entries;
        assert_eq!(entries.len(), 1);
        assert_eq!(
            convert::domain(&entries[0].key).unwrap().as_str(),
            Some("compactionCheckpoint")
        );
    }

    fn object(entries: Vec<(LosslessString, JsonValue)>) -> JsonObject {
        let mut object = JsonObject::new();
        for (key, value) in entries {
            object.insert(key, value);
        }
        object
    }

    #[test]
    fn a_wide_tool_input_is_read_and_measured_without_a_place_for_every_item() {
        let mut message = info(
            r#"{"id":"msg_1","type":"assistant","time":{"created":1},"agent":"build","model":{"id":"m","providerID":"p"},
            "content":[{"type":"tool","id":"call","name":"write","time":{"created":1},"state":{"status":"running","input":{},"structured":{},"content":[]}}]}"#,
        );
        let numbers = vec![JsonValue::Number(7.0); 1_000_000];
        let Info::Assistant(assistant) = &mut message else {
            unreachable!()
        };
        let AssistantContent::Tool(tool) = &mut assistant.content[0] else {
            unreachable!()
        };
        let ToolState::Running(state) = &mut tool.state else {
            unreachable!()
        };
        state.input = object(vec![("list".into(), JsonValue::Array(numbers))]);
        let expected = "write {\"list\":[".len() as u64 + 1_999_999 + 2;
        let end = part(&message, expected - 5, 100);
        assert_eq!(end.total, expected);
        assert_eq!(
            convert::readable(&convert::domain(&end.text).unwrap()),
            "7,7]}"
        );
        assert!(longer(&message, 4 << 20));
        assert!(!longer(&message, 16 << 20));
        let peak = heap::peak(|| drop(row(&message, 65_536).unwrap()));
        assert!(peak < 1 << 20, "a shortened row took {peak} bytes");
    }

    #[test]
    fn every_kind_of_heavy_content_is_shortened_before_it_is_copied() {
        let huge = "x".repeat(8 << 20);
        let heavy = [
            format!(
                r#"{{"id":"msg_1","type":"agent-switched","time":{{"created":1}},"agent":"build","metadata":{{"note":"{huge}"}}}}"#
            ),
            format!(
                r#"{{"id":"msg_1","type":"user","time":{{"created":1}},"text":"see","metadata":{{"{huge}":1}}}}"#
            ),
            format!(
                r#"{{"id":"msg_1","type":"user","time":{{"created":1}},"text":"see","files":[{{"content":{{"type":"managed","digest":"{0}","bytes":1,"path":"attachments/sha256/aa/{0}"}},"mime":"image/png","description":"{huge}"}}]}}"#,
                "a".repeat(64)
            ),
            format!(
                r#"{{"id":"msg_1","type":"synthetic","time":{{"created":1}},"text":"see","metadata":{{"numbers":[{}]}}}}"#,
                vec!["1"; 1_000_000].join(",")
            ),
        ];
        let limit = 4 << 20;
        for json in heavy {
            let message = info(&json);
            let mut short = None;
            let peak = heap::peak(|| short = Some(row(&message, limit).unwrap()));
            let (short, cut) = short.unwrap();
            use prost::Message as _;
            assert!(cut);
            assert!(short.encoded_len() < 65_536);
            assert!(peak < 1 << 20, "a shortened row took {peak} bytes");
        }
    }
}
