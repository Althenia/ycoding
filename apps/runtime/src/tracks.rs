use crate::{
    Core,
    connection::event_streams::{event_record_async, item_type},
    convert, log,
};
use maitake_sync::WaitQueue;
use prost::{Message, Name};
use see::sync as watch;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::{Duration, Instant},
};
use ycoding_core::ycoding_store::analytics::operations::{self, Metric, Outcome};
use ycoding_core::{
    event_feed::{Data, Item, Payload, Scope},
    ycoding_schema::{
        DomainEncode, JsonValue, LosslessString, coordination, location, session, session_scope,
        session_status_event,
    },
};
use ycoding_moq::{PublishDoneCode, SubgroupPublisher, TrackPublisher};
use ycoding_protocol::{limits, v5};

const LOG_PAGE: usize = 64;
const SHELL_OWNERS: usize = 4_096;

#[derive(Default)]
struct ShellOwners {
    sessions: HashMap<String, String>,
    order: VecDeque<String>,
}

static SHELL_OWNER_RECORD: LazyLock<Mutex<ShellOwners>> = LazyLock::new(Mutex::default);

pub(crate) const INDEX_EVENT_TYPES: &[&str] = &[
    "session.created.2",
    "session.deleted.2",
    "session.updated.1",
    "session.renamed.1",
    "session.moved.1",
    "session.archived.2",
    "session.unarchived.2",
    "session.pinned.1",
    "session.unpinned.1",
    "session.forked.2",
    "session.lifecycle.recorded.1",
    "session.execution.started.1",
    "session.execution.succeeded.1",
    "session.execution.failed.1",
    "session.execution.interrupted.1",
    "session.work.completed.1",
    "session.task.updated.1",
    "session.task.updated.2",
    "session.shell.started.1",
    "session.shell.ended.1",
    "session.review.deferred.1",
    "session.review.decided.1",
    "session.review.withdrawn.1",
    "session.review.consumed.1",
    "session.guardrail.escalated.1",
    "session.guardrail.dismissed.1",
    "session.guardrail.decided.1",
    "session.status",
    "session.idle",
    "session.usage.updated",
    "session.interaction.changed",
    "permission.asked",
    "permission.replied",
    "permission.cancelled",
    "permission.deferred",
    "question.asked",
    "question.replied",
    "question.rejected",
    "question.timed_out",
    "question.deferred",
    "guardrail.asked",
    "guardrail.replied",
    "guardrail.cancelled",
    "guardrail.decided",
    "guardrail.deferred",
    "form.created",
    "form.replied",
    "form.cancelled",
    "form.timed_out",
    "form.deferred",
    "form.assessed",
    "coordination.updated",
    "coordination.request.escalated",
    "provider.quota.pace",
    "mcp.status.changed",
    "mcp.resources.changed",
    "integration.updated",
    "integration.connection.updated",
    "project.directories.updated",
    "vcs.branch.updated",
    "catalog.updated",
    "agent.updated",
    "command.updated",
    "config.updated",
    "skill.updated",
    "lsp.updated",
    "plugin.added",
    "plugin.updated",
    "models-dev.refreshed",
    "reference.updated",
    "installation.updated",
    "installation.update-available",
    "pty.created",
    "pty.updated",
    "pty.exited",
    "pty.deleted",
    "shell.created",
    "shell.exited",
    "shell.deleted",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TrackName {
    Index,
    SessionLive(String),
    SessionLog { session: String, sub_id: String },
    SessionInteraction { session: String, generation: String },
    Bulk(String),
}

impl TrackName {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        if name == "index" {
            return Some(Self::Index);
        }
        if let Some(transfer_id) = name.strip_prefix("bulk/") {
            if !transfer_id.is_empty() && !transfer_id.contains('/') {
                return Some(Self::Bulk(transfer_id.to_owned()));
            }
            return None;
        }
        let rest = name.strip_prefix("session/")?;
        let (session, tail) = rest.split_once('/')?;
        if session.is_empty() {
            return None;
        }
        if tail == "live" {
            return Some(Self::SessionLive(session.to_owned()));
        }
        if let Some(generation) = tail.strip_prefix("interaction/") {
            if !generation.is_empty() && !generation.contains('/') {
                return Some(Self::SessionInteraction {
                    session: session.to_owned(),
                    generation: generation.to_owned(),
                });
            }
            return None;
        }
        let sub_id = tail.strip_prefix("log/")?;
        if !sub_id.is_empty() && !sub_id.contains('/') {
            return Some(Self::SessionLog {
                session: session.to_owned(),
                sub_id: sub_id.to_owned(),
            });
        }
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum LiveLane {
    Durable,
    TextDelta { message_id: String, ordinal: u64 },
    ReasoningDelta { message_id: String, ordinal: u64 },
    ToolDelta { call_id: String },
    CompactionDelta,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SubgroupClosure {
    Exact(LiveLane),
    Message(String),
    All,
}

pub(crate) fn classify_live(item: &Item) -> Option<LiveLane> {
    match &item.payload {
        Payload::Durable(event) => {
            let type_ = event.type_.as_str()?;
            if !type_.starts_with("session.") || log::excluded(type_) {
                return None;
            }
            Some(LiveLane::Durable)
        }
        Payload::Ephemeral(event) => Some(match &event.data {
            Data::SessionTextDelta(data) => LiveLane::TextDelta {
                message_id: convert::readable(data.assistant_message_id.as_lossless()),
                ordinal: data.ordinal.get() as u64,
            },
            Data::SessionReasoningDelta(data) => LiveLane::ReasoningDelta {
                message_id: convert::readable(data.assistant_message_id.as_lossless()),
                ordinal: data.ordinal.get() as u64,
            },
            Data::SessionToolInputDelta(data) => LiveLane::ToolDelta {
                call_id: convert::readable(&data.call_id),
            },
            Data::SessionToolProgress(data) => LiveLane::ToolDelta {
                call_id: convert::readable(&data.call_id),
            },
            Data::SessionCompactionDelta(_) => LiveLane::CompactionDelta,
            _ => LiveLane::Durable,
        }),
    }
}

pub(crate) fn closed_subgroups(item: &Item) -> Vec<SubgroupClosure> {
    let Payload::Durable(event) = &item.payload else {
        return Vec::new();
    };
    let Some(type_) = event.type_.as_str() else {
        return Vec::new();
    };
    match type_ {
        "session.text.ended.1" => {
            let Some(message_id) = json_string(&event.data, "assistantMessageID") else {
                return Vec::new();
            };
            let Some(ordinal) = json_u64(&event.data, "ordinal") else {
                return Vec::new();
            };
            vec![SubgroupClosure::Exact(LiveLane::TextDelta {
                message_id,
                ordinal,
            })]
        }
        "session.reasoning.ended.1" => {
            let Some(message_id) = json_string(&event.data, "assistantMessageID") else {
                return Vec::new();
            };
            let Some(ordinal) = json_u64(&event.data, "ordinal") else {
                return Vec::new();
            };
            vec![SubgroupClosure::Exact(LiveLane::ReasoningDelta {
                message_id,
                ordinal,
            })]
        }
        "session.tool.success.1" | "session.tool.failed.1" => {
            let Some(call_id) = json_string(&event.data, "callID") else {
                return Vec::new();
            };
            vec![SubgroupClosure::Exact(LiveLane::ToolDelta { call_id })]
        }
        "session.compaction.ended.2" | "session.compaction.failed.2" => {
            vec![SubgroupClosure::Exact(LiveLane::CompactionDelta)]
        }
        "session.step.ended.1" | "session.step.failed.1" => {
            let Some(message_id) = json_string(&event.data, "assistantMessageID") else {
                return Vec::new();
            };
            vec![SubgroupClosure::Message(message_id)]
        }
        "session.execution.succeeded.1"
        | "session.execution.failed.1"
        | "session.execution.interrupted.1" => vec![SubgroupClosure::All],
        _ => Vec::new(),
    }
}

pub(crate) fn terminal_lifecycle(item: &Item) -> Option<&'static str> {
    let Payload::Durable(event) = &item.payload else {
        return None;
    };
    match event.type_.as_str() {
        Some("session.deleted.2") => Some("session deleted"),
        Some("session.archived.2") => Some("session archived"),
        _ => None,
    }
}

pub(crate) fn sanitize_title(value: &str) -> Option<String> {
    let clean = value
        .chars()
        .map(|point| {
            if point.is_control()
                || matches!(
                    point,
                    '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'
                )
            {
                ' '
            } else {
                point
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if clean.is_empty() {
        return None;
    }
    let limit = v5::CodePointLimit::AttentionDetailTitleMaxCodepoints as usize;
    if clean.chars().count() <= limit {
        return Some(clean);
    }
    Some(format!(
        "{}…",
        clean.chars().take(limit - 1).collect::<String>().trim_end()
    ))
}

fn bounded_string(value: &str, max_utf16: usize) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut units = 0usize;
    for ch in value.chars() {
        let len = ch.len_utf16();
        if units + len > max_utf16 {
            break;
        }
        out.push(ch);
        units += len;
    }
    (!out.is_empty()).then_some(out)
}

fn bounded_detail(value: &str, max_utf16: usize) -> Option<String> {
    let mut out = String::new();
    let mut units = 0usize;
    for ch in value.chars() {
        let len = ch.len_utf16();
        if units + len > max_utf16 {
            break;
        }
        out.push(ch);
        units += len;
    }
    Some(out)
}

fn bounded_directory(value: &LosslessString) -> Option<v5::LosslessString> {
    let count = value.code_units().count();
    if count == 0 || count > 4096 {
        return None;
    }
    Some(convert::wire(value))
}

fn encoded_id(value: &impl DomainEncode) -> Option<String> {
    match value.encode() {
        JsonValue::String(text) => bounded_string(&convert::readable(&text), 128),
        _ => None,
    }
}

fn json_string(value: &JsonValue, key: &str) -> Option<String> {
    let JsonValue::Object(map) = value else {
        return None;
    };
    let JsonValue::String(text) = map.get(&LosslessString::from(key))? else {
        return None;
    };
    Some(convert::readable(text))
}

fn json_u64(value: &JsonValue, key: &str) -> Option<u64> {
    let JsonValue::Object(map) = value else {
        return None;
    };
    let JsonValue::Number(number) = map.get(&LosslessString::from(key))? else {
        return None;
    };
    if number.is_finite() && *number >= 0.0 && number.fract() == 0.0 {
        Some(*number as u64)
    } else {
        None
    }
}

fn populate_session_context(
    notice: &mut v5::IndexNotice,
    core: &Core,
    session_id: &str,
    remote: bool,
) {
    notice.session_id = bounded_string(session_id, 128);
    let Ok(id) = session::Id::new(session_id) else {
        return;
    };
    let Ok(snapshot) = core.sessions.index_snapshot() else {
        return;
    };
    let Some(entry) = snapshot.get(id.as_lossless()) else {
        return;
    };
    let info = &entry.info;
    if notice.title.is_none() {
        notice.title = sanitize_title(&convert::readable(&info.title)).map(|t| convert::text(&t));
    }
    if notice.updated_ms.is_none() {
        notice.updated_ms = Some(info.time.updated.epoch_millis());
    }
    if !remote && notice.directory.is_none() {
        notice.directory = bounded_directory(info.location.directory.as_lossless());
    }
    if notice.workspace_id.is_none() {
        notice.workspace_id = info
            .location
            .workspace_id
            .as_ref()
            .and_then(|ws| bounded_string(&convert::readable(ws.as_lossless()), 128));
    }
    if let Some(parent) = &info.parent_id {
        let parent_str = convert::readable(parent.as_lossless());
        if notice.parent_id.is_none() {
            notice.parent_id = bounded_string(&parent_str, 128);
        }
        if notice.root_session_id.is_none() {
            notice.root_session_id = resolve_root_id(&snapshot, parent);
        }
    } else if notice.root_session_id.is_none() {
        notice.root_session_id = bounded_string(session_id, 128);
    }
}

fn resolve_root_id(
    snapshot: &ycoding_core::session::index::SessionIndexSnapshot,
    start: &session::Id,
) -> Option<String> {
    if let Some(root) = snapshot.root_id_of(start.as_lossless()) {
        return bounded_string(&convert::readable(root), 128);
    }
    bounded_string(&convert::readable(start.as_lossless()), 128)
}

fn build_index_notice(item: &Item) -> Option<(String, i64, v5::IndexNotice, Option<String>)> {
    use v5::IndexNoticeKind as Kind;
    use v5::IndexSessionState as State;

    let (event_id, created_ms, notice, session_id) = match &item.payload {
        Payload::Durable(event) => {
            let type_ = event.type_.as_str()?;
            let session_id = convert::readable(&event.aggregate_id);
            let durable_seq = u64::try_from(event.seq).ok();
            let mut notice = v5::IndexNotice {
                kind: Kind::IndexNoticeSessionLifecycle as i32,
                updated_ms: Some(event.created),
                event_type: bounded_string(type_, 128),
                durable_seq,
                ..Default::default()
            };
            match type_ {
                "session.execution.started.1" => {
                    notice.kind = Kind::IndexNoticeSessionState as i32;
                    notice.state = Some(State::Running as i32);
                }
                "session.execution.succeeded.1" | "session.execution.interrupted.1" => {
                    notice.kind = Kind::IndexNoticeSessionState as i32;
                    notice.state = Some(State::Idle as i32);
                }
                "session.execution.failed.1" => {
                    notice.kind = Kind::IndexNoticeSessionState as i32;
                    notice.state = Some(State::Failed as i32);
                }
                "session.work.completed.1" => {
                    notice.kind = Kind::IndexNoticeSessionState as i32;
                    notice.state = Some(State::Completed as i32);
                    notice.unread = Some(true);
                }
                "session.created.2" => {
                    notice.kind = Kind::IndexNoticeSessionLifecycle as i32;
                    notice.state = Some(State::Idle as i32);
                    if let Some(title) = json_string(&event.data, "title") {
                        notice.title = sanitize_title(&title).map(|t| convert::text(&t));
                    }
                    if let Some(parent) = json_string(&event.data, "parentID") {
                        notice.parent_id = bounded_string(&parent, 128);
                    }
                }
                "session.renamed.1" => {
                    notice.kind = Kind::IndexNoticeSessionLifecycle as i32;
                    if let Some(title) = json_string(&event.data, "title") {
                        notice.title = sanitize_title(&title).map(|t| convert::text(&t));
                    }
                }
                "session.deleted.2" => {
                    notice.kind = Kind::IndexNoticeSessionLifecycle as i32;
                    notice.state = Some(State::Deleted as i32);
                }
                "session.moved.1"
                | "session.archived.2"
                | "session.unarchived.2"
                | "session.pinned.1"
                | "session.unpinned.1"
                | "session.forked.2"
                | "session.lifecycle.recorded.1"
                | "session.updated.1" => {
                    notice.kind = Kind::IndexNoticeSessionLifecycle as i32;
                }
                "session.review.deferred.1" => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.state = Some(State::Attention as i32);
                    notice.attention_need = Some(v5::AttentionNeed::Review as i32);
                    notice.request_id =
                        json_string(&event.data, "itemID").and_then(|s| bounded_string(&s, 128));
                }
                "session.review.decided.1"
                | "session.review.withdrawn.1"
                | "session.review.consumed.1" => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.attention_need = Some(v5::AttentionNeed::Review as i32);
                    notice.request_id =
                        json_string(&event.data, "itemID").and_then(|s| bounded_string(&s, 128));
                }
                "session.guardrail.escalated.1" => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.state = Some(State::Attention as i32);
                    notice.attention_need = Some(v5::AttentionNeed::Review as i32);
                }
                "session.guardrail.dismissed.1" | "session.guardrail.decided.1" => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.attention_need = Some(v5::AttentionNeed::Review as i32);
                }
                "session.task.updated.1" | "session.task.updated.2" => {
                    notice.kind = Kind::IndexNoticeTask as i32;
                    let change = match &event.data {
                        JsonValue::Object(fields) => fields.get(&LosslessString::from("change")),
                        _ => None,
                    };
                    if let Some(status) = change
                        .and_then(|change| json_string(change, "type"))
                        .or_else(|| json_string(&event.data, "status"))
                    {
                        notice.task_completed = Some(matches!(
                            status.as_str(),
                            "completed" | "failed" | "cancelled" | "interrupted" | "lost"
                        ));
                        notice.detail = bounded_detail(&status, 256);
                    }
                    if let Some(child) = json_string(&event.data, "childSessionID") {
                        notice.secondary_detail = bounded_detail(&child, 512);
                    }
                }
                "session.shell.started.1" | "session.shell.ended.1" => {
                    notice.kind = Kind::IndexNoticeShellChanged as i32;
                    notice.request_id = match &event.data {
                        JsonValue::Object(fields) => fields.get(&LosslessString::from("shell")),
                        _ => None,
                    }
                    .and_then(|shell| json_string(shell, "id"))
                    .and_then(|id| bounded_string(&id, 128));
                }
                _ => return None,
            }
            (
                convert::readable(&event.id),
                event.created,
                notice,
                Some(session_id),
            )
        }
        Payload::Ephemeral(event) => {
            let type_ = event.data.name();
            let mut notice = v5::IndexNotice {
                kind: Kind::IndexNoticeSessionState as i32,
                updated_ms: Some(event.created),
                event_type: bounded_string(type_, 128),
                ..Default::default()
            };
            let mut session_id: Option<String> = None;
            match &event.data {
                Data::SessionStatus(data) => {
                    notice.kind = Kind::IndexNoticeSessionState as i32;
                    notice.state = Some(match data.status {
                        session_status_event::Info::Idle => State::Idle as i32,
                        session_status_event::Info::Busy | session_status_event::Info::Retry(_) => {
                            State::Running as i32
                        }
                    });
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::SessionIdle(data) => {
                    notice.kind = Kind::IndexNoticeSessionState as i32;
                    notice.state = Some(State::Idle as i32);
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::PermissionAsked(data) => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.state = Some(State::Attention as i32);
                    notice.attention_need = Some(v5::AttentionNeed::Permission as i32);
                    notice.request_id = encoded_id(&data.id);
                    notice.detail = bounded_detail(&convert::readable(&data.action), 256);
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::PermissionReplied(data) => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.attention_need = Some(v5::AttentionNeed::Permission as i32);
                    notice.request_id =
                        bounded_string(&convert::readable(data.request_id.as_lossless()), 128);
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::PermissionCancelled(data) => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.attention_need = Some(v5::AttentionNeed::Permission as i32);
                    notice.request_id =
                        bounded_string(&convert::readable(data.request_id.as_lossless()), 128);
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::PermissionDeferred(data) => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.attention_need = Some(v5::AttentionNeed::Permission as i32);
                    notice.request_id = encoded_id(&data.request_id);
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::QuestionAsked(data) => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.state = Some(State::Attention as i32);
                    notice.attention_need = Some(v5::AttentionNeed::Question as i32);
                    notice.request_id = encoded_id(&data.id);
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::QuestionReplied(data) => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.attention_need = Some(v5::AttentionNeed::Question as i32);
                    notice.request_id = encoded_id(&data.request_id);
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::QuestionRejected(data) => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.attention_need = Some(v5::AttentionNeed::Question as i32);
                    notice.request_id = encoded_id(&data.request_id);
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::QuestionTimedOut(data) => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.attention_need = Some(v5::AttentionNeed::Question as i32);
                    notice.request_id = encoded_id(&data.request_id);
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::QuestionDeferred(data) => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.attention_need = Some(v5::AttentionNeed::Question as i32);
                    notice.request_id = encoded_id(&data.request_id);
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::GuardrailAsked(data) => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.state = Some(State::Attention as i32);
                    notice.attention_need = Some(v5::AttentionNeed::Review as i32);
                    notice.request_id = encoded_id(&data.id);
                    notice.detail = bounded_detail(&convert::readable(&data.action), 256);
                    notice.root_session_id =
                        bounded_string(&convert::readable(data.root_session_id.as_lossless()), 128);
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::GuardrailReplied(data) => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.attention_need = Some(v5::AttentionNeed::Review as i32);
                    notice.request_id = encoded_id(&data.request_id);
                    notice.root_session_id =
                        bounded_string(&convert::readable(data.root_session_id.as_lossless()), 128);
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::GuardrailCancelled(data) => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.attention_need = Some(v5::AttentionNeed::Review as i32);
                    notice.request_id = encoded_id(&data.request_id);
                    notice.root_session_id =
                        bounded_string(&convert::readable(data.root_session_id.as_lossless()), 128);
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::GuardrailDecided(data) => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.attention_need = Some(v5::AttentionNeed::Review as i32);
                    notice.detail = bounded_detail(&convert::readable(&data.action), 256);
                    notice.root_session_id =
                        bounded_string(&convert::readable(data.root_session_id.as_lossless()), 128);
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::GuardrailDeferred(data) => {
                    notice.kind = Kind::IndexNoticeAttention as i32;
                    notice.attention_need = Some(v5::AttentionNeed::Review as i32);
                    notice.request_id = encoded_id(&data.request_id);
                    notice.root_session_id =
                        bounded_string(&convert::readable(data.root_session_id.as_lossless()), 128);
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::FormCreated(data) => {
                    let is_global = data.form.session_id.as_str() == Some("global");
                    notice.kind = if is_global {
                        Kind::IndexNoticeGlobalForm as i32
                    } else {
                        Kind::IndexNoticeAttention as i32
                    };
                    notice.state = Some(State::Attention as i32);
                    notice.attention_need = Some(v5::AttentionNeed::Question as i32);
                    notice.request_id = encoded_id(&data.form.id);
                    notice.title = sanitize_title(&convert::readable(&data.form.title))
                        .map(|t| convert::text(&t));
                    if !is_global {
                        session_id = Some(convert::readable(&data.form.session_id));
                    }
                }
                Data::FormReplied(data) => {
                    let is_global = data.session_id.as_str() == Some("global");
                    notice.kind = if is_global {
                        Kind::IndexNoticeGlobalForm as i32
                    } else {
                        Kind::IndexNoticeAttention as i32
                    };
                    notice.attention_need = Some(v5::AttentionNeed::Question as i32);
                    notice.request_id = encoded_id(&data.id);
                    if !is_global {
                        session_id = Some(convert::readable(&data.session_id));
                    }
                }
                Data::FormCancelled(data) => {
                    let is_global = data.session_id.as_str() == Some("global");
                    notice.kind = if is_global {
                        Kind::IndexNoticeGlobalForm as i32
                    } else {
                        Kind::IndexNoticeAttention as i32
                    };
                    notice.attention_need = Some(v5::AttentionNeed::Question as i32);
                    notice.request_id = encoded_id(&data.id);
                    if !is_global {
                        session_id = Some(convert::readable(&data.session_id));
                    }
                }
                Data::FormTimedOut(data) => {
                    let is_global = data.session_id.as_str() == Some("global");
                    notice.kind = if is_global {
                        Kind::IndexNoticeGlobalForm as i32
                    } else {
                        Kind::IndexNoticeAttention as i32
                    };
                    notice.attention_need = Some(v5::AttentionNeed::Question as i32);
                    notice.request_id = encoded_id(&data.id);
                    if !is_global {
                        session_id = Some(convert::readable(&data.session_id));
                    }
                }
                Data::FormDeferred(data) => {
                    let is_global = data.session_id.as_str() == Some("global");
                    notice.kind = if is_global {
                        Kind::IndexNoticeGlobalForm as i32
                    } else {
                        Kind::IndexNoticeAttention as i32
                    };
                    notice.attention_need = Some(v5::AttentionNeed::Question as i32);
                    notice.request_id = encoded_id(&data.id);
                    if !is_global {
                        session_id = Some(convert::readable(&data.session_id));
                    }
                }
                Data::FormAssessed(data) => {
                    let is_global = data.session_id.as_str() == Some("global");
                    notice.kind = if is_global {
                        Kind::IndexNoticeGlobalForm as i32
                    } else {
                        Kind::IndexNoticeAttention as i32
                    };
                    notice.attention_need = Some(v5::AttentionNeed::Question as i32);
                    notice.request_id = encoded_id(&data.id);
                    if !is_global {
                        session_id = Some(convert::readable(&data.session_id));
                    }
                }
                Data::CoordinationUpdated(data) => {
                    notice.kind = Kind::IndexNoticeCoordination as i32;
                    notice.detail =
                        bounded_detail(&convert::readable(data.group_id.as_lossless()), 256);
                    notice.secondary_detail = bounded_detail(&data.revision.get().to_string(), 512);
                    session_id = data
                        .session_id
                        .as_ref()
                        .map(|id| convert::readable(id.as_lossless()));
                }
                Data::CoordinationRequestEscalated(data) => {
                    notice.kind = Kind::IndexNoticeCoordination as i32;
                    notice.state = Some(State::Attention as i32);
                    notice.attention_need = Some(match data.kind {
                        coordination::RequestKind::Question => v5::AttentionNeed::Question as i32,
                        coordination::RequestKind::Permission => {
                            v5::AttentionNeed::Permission as i32
                        }
                        coordination::RequestKind::Review => v5::AttentionNeed::Review as i32,
                    });
                    notice.request_id = bounded_string(&convert::readable(&data.request_id), 128);
                    notice.root_session_id = data
                        .root_session_id
                        .as_ref()
                        .and_then(|id| bounded_string(&convert::readable(id.as_lossless()), 128));
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::ProviderQuotaPace(data) => {
                    notice.kind = Kind::IndexNoticeQuotaPace as i32;
                    notice.detail = bounded_detail(&convert::readable(&data.provider_id.0), 256);
                    notice.secondary_detail =
                        bounded_detail(&convert::readable(&data.window_id), 512);
                    notice.title =
                        sanitize_title(&convert::readable(&data.title)).map(|t| convert::text(&t));
                }
                Data::InteractionChanged(data) => {
                    notice.kind = Kind::IndexNoticeChromeInvalidated as i32;
                    notice.detail = bounded_detail(&convert::readable(&data.generation.0), 256);
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                Data::McpStatusChanged(data) => {
                    notice.kind = Kind::IndexNoticeMcpInvalidated as i32;
                    notice.detail = bounded_detail(&convert::readable(&data.server), 256);
                }
                Data::McpResourcesChanged(data) => {
                    notice.kind = Kind::IndexNoticeMcpInvalidated as i32;
                    notice.detail = bounded_detail(&convert::readable(&data.server), 256);
                }
                Data::IntegrationUpdated(_) => {
                    notice.kind = Kind::IndexNoticeMcpInvalidated as i32;
                }
                Data::IntegrationConnectionUpdated(data) => {
                    notice.kind = Kind::IndexNoticeMcpInvalidated as i32;
                    notice.detail =
                        bounded_detail(&convert::readable(data.integration_id.as_lossless()), 256);
                }
                Data::ProjectDirectoriesUpdated(data) => {
                    notice.kind = Kind::IndexNoticeProjectInvalidated as i32;
                    notice.detail =
                        bounded_detail(&convert::readable(data.project_id.as_lossless()), 256);
                }
                Data::VcsBranchUpdated(data) => {
                    notice.kind = Kind::IndexNoticeProjectInvalidated as i32;
                    notice.detail = data
                        .branch
                        .as_ref()
                        .and_then(|b| bounded_detail(&convert::readable(b), 256));
                }
                Data::CatalogUpdated(_)
                | Data::AgentUpdated(_)
                | Data::CommandUpdated(_)
                | Data::ConfigUpdated(_)
                | Data::SkillUpdated(_)
                | Data::LspUpdated(_)
                | Data::PluginAdded(_)
                | Data::PluginUpdated(_)
                | Data::ModelsDevRefreshed(_)
                | Data::ReferenceUpdated(_)
                | Data::InstallationUpdated(_)
                | Data::InstallationUpdateAvailable(_) => {
                    notice.kind = Kind::IndexNoticeProjectInvalidated as i32;
                }
                Data::PtyCreated(data) | Data::PtyUpdated(data) => {
                    notice.kind = Kind::IndexNoticePtyChanged as i32;
                    notice.request_id = encoded_id(&data.info.id);
                    session_id = Some(convert::readable(data.info.session_id.as_lossless()));
                }
                Data::PtyExited(data) => {
                    notice.kind = Kind::IndexNoticePtyChanged as i32;
                    notice.request_id = encoded_id(&data.id);
                }
                Data::PtyDeleted(data) => {
                    notice.kind = Kind::IndexNoticePtyChanged as i32;
                    notice.request_id = encoded_id(&data.id);
                }
                Data::ShellCreated(data) => {
                    notice.kind = Kind::IndexNoticeShellChanged as i32;
                    notice.request_id = encoded_id(&data.info.id);
                }
                Data::ShellExited(data) => {
                    notice.kind = Kind::IndexNoticeShellChanged as i32;
                    notice.request_id = encoded_id(&data.id);
                    notice.detail = bounded_detail(data.status.as_str(), 256);
                }
                Data::ShellDeleted(data) => {
                    notice.kind = Kind::IndexNoticeShellChanged as i32;
                    notice.request_id = encoded_id(&data.id);
                }
                Data::SessionUsageUpdated(data) => {
                    notice.kind = Kind::IndexNoticeUsageUpdated as i32;
                    session_id = Some(convert::readable(data.session_id.as_lossless()));
                }
                _ => return None,
            }
            (
                convert::readable(&event.id),
                event.created,
                notice,
                session_id,
            )
        }
    };
    Some((event_id, created_ms, notice, session_id))
}

fn encode_index_notice(
    event_id: String,
    created_ms: i64,
    notice: v5::IndexNotice,
) -> v5::EventRecord {
    v5::EventRecord {
        event_id,
        created_ms,
        durable: None,
        event: v5::TypedPayload {
            type_name: v5::IndexNotice::full_name(),
            payload: notice.encode_to_vec(),
        },
    }
}

fn shell_owner(item: &Item, core: &Core) -> Option<String> {
    let Payload::Ephemeral(event) = &item.payload else {
        return None;
    };
    let (id, metadata) = match &event.data {
        Data::ShellCreated(data) => (&data.info.id, Some(&data.info.metadata)),
        Data::ShellExited(data) => (&data.id, None),
        Data::ShellDeleted(data) => (&data.id, None),
        _ => return None,
    };
    let id = encoded_id(id)?;
    let owner = |metadata: &ycoding_core::ycoding_schema::shell::Metadata| match metadata
        .get(&"sessionID".into())
    {
        Some(JsonValue::String(owner)) => Some(convert::readable(owner)),
        _ => None,
    };
    let recorded = SHELL_OWNER_RECORD
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .sessions
        .get(&id)
        .cloned();
    if recorded.is_some() {
        return recorded;
    }
    let found = metadata.and_then(owner).or_else(|| {
        let location = event.location.as_ref()?;
        let services = core
            .locations
            .loaded_location(
                location.directory.as_lossless(),
                location.workspace_id.as_ref().map(|id| id.as_lossless()),
            )
            .ok()?;
        services
            .production
            .as_ref()?
            .platform
            .shell
            .retained()
            .into_iter()
            .find(|info| encoded_id(&info.id).as_ref() == Some(&id))
            .and_then(|info| owner(&info.metadata))
    })?;
    let mut record = SHELL_OWNER_RECORD
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if record.sessions.insert(id.clone(), found.clone()).is_none() {
        record.order.push_back(id);
    }
    if record.order.len() > SHELL_OWNERS
        && let Some(oldest) = record.order.pop_front()
    {
        record.sessions.remove(&oldest);
    }
    Some(found)
}

fn owns_shell(
    core: &Core,
    location: Option<&location::Ref>,
    owner: &str,
    root: Option<&str>,
) -> bool {
    let (Some(location), Some(root), Ok(owner)) = (location, root, session::Id::new(owner)) else {
        return false;
    };
    let Ok(index) = core.sessions.index_snapshot() else {
        return false;
    };
    let Ok(root) = session::Id::new(root) else {
        return false;
    };
    let (Some(member), Some(root)) = (
        index.get(owner.as_lossless()),
        index.get(root.as_lossless()),
    ) else {
        return false;
    };
    member.info.location == *location
        && crate::remote_derived::target::descends(&index, &root.info, &member.info)
        && crate::remote_derived::target::verify_live_entry(core, member).is_ok()
}

pub(crate) fn index_notice(item: &Item, core: &Core, remote: bool) -> Option<v5::EventRecord> {
    let (event_id, created_ms, mut notice, session_id) = build_index_notice(item)?;
    let session_id = session_id.or_else(|| shell_owner(item, core));
    if let Some(session_id) = &session_id {
        populate_session_context(&mut notice, core, session_id, remote);
    }
    if notice.kind == v5::IndexNoticeKind::IndexNoticeShellChanged as i32
        && let Payload::Ephemeral(event) = &item.payload
    {
        if !session_id.as_ref().is_some_and(|owner| {
            owns_shell(
                core,
                event.location.as_ref(),
                owner,
                notice.root_session_id.as_deref(),
            )
        }) {
            notice.detail = None;
        } else if !remote && let Data::ShellCreated(data) = &event.data {
            notice.detail = bounded_detail(&convert::readable(&data.info.command), 256);
            notice.secondary_detail = bounded_detail(&convert::readable(&data.info.cwd), 512);
        }
    }
    if session_id.is_none()
        && !remote
        && notice.kind == v5::IndexNoticeKind::IndexNoticeGlobalForm as i32
        && let Payload::Ephemeral(event) = &item.payload
    {
        let location = event.location.as_ref()?;
        notice.directory = Some(bounded_directory(location.directory.as_lossless())?);
        if let Some(workspace) = &location.workspace_id {
            let id = workspace.as_lossless().as_str()?;
            notice.workspace_id = Some(bounded_string(id, 128).filter(|bounded| bounded == id)?);
        }
    }
    Some(encode_index_notice(event_id, created_ms, notice))
}

fn event_batch_frame(
    connection_epoch: &str,
    subscription_id: &str,
    scope: v5::Scope,
    source_epoch: &str,
    record: v5::EventRecord,
) -> v5::Frame {
    v5::Frame {
        revision: limits::REVISION as u32,
        connection_epoch: Some(connection_epoch.to_owned()),
        ledger: Some(v5::LedgerClass::Event as i32),
        delivery_ordinal: None,
        tiny_consumed_through: None,
        body: Some(v5::frame::Body::EventBatch(v5::EventBatch {
            subscription_id: subscription_id.to_owned(),
            scope,
            source_epoch: source_epoch.to_owned(),
            events: vec![record],
        })),
    }
}

fn event_frame_cap() -> u64 {
    limits::EVENT_BATCH_BYTES.min(limits::SERVER_FRAME_BYTES)
}

fn bounded_frame(frame: &v5::Frame) -> Option<Vec<u8>> {
    (frame.encoded_len() <= event_frame_cap() as usize).then(|| frame.encode_to_vec())
}

const EVENT_TRANSFER_BOUND: &str = "event exceeds transfer bound";

async fn end_event_delivery(publisher: TrackPublisher, code: PublishDoneCode, reason: &str) {
    if reason == EVENT_TRANSFER_BOUND {
        publisher.end_after_queued(code, reason).await;
    } else {
        publisher.end(code, reason);
    }
}

pub(crate) fn dynamic_credit(frame: &v5::Frame) -> Option<v5::Credit> {
    match &frame.body {
        Some(v5::frame::Body::Control(v5::Control {
            kind: Some(v5::control::Kind::Credit(credit)),
        })) if credit.track_id.is_some() => Some(credit.clone()),
        _ => None,
    }
}

struct TrackWindow {
    name: String,
    enforced: bool,
    accept_credit: bool,
    updated: watch::Sender<()>,
    through: u64,
    last: u64,
    window: u64,
    target: Option<u64>,
    bytes: u64,
    waiting: Option<Admission>,
    handed: VecDeque<(u64, u64, Instant)>,
}

struct Admission {
    since: Instant,
    eligible: Option<Instant>,
    accumulating: Option<Instant>,
    collected: u64,
    idle: Duration,
    bypass_left: u64,
    bytes: u64,
}

impl TrackWindow {
    fn permits(&self, bytes: u64) -> bool {
        let target = self
            .target
            .unwrap_or(self.window)
            .max(bytes)
            .min(self.window);
        bytes <= target.saturating_sub(self.bytes)
            && self
                .handed
                .front()
                .is_none_or(|(ordinal, ..)| *ordinal <= self.through.saturating_add(1))
    }
}

#[derive(Default)]
struct Charges {
    ordinary: u64,
    windows: HashMap<u64, TrackWindow>,
}

impl Charges {
    fn available(&self, limit: u64) -> u64 {
        let dynamic = self
            .windows
            .values()
            .filter(|entry| entry.enforced)
            .map(|entry| entry.bytes)
            .sum::<u64>();
        limit.saturating_sub(self.ordinary).saturating_sub(dynamic)
    }

    fn oldest_fitting(&self, available: u64) -> Option<u64> {
        self.windows
            .iter()
            .filter_map(|(&id, entry)| {
                let admission = entry.waiting.as_ref()?;
                (admission.bytes <= available).then_some((admission.eligible?, id))
            })
            .min()
            .map(|(_, id)| id)
    }

    fn turn(&self, free: u64) -> (Option<u64>, u64) {
        let Some(id) = self.oldest_fitting(u64::MAX) else {
            return (None, free);
        };
        let wait = self.windows[&id].waiting.as_ref().unwrap();
        if wait.bytes <= free || wait.accumulating.is_some() {
            return (Some(id), free);
        }
        let available = free.min(wait.bypass_left);
        (self.oldest_fitting(available), available)
    }

    fn record_bypass(&mut self, free: u64, spent: u64) -> bool {
        let Some(id) = self.oldest_fitting(u64::MAX) else {
            return false;
        };
        let wait = self.windows.get_mut(&id).unwrap().waiting.as_mut().unwrap();
        if wait.bytes <= free {
            return false;
        }
        wait.bypass_left -= spent;
        let grew = free > wait.collected;
        wait.collected = free - spent;
        if !grew || wait.bypass_left == 0 {
            return false;
        }
        wait.accumulating = Some(Instant::now());
        true
    }

    fn ordinary_available(&self, free: u64) -> u64 {
        let (next, available) = self.turn(free);
        let reserved = next
            .and_then(|id| self.windows[&id].waiting.as_ref())
            .map_or(0, |wait| wait.bytes);
        available.saturating_sub(reserved)
    }
}

struct CreditPool {
    charges: Mutex<Charges>,
    wake: Arc<WaitQueue>,
    changed: watch::Sender<()>,
}

impl ycoding_protocol::connection::EventCapacity for CreditPool {
    fn available(&self, limit: u64) -> u64 {
        let charges = self.charges.lock().unwrap();
        charges.ordinary_available(charges.available(limit))
    }

    fn reserve(&self, limit: u64, bytes: u64) -> bool {
        let mut charges = self.charges.lock().unwrap();
        let free = charges.available(limit);
        if bytes > charges.ordinary_available(free) {
            return false;
        }
        charges.ordinary += bytes;
        if charges.record_bypass(free, bytes) {
            drop(charges);
            let () = self.changed.send_replace(());
        }
        true
    }

    fn release(&self, bytes: u64) {
        self.charges.lock().unwrap().ordinary -= bytes;
        let () = self.changed.send_replace(());
    }
}

pub(crate) struct DynamicTracks {
    pool: Arc<CreditPool>,
    legacy_names: HashSet<String>,
    next: u64,
    pub(crate) older_peer: bool,
}

impl Default for DynamicTracks {
    fn default() -> Self {
        Self::new(Arc::new(WaitQueue::new()))
    }
}

impl DynamicTracks {
    pub(crate) fn new(wake: Arc<WaitQueue>) -> Self {
        Self {
            pool: Arc::new(CreditPool {
                charges: Mutex::default(),
                wake,
                changed: watch::channel(()).0,
            }),
            legacy_names: HashSet::new(),
            next: 0,
            older_peer: false,
        }
    }
    pub(crate) fn bind(&self, machine: &mut ycoding_protocol::connection::Connection) {
        machine.bind_event_capacity(self.pool.clone());
    }

    pub(crate) fn admit(
        &self,
        request: ycoding_moq::TrackRequest,
    ) -> Option<(TrackName, ycoding_moq::TrackRequest)> {
        let Some(track) = TrackName::parse(request.track()) else {
            request.reject(ycoding_moq::REQUEST_ERROR_DOES_NOT_EXIST, "unknown track");
            return None;
        };
        if !matches!(track, TrackName::Bulk(_))
            && self.pool.charges.lock().unwrap().windows.len() >= limits::SUBSCRIPTIONS as usize
        {
            request.reject(
                ycoding_moq::REQUEST_ERROR_INTERNAL_ERROR,
                "subscription capacity",
            );
            return None;
        }
        Some((track, request))
    }

    pub(crate) fn open(
        &mut self,
        request: &ycoding_moq::TrackRequest,
        machine: &ycoding_protocol::connection::Connection,
        stop: watch::Receiver<bool>,
    ) -> Delivery {
        self.open_with_limits(
            request.track(),
            request.receipt_id(),
            machine.event_delivery_limits(),
            stop,
        )
    }

    fn open_with_limits(
        &mut self,
        name: &str,
        request_id: Option<u64>,
        (aggregate, window, timeout): (u64, u64, u64),
        stop: watch::Receiver<bool>,
    ) -> Delivery {
        let id = self.next;
        self.next = self.next.wrapping_add(1);
        let (updated, receipt) = watch::channel(());
        let receipt_id = request_id.map(|id| format!("delivery:{id}"));
        let accept_credit = receipt_id.is_some()
            || (self.legacy_names.len() < limits::SUBSCRIPTIONS as usize
                && self.legacy_names.insert(name.to_owned()));
        self.pool.charges.lock().unwrap().windows.insert(
            id,
            TrackWindow {
                name: receipt_id.clone().unwrap_or_else(|| name.to_owned()),
                enforced: receipt_id.is_some(),
                accept_credit,
                updated,
                through: 0,
                last: 0,
                window: if receipt_id.is_some() {
                    window.min(aggregate / 2)
                } else {
                    window
                },
                target: None,
                bytes: 0,
                waiting: None,
                handed: VecDeque::new(),
            },
        );
        Delivery {
            receipt_id,
            pool: self.pool.clone(),
            changed: self.pool.changed.subscribe(),
            receipt,
            stop,
            id,
            aggregate,
            timeout: Duration::from_millis(timeout),
            next: 1,
            older_peer: self.older_peer,
        }
    }

    pub(crate) fn credit(&self, credit: &v5::Credit) {
        let Some(name) = &credit.track_id else { return };
        if credit.ledger != v5::LedgerClass::Event as i32 || credit.transfer_id.is_some() {
            return;
        }
        let mut charges = self.pool.charges.lock().unwrap();
        let mut matching = charges
            .windows
            .values_mut()
            .filter(|entry| &entry.name == name);
        let Some(entry) = matching.next() else { return };
        let through = credit.consumed_through;
        if !entry.accept_credit
            || matching.next().is_some()
            || through <= entry.through
            || through > entry.last
        {
            return;
        }
        entry.enforced = true;
        entry.through = through;
        while entry
            .handed
            .front()
            .is_some_and(|(ordinal, ..)| *ordinal <= through)
        {
            entry.bytes -= entry.handed.pop_front().unwrap().1;
        }
        let () = entry.updated.send_replace(());
        drop(charges);
        let () = self.pool.changed.send_replace(());
        self.pool.wake.wake();
    }
}

pub(crate) struct Delivery {
    receipt_id: Option<String>,
    pool: Arc<CreditPool>,
    changed: watch::Receiver<()>,
    receipt: watch::Receiver<()>,
    stop: watch::Receiver<bool>,
    id: u64,
    aggregate: u64,
    timeout: Duration,
    next: u64,
    older_peer: bool,
}

impl Drop for Delivery {
    fn drop(&mut self) {
        self.pool.charges.lock().unwrap().windows.remove(&self.id);
        let () = self.pool.changed.send_replace(());
        self.pool.wake.wake();
    }
}

enum Wait {
    Closed,
    Stopped,
    Expired,
    Woke,
}

impl Delivery {
    fn begin_record(&self) -> (u64, u64) {
        if self.receipt_id.is_none() {
            let cap = self.frame_cap();
            return (cap, cap);
        }
        let mut charges = self.pool.charges.lock().unwrap();
        let mut remaining = self.aggregate;
        for (&id, other) in &charges.windows {
            if id != self.id && other.enforced {
                remaining = remaining.saturating_sub(other.bytes.max(other.target.unwrap_or(0)));
            }
        }
        let entry = charges.windows.get_mut(&self.id).unwrap();
        let limit = event_frame_cap().min(entry.window);
        let quantum = 1024.min(self.aggregate / 4);
        let target = limit.min(quantum.max(remaining / 2));
        entry.target = Some(target);
        (target, limit)
    }

    fn frame_cap(&self) -> u64 {
        let charges = self.pool.charges.lock().unwrap();
        let entry = &charges.windows[&self.id];
        if entry.enforced {
            event_frame_cap().min(entry.window)
        } else {
            event_frame_cap()
        }
    }

    fn deadline(&self) -> Option<Instant> {
        let charges = self.pool.charges.lock().unwrap();
        let entry = &charges.windows[&self.id];
        if !entry.enforced {
            return None;
        }
        let start = entry
            .handed
            .front()
            .map(|item| item.2)
            .or_else(|| entry.waiting.as_ref().map(|wait| wait.since))?;
        start.checked_add(self.timeout)
    }

    fn reserve(&self, bytes: u64) -> bool {
        let mut charges = self.pool.charges.lock().unwrap();
        let free = charges.available(self.aggregate);
        let (turn, available) = charges.turn(free);
        let entry = charges.windows.get_mut(&self.id).unwrap();
        let now = Instant::now();
        let eligible = entry.permits(bytes);
        if entry.enforced
            && (!eligible || bytes > available || turn.is_some_and(|id| id != self.id))
        {
            let credit_exhausted = entry.waiting.is_none() && (!eligible || bytes > free);
            let admission = entry.waiting.get_or_insert(Admission {
                since: now,
                eligible: None,
                accumulating: None,
                collected: 0,
                idle: (self.timeout / 4).min(Duration::from_millis(100)),
                bypass_left: bytes,
                bytes,
            });
            if eligible {
                admission.eligible.get_or_insert(now);
                if admission.accumulating.is_some() && free > admission.collected {
                    admission.collected = free;
                    admission.accumulating = Some(now);
                }
            }
            drop(charges);
            if credit_exhausted {
                operations::record(Metric::MoqCreditExhausted, 1, Outcome::Busy);
            }
            return false;
        }
        let accumulating = entry.enforced && charges.record_bypass(free, bytes);
        let entry = charges.windows.get_mut(&self.id).unwrap();
        let waited = entry.waiting.take().is_some();
        entry.bytes += bytes;
        entry.handed.push_back((self.next, bytes, now));
        while !entry.enforced && entry.bytes > entry.window && entry.handed.len() > 1 {
            entry.bytes -= entry.handed.pop_front().unwrap().1;
        }
        if accumulating || (waited && charges.turn(free - bytes).0.is_some()) {
            drop(charges);
            let () = self.pool.changed.send_replace(());
        }
        true
    }

    fn admission_wake(&self, deadline: Instant, now: Instant) -> Instant {
        let mut charges = self.pool.charges.lock().unwrap();
        let entry = charges.windows.get_mut(&self.id).unwrap();
        let Some(wait) = &mut entry.waiting else {
            return deadline;
        };
        let Some(start) = wait.accumulating else {
            return deadline;
        };
        let until = start + wait.idle;
        if now < until {
            return until.min(deadline);
        }
        wait.accumulating = None;
        wait.idle = (wait.idle * 2).min(self.timeout / 4);
        drop(charges);
        let () = self.pool.changed.send_replace(());
        self.pool.wake.wake();
        deadline
    }

    async fn wait(
        &mut self,
        publisher: &TrackPublisher,
        wake: Option<&WaitQueue>,
        deadline: Option<Instant>,
    ) -> Wait {
        use futures_util::FutureExt as _;
        let mut signal = std::pin::pin!(
            async {
                if let Some(wake) = wake {
                    let _ = wake.wait().await;
                } else {
                    std::future::pending::<()>().await;
                }
            }
            .fuse()
        );
        let mut timer = std::pin::pin!(
            async {
                if let Some(at) = deadline {
                    ycoding_core::exec::sleep_until(at).await;
                } else {
                    std::future::pending::<()>().await;
                }
            }
            .fuse()
        );
        let mut stopped = std::pin::pin!(self.stop.wait_for(|stopped| *stopped).fuse());
        let mut closed = std::pin::pin!(publisher.closed().fuse());
        let updates = if wake.is_some() {
            &mut self.receipt
        } else {
            &mut self.changed
        };
        let mut changed = std::pin::pin!(
            async {
                if updates.changed().await.is_err() {
                    return Wait::Closed;
                }
                updates.mark_unchanged();
                Wait::Woke
            }
            .fuse()
        );
        futures_util::select_biased! {
            _ = closed => Wait::Closed,
            _ = stopped => Wait::Stopped,
            update = changed => update,
            _ = timer => Wait::Expired,
            _ = signal => Wait::Woke,
        }
    }

    async fn finish(&mut self, publisher: TrackPublisher, reason: &str) {
        while self.receipt_id.is_some()
            && let Some(deadline) = self.deadline()
        {
            match self.wait(&publisher, None, Some(deadline)).await {
                Wait::Closed => return,
                Wait::Expired => {
                    return publisher.end(PublishDoneCode::TooFarBehind, "track credit expired");
                }
                Wait::Stopped => {
                    return publisher.end(PublishDoneCode::GoingAway, "connection closing");
                }
                Wait::Woke => {}
            }
        }
        publisher.end(PublishDoneCode::TrackEnded, reason);
    }

    async fn send(&mut self, publisher: &TrackPublisher, bytes: Vec<u8>, last_piece: bool) -> bool {
        loop {
            if bytes.len() as u64 > self.frame_cap() {
                return false;
            }
            if self.deadline().is_some_and(|at| at <= Instant::now()) || *self.stop.borrow() {
                return false;
            }
            if self.reserve(bytes.len() as u64) {
                break;
            }
            let Some(deadline) = self.deadline() else {
                return false;
            };
            let wake_at = self.admission_wake(deadline, Instant::now());
            match self.wait(publisher, None, Some(wake_at)).await {
                Wait::Woke => {}
                Wait::Expired if wake_at < deadline => {}
                _ => return false,
            }
        }
        use futures_util::FutureExt as _;
        let Some(deadline) = self
            .deadline()
            .or_else(|| Instant::now().checked_add(self.timeout))
        else {
            return false;
        };
        let ordinal = self.next;
        let mut enqueue = std::pin::pin!(publisher.send_wait(bytes));
        let handoff = std::future::poll_fn(|cx| {
            let mut charges = self.pool.charges.lock().unwrap();
            let result = enqueue.as_mut().poll(cx);
            if result == std::task::Poll::Ready(true) {
                let entry = charges.windows.get_mut(&self.id).unwrap();
                entry.last = ordinal;
                if last_piece {
                    entry.target = None;
                }
            }
            result
        });
        let mut send = std::pin::pin!(ycoding_core::exec::timeout_at(deadline, handoff).fuse());
        let mut stopped = std::pin::pin!(self.stop.wait_for(|stop| *stop).fuse());
        futures_util::select_biased! {
            _ = stopped => return false,
            sent = send => if !matches!(sent, Ok(true)) { return false },
        }
        self.next += 1;
        true
    }
}

async fn publish_event(
    publisher: &TrackPublisher,
    mut frame: v5::Frame,
    delivery: &mut Delivery,
) -> Result<(), (PublishDoneCode, &'static str)> {
    let backpressure = (PublishDoneCode::TooFarBehind, "track backpressure");
    let connection_key = frame
        .connection_epoch
        .as_deref()
        .map_or(0, crate::wire_trace::connection_key);
    frame.delivery_ordinal = Some(delivery.next);
    if let Some(identity) = &delivery.receipt_id
        && let Some(v5::frame::Body::EventBatch(batch)) = &mut frame.body
    {
        batch.subscription_id.clone_from(identity);
    }
    let (mut cap, limit) = delivery.begin_record();
    let encoded_frame_bytes = frame.encoded_len();
    if encoded_frame_bytes as u64 <= cap {
        let bytes = frame.encode_to_vec();
        if !delivery.send(publisher, bytes, true).await {
            if !publisher.is_closed() {
                operations::record_keyed(
                    Metric::MoqTrackBackpressure,
                    1,
                    Outcome::Busy,
                    connection_key,
                );
            }
            return Err(backpressure);
        }
        return Ok(());
    }
    let Some(v5::frame::Body::EventBatch(batch)) = &mut frame.body else {
        return Err((PublishDoneCode::InternalError, "invalid event frame"));
    };
    let record = batch.events.pop().expect("event frame contains one record");
    let total_bytes = record.encoded_len();
    if total_bytes > limits::BULK_MESSAGE_BYTES as usize {
        operations::record_keyed(
            Metric::MoqTransport,
            1,
            Outcome::Busy,
            frame
                .connection_epoch
                .as_deref()
                .map_or(0, crate::wire_trace::connection_key),
        );
        tracing::warn!(
            type_name = record.event.type_name,
            sequence = record.durable.as_ref().map(|position| position.sequence),
            encoded_frame_bytes,
            encoded_record_bytes = total_bytes,
            "event track ended because an event exceeds the transfer bound"
        );
        return Err((PublishDoneCode::InternalError, EVENT_TRANSFER_BOUND));
    }
    let fragment_type = v5::TrackEventFragment::full_name();
    let record_bytes = record.encode_to_vec();
    let mut offset = 0;
    let mut piece_cap = limits::BULK_PIECE_BYTES.min(cap) as usize;
    while offset < total_bytes {
        let mut count = (total_bytes - offset).min(piece_cap);
        frame.delivery_ordinal = Some(delivery.next);
        let bytes = loop {
            let data = &record_bytes[offset..offset + count];
            if let Some(v5::frame::Body::EventBatch(batch)) = &mut frame.body {
                batch.events.clear();
                batch.events.push(v5::EventRecord {
                    event_id: record.event_id.clone(),
                    created_ms: record.created_ms,
                    durable: None,
                    event: v5::TypedPayload {
                        type_name: fragment_type.clone(),
                        payload: v5::TrackEventFragment {
                            total_bytes: total_bytes as u32,
                            offset: offset as u32,
                            data: data.to_vec(),
                        }
                        .encode_to_vec(),
                    },
                });
            }
            let excess = frame.encoded_len().saturating_sub(cap as usize);
            if excess == 0 {
                break frame.encode_to_vec();
            }
            if count <= 1 && cap < limit {
                if offset == 0 && encoded_frame_bytes as u64 <= limit {
                    if let Some(v5::frame::Body::EventBatch(batch)) = &mut frame.body {
                        batch.events = vec![record];
                    }
                    return delivery
                        .send(publisher, frame.encode_to_vec(), true)
                        .await
                        .then_some(())
                        .ok_or(backpressure);
                }
                cap = limit;
                count = (total_bytes - offset).min(limits::BULK_PIECE_BYTES.min(cap) as usize);
                continue;
            }
            if delivery.receipt_id.is_none() || count <= 1 {
                return Err((
                    PublishDoneCode::InternalError,
                    "event fragment exceeds delivery window",
                ));
            }
            count = count.saturating_sub(excess).max(1);
        };
        piece_cap = count;
        offset += count;
        if !delivery.send(publisher, bytes, offset == total_bytes).await {
            if !publisher.is_closed() {
                operations::record_keyed(
                    Metric::MoqTrackBackpressure,
                    1,
                    Outcome::Busy,
                    connection_key,
                );
            }
            return Err(backpressure);
        }
    }
    operations::record_keyed(Metric::MoqEventFragmented, 1, Outcome::Ok, connection_key);
    Ok(())
}

fn close_matching_subgroups(
    subgroups: &mut HashMap<LiveLane, SubgroupPublisher>,
    closures: &[SubgroupClosure],
) {
    for closure in closures {
        match closure {
            SubgroupClosure::Exact(lane) => {
                if let Some(delta) = subgroups.remove(lane) {
                    delta.finish();
                }
            }
            SubgroupClosure::Message(message_id) => {
                let keys = subgroups
                    .keys()
                    .filter(|lane| match lane {
                        LiveLane::TextDelta { message_id: id, .. }
                        | LiveLane::ReasoningDelta { message_id: id, .. } => id == message_id,
                        _ => false,
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                for key in keys {
                    if let Some(delta) = subgroups.remove(&key) {
                        delta.finish();
                    }
                }
            }
            SubgroupClosure::All => {
                for (_, delta) in subgroups.drain() {
                    delta.finish();
                }
            }
        }
    }
}

async fn owner_matches(core: &Core, session_id: &session::Id, owner: &session::Info) -> bool {
    let Ok(current) = crate::remote_derived::target::verify_recorded_async(core, session_id).await
    else {
        return false;
    };
    current.parent_id == owner.parent_id
        && current.location == owner.location
        && current.project_id == owner.project_id
}

#[allow(clippy::too_many_arguments)]
const INTERACTION_FRAME_INTERVAL: Duration = Duration::from_millis(250);
const INTERACTION_STATUS_QUEUE: usize = 8;
const INTERACTION_FRAME_QUEUE: usize = 2;
const INTERACTION_CHANGED: &[&str] = &["session.interaction.changed"];

pub(crate) async fn run_session_interaction_track(
    request: ycoding_moq::TrackRequest,
    core: Core,
    session_id: session::Id,
    generation: String,
    connection_epoch: String,
    mut stop: watch::Receiver<bool>,
) {
    use futures_util::FutureExt as _;
    let track_name = request.track().to_owned();
    let Some(authority) = core.interaction.clone() else {
        request.reject(
            ycoding_moq::REQUEST_ERROR_NOT_SUPPORTED,
            "interaction unavailable",
        );
        return;
    };
    match core.sessions.get_async(&session_id).await {
        Ok(Some(info))
            if info.scope == session_scope::Scope::Bound && info.time.archived.is_none() => {}
        Ok(Some(_)) => {
            request.reject(
                ycoding_moq::REQUEST_ERROR_UNAUTHORIZED,
                "interaction is unavailable for this session",
            );
            return;
        }
        Ok(None) => {
            request.reject(
                ycoding_moq::REQUEST_ERROR_DOES_NOT_EXIST,
                "session not found",
            );
            return;
        }
        Err(_) => {
            request.reject(
                ycoding_moq::REQUEST_ERROR_INTERNAL_ERROR,
                "session store unavailable",
            );
            return;
        }
    }
    let session_text = convert::readable(session_id.as_lossless());
    let wake = Arc::new(WaitQueue::new());
    let notify = wake.clone();
    let Ok(changes) = core.events.subscribe_types(
        Scope::Session(session_id.clone()),
        INTERACTION_CHANGED,
        move || notify.wake(),
    ) else {
        request.reject(
            ycoding_moq::REQUEST_ERROR_INTERNAL_ERROR,
            "subscriber unavailable",
        );
        return;
    };
    let Some(mut status) = crate::interaction::track_status(&authority, &session_text, &generation)
    else {
        request.reject(
            ycoding_moq::REQUEST_ERROR_DOES_NOT_EXIST,
            "no interaction matches this generation",
        );
        return;
    };
    let publisher = request.accept_bounded(1, INTERACTION_STATUS_QUEUE);
    let started = Instant::now();
    let backpressure = || {
        operations::record_keyed(
            Metric::MoqTrackBackpressure,
            1,
            Outcome::Busy,
            crate::wire_trace::connection_key(&connection_epoch),
        );
    };
    let mut frames: Option<SubgroupPublisher> = None;
    let mut next_frame = Instant::now();
    let (code, reason) = 'track: {
        if !publisher.send(status.bytes.clone()) {
            break 'track (PublishDoneCode::TooFarBehind, "status backpressure");
        }
        loop {
            if !status.live {
                break 'track (PublishDoneCode::TrackEnded, "interaction ended");
            }
            let mut changed = false;
            loop {
                match changes.next() {
                    Ok(Some(_)) => changed = true,
                    Ok(None) => break,
                    Err(_) => {
                        backpressure();
                        break 'track (PublishDoneCode::TooFarBehind, "subscriber overflow");
                    }
                }
            }
            if changed {
                let Some(next) =
                    crate::interaction::track_status(&authority, &session_text, &generation)
                else {
                    break 'track (PublishDoneCode::TrackEnded, "interaction replaced");
                };
                if next.bytes != status.bytes && !publisher.send(next.bytes.clone()) {
                    backpressure();
                    break 'track (PublishDoneCode::TooFarBehind, "status backpressure");
                }
                status = next;
                continue;
            }
            let capturing = status.capturing;
            let stopped = stop.wait_for(|stopped| *stopped).fuse();
            let closed = publisher.closed().fuse();
            let signal = wake.wait().fuse();
            let due = async move {
                if capturing {
                    ycoding_core::exec::sleep_until(next_frame).await;
                } else {
                    std::future::pending::<()>().await;
                }
            }
            .fuse();
            futures_util::pin_mut!(stopped, closed, signal, due);
            futures_util::select_biased! {
                _ = stopped => break 'track (PublishDoneCode::GoingAway, "connection closing"),
                _ = closed => {
                    if let Some(subgroup) = frames.take() {
                        subgroup.finish();
                    }
                    return;
                }
                _ = signal => continue,
                _ = due => {}
            }
            next_frame = Instant::now() + INTERACTION_FRAME_INTERVAL;
            let Some(bytes) =
                crate::interaction::track_frame(&core, &authority, &session_id, &generation).await
            else {
                continue;
            };
            if frames.is_none() {
                match publisher.open_subgroup_bounded(1, INTERACTION_FRAME_QUEUE) {
                    Ok(subgroup) => frames = Some(subgroup),
                    Err(_) if publisher.is_closed() => return,
                    Err(_) => {
                        backpressure();
                        continue;
                    }
                }
            }
            if frames
                .as_ref()
                .is_some_and(|subgroup| !subgroup.send(bytes))
                && let Some(subgroup) = frames.take()
            {
                backpressure();
                subgroup.reset_timeout();
            }
        }
    };
    if let Some(subgroup) = frames.take() {
        subgroup.finish();
    }
    tracing::info!(
        connection = %connection_epoch,
        track = %track_name,
        initiator = "runtime",
        cause = reason,
        uptime_ms = started.elapsed().as_millis() as u64,
        "interaction track ended"
    );
    if code == PublishDoneCode::TrackEnded {
        publisher.end_after_queued(code, reason).await;
    } else {
        publisher.end(code, reason);
    }
}

pub(crate) async fn run_session_live_track(
    request: ycoding_moq::TrackRequest,
    core: Core,
    session_id: session::Id,
    connection_epoch: String,
    source_epoch: String,
    remote_owner: Option<session::Info>,
    mut delivery: Delivery,
) {
    let session_text = convert::readable(session_id.as_lossless());
    let track_name = format!("session/{session_text}/live");
    let sub_id = format!("track:{track_name}");
    let scope = v5::Scope {
        target: Some(v5::scope::Target::Session(session_text)),
    };
    let source_epoch_lossless = LosslessString::from(source_epoch.as_str());
    let wake = Arc::new(WaitQueue::new());
    let notify = wake.clone();
    let Ok((subscriber, _)) = core.events.subscribe_with_watermark_lossy(
        Scope::Session(session_id.clone()),
        None,
        move || notify.wake(),
    ) else {
        request.reject(
            ycoding_moq::REQUEST_ERROR_DOES_NOT_EXIST,
            "subscriber unavailable",
        );
        return;
    };
    // The feed subscription exists before SUBSCRIBE_OK, so a snapshot read after the client sees
    // the track accepted covers every event the track does not deliver.
    let publisher = request.accept(1);
    let mut subgroups: HashMap<LiveLane, SubgroupPublisher> = HashMap::new();

    loop {
        if *delivery.stop.borrow() {
            for (_, delta) in subgroups.drain() {
                delta.finish();
            }
            publisher.end(PublishDoneCode::GoingAway, "connection closing");
            return;
        }
        if publisher.is_closed() {
            return;
        }
        loop {
            match subscriber.next() {
                Ok(Some(item)) => {
                    if let Some(owner) = &remote_owner
                        && let Payload::Durable(event) = &item.payload
                        && event.type_.as_str() == Some("session.moved.1")
                        && !owner_matches(&core, &session_id, owner).await
                    {
                        for (_, delta) in subgroups.drain() {
                            delta.finish();
                        }
                        publisher.end(PublishDoneCode::Unauthorized, "unauthorized");
                        return;
                    }
                    let item = if delivery.older_peer {
                        crate::older_peer::readable(item)
                    } else {
                        item
                    };
                    let Some(lane) = classify_live(&item) else {
                        continue;
                    };
                    let record = match event_record_async(
                        item.clone(),
                        source_epoch_lossless.clone(),
                        Some(core.clone()),
                    )
                    .await
                    {
                        Ok(Some(record)) => record,
                        Ok(None) => continue,
                        Err(error) => {
                            tracing::warn!(
                                connection = %connection_epoch,
                                track = %track_name,
                                event_type = item_type(&item),
                                reason = error.0,
                                "event stream ended because an event has no wire shape"
                            );
                            for (_, delta) in subgroups.drain() {
                                delta.finish();
                            }
                            operations::record_keyed(
                                Metric::MoqTransport,
                                1,
                                Outcome::Failed,
                                crate::wire_trace::connection_key(&connection_epoch),
                            );
                            publisher.end(PublishDoneCode::InternalError, "unrepresentable event");
                            return;
                        }
                    };
                    match lane {
                        LiveLane::Durable => {
                            let closures = closed_subgroups(&item);
                            close_matching_subgroups(&mut subgroups, &closures);
                            let frame = event_batch_frame(
                                &connection_epoch,
                                &sub_id,
                                scope.clone(),
                                &source_epoch,
                                record,
                            );
                            if let Err((code, reason)) =
                                publish_event(&publisher, frame, &mut delivery).await
                            {
                                tracing::info!(
                                    connection = %connection_epoch,
                                    track = %track_name,
                                    reason,
                                    "session live track ended during event delivery"
                                );
                                for (_, delta) in subgroups.drain() {
                                    delta.finish();
                                }
                                end_event_delivery(publisher, code, reason).await;
                                return;
                            }
                            if let Some(reason) = terminal_lifecycle(&item) {
                                for (_, delta) in subgroups.drain() {
                                    delta.finish();
                                }
                                delivery.finish(publisher, reason).await;
                                return;
                            }
                        }
                        delta_lane => {
                            let frame = event_batch_frame(
                                &connection_epoch,
                                &sub_id,
                                scope.clone(),
                                &source_epoch,
                                record,
                            );
                            let Some(bytes) = bounded_frame(&frame) else {
                                if let Some(delta) = subgroups.remove(&delta_lane) {
                                    delta.reset_timeout();
                                }
                                continue;
                            };
                            let entry = match subgroups.entry(delta_lane.clone()) {
                                std::collections::hash_map::Entry::Occupied(entry) => {
                                    entry.into_mut()
                                }
                                std::collections::hash_map::Entry::Vacant(entry) => {
                                    // A full command queue drops only this droppable delta; the
                                    // next durable send reports the backpressure as
                                    // TOO_FAR_BEHIND. Returning here would end the track with a
                                    // graceful TRACK_ENDED and the client would never resync.
                                    let Ok(sub_pub) = publisher.open_subgroup(2) else {
                                        if publisher.is_closed() {
                                            return;
                                        }
                                        operations::record_keyed(
                                            Metric::MoqTrackBackpressure,
                                            1,
                                            Outcome::Busy,
                                            crate::wire_trace::connection_key(&connection_epoch),
                                        );
                                        continue;
                                    };
                                    entry.insert(sub_pub)
                                }
                            };
                            let sent = entry.send(bytes);
                            if !sent && let Some(delta) = subgroups.remove(&delta_lane) {
                                operations::record_keyed(
                                    Metric::MoqTrackBackpressure,
                                    1,
                                    Outcome::Busy,
                                    crate::wire_trace::connection_key(&connection_epoch),
                                );
                                delta.reset_timeout();
                            }
                        }
                    }
                }
                Ok(None) => break,
                Err(_) => {
                    tracing::info!(
                        connection = %connection_epoch,
                        track = %track_name,
                        "event stream ended because its subscriber overflowed"
                    );
                    for (_, delta) in subgroups.drain() {
                        delta.finish();
                    }
                    operations::record_keyed(
                        Metric::MoqTrackBackpressure,
                        1,
                        Outcome::Busy,
                        crate::wire_trace::connection_key(&connection_epoch),
                    );
                    publisher.end(PublishDoneCode::TooFarBehind, "subscriber overflow");
                    return;
                }
            }
        }
        match delivery
            .wait(&publisher, Some(&wake), delivery.deadline())
            .await
        {
            Wait::Expired => {
                publisher.end(PublishDoneCode::TooFarBehind, "track credit expired");
                return;
            }
            Wait::Closed => return,
            Wait::Stopped => {
                for (_, delta) in subgroups.drain() {
                    delta.finish();
                }
                publisher.end(PublishDoneCode::GoingAway, "connection closing");
                return;
            }
            Wait::Woke => {}
        }
    }
}

pub(crate) async fn run_index_track(
    publisher: TrackPublisher,
    core: Core,
    connection_epoch: String,
    source_epoch: String,
    remote: bool,
    mut delivery: Delivery,
) {
    let sub_id = "track:index";
    let scope = v5::Scope {
        target: Some(v5::scope::Target::Machine(v5::Empty {})),
    };
    let mut publications = core
        .usage_published
        .as_ref()
        .filter(|_| !remote)
        .map(watch::Sender::subscribe);
    let wake = Arc::new(WaitQueue::new());
    let notify = wake.clone();
    let Ok(subscriber) = core
        .events
        .subscribe_types(Scope::Global, INDEX_EVENT_TYPES, move || notify.wake())
    else {
        publisher.end(PublishDoneCode::InternalError, "subscriber unavailable");
        return;
    };

    loop {
        if *delivery.stop.borrow() {
            publisher.end(PublishDoneCode::GoingAway, "connection closing");
            return;
        }
        if publisher.is_closed() {
            return;
        }
        loop {
            match subscriber.next() {
                Ok(Some(item)) => {
                    let Some(record) = index_notice(&item, &core, remote) else {
                        continue;
                    };
                    let frame = event_batch_frame(
                        &connection_epoch,
                        sub_id,
                        scope.clone(),
                        &source_epoch,
                        record,
                    );
                    if let Err((code, reason)) =
                        publish_event(&publisher, frame, &mut delivery).await
                    {
                        tracing::info!(
                            connection = %connection_epoch,
                            track = "index",
                            reason,
                            "index track ended during event delivery"
                        );
                        end_event_delivery(publisher, code, reason).await;
                        return;
                    }
                }
                Ok(None) => break,
                Err(_) => {
                    tracing::info!(
                        connection = %connection_epoch,
                        track = "index",
                        "index track ended because its subscriber overflowed"
                    );
                    operations::record_keyed(
                        Metric::MoqTrackBackpressure,
                        1,
                        Outcome::Busy,
                        crate::wire_trace::connection_key(&connection_epoch),
                    );
                    publisher.end(PublishDoneCode::TooFarBehind, "subscriber overflow");
                    return;
                }
            }
        }
        let next = {
            use futures_util::FutureExt as _;
            let publication = async {
                if let Some(changes) = &mut publications {
                    changes.changed().await.ok()?;
                    changes.mark_unchanged();
                    return Some(());
                }
                std::future::pending().await
            };
            futures_util::select_biased! {
                reason = delivery.wait(&publisher, Some(&wake), delivery.deadline()).fuse() => Some(reason),
                changed = publication.fuse() => if changed.is_some() { None } else { return },
            }
        };
        let Some(next) = next else {
            let Ok(id) = crate::ids::event_id() else {
                publisher.end(PublishDoneCode::InternalError, "usage notice unavailable");
                return;
            };
            let record = encode_index_notice(
                convert::readable(id.as_lossless()),
                crate::ids::now_millis(),
                v5::IndexNotice {
                    kind: v5::IndexNoticeKind::IndexNoticeUsageUpdated as i32,
                    ..Default::default()
                },
            );
            let frame = event_batch_frame(
                &connection_epoch,
                sub_id,
                scope.clone(),
                &source_epoch,
                record,
            );
            if let Err((code, reason)) = publish_event(&publisher, frame, &mut delivery).await {
                end_event_delivery(publisher, code, reason).await;
                return;
            }
            continue;
        };
        match next {
            Wait::Expired => {
                publisher.end(PublishDoneCode::TooFarBehind, "track credit expired");
                return;
            }
            Wait::Closed => return,
            Wait::Stopped => {
                publisher.end(PublishDoneCode::GoingAway, "connection closing");
                return;
            }
            Wait::Woke => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_session_log_track(
    publisher: TrackPublisher,
    core: Core,
    session_id: session::Id,
    sub_id: String,
    next: Option<i64>,
    follow: bool,
    connection_epoch: String,
    source_epoch: String,
    remote_owner: Option<session::Info>,
    delivery: Delivery,
) {
    run_session_log_track_with_subscribe(
        publisher,
        core,
        session_id,
        sub_id,
        next,
        follow,
        connection_epoch,
        source_epoch,
        remote_owner,
        delivery,
        |core, session_id, notify| {
            core.events.subscribe_durable_only(
                Scope::Session(session_id.clone()),
                None,
                move || notify.wake(),
            )
        },
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn run_session_log_track_with_subscribe<S>(
    publisher: TrackPublisher,
    core: Core,
    session_id: session::Id,
    sub_id: String,
    mut next: Option<i64>,
    follow: bool,
    connection_epoch: String,
    source_epoch: String,
    remote_owner: Option<session::Info>,
    mut delivery: Delivery,
    subscribe: S,
) where
    S: Fn(
        &Core,
        &session::Id,
        Arc<WaitQueue>,
    )
        -> Result<ycoding_core::event_feed::Subscriber, ycoding_core::event_feed::ResumeError>,
{
    let session_text = convert::readable(session_id.as_lossless());
    let track_name = format!("session/{session_text}/log/{sub_id}");
    let scope = v5::Scope {
        target: Some(v5::scope::Target::Session(session_text.clone())),
    };
    let source_epoch_lossless = LosslessString::from(source_epoch.as_str());
    let wake = Arc::new(WaitQueue::new());
    let mut subscriber = if follow {
        match subscribe(&core, &session_id, wake.clone()) {
            Ok(sub) => Some(sub),
            Err(_) => {
                publisher.end(PublishDoneCode::InternalError, "subscriber unavailable");
                return;
            }
        }
    } else {
        None
    };
    let mut last_created_ms = 0i64;
    let mut dirty = true;
    let mut hydrated = false;

    loop {
        if *delivery.stop.borrow() {
            publisher.end(PublishDoneCode::GoingAway, "connection closing");
            return;
        }
        if publisher.is_closed() {
            return;
        }
        if dirty {
            dirty = false;
            loop {
                if let Some(owner) = &remote_owner
                    && !owner_matches(&core, &session_id, owner).await
                {
                    publisher.end(PublishDoneCode::Unauthorized, "unauthorized");
                    return;
                }
                let page = {
                    let sessions = core.sessions.clone();
                    let id = session_id.clone();
                    match ycoding_core::exec::spawn_read_blocking(move || {
                        sessions.log(&id, next, LOG_PAGE)
                    })
                    .await
                    {
                        Ok(Ok(page)) => page,
                        Ok(Err(ycoding_core::ycoding_store::Error::Domain {
                            kind: "not_found",
                            ..
                        })) => {
                            publisher.end(PublishDoneCode::TrackEnded, "session not found");
                            return;
                        }
                        Ok(Err(_)) | Err(_) => {
                            tracing::warn!(
                                connection = %connection_epoch,
                                track = %track_name,
                                "event stream ended because its Session log could not be read"
                            );
                            publisher.end(PublishDoneCode::InternalError, "session log unreadable");
                            return;
                        }
                    }
                };
                for entry in &page.events {
                    let versioned = format!(
                        "{}.{}",
                        entry.event.0.event_type.as_str().unwrap_or(""),
                        entry.version
                    );
                    if log::excluded(&versioned) {
                        next = Some(entry.seq);
                        continue;
                    }
                    let record = match log::record(entry, &session_id, &source_epoch_lossless) {
                        Ok(record) => record,
                        Err(error) => {
                            tracing::warn!(
                                connection = %connection_epoch,
                                track = %track_name,
                                event_type = entry.event.0.event_type.as_str().unwrap_or("unreadable"),
                                reason = error.0,
                                "event stream ended because an event has no wire shape"
                            );
                            operations::record_keyed(
                                Metric::MoqTransport,
                                1,
                                Outcome::Failed,
                                crate::wire_trace::connection_key(&connection_epoch),
                            );
                            publisher.end(PublishDoneCode::InternalError, "unrepresentable event");
                            return;
                        }
                    };
                    let event_record = v5::EventRecord {
                        event_id: record.event_id,
                        created_ms: record.created_ms,
                        durable: Some(v5::DurablePosition {
                            aggregate_id: session_text.clone(),
                            sequence: record.seq,
                            version: record.version,
                        }),
                        event: v5::TypedPayload {
                            type_name: v5::SessionLogItem::full_name(),
                            payload: record.item.encode_to_vec(),
                        },
                    };
                    let frame = event_batch_frame(
                        &connection_epoch,
                        &sub_id,
                        scope.clone(),
                        &source_epoch,
                        event_record,
                    );
                    if let Err((code, reason)) =
                        publish_event(&publisher, frame, &mut delivery).await
                    {
                        tracing::info!(
                            connection = %connection_epoch,
                            track = %track_name,
                            reason,
                            "session log track ended during event delivery"
                        );
                        end_event_delivery(publisher, code, reason).await;
                        return;
                    }
                    next = Some(entry.seq);
                    last_created_ms = record.created_ms;
                }
                if page.events.len() >= LOG_PAGE {
                    continue;
                }
                if !hydrated {
                    let synced_item =
                        log::synced(&session_id, page.watermark, &source_epoch_lossless);
                    let synced_record = v5::EventRecord {
                        event_id: format!("log-synced-{}", page.watermark.unwrap_or(-1)),
                        created_ms: last_created_ms,
                        durable: Some(v5::DurablePosition {
                            aggregate_id: session_text.clone(),
                            sequence: page.watermark.map(|w| w as u64).unwrap_or(0),
                            version: 1,
                        }),
                        event: v5::TypedPayload {
                            type_name: v5::SessionLogItem::full_name(),
                            payload: synced_item.encode_to_vec(),
                        },
                    };
                    let frame = event_batch_frame(
                        &connection_epoch,
                        &sub_id,
                        scope.clone(),
                        &source_epoch,
                        synced_record,
                    );
                    if let Err((code, reason)) =
                        publish_event(&publisher, frame, &mut delivery).await
                    {
                        tracing::info!(
                            connection = %connection_epoch,
                            track = %track_name,
                            reason,
                            "session log track ended during sync delivery"
                        );
                        end_event_delivery(publisher, code, reason).await;
                        return;
                    }
                    hydrated = true;
                }
                break;
            }
            if !follow {
                delivery.finish(publisher, "log complete").await;
                return;
            }
        }
        let mut overflowed = false;
        if let Some(sub) = &subscriber {
            loop {
                match sub.next() {
                    Ok(Some(item)) => {
                        if matches!(item.payload, Payload::Durable(_)) {
                            dirty = true;
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        overflowed = true;
                        break;
                    }
                }
            }
        }
        if overflowed {
            match subscribe(&core, &session_id, wake.clone()) {
                Ok(sub) => subscriber = Some(sub),
                Err(_) => {
                    publisher.end(PublishDoneCode::InternalError, "subscriber unavailable");
                    return;
                }
            }
            dirty = true;
            continue;
        }
        if dirty {
            continue;
        }
        match delivery
            .wait(&publisher, Some(&wake), delivery.deadline())
            .await
        {
            Wait::Expired => {
                publisher.end(PublishDoneCode::TooFarBehind, "track credit expired");
                return;
            }
            Wait::Closed => return,
            Wait::Stopped => {
                publisher.end(PublishDoneCode::GoingAway, "connection closing");
                return;
            }
            Wait::Woke => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Configuration, SnapshotSettings};
    use std::path::PathBuf;
    use ycoding_core::{
        event_feed::{
            Ephemeral,
            ephemeral::{CompactionFragment, Fragment, ToolFragment, ToolProgress},
        },
        process::guardrails::{Limits, Settings},
        resources::agent,
        session::{execution, run_coordinator, store::Service as SessionStore},
        ycoding_schema::{ObjectEncoder, schema::NonNegativeInt, session_message},
        ycoding_store::{Metadata, Options, Store, native, session::Event},
    };
    use ycoding_protocol::validate_binary;

    #[test]
    fn admission_keeps_room_for_a_late_sibling_without_returning_unearned_credit() {
        use ycoding_protocol::connection::EventCapacity;
        let mut tracks = DynamicTracks::default();
        let (_stop, stop) = watch::channel(false);
        let limits = (4096, 4096, 1000);
        let mut slow = tracks.open_with_limits("index", Some(4), limits, stop.clone());
        assert!(slow.reserve(2048));
        slow.next += 1;
        assert!(
            !slow.reserve(1),
            "first delivery monopolized the EVENT window"
        );
        let late = tracks.open_with_limits("index", Some(6), limits, stop);
        assert!(late.reserve(2048));
        let receipt = v5::Credit {
            ledger: v5::LedgerClass::Event as i32,
            consumed_through: 1,
            track_id: Some("delivery:4".into()),
            transfer_id: None,
        };
        tracks.credit(&receipt);
        assert_eq!(tracks.pool.available(4096), 0, "unhanded ordinal");
        tracks
            .pool
            .charges
            .lock()
            .unwrap()
            .windows
            .get_mut(&slow.id)
            .unwrap()
            .last = 1;
        for invalid in [
            v5::Credit {
                transfer_id: Some("other".into()),
                ..receipt.clone()
            },
            v5::Credit {
                ledger: v5::LedgerClass::Normal as i32,
                ..receipt.clone()
            },
            v5::Credit {
                consumed_through: 2,
                ..receipt.clone()
            },
        ] {
            tracks.credit(&invalid);
            assert_eq!(tracks.pool.available(4096), 0);
        }
        drop(slow);
        tracks.credit(&receipt);
        assert_eq!(tracks.pool.available(4096), 2048);
        drop(late);
        assert_eq!(tracks.pool.available(4096), 4096);
    }

    #[test]
    fn admission_rotates_past_a_track_that_just_regained_its_own_credit() {
        let mut tracks = DynamicTracks::default();
        let (_stop, stop) = watch::channel(false);
        let limits = (4096, 4096, 1000);
        let held = tracks.open_with_limits("index", Some(4), limits, stop.clone());
        let mut busy = tracks.open_with_limits("index", Some(6), limits, stop.clone());
        assert!(held.reserve(2048));
        assert!(busy.reserve(2048));
        tracks
            .pool
            .charges
            .lock()
            .unwrap()
            .windows
            .get_mut(&busy.id)
            .unwrap()
            .last = 1;
        busy.next += 1;
        assert!(!busy.reserve(2048));
        let late = tracks.open_with_limits("index", Some(8), limits, stop);
        assert!(!late.reserve(2048));
        tracks.credit(&v5::Credit {
            ledger: v5::LedgerClass::Event as i32,
            consumed_through: 1,
            track_id: Some("delivery:6".into()),
            transfer_id: None,
        });
        assert!(!busy.reserve(2048));
        assert!(late.reserve(2048));
        drop(late);
        assert!(busy.reserve(2048));
    }

    #[test]
    fn ordinary_replay_cannot_overtake_a_fitting_dynamic_waiter() {
        use ycoding_protocol::connection::EventCapacity;
        let mut tracks = DynamicTracks::default();
        let (_stop, stop) = watch::channel(false);
        let waiting = tracks.open_with_limits("index", Some(4), (4096, 4096, 1000), stop);
        assert!(tracks.pool.reserve(4096, 4096));
        assert!(!waiting.reserve(1024));
        tracks.pool.release(1536);
        assert_eq!(tracks.pool.available(4096), 512);
        assert!(!tracks.pool.reserve(4096, 513));
        assert!(tracks.pool.reserve(4096, 512));
        assert!(waiting.reserve(1024));
        assert_eq!(tracks.pool.available(4096), 0);
        drop(waiting);
        tracks.pool.release(3072);
        assert_eq!(tracks.pool.available(4096), 4096);
    }

    #[test]
    fn admission_accumulates_staggered_credit_despite_small_frames() {
        use ycoding_protocol::connection::EventCapacity;
        for ordinary in [false, true] {
            let mut tracks = DynamicTracks::default();
            let (_stop, stop) = watch::channel(false);
            let limits = (4096, 4096, 1000);
            let older = tracks.open_with_limits("index", Some(4), limits, stop.clone());
            let mut small = tracks.open_with_limits("index", Some(6), limits, stop);
            assert!(tracks.pool.reserve(4096, 4096));
            assert!(!older.reserve(1024));
            let deadline = older.deadline().unwrap();
            let mut sent = 0;
            let mut admitted = false;
            for step in 1..=8 {
                tracks.pool.release(256);
                if ordinary && tracks.pool.reserve(4096, 256) {
                    sent += 1;
                } else if !ordinary && small.reserve(256) {
                    small.next += 1;
                    sent += 1;
                }
                if older.reserve(1024) {
                    assert!(step >= sent + 4, "granted unreturned bytes");
                    admitted = true;
                    break;
                }
                assert_eq!(older.deadline(), Some(deadline));
            }
            assert!(
                admitted,
                "small frames consumed every partial return (ordinary={ordinary})"
            );
            assert!(Instant::now() < deadline);
            assert!(sent > 0, "fitting work did not get an independent turn");
            drop(older);
            assert!(small.reserve(256));
        }
    }

    #[test]
    fn admission_releases_unfinished_accumulation_on_slice_end_or_cancel() {
        use ycoding_protocol::connection::EventCapacity;
        for cancel in [false, true] {
            let mut tracks = DynamicTracks::default();
            let (_stop, stop) = watch::channel(false);
            let limits = (4096, 4096, 1000);
            let older = tracks.open_with_limits("index", Some(4), limits, stop.clone());
            let small = tracks.open_with_limits("index", Some(6), limits, stop);
            assert!(tracks.pool.reserve(4096, 4096));
            assert!(!older.reserve(1024));
            let deadline = older.deadline().unwrap();
            tracks.pool.release(512);
            let start = Instant::now();
            assert!(tracks.pool.reserve(4096, 256));
            assert_eq!(tracks.pool.available(4096), 0);
            assert!(!small.reserve(256));
            if cancel {
                drop(older);
            } else {
                let wake = older.admission_wake(deadline, start);
                assert!(start < wake && wake < deadline);
                assert_eq!(older.admission_wake(deadline, wake), deadline);
                assert_eq!(older.deadline(), Some(deadline));
            }
            assert!(small.reserve(256));
            assert_eq!(tracks.pool.available(4096), 0);
            drop(small);
            tracks.pool.release(3840);
            assert_eq!(
                tracks.pool.available(4096),
                if cancel { 4096 } else { 3072 }
            );
        }
    }

    #[compio::test]
    async fn admission_carries_turn_across_slow_credit_returns() {
        use ycoding_protocol::connection::EventCapacity;
        for ordinary in [true, false] {
            let mut tracks = DynamicTracks::default();
            let (_stop, stop) = watch::channel(false);
            let limits = (4096, 4096, 1000);
            let older = tracks.open_with_limits("index", Some(4), limits, stop.clone());
            let mut small = tracks.open_with_limits("index", Some(6), limits, stop);
            assert!(tracks.pool.reserve(4096, 4096));
            assert!(!older.reserve(1024));
            let deadline = older.deadline().unwrap();
            let start = deadline - Duration::from_secs(1);
            let mut sent = 0;
            let mut released = 0;
            let mut expired = 0;
            let mut admitted = false;
            while released < 8 {
                let next = start + Duration::from_millis((released + 1) * 120);
                let wake = older.admission_wake(deadline, Instant::now());
                ycoding_core::exec::sleep_until(wake.min(next)).await;
                if wake < next {
                    older.admission_wake(deadline, Instant::now());
                    expired += 1;
                } else {
                    tracks.pool.release(256);
                    released += 1;
                }
                if ordinary && tracks.pool.reserve(4096, 256) {
                    sent += 1;
                } else if !ordinary && small.reserve(256) {
                    small.next += 1;
                    sent += 1;
                }
                if older.reserve(1024) {
                    admitted = true;
                    break;
                }
                assert_eq!(older.deadline(), Some(deadline));
            }
            assert!(expired > 0 && sent > 0);
            assert!(
                admitted,
                "no turn after {released} returns, {sent} bypasses (ordinary={ordinary})"
            );
            assert!(released >= sent + 4);
            assert!(Instant::now() < deadline);
            assert_eq!(tracks.pool.available(4096), (released - sent - 4) * 256);
        }
    }

    #[test]
    fn admission_releases_collected_room_if_slow_credit_stops() {
        use ycoding_protocol::connection::EventCapacity;
        let mut tracks = DynamicTracks::default();
        let (_stop, stop) = watch::channel(false);
        let older = tracks.open_with_limits("index", Some(4), (4096, 4096, 1000), stop);
        assert!(tracks.pool.reserve(4096, 4096));
        assert!(!older.reserve(1024));
        let deadline = older.deadline().unwrap();
        tracks.pool.release(256);
        assert!(tracks.pool.reserve(4096, 256));
        let first = older.admission_wake(deadline, Instant::now());
        assert_eq!(older.admission_wake(deadline, first), deadline);
        tracks.pool.release(256);
        assert!(tracks.pool.reserve(4096, 256));
        tracks.pool.release(512);
        assert!(!older.reserve(1024));
        let idle = older.admission_wake(deadline, Instant::now());
        assert!(first < idle && idle < deadline);
        assert!(!older.reserve(1024));
        assert_eq!(older.admission_wake(deadline, Instant::now()), idle);
        assert_eq!(tracks.pool.available(4096), 0);
        assert_eq!(older.admission_wake(deadline, idle), deadline);
        assert!(tracks.pool.reserve(4096, 256));
        assert!(tracks.pool.reserve(4096, 256));
        assert_eq!(older.deadline(), Some(deadline));
    }

    #[compio::test]
    async fn admission_retains_debt_when_repeated_idle_windows_drain() {
        use ycoding_protocol::connection::EventCapacity;
        for ordinary in [true, false] {
            let mut tracks = DynamicTracks::default();
            let (_stop, stop) = watch::channel(false);
            let limits = (4096, 4096, 1000);
            let older = tracks.open_with_limits("index", Some(4), limits, stop.clone());
            let mut small = tracks.open_with_limits("index", Some(6), limits, stop);
            assert!(tracks.pool.reserve(4096, 4096));
            assert!(!older.reserve(1024));
            let deadline = older.deadline().unwrap();
            let start = deadline - Duration::from_secs(1);
            let mut returns = [50, 360, 670].into_iter().peekable();
            let mut spent = 0;
            let mut returned = 0;
            let mut admitted = false;
            loop {
                let next = returns
                    .peek()
                    .map_or(deadline, |ms| start + Duration::from_millis(*ms));
                let wake = older.admission_wake(deadline, Instant::now());
                if next.min(wake) >= deadline {
                    break;
                }
                ycoding_core::exec::sleep_until(next.min(wake)).await;
                if wake < next {
                    older.admission_wake(deadline, Instant::now());
                } else {
                    returns.next();
                    tracks.pool.release(768);
                    returned += 768;
                }
                while (ordinary && tracks.pool.reserve(4096, 256))
                    || (!ordinary && small.reserve(256))
                {
                    spent += 256;
                    if !ordinary {
                        small.next += 1;
                    }
                }
                if older.reserve(1024) {
                    admitted = true;
                    break;
                }
                assert_eq!(older.deadline(), Some(deadline));
            }
            assert!(
                admitted,
                "spent {spent} of {returned} returned bytes (ordinary={ordinary})"
            );
            assert!(spent > 0 && spent + 1024 <= returned);
            assert!(Instant::now() < deadline);
            drop(older);
            assert!(small.reserve(256));
        }
    }

    #[test]
    fn admission_shares_bypass_budget_until_the_oldest_waiter_retires() {
        use ycoding_protocol::connection::EventCapacity;
        let mut tracks = DynamicTracks::default();
        let (_stop, stop) = watch::channel(false);
        let limits = (4096, 4096, 1000);
        let older = tracks.open_with_limits("index", Some(4), limits, stop.clone());
        let mut small = tracks.open_with_limits("index", Some(6), limits, stop);
        assert!(tracks.pool.reserve(4096, 4096));
        assert!(!older.reserve(1024));
        let deadline = older.deadline().unwrap();
        tracks.pool.release(768);
        assert!(tracks.pool.reserve(4096, 256));
        let wake = older.admission_wake(deadline, Instant::now());
        assert_eq!(older.admission_wake(deadline, wake), deadline);
        assert!(small.reserve(512));
        small.next += 1;
        tracks.pool.release(768);
        assert_eq!(tracks.pool.available(4096), 256);
        assert!(!tracks.pool.reserve(4096, 257));
        assert!(!small.reserve(512));
        assert!(tracks.pool.reserve(4096, 256));
        assert_eq!(tracks.pool.available(4096), 0);
        assert!(!small.reserve(512));
        assert_eq!(older.admission_wake(deadline, Instant::now()), deadline);
        assert_eq!(older.deadline(), Some(deadline));
        drop(older);
        assert!(small.reserve(512));
        drop(small);
        assert_eq!(tracks.pool.available(4096), 1024);
    }

    #[test]
    fn admission_bounds_the_first_wait_even_without_an_outstanding_ordinal() {
        use ycoding_protocol::connection::EventCapacity;
        let mut tracks = DynamicTracks::default();
        let (_stop, stop) = watch::channel(false);
        assert!(tracks.pool.reserve(4096, 4096));
        let blocked = tracks.open_with_limits("index", Some(4), (4096, 4096, 1000), stop);
        assert_eq!(blocked.deadline(), None, "an idle producer has no deadline");
        let start = Instant::now();
        assert!(!blocked.reserve(1024));
        let deadline = blocked
            .deadline()
            .expect("first admission wait is unbounded");
        assert!(deadline >= start + Duration::from_secs(1));
        assert!(deadline <= Instant::now() + Duration::from_secs(1));
        tracks.pool.release(512);
        assert!(!blocked.reserve(1024));
        assert_eq!(blocked.deadline(), Some(deadline));
        tracks.pool.release(512);
        assert!(blocked.reserve(1024));
        drop(blocked);
        assert_eq!(tracks.pool.available(4096), 1024);
        tracks.pool.release(3072);
    }

    #[test]
    fn overlapping_receipts_only_release_their_own_shared_window_charge() {
        use ycoding_protocol::connection::EventCapacity;
        let mut tracks = DynamicTracks::default();
        let (_stop, stop) = watch::channel(false);
        let mut first = tracks.open_with_limits("index", Some(4), (4096, 4096, 1000), stop.clone());
        let second = tracks.open_with_limits("index", Some(6), (4096, 4096, 1000), stop);
        assert!(tracks.pool.reserve(4096, 1024));
        assert!(first.reserve(2048));
        assert!(!second.reserve(1025));
        assert!(second.reserve(1024));
        assert!(!tracks.pool.reserve(4096, 1));
        for entry in tracks.pool.charges.lock().unwrap().windows.values_mut() {
            entry.last = 1;
        }
        let receipt = |id: &str, through| v5::Credit {
            ledger: v5::LedgerClass::Event as i32,
            consumed_through: through,
            track_id: Some(id.into()),
            transfer_id: None,
        };
        tracks.credit(&receipt("delivery:4", 2));
        tracks.credit(&receipt("index", 1));
        assert_eq!(tracks.pool.available(4096), 0);
        tracks.credit(&receipt("delivery:4", 1));
        first.next = 2;
        assert!(first.reserve(2048));
        tracks.credit(&receipt("delivery:4", 1));
        assert_eq!(tracks.pool.available(4096), 0);
        drop(first);
        tracks.credit(&receipt("delivery:4", 2));
        assert_eq!(tracks.pool.available(4096), 2048);
        tracks.pool.release(1024);
        tracks.credit(&receipt("delivery:6", 1));
        assert_eq!(tracks.pool.available(4096), 4096);
    }

    #[test]
    fn delayed_credit_does_not_activate_a_reused_track_name() {
        let mut tracks = DynamicTracks::default();
        let (_stop, rx) = watch::channel(false);
        let open = |tracks: &mut DynamicTracks| {
            tracks.open_with_limits("index", None, (4096, 4096, 1000), rx.clone())
        };
        let old = open(&mut tracks);
        let new = open(&mut tracks);
        assert!(new.reserve(3000));
        tracks
            .pool
            .charges
            .lock()
            .unwrap()
            .windows
            .get_mut(&new.id)
            .unwrap()
            .last = 1;
        drop(old);
        tracks.credit(&v5::Credit {
            ledger: v5::LedgerClass::Event as i32,
            consumed_through: 1,
            track_id: Some("index".into()),
            transfer_id: None,
        });
        let remaining = tracks.pool.charges.lock().unwrap().windows[&new.id].bytes;
        assert_eq!(remaining, 3000);
    }

    #[test]
    fn track_frame_bound_includes_the_envelope() {
        let mut frame = event_batch_frame(
            "connection",
            "log",
            v5::Scope {
                target: Some(v5::scope::Target::Machine(v5::Empty {})),
            },
            "source",
            v5::EventRecord {
                event_id: "event".into(),
                created_ms: 1,
                durable: None,
                event: v5::TypedPayload {
                    type_name: v5::IndexNotice::full_name(),
                    payload: vec![0; limits::EVENT_BATCH_BYTES as usize],
                },
            },
        );
        frame.delivery_ordinal = Some(128);
        let cap = limits::EVENT_BATCH_BYTES.min(limits::SERVER_FRAME_BYTES) as usize;
        let overhead = frame.encoded_len() - cap;
        let server = limits::SERVER_FRAME_BYTES as usize;
        for size in [cap - 1, cap, cap + 1, server - 1, server, server + 1] {
            let Some(v5::frame::Body::EventBatch(batch)) = &mut frame.body else {
                unreachable!()
            };
            batch.events[0].event.payload.resize(size - overhead, 0);
            assert_eq!(frame.encoded_len(), size);
            assert_eq!(
                bounded_frame(&frame).as_ref().map(Vec::len),
                (size <= cap).then_some(size)
            );
        }
    }

    struct NoLocations;

    impl execution::Locations for NoLocations {
        fn get(
            &self,
            _: &session::Info,
        ) -> Result<Arc<dyn execution::Runner>, run_coordinator::Error> {
            Err(run_coordinator::Error::Closed)
        }
    }

    fn test_core() -> (Core, Store) {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([11; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let execution = execution::Execution::global().unwrap_or_else(|| {
            execution::Execution::install(
                SessionStore::new(client.clone()),
                Arc::new(NoLocations),
                ycoding_core::job::Jobs::new(),
                None,
            )
            .unwrap_or_else(|_| execution::Execution::global().unwrap())
        });
        let configuration = Configuration {
            agents: Arc::new(agent::Service::new(vec![])),
            publisher: Arc::new(|_| Ok(())),
            helpers: None,
            guardrails: Settings {
                workdir: "/synthetic".into(),
                custom: Arc::new(Vec::new),
                enabled: true,
                limits: Limits::default(),
            },
            snapshots: SnapshotSettings {
                git: Arc::new(ycoding_core::platform::git::Service::new(1024)),
                data: PathBuf::from("/synthetic"),
                enabled: false,
            },
        };
        let core = Core::new(
            client,
            execution,
            configuration,
            ycoding_core::generation_activity::Service::new(0, 0),
            PathBuf::from("/synthetic"),
        );
        (core, store)
    }

    #[compio::test]
    async fn dashboard_settlement_queues_a_cold_location_once_without_provider_refresh() {
        use ycoding_core::ycoding_schema::{
            location, schema::AbsolutePath, usage_dashboard::Quota,
        };

        let (mut core, _store) = test_core();
        let directory = crate::filesystem_fixture::Fixture::new();
        let locations = core.locations.clone();
        core.platform_default_location = Some(location::Ref {
            directory: AbsolutePath::new(directory.0.to_str().unwrap()).unwrap(),
            workspace_id: None,
        });
        let invocation = crate::Invocation {
            environment: Arc::new(crate::Environment {
                services: crate::Services {
                    identity: crate::Identity {
                        version: "test".into(),
                        pid: 1,
                        source_epoch: "test".into(),
                    },
                    auth: crate::LocalAuth::disabled(),
                    cors: vec![],
                    budgets: Default::default(),
                    core: Some(core),
                },
                urls: vec![],
                subscriptions: Default::default(),
                uploads: Default::default(),
            }),
            scope: v5::Scope {
                target: Some(v5::scope::Target::Machine(v5::Empty {})),
            },
            connection_id: "cold".into(),
            request_id: "settle".into(),
            remote: true,
            older_peer: false,
            mcp: None,
            external: None,
            cancelled: Default::default(),
        };
        for _ in 0..2 {
            let (quota, publication) =
                crate::provider_usage::dashboard(&invocation, false, true).await;
            assert!(matches!(quota, Quota::Preparing));
            assert!(publication.is_none());
            assert_eq!(locations.memory_counts().0, 0);
        }
        let acquired =
            ycoding_core::exec::spawn_blocking(move || locations.prepare_usage_locations())
                .await
                .unwrap();
        assert_eq!(acquired.len(), 1);
        assert!(!acquired[0].1);
        assert_eq!(
            acquired[0].0.info.directory.as_lossless().as_str(),
            directory.0.to_str()
        );
    }

    fn durable_item(type_: &str, data: JsonValue) -> Item {
        Item {
            position: 1,
            payload: Payload::Durable(Event {
                id: "evt_1".into(),
                aggregate_id: "ses_1".into(),
                seq: 7,
                created: 1234,
                type_: type_.into(),
                data,
            }),
        }
    }

    fn ephemeral_item(data: Data) -> Item {
        Item {
            position: 2,
            payload: Payload::Ephemeral(Ephemeral {
                id: "evt_e1".into(),
                created: 1235,
                session: data.session().unwrap_or(None),
                location: None,
                metadata: None,
                data,
            }),
        }
    }

    #[test]
    fn track_name_parser_handles_all_valid_and_invalid_patterns() {
        assert_eq!(TrackName::parse("index"), Some(TrackName::Index));
        assert_eq!(
            TrackName::parse("session/ses_1/live"),
            Some(TrackName::SessionLive("ses_1".into()))
        );
        assert_eq!(
            TrackName::parse("session/ses_1/log/sub_42"),
            Some(TrackName::SessionLog {
                session: "ses_1".into(),
                sub_id: "sub_42".into(),
            })
        );
        assert_eq!(
            TrackName::parse("bulk/t1"),
            Some(TrackName::Bulk("t1".into()))
        );
        assert_eq!(
            TrackName::parse("session/ses_1/interaction/gen-1"),
            Some(TrackName::SessionInteraction {
                session: "ses_1".into(),
                generation: "gen-1".into(),
            })
        );
        for invalid in [
            "session/ses_1/interaction/",
            "session/ses_1/interaction/a/b",
            "",
            "control",
            "session//live",
            "session/ses_1/live/extra",
            "session/ses_1/log/",
            "session/ses_1/log/a/b",
            "bulk/",
            "bulk/a/b",
            "unknown/track",
        ] {
            assert_eq!(TrackName::parse(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn live_lane_classifier_and_subgroup_closures_follow_durable_boundaries() {
        let ses = session::Id::new("ses_1").unwrap();
        let msg = session_message::Id::new("msg_1").unwrap();
        let text_delta = ephemeral_item(Data::SessionTextDelta(Box::new(Fragment {
            session_id: ses.clone(),
            assistant_message_id: msg.clone(),
            ordinal: NonNegativeInt::new(2).unwrap(),
            delta: "hello".into(),
        })));
        assert_eq!(
            classify_live(&text_delta),
            Some(LiveLane::TextDelta {
                message_id: "msg_1".into(),
                ordinal: 2,
            })
        );
        let reasoning_delta = ephemeral_item(Data::SessionReasoningDelta(Box::new(Fragment {
            session_id: ses.clone(),
            assistant_message_id: msg.clone(),
            ordinal: NonNegativeInt::new(0).unwrap(),
            delta: "thinking".into(),
        })));
        assert_eq!(
            classify_live(&reasoning_delta),
            Some(LiveLane::ReasoningDelta {
                message_id: "msg_1".into(),
                ordinal: 0,
            })
        );
        let tool_input = ephemeral_item(Data::SessionToolInputDelta(Box::new(ToolFragment {
            session_id: ses.clone(),
            assistant_message_id: msg.clone(),
            call_id: "call_9".into(),
            delta: "{}".into(),
        })));
        let tool_progress = ephemeral_item(Data::SessionToolProgress(Box::new(ToolProgress {
            session_id: ses.clone(),
            assistant_message_id: msg.clone(),
            call_id: "call_9".into(),
            structured: Default::default(),
            content: vec![],
        })));
        assert_eq!(
            classify_live(&tool_input),
            Some(LiveLane::ToolDelta {
                call_id: "call_9".into()
            })
        );
        assert_eq!(
            classify_live(&tool_progress),
            Some(LiveLane::ToolDelta {
                call_id: "call_9".into()
            })
        );
        let compaction =
            ephemeral_item(Data::SessionCompactionDelta(Box::new(CompactionFragment {
                session_id: ses.clone(),
                text: "summary".into(),
            })));
        assert_eq!(classify_live(&compaction), Some(LiveLane::CompactionDelta));

        let tool_input_ended = durable_item(
            "session.tool.input.ended.1",
            ObjectEncoder::new()
                .field("callID", &LosslessString::from("call_9"))
                .finish(),
        );
        assert!(
            closed_subgroups(&tool_input_ended).is_empty(),
            "tool.input.ended must not close ToolDelta because tool.progress follows"
        );
        let tool_success = durable_item(
            "session.tool.success.1",
            ObjectEncoder::new()
                .field("callID", &LosslessString::from("call_9"))
                .finish(),
        );
        assert_eq!(
            closed_subgroups(&tool_success),
            vec![SubgroupClosure::Exact(LiveLane::ToolDelta {
                call_id: "call_9".into()
            })]
        );
        let text_ended = durable_item(
            "session.text.ended.1",
            ObjectEncoder::new()
                .field("assistantMessageID", &msg)
                .field("ordinal", &2.0)
                .finish(),
        );
        assert_eq!(
            closed_subgroups(&text_ended),
            vec![SubgroupClosure::Exact(LiveLane::TextDelta {
                message_id: "msg_1".into(),
                ordinal: 2,
            })]
        );
        assert_eq!(
            terminal_lifecycle(&durable_item("session.deleted.2", JsonValue::Null)),
            Some("session deleted")
        );
        assert_eq!(
            terminal_lifecycle(&durable_item("session.archived.2", JsonValue::Null)),
            Some("session archived")
        );
        assert_eq!(
            terminal_lifecycle(&durable_item("session.renamed.1", JsonValue::Null)),
            None
        );
    }

    #[test]
    fn index_notice_excludes_deltas_and_produces_valid_wire_notices() {
        let (core, _store) = test_core();
        let ses = session::Id::new("ses_1").unwrap();
        let msg = session_message::Id::new("msg_1").unwrap();

        let delta = ephemeral_item(Data::SessionTextDelta(Box::new(Fragment {
            session_id: ses.clone(),
            assistant_message_id: msg,
            ordinal: NonNegativeInt::new(0).unwrap(),
            delta: "secret transcript text".into(),
        })));
        assert!(index_notice(&delta, &core, false).is_none());

        let renamed = durable_item(
            "session.renamed.1",
            ObjectEncoder::new()
                .field("title", &LosslessString::from("\u{202e}  Hello\nWorld  "))
                .finish(),
        );
        let record = index_notice(&renamed, &core, false).unwrap();
        assert_eq!(record.event.type_name, v5::IndexNotice::full_name());
        assert!(validate_binary("ycoding.v5.IndexNotice", &record.event.payload).is_ok());
        let decoded = v5::IndexNotice::decode(record.event.payload.as_slice()).unwrap();
        assert_eq!(
            decoded.kind,
            v5::IndexNoticeKind::IndexNoticeSessionLifecycle as i32
        );
        assert_eq!(decoded.title, Some(convert::text("Hello World")));
        assert_eq!(decoded.durable_seq, Some(7));

        let completed = durable_item("session.work.completed.1", JsonValue::Null);
        let record = index_notice(&completed, &core, true).unwrap();
        assert!(validate_binary("ycoding.v5.IndexNotice", &record.event.payload).is_ok());
        let decoded = v5::IndexNotice::decode(record.event.payload.as_slice()).unwrap();
        assert_eq!(
            decoded.kind,
            v5::IndexNoticeKind::IndexNoticeSessionState as i32
        );
        assert_eq!(decoded.state, Some(v5::IndexSessionState::Completed as i32));
        assert_eq!(decoded.unread, Some(true));
    }

    #[test]
    fn global_form_index_notice_keeps_location_only_for_local_clients() {
        use ycoding_core::ycoding_schema::{DomainDecode, form, parse_json};

        let (core, _store) = test_core();
        let mut item = ephemeral_item(Data::FormCreated(Box::new(
            form::CreatedData::decode(
                &parse_json(r#"{"form":{"id":"frm_local","sessionID":"global","title":"Confirm location","fields":[{"key":"name","type":"string","required":true}]}}"#)
                    .unwrap(),
            )
            .unwrap(),
        )));
        let Payload::Ephemeral(event) = &mut item.payload else {
            unreachable!();
        };
        event.location = Some(
            ycoding_core::ycoding_schema::location::Ref::decode(
                &parse_json(r#"{"directory":"/sample","workspaceID":"wrk_current"}"#).unwrap(),
            )
            .unwrap(),
        );
        for remote in [false, true] {
            let record = index_notice(&item, &core, remote).unwrap();
            let notice = v5::IndexNotice::decode(record.event.payload.as_slice()).unwrap();
            assert_eq!(
                notice.kind,
                v5::IndexNoticeKind::IndexNoticeGlobalForm as i32
            );
            assert_eq!(
                notice.directory,
                (!remote).then(|| convert::text("/sample"))
            );
            assert_eq!(
                notice.workspace_id.as_deref(),
                (!remote).then_some("wrk_current")
            );
        }
    }

    #[test]
    fn task_index_uses_the_encoded_change_without_forwarding_content() {
        use ycoding_core::ycoding_schema::session_orchestration::{Change, Progress};

        let (core, _store) = test_core();
        let progress = Change::Progressed {
            progress: Progress {
                text: "private progress".into(),
                time: NonNegativeInt::new(1).unwrap(),
            },
        };
        let lost = Change::Lost {
            excerpt: Some("private excerpt".into()),
        };
        for (change, detail, terminal) in [
            (progress, "progressed", false),
            (Change::CancelRequested, "cancel_requested", false),
            (Change::Cancelled, "cancelled", true),
            (Change::Completed { excerpt: None }, "completed", true),
            (lost, "lost", true),
            (Change::Paused, "paused", false),
            (Change::Unpaused, "unpaused", false),
        ] {
            let task = durable_item(
                if matches!(change, Change::Paused | Change::Unpaused) {
                    "session.task.updated.2"
                } else {
                    "session.task.updated.1"
                },
                ObjectEncoder::new()
                    .field("sessionID", &LosslessString::from("ses_1"))
                    .field("change", &change)
                    .finish(),
            );
            for remote in [false, true] {
                let record = index_notice(&task, &core, remote).unwrap();
                assert!(validate_binary("ycoding.v5.IndexNotice", &record.event.payload).is_ok());
                let notice = v5::IndexNotice::decode(record.event.payload.as_slice()).unwrap();
                assert_eq!(notice.session_id.as_deref(), Some("ses_1"));
                assert_eq!(notice.durable_seq, Some(7));
                assert_eq!(notice.detail.as_deref(), Some(detail));
                assert_eq!(notice.task_completed, Some(terminal));
                assert!(notice.secondary_detail.is_none());
                assert!(notice.title.is_none());
                assert!(notice.directory.is_none());
            }
        }
    }

    #[test]
    fn index_notice_treats_lost_task_status_as_terminal() {
        let (core, _store) = test_core();
        for (status, expected_completed) in [
            ("completed", true),
            ("failed", true),
            ("cancelled", true),
            ("interrupted", true),
            ("lost", true),
            ("running", false),
            ("launched", false),
        ] {
            let task = durable_item(
                "session.task.updated.1",
                ObjectEncoder::new()
                    .field("status", &LosslessString::from(status))
                    .field("childSessionID", &LosslessString::from("ses_child_1"))
                    .finish(),
            );
            let record = index_notice(&task, &core, false).unwrap();
            assert!(validate_binary("ycoding.v5.IndexNotice", &record.event.payload).is_ok());
            let decoded = v5::IndexNotice::decode(record.event.payload.as_slice()).unwrap();
            assert_eq!(
                decoded.kind,
                v5::IndexNoticeKind::IndexNoticeTask as i32,
                "status={status}"
            );
            assert_eq!(
                decoded.task_completed,
                Some(expected_completed),
                "status={status}"
            );
        }
    }

    #[compio::test]
    async fn index_notice_enriches_root_and_child_from_session_index_snapshot() {
        use ycoding_core::{
            ycoding_schema::{
                DomainDecode, location, parse_json, project, schema::AbsolutePath, shell,
            },
            ycoding_store::{project as store_project, session::NewEvent},
        };

        let (core, store) = test_core();
        store
            .submit(|tx| {
                for id in ["prj_test", "prj_other"] {
                    store_project::ProjectTable::insert(
                        tx,
                        &store_project::Project {
                            id: id.into(),
                            worktree: "/synthetic".into(),
                            vcs: None,
                            name: None,
                            icon_url: None,
                            icon_url_override: None,
                            icon_color: None,
                            time_created: 1,
                            time_updated: 1,
                            time_initialized: None,
                            sandboxes: vec![],
                            commands: None,
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let project = project::Id::new("prj_test").unwrap();
        let location = location::Ref {
            directory: AbsolutePath::new("/synthetic").unwrap(),
            workspace_id: None,
        };
        let root_id = session::Id::new("ses_root_idx").unwrap();
        let child_id = session::Id::new("ses_child_idx").unwrap();
        core.sessions
            .create(NewEvent {
                id: "evt_root_create".into(),
                aggregate_id: root_id.as_lossless().clone(),
                created: 1_000,
                type_: "session.created.2".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", &root_id)
                    .field("projectID", &project)
                    .field("scope", &session::Scope::Bound)
                    .field("location", &location)
                    .field("title", &LosslessString::from("Root Title"))
                    .field("created", &1_000.0)
                    .finish(),
            })
            .await
            .unwrap();
        core.sessions
            .create(NewEvent {
                id: "evt_child_create".into(),
                aggregate_id: child_id.as_lossless().clone(),
                created: 2_000,
                type_: "session.created.2".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", &child_id)
                    .field("projectID", &project)
                    .field("scope", &session::Scope::Bound)
                    .field("location", &location)
                    .field("parentID", &root_id)
                    .field("title", &LosslessString::from("Child Title"))
                    .field("created", &2_000.0)
                    .finish(),
            })
            .await
            .unwrap();

        let child_started = Item {
            position: 10,
            payload: Payload::Durable(Event {
                id: "evt_child_started".into(),
                aggregate_id: child_id.as_lossless().clone(),
                seq: 2,
                created: 3_000,
                type_: "session.execution.started.1".into(),
                data: JsonValue::Null,
            }),
        };
        let local_record = index_notice(&child_started, &core, false).unwrap();
        assert!(validate_binary("ycoding.v5.IndexNotice", &local_record.event.payload).is_ok());
        let local = v5::IndexNotice::decode(local_record.event.payload.as_slice()).unwrap();
        assert_eq!(local.session_id.as_deref(), Some("ses_child_idx"));
        assert_eq!(local.title, Some(convert::text("Child Title")));
        assert_eq!(local.directory, Some(convert::text("/synthetic")));
        assert_eq!(local.parent_id.as_deref(), Some("ses_root_idx"));
        assert_eq!(local.root_session_id.as_deref(), Some("ses_root_idx"));

        let remote_record = index_notice(&child_started, &core, true).unwrap();
        let remote = v5::IndexNotice::decode(remote_record.event.payload.as_slice()).unwrap();
        assert!(remote.directory.is_none());
        assert_eq!(remote.root_session_id.as_deref(), Some("ses_root_idx"));

        let root_started = Item {
            position: 11,
            payload: Payload::Durable(Event {
                id: "evt_root_started".into(),
                aggregate_id: root_id.as_lossless().clone(),
                seq: 2,
                created: 3_100,
                type_: "session.execution.started.1".into(),
                data: JsonValue::Null,
            }),
        };
        let root_record = index_notice(&root_started, &core, false).unwrap();
        let root = v5::IndexNotice::decode(root_record.event.payload.as_slice()).unwrap();
        assert!(root.parent_id.is_none());
        assert_eq!(root.root_session_id.as_deref(), Some("ses_root_idx"));

        let missing = Item {
            position: 12,
            payload: Payload::Durable(Event {
                id: "evt_missing_del".into(),
                aggregate_id: "ses_missing_idx".into(),
                seq: 9,
                created: 3_200,
                type_: "session.deleted.2".into(),
                data: JsonValue::Null,
            }),
        };
        let missing_record = index_notice(&missing, &core, false).unwrap();
        let missing_notice =
            v5::IndexNotice::decode(missing_record.event.payload.as_slice()).unwrap();
        assert_eq!(
            missing_notice.session_id.as_deref(),
            Some("ses_missing_idx")
        );
        assert!(missing_notice.title.is_none());
        assert!(missing_notice.root_session_id.is_none());

        let notice = |item: &Item| {
            let record = index_notice(item, &core, false).unwrap();
            assert!(validate_binary("ycoding.v5.IndexNotice", &record.event.payload).is_ok());
            v5::IndexNotice::decode(record.event.payload.as_slice()).unwrap()
        };
        let owned = |notice: &v5::IndexNotice| {
            (
                notice.request_id.clone(),
                notice.session_id.clone(),
                notice.root_session_id.clone(),
            )
        };
        let shell_id = |id: &str| shell::Id::decode(&JsonValue::String(id.into())).unwrap();
        let info = shell::Info::decode(
            &parse_json(
                r#"{"id":"sh_owned_notice","status":"running","command":"ls","cwd":"/synthetic","shell":"/bin/sh","file":"/synthetic/out","metadata":{"sessionID":"ses_child_idx"},"time":{"started":1}}"#,
            )
            .unwrap(),
        )
        .unwrap();
        let expected = (
            Some("sh_owned_notice".to_owned()),
            Some("ses_child_idx".to_owned()),
            Some("ses_root_idx".to_owned()),
        );
        for data in [
            Data::ShellCreated(Box::new(shell::CreatedData { info })),
            Data::ShellExited(Box::new(shell::ExitedData {
                id: shell_id("sh_owned_notice"),
                exit: None,
                status: shell::Status::Exited,
            })),
            Data::ShellDeleted(Box::new(shell::DeletedData {
                id: shell_id("sh_owned_notice"),
            })),
        ] {
            assert_eq!(owned(&notice(&ephemeral_item(data))), expected);
        }
        let worktree = location::Ref {
            directory: AbsolutePath::new("/synthetic/worktree").unwrap(),
            workspace_id: None,
        };
        let elsewhere = location::Ref {
            directory: AbsolutePath::new("/elsewhere").unwrap(),
            workspace_id: None,
        };
        let other_project = project::Id::new("prj_other").unwrap();
        for (position, id, parent, place, owner_project) in [
            (
                4_000,
                "ses_worktree_idx",
                Some(&root_id),
                &worktree,
                &project,
            ),
            (4_001, "ses_foreign_idx", None, &elsewhere, &project),
            (
                4_002,
                "ses_other_project_idx",
                Some(&root_id),
                &location,
                &other_project,
            ),
        ] {
            let id = session::Id::new(id).unwrap();
            let mut data = ObjectEncoder::new()
                .field("sessionID", &id)
                .field("projectID", owner_project)
                .field("scope", &session::Scope::Bound)
                .field("location", place)
                .field("title", &LosslessString::from("Owner"))
                .field("created", &4_000.0);
            if let Some(parent) = parent {
                data = data.field("parentID", parent);
            }
            core.sessions
                .create(NewEvent {
                    id: format!("evt_create_{position}").into(),
                    aggregate_id: id.as_lossless().clone(),
                    created: position,
                    type_: "session.created.2".into(),
                    data: data.finish(),
                })
                .await
                .unwrap();
        }
        let shown = |data: Data, place: &location::Ref, remote: bool| {
            let mut item = ephemeral_item(data);
            if let Payload::Ephemeral(event) = &mut item.payload {
                event.location = Some(place.clone());
            }
            let record = index_notice(&item, &core, remote).unwrap();
            v5::IndexNotice::decode(record.event.payload.as_slice()).unwrap()
        };
        let created = |id: &str, owner: &str| {
            let json = format!(
                r#"{{"id":"{id}","status":"running","command":"ls","cwd":"/synthetic","shell":"/bin/sh","file":"/synthetic/out","metadata":{{"sessionID":"{owner}"}},"time":{{"started":1}}}}"#
            );
            Data::ShellCreated(Box::new(shell::CreatedData {
                info: shell::Info::decode(&parse_json(&json).unwrap()).unwrap(),
            }))
        };
        for (id, owner, place, command) in [
            ("sh_child_folder", "ses_worktree_idx", &worktree, Some("ls")),
            ("sh_claimed_folder", "ses_worktree_idx", &location, None),
            ("sh_other_location", "ses_foreign_idx", &location, None),
            ("sh_no_owner", "ses_missing_idx", &location, None),
            ("sh_wrong_project", "ses_other_project_idx", &location, None),
        ] {
            let local = shown(created(id, owner), place, false);
            assert_eq!(local.detail.as_deref(), command, "{id}");
            assert_eq!(
                local.secondary_detail.as_deref(),
                command.map(|_| "/synthetic"),
                "{id}"
            );
            let remote = shown(created(id, owner), place, true);
            assert!(
                remote.detail.is_none() && remote.secondary_detail.is_none(),
                "{id}"
            );
        }
        let exited = |id: &str| {
            Data::ShellExited(Box::new(shell::ExitedData {
                id: shell_id(id),
                exit: None,
                status: shell::Status::Killed,
            }))
        };
        assert_eq!(
            shown(exited("sh_child_folder"), &worktree, false)
                .detail
                .as_deref(),
            Some("killed")
        );
        assert!(
            shown(exited("sh_child_folder"), &location, false)
                .detail
                .is_none()
        );
        let unknown = notice(&ephemeral_item(Data::ShellDeleted(Box::new(
            shell::DeletedData {
                id: shell_id("sh_never_recorded"),
            },
        ))));
        assert_eq!(
            owned(&unknown),
            (Some("sh_never_recorded".to_owned()), None, None)
        );
        let stored = Item {
            position: 13,
            payload: Payload::Durable(Event {
                id: "evt_child_shell".into(),
                aggregate_id: child_id.as_lossless().clone(),
                seq: 3,
                created: 3_300,
                type_: "session.shell.started.1".into(),
                data: parse_json(r#"{"shell":{"id":"sh_owned_notice"}}"#).unwrap(),
            }),
        };
        assert_eq!(owned(&notice(&stored)), expected);

        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn dashboard_publication_reaches_an_idle_local_index_without_a_session_event() {
        use axum::{Router, routing::get};
        use compio::net::TcpListener;
        use cyper_axum::ws::WebSocketUpgrade;
        use std::time::Duration;
        use ycoding_moq::TrackEvent;
        use ycoding_moq::tungstenite::client::IntoClientRequest;

        let (server_tx, server_rx) = async_channel::bounded(1);
        let app = Router::new().route(
            "/moq",
            get(move |upgrade: WebSocketUpgrade| {
                let tx = server_tx.clone();
                async move {
                    upgrade.protocols([ycoding_moq::SUBPROTOCOL]).on_upgrade(
                        move |socket| async move {
                            if let Ok(carrier) =
                                ycoding_moq::accept_websocket(socket, limits::CLIENT_FRAME_BYTES)
                                    .await
                            {
                                let _ = tx.send(carrier).await;
                            }
                        },
                    )
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut server_task = ycoding_core::exec::spawn_local(async move {
            let _ = cyper_axum::serve(listener, app).await;
        });

        let request = format!("ws://{addr}/moq").into_client_request().unwrap();
        let client_carrier = ycoding_moq::dial_websocket(request, limits::SERVER_FRAME_BYTES)
            .await
            .unwrap();
        let mut server_carrier =
            ycoding_core::exec::timeout(Duration::from_secs(5), server_rx.recv())
                .await
                .unwrap()
                .unwrap();
        let track_requests = server_carrier.take_track_requests().unwrap();

        let mut receiver = client_carrier.subscribe_track("index").unwrap();
        let publisher = ycoding_core::exec::timeout(Duration::from_secs(5), track_requests.recv())
            .await
            .unwrap()
            .unwrap()
            .accept(1);
        let (mut core, _store) = test_core();
        let events = core.events.clone();
        let previous = events.subscribers();
        let publications = watch::Sender::new(());
        core.usage_published = Some(publications.clone());
        let (stop, stopped) = watch::channel(false);
        let runner = ycoding_core::exec::spawn(run_index_track(
            publisher,
            core,
            "conn-test".into(),
            "source-test".into(),
            false,
            DynamicTracks::default().open_with_limits(
                "index",
                None,
                (
                    limits::EVENT_WINDOW_BYTES,
                    limits::EVENT_WINDOW_BYTES,
                    limits::DELIVERY_TIMEOUT_MS,
                ),
                stopped,
            ),
        ));
        ycoding_core::exec::timeout(Duration::from_secs(2), async {
            while events.subscribers() <= previous {
                ycoding_core::exec::yield_now().await;
            }
        })
        .await
        .unwrap();
        for _ in 0..2 {
            publications.send_modify(|_| {});
            let frame = ycoding_core::exec::timeout(Duration::from_secs(2), receiver.recv())
                .await
                .expect("dashboard publication did not reach the local index")
                .unwrap();
            let TrackEvent::Frame { payload, .. } = frame else {
                panic!("expected usage frame")
            };
            let Some(v5::frame::Body::EventBatch(batch)) =
                v5::Frame::decode(&payload[..]).unwrap().body
            else {
                panic!("expected index batch")
            };
            let event = &batch.events[0];
            let notice = v5::IndexNotice::decode(event.event.payload.as_slice()).unwrap();
            assert_eq!(
                notice.kind,
                v5::IndexNoticeKind::IndexNoticeUsageUpdated as i32
            );
            assert!(notice.session_id.is_none() && event.durable.is_none());
        }
        stop.send_modify(|stopped| *stopped = true);
        runner.await.unwrap();
        drop((receiver, client_carrier, server_carrier));
        server_task.abort();
    }

    #[compio::test]
    async fn session_log_track_follow_ends_with_internal_error_on_subscribe_failure() {
        use axum::{Router, routing::get};
        use compio::net::TcpListener;
        use cyper_axum::ws::WebSocketUpgrade;
        use std::time::Duration;
        use ycoding_moq::tungstenite::client::IntoClientRequest;
        use ycoding_moq::{PublishDoneStatus, TrackEvent};

        let (server_tx, server_rx) = async_channel::bounded(1);
        let app = Router::new().route(
            "/moq",
            get(move |upgrade: WebSocketUpgrade| {
                let tx = server_tx.clone();
                async move {
                    upgrade.protocols([ycoding_moq::SUBPROTOCOL]).on_upgrade(
                        move |socket| async move {
                            if let Ok(carrier) =
                                ycoding_moq::accept_websocket(socket, limits::CLIENT_FRAME_BYTES)
                                    .await
                            {
                                let _ = tx.send(carrier).await;
                            }
                        },
                    )
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut server_task = ycoding_core::exec::spawn_local(async move {
            let _ = cyper_axum::serve(listener, app).await;
        });

        let request = format!("ws://{addr}/moq").into_client_request().unwrap();
        let client_carrier = ycoding_moq::dial_websocket(request, limits::SERVER_FRAME_BYTES)
            .await
            .unwrap();
        let mut server_carrier =
            ycoding_core::exec::timeout(Duration::from_secs(5), server_rx.recv())
                .await
                .unwrap()
                .unwrap();
        let track_requests = server_carrier.take_track_requests().unwrap();

        let mut receiver = client_carrier
            .subscribe_track("session/ses_sub_fail/log/sub_1")
            .unwrap();
        let request = ycoding_core::exec::timeout(Duration::from_secs(5), track_requests.recv())
            .await
            .unwrap()
            .unwrap();
        let publisher = request.accept(1);

        let (core, _store) = test_core();
        let (_stop_tx, stop_rx) = watch::channel(false);
        let session_id = session::Id::new("ses_sub_fail").unwrap();
        let runner = ycoding_core::exec::spawn(run_session_log_track_with_subscribe(
            publisher,
            core,
            session_id,
            "sub_1".into(),
            None,
            true,
            "conn-test".into(),
            "source-test".into(),
            None,
            DynamicTracks::default().open_with_limits(
                "test",
                None,
                (
                    limits::EVENT_WINDOW_BYTES,
                    limits::EVENT_WINDOW_BYTES,
                    limits::DELIVERY_TIMEOUT_MS,
                ),
                stop_rx,
            ),
            |_, _, _| Err(ycoding_core::event_feed::ResumeError::Ahead { latest: 0 }),
        ));

        let done = ycoding_core::exec::timeout(Duration::from_secs(5), async {
            loop {
                let event = receiver.recv().await.expect("receiver closed unexpectedly");
                if matches!(event, TrackEvent::Done { .. }) {
                    break event;
                }
            }
        })
        .await
        .expect("log track hung instead of ending with INTERNAL_ERROR");
        assert!(
            matches!(
                done,
                TrackEvent::Done {
                    code: PublishDoneStatus::Known(PublishDoneCode::InternalError),
                    ..
                }
            ),
            "expected INTERNAL_ERROR, got {done:?}"
        );
        runner.await.unwrap();
        drop((receiver, client_carrier, server_carrier));
        server_task.abort();
    }
}
