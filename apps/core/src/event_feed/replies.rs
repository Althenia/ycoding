use super::{Data, Payload};
use std::{
    collections::BTreeMap,
    sync::{Mutex, PoisonError},
};
use ycoding_schema::{DomainEncode, JsonObject, JsonValue, LosslessString, session};
use ycoding_store::session::Event;

const OFFSET: &str = "ycoding.offset";

/// What the replies now being written have produced so far. Their stored parts stay empty until
/// they end, so a client that connects in the middle reads it from here.
#[derive(Default)]
pub(super) struct Replies(Mutex<BTreeMap<LosslessString, BTreeMap<LosslessString, Reply>>>);

#[derive(Default)]
struct Reply {
    text: BTreeMap<i64, Vec<u16>>,
    reasoning: BTreeMap<i64, Vec<u16>>,
    tools: BTreeMap<LosslessString, Tool>,
}

#[derive(Default)]
struct Tool {
    input: Vec<u16>,
    output: Option<(JsonValue, JsonValue)>,
}

impl Replies {
    pub(super) fn observe(&self, payload: &mut Payload) {
        match payload {
            Payload::Durable(event) => self.settle(event),
            Payload::Ephemeral(event) => {
                if let Some(offset) = self.add(&event.data) {
                    event
                        .metadata
                        .get_or_insert_with(Default::default)
                        .insert(OFFSET.into(), JsonValue::Number(offset as f64));
                }
            }
        }
    }

    /// Keeps one fragment and returns how many UTF-16 units of its part came before it.
    fn add(&self, data: &Data) -> Option<usize> {
        let (session, message) = match data {
            Data::SessionTextDelta(data) | Data::SessionReasoningDelta(data) => {
                (&data.session_id, &data.assistant_message_id)
            }
            Data::SessionToolInputDelta(data) => (&data.session_id, &data.assistant_message_id),
            Data::SessionToolProgress(data) => (&data.session_id, &data.assistant_message_id),
            _ => return None,
        };
        let mut sessions = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let reply = sessions
            .entry(session.as_lossless().clone())
            .or_default()
            .entry(message.as_lossless().clone())
            .or_default();
        let (units, added) = match data {
            Data::SessionTextDelta(data) => (
                reply.text.entry(data.ordinal.get()).or_default(),
                &data.delta,
            ),
            Data::SessionReasoningDelta(data) => (
                reply.reasoning.entry(data.ordinal.get()).or_default(),
                &data.delta,
            ),
            Data::SessionToolInputDelta(data) => (
                &mut reply.tools.entry(data.call_id.clone()).or_default().input,
                &data.delta,
            ),
            Data::SessionToolProgress(data) => {
                reply.tools.entry(data.call_id.clone()).or_default().output =
                    Some((data.content.encode(), data.structured.encode()));
                return None;
            }
            _ => return None,
        };
        let offset = units.len();
        units.extend(added.code_units());
        Some(offset)
    }

    /// Drops what the stored message holds from now on. A part's start is not such a point: it is
    /// observed after commit and may arrive behind that part's first fragments.
    fn settle(&self, event: &Event) {
        let Some(kind) = event.type_.as_str().and_then(|kind| kind.rsplit_once('.')) else {
            return;
        };
        let mut sessions = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(
            kind.0,
            "session.deleted"
                | "session.execution.succeeded"
                | "session.execution.failed"
                | "session.execution.interrupted"
        ) {
            sessions.remove(&event.aggregate_id);
            return;
        }
        let Some(replies) = sessions.get_mut(&event.aggregate_id) else {
            return;
        };
        let JsonValue::Object(data) = &event.data else {
            return;
        };
        let Some(JsonValue::String(message)) = data.get(&"assistantMessageID".into()) else {
            return;
        };
        if matches!(
            kind.0,
            "session.step.ended" | "session.step.failed" | "session.retry.scheduled"
        ) {
            replies.remove(message);
        } else if let Some(reply) = replies.get_mut(message) {
            let ordinal = match data.get(&"ordinal".into()) {
                Some(JsonValue::Number(ordinal)) => Some(*ordinal as i64),
                _ => None,
            };
            let call = match data.get(&"callID".into()) {
                Some(JsonValue::String(call)) => Some(call),
                _ => None,
            };
            match (kind.0, ordinal, call) {
                ("session.text.ended", Some(ordinal), _) => {
                    reply.text.remove(&ordinal);
                }
                ("session.reasoning.ended", Some(ordinal), _) => {
                    reply.reasoning.remove(&ordinal);
                }
                ("session.tool.input.ended", _, Some(call)) => {
                    if let Some(tool) = reply.tools.get_mut(call) {
                        tool.input.clear();
                    }
                }
                ("session.tool.success" | "session.tool.failed", _, Some(call)) => {
                    reply.tools.remove(call);
                }
                _ => {}
            }
        }
        if replies.is_empty() {
            sessions.remove(&event.aggregate_id);
        }
    }

    /// The `ycoding.live` value of each message of one Session that is being written.
    pub(super) fn of(&self, session: &session::Id) -> BTreeMap<LosslessString, JsonObject> {
        let sessions = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        sessions
            .get(session.as_lossless())
            .into_iter()
            .flatten()
            .filter_map(|(message, reply)| Some((message.clone(), reply.live()?)))
            .collect()
    }
}

impl Reply {
    fn live(&self) -> Option<JsonObject> {
        let text = |units: &[u16]| JsonValue::String(LosslessString::from_utf16(units.to_vec()));
        let mut live = JsonObject::default();
        for (key, parts) in [("text", &self.text), ("reasoning", &self.reasoning)] {
            let mut written = JsonObject::default();
            for (ordinal, units) in parts.iter().filter(|(_, units)| !units.is_empty()) {
                written.insert(ordinal.to_string().as_str().into(), text(units));
            }
            if written.iter().next().is_some() {
                live.insert(key.into(), JsonValue::Object(written));
            }
        }
        let mut tools = JsonObject::default();
        for (call, tool) in &self.tools {
            let mut written = JsonObject::default();
            if !tool.input.is_empty() {
                written.insert("input".into(), text(&tool.input));
            }
            if let Some((content, structured)) = &tool.output {
                written.insert("content".into(), content.clone());
                written.insert("structured".into(), structured.clone());
            }
            if written.iter().next().is_some() {
                tools.insert(call.clone(), JsonValue::Object(written));
            }
        }
        if tools.iter().next().is_some() {
            live.insert("tool".into(), JsonValue::Object(tools));
        }
        live.iter().next().is_some().then_some(live)
    }
}
