use crate::session::{execution::interrupted, key, projector};
use std::{
    collections::BTreeMap,
    ops::Bound,
    sync::{Arc, Mutex},
};
use ycoding_schema::{
    JsonObject, JsonValue, LosslessString, ObjectEncoder, domain, session_message,
};
use ycoding_store::{
    Error, IndexOrder, IndexQuery, KeyPart, Write,
    resources::{KvTable, remove_kv_prefix, set_kv},
    session::{Document, Event, EventTable, MessageTable, NewEvent, SessionTable},
    tuple_key,
};

pub(crate) const CHECKPOINT_MAX_BYTES: usize = 32 * 1024;
pub(crate) const CHECKPOINT_INTERVAL_MS: i64 = 1_000;
const DRAFT_VERSION: u64 = 1;
const PREFIX: &str = "session-draft:";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppendOutcome {
    Written,
    Skipped,
}

#[derive(Clone, Debug)]
pub(crate) struct ActiveText {
    pub ordinal: usize,
    pub chunks: Vec<LosslessString>,
    pub pending_deltas: Vec<LosslessString>,
    pub phase: Option<LosslessString>,
}

impl ActiveText {
    pub(crate) fn full_text(&self) -> LosslessString {
        join_lossless(&self.chunks)
    }

    pub(crate) fn pending_text(&self) -> Option<LosslessString> {
        (!self.pending_deltas.is_empty()).then(|| join_lossless(&self.pending_deltas))
    }
}

fn join_lossless(chunks: &[LosslessString]) -> LosslessString {
    if chunks.is_empty() {
        return LosslessString::from("");
    }
    if chunks.len() == 1 {
        return chunks[0].clone();
    }
    crate::instructions::join(chunks, "")
}

#[derive(Clone, Default)]
pub(crate) struct LiveDraft(Arc<Mutex<Option<ActiveText>>>);

impl LiveDraft {
    pub(crate) fn start(&self, ordinal: usize, phase: Option<LosslessString>) {
        *self.0.lock().unwrap_or_else(|error| error.into_inner()) = Some(ActiveText {
            ordinal,
            chunks: Vec::new(),
            pending_deltas: Vec::new(),
            phase,
        });
    }

    pub(crate) fn push_delta(
        &self,
        delta: &LosslessString,
        buffered: bool,
        phase: Option<LosslessString>,
    ) {
        if let Some(active) = self
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_mut()
        {
            if !delta.is_empty() {
                active.chunks.push(delta.clone());
                if buffered {
                    active.pending_deltas.push(delta.clone());
                }
            }
            if phase.is_some() {
                active.phase = phase;
            }
        }
    }

    pub(crate) fn clear_pending_delta(&self) {
        if let Some(active) = self
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_mut()
        {
            active.pending_deltas.clear();
        }
    }

    pub(crate) fn show_unsaved(&self, note: LosslessString) {
        if let Some(active) = self
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_mut()
        {
            active.pending_deltas.push(note);
        }
    }

    pub(crate) fn clear(&self) {
        *self.0.lock().unwrap_or_else(|error| error.into_inner()) = None;
    }

    pub(crate) fn take(&self) -> Option<ActiveText> {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
    }
}

pub(crate) fn session_prefix(session: &LosslessString) -> LosslessString {
    format!("{PREFIX}{}:", quoted(session)).into()
}

pub(crate) fn message_prefix(
    session: &LosslessString,
    assistant: &LosslessString,
) -> LosslessString {
    format!("{PREFIX}{}:{}:", quoted(session), quoted(assistant)).into()
}

pub(crate) fn ordinal_prefix(
    session: &LosslessString,
    assistant: &LosslessString,
    ordinal: usize,
) -> LosslessString {
    format!(
        "{PREFIX}{}:{}:{ordinal:08}:",
        quoted(session),
        quoted(assistant)
    )
    .into()
}

fn head_key(
    session: &LosslessString,
    assistant: &LosslessString,
    ordinal: usize,
) -> LosslessString {
    format!(
        "{PREFIX}{}:{}:{ordinal:08}:head",
        quoted(session),
        quoted(assistant)
    )
    .into()
}

fn chunk_key(
    session: &LosslessString,
    assistant: &LosslessString,
    ordinal: usize,
    seq: u64,
) -> LosslessString {
    format!(
        "{PREFIX}{}:{}:{ordinal:08}:chunk:{seq:012}",
        quoted(session),
        quoted(assistant)
    )
    .into()
}

fn quoted(value: &LosslessString) -> String {
    ycoding_schema::stringify_json(&JsonValue::String(value.clone()))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    let mut out = String::with_capacity(digest.as_ref().len() * 2);
    for byte in digest.as_ref() {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[derive(Clone, Debug)]
struct Head {
    session_id: LosslessString,
    assistant_message_id: LosslessString,
    ordinal: usize,
    phase: Option<LosslessString>,
    step_seq: i64,
    next_chunk: u64,
    byte_len: usize,
}

impl Head {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("version", &(DRAFT_VERSION as f64))
            .field("sessionID", &self.session_id)
            .field("assistantMessageID", &self.assistant_message_id)
            .field("ordinal", &(self.ordinal as f64))
            .optional("phase", &self.phase)
            .field("stepSeq", &(self.step_seq as f64))
            .field("nextChunk", &(self.next_chunk as f64))
            .field("byteLen", &(self.byte_len as f64))
            .finish()
    }

    fn decode(value: &JsonValue) -> Option<Self> {
        let JsonValue::Object(object) = value else {
            return None;
        };
        if u64_field(object, "version")? != DRAFT_VERSION {
            return None;
        }
        let session_id = string_field(object, "sessionID")?;
        let assistant_message_id = string_field(object, "assistantMessageID")?;
        let ordinal = usize::try_from(u64_field(object, "ordinal")?).ok()?;
        let phase = match object.get(&"phase".into()) {
            None | Some(JsonValue::Null) => None,
            Some(JsonValue::String(phase))
                if matches!(phase.as_str(), Some("commentary" | "final_answer")) =>
            {
                Some(phase.clone())
            }
            Some(_) => return None,
        };
        let step_seq = i64_field(object, "stepSeq")?;
        let next_chunk = u64_field(object, "nextChunk")?;
        let byte_len = usize::try_from(u64_field(object, "byteLen")?).ok()?;
        Some(Self {
            session_id,
            assistant_message_id,
            ordinal,
            phase,
            step_seq,
            next_chunk,
            byte_len,
        })
    }
}

#[derive(Clone, Debug)]
struct Chunk {
    seq: u64,
    offset: usize,
    len: usize,
    sha256: String,
    text: String,
}

impl Chunk {
    fn new(seq: u64, offset: usize, text: String) -> Self {
        let len = text.len();
        let sha256 = sha256_hex(text.as_bytes());
        Self {
            seq,
            offset,
            len,
            sha256,
            text,
        }
    }

    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("version", &(DRAFT_VERSION as f64))
            .field("seq", &(self.seq as f64))
            .field("offset", &(self.offset as f64))
            .field("len", &(self.len as f64))
            .field("sha256", self.sha256.as_str())
            .field("text", self.text.as_str())
            .finish()
    }

    fn decode(value: &JsonValue) -> Option<Self> {
        let JsonValue::Object(object) = value else {
            return None;
        };
        if u64_field(object, "version")? != DRAFT_VERSION {
            return None;
        }
        let seq = u64_field(object, "seq")?;
        let offset = usize::try_from(u64_field(object, "offset")?).ok()?;
        let len = usize::try_from(u64_field(object, "len")?).ok()?;
        let sha256 = string_field(object, "sha256")?.as_str()?.to_owned();
        let text = string_field(object, "text")?.as_str()?.to_owned();
        Some(Self {
            seq,
            offset,
            len,
            sha256,
            text,
        })
    }

    fn verify(&self, expected_seq: u64, expected_offset: usize) -> bool {
        self.seq == expected_seq
            && self.offset == expected_offset
            && self.text.len() == self.len
            && sha256_hex(self.text.as_bytes()) == self.sha256
    }
}

fn string_field(object: &JsonObject, name: &str) -> Option<LosslessString> {
    match object.get(&name.into())? {
        JsonValue::String(value) => Some(value.clone()),
        _ => None,
    }
}

fn u64_field(object: &JsonObject, name: &str) -> Option<u64> {
    match object.get(&name.into())? {
        JsonValue::Number(value) if value.is_finite() && *value >= 0.0 && value.fract() == 0.0 => {
            Some(*value as u64)
        }
        _ => None,
    }
}

fn i64_field(object: &JsonObject, name: &str) -> Option<i64> {
    match object.get(&name.into())? {
        JsonValue::Number(value) if value.is_finite() && value.fract() == 0.0 => {
            Some(*value as i64)
        }
        _ => None,
    }
}

pub(crate) struct AppendRequest {
    pub session: LosslessString,
    pub assistant: LosslessString,
    pub ordinal: usize,
    pub phase: Option<LosslessString>,
    pub chunk_seq: u64,
    pub offset: usize,
    pub text: String,
    pub now: i64,
}

pub(crate) fn append_chunk(
    tx: &mut Write<'_>,
    request: AppendRequest,
) -> Result<AppendOutcome, Error> {
    if request.text.is_empty() {
        return Ok(AppendOutcome::Skipped);
    }
    if tx.get::<SessionTable>(&key(&request.session))?.is_none() {
        return Ok(AppendOutcome::Skipped);
    }
    if !interrupted::open(tx, &request.session)? {
        return Ok(AppendOutcome::Skipped);
    }
    let Some(step_seq) = open_step_seq(tx, &request.session, &request.assistant)? else {
        return Ok(AppendOutcome::Skipped);
    };
    let Some(message_row) = tx.get::<MessageTable>(&key(&request.assistant))? else {
        return Ok(AppendOutcome::Skipped);
    };
    if message_row.session_id != request.session || message_row.type_.as_str() != Some("assistant")
    {
        return Ok(AppendOutcome::Skipped);
    }
    if let session_message::Info::Assistant(assistant) = message_row.info()?
        && assistant.time.completed.is_some()
    {
        return Ok(AppendOutcome::Skipped);
    }

    let head_id = head_key(&request.session, &request.assistant, request.ordinal);
    let existing = tx
        .get::<KvTable>(&key(&head_id))?
        .and_then(|row| Head::decode(row.value.value()));

    if request.chunk_seq == 0 {
        if request.offset != 0 {
            return Ok(AppendOutcome::Skipped);
        }
        if let Some(current) = existing
            && current.step_seq == step_seq
            && current.next_chunk > 0
        {
            return Ok(AppendOutcome::Skipped);
        }
    } else {
        let Some(current) = existing else {
            return Ok(AppendOutcome::Skipped);
        };
        if current.step_seq != step_seq
            || current.next_chunk != request.chunk_seq
            || current.byte_len != request.offset
        {
            return Ok(AppendOutcome::Skipped);
        }
    }

    let chunk = Chunk::new(request.chunk_seq, request.offset, request.text);
    let next_byte_len = request
        .offset
        .checked_add(chunk.len)
        .ok_or(Error::Rejected("draft byte length overflow"))?;
    let head = Head {
        session_id: request.session.clone(),
        assistant_message_id: request.assistant.clone(),
        ordinal: request.ordinal,
        phase: request.phase,
        step_seq,
        next_chunk: request.chunk_seq + 1,
        byte_len: next_byte_len,
    };

    let chunk_id = chunk_key(
        &request.session,
        &request.assistant,
        request.ordinal,
        request.chunk_seq,
    );
    let chunk_doc = Document::<domain::Json>::new(chunk.encode())?;
    let head_doc = Document::<domain::Json>::new(head.encode())?;
    set_kv(tx, &chunk_id, &chunk_doc, request.now)?;
    set_kv(tx, &head_id, &head_doc, request.now)?;
    Ok(AppendOutcome::Written)
}

pub(crate) fn retire_session(tx: &mut Write<'_>, session: &LosslessString) -> Result<(), Error> {
    remove_kv_prefix(tx, &session_prefix(session))
}

pub(crate) fn retire_text(
    tx: &mut Write<'_>,
    session: &LosslessString,
    assistant: &LosslessString,
    ordinal: usize,
) -> Result<(), Error> {
    remove_kv_prefix(tx, &ordinal_prefix(session, assistant, ordinal))
}

pub(crate) fn retire_text_event(
    tx: &mut Write<'_>,
    session: &LosslessString,
    object: &ycoding_schema::ObjectDecoder<'_>,
) -> Result<(), Error> {
    let assistant: LosslessString = match object.field("assistantMessageID") {
        Ok(value) => value,
        Err(_) => return Ok(()),
    };
    let ordinal: f64 = match object.field("ordinal") {
        Ok(value) => value,
        Err(_) => return Ok(()),
    };
    if ordinal.is_finite() && ordinal >= 0.0 && ordinal.fract() == 0.0 {
        retire_text(tx, session, &assistant, ordinal as usize)?;
    }
    Ok(())
}

pub(crate) fn recover_open_step(
    tx: &mut Write<'_>,
    session: &LosslessString,
    assistant: &LosslessString,
    step_seq: i64,
    now: i64,
) -> Result<bool, Error> {
    let prefix = message_prefix(session, assistant);
    let start = key(&prefix);
    let prefix_units: Vec<u16> = prefix.code_units().collect();
    let mut rows = Vec::new();
    let mut cursor: Option<Vec<u8>> = None;
    loop {
        let page = tx.scan::<KvTable>(
            cursor
                .as_deref()
                .map_or(Bound::Included(start.as_slice()), Bound::Excluded),
            Bound::Unbounded,
            128,
        )?;
        let mut matched_all = true;
        let mut last_key = None;
        for row in page {
            if !row
                .key
                .code_units()
                .take(prefix_units.len())
                .eq(prefix_units.iter().copied())
            {
                matched_all = false;
                break;
            }
            last_key = Some(<KvTable as ycoding_store::TableSpec>::primary_key(&row));
            rows.push(row);
        }
        if !matched_all || last_key.is_none() {
            break;
        }
        cursor = last_key;
    }

    let mut heads: BTreeMap<usize, Head> = BTreeMap::new();
    let mut chunks: BTreeMap<usize, BTreeMap<u64, Chunk>> = BTreeMap::new();
    let prefix_str = prefix.as_str().unwrap_or_default();
    for row in rows {
        let Some(full_key) = row.key.as_str() else {
            continue;
        };
        let Some(rest) = full_key.strip_prefix(prefix_str) else {
            continue;
        };
        let Some((ordinal_str, suffix)) = rest.split_once(':') else {
            continue;
        };
        let Ok(ordinal) = ordinal_str.parse::<usize>() else {
            continue;
        };
        if suffix == "head" {
            if let Some(head) = Head::decode(row.value.value())
                && head.session_id == *session
                && head.assistant_message_id == *assistant
                && head.ordinal == ordinal
                && head.step_seq == step_seq
            {
                heads.insert(ordinal, head);
            }
        } else if let Some(seq_str) = suffix.strip_prefix("chunk:")
            && let Ok(key_seq) = seq_str.parse::<u64>()
            && let Some(chunk) = Chunk::decode(row.value.value())
            && chunk.seq == key_seq
        {
            chunks.entry(ordinal).or_default().insert(key_seq, chunk);
        }
    }

    let mut recovered_parts = Vec::new();
    for (ordinal, head) in heads {
        let Some(ordinal_chunks) = chunks.get(&ordinal) else {
            continue;
        };
        let mut text = String::new();
        let mut expected_seq = 0u64;
        let mut expected_offset = 0usize;
        while expected_seq < head.next_chunk {
            let Some(chunk) = ordinal_chunks.get(&expected_seq) else {
                break;
            };
            if !chunk.verify(expected_seq, expected_offset) {
                break;
            }
            text.push_str(&chunk.text);
            expected_offset = expected_offset.saturating_add(chunk.len);
            expected_seq += 1;
        }
        if !text.is_empty() {
            recovered_parts.push((ordinal, head.phase, text));
        }
    }

    let mut recovered_any = false;
    for (ordinal, phase, text) in recovered_parts {
        let Some(message_row) = tx.get::<MessageTable>(&key(assistant))? else {
            break;
        };
        let session_message::Info::Assistant(info) = message_row.info()? else {
            break;
        };
        let text_parts: Vec<&session_message::AssistantText> = info
            .content
            .iter()
            .filter_map(|part| match part {
                session_message::AssistantContent::Text(text) => Some(text),
                _ => None,
            })
            .collect();
        if let Some(existing) = text_parts.get(ordinal) {
            if !existing.text.is_empty() {
                continue;
            }
        } else {
            projector::append(
                tx,
                &NewEvent {
                    id: projector::random_event_id()?.as_lossless().clone(),
                    aggregate_id: session.clone(),
                    created: now,
                    type_: "session.text.started.1".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", session)
                        .field("assistantMessageID", assistant)
                        .field("ordinal", &(ordinal as f64))
                        .optional("phase", &phase)
                        .finish(),
                },
            )?;
        }
        projector::append(
            tx,
            &NewEvent {
                id: projector::random_event_id()?.as_lossless().clone(),
                aggregate_id: session.clone(),
                created: now,
                type_: "session.text.ended.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", session)
                    .field("assistantMessageID", assistant)
                    .field("ordinal", &(ordinal as f64))
                    .field("text", text.as_str())
                    .optional("phase", &phase)
                    .finish(),
            },
        )?;
        recovered_any = true;
    }

    retire_session(tx, session)?;
    Ok(recovered_any)
}

fn open_step_seq(
    tx: &mut Write<'_>,
    session: &LosslessString,
    assistant: &LosslessString,
) -> Result<Option<i64>, Error> {
    let Some(started) = latest_event(tx, session, &["session.step.started.1"])? else {
        return Ok(None);
    };
    let closed = latest_event(
        tx,
        session,
        &["session.step.ended.1", "session.step.failed.1"],
    )?;
    if closed.is_some_and(|event| event.seq > started.seq) {
        return Ok(None);
    }
    let JsonValue::Object(data) = &started.data else {
        return Ok(None);
    };
    let Some(JsonValue::String(id)) = data.get(&"assistantMessageID".into()) else {
        return Ok(None);
    };
    Ok((id == assistant).then_some(started.seq))
}

fn latest_event(
    tx: &mut Write<'_>,
    aggregate: &LosslessString,
    types: &[&str],
) -> Result<Option<Event>, Error> {
    types
        .iter()
        .map(|type_| {
            let prefix = tuple_key(&[
                KeyPart::String(aggregate),
                KeyPart::String(&(*type_).into()),
            ]);
            Ok(tx
                .index_range::<EventTable>(
                    "event_aggregate_type_seq_idx",
                    IndexQuery {
                        lower: Bound::Unbounded,
                        upper: Bound::Unbounded,
                        prefix: Some(&prefix),
                        order: IndexOrder::Descending,
                        after: None,
                        limit: 1,
                    },
                )?
                .into_iter()
                .next()
                .map(|row| row.record))
        })
        .collect::<Result<Vec<_>, Error>>()
        .map(|events| events.into_iter().flatten().max_by_key(|event| event.seq))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::store::Service;
    use ycoding_schema::{parse_json, session};

    async fn seed_open_step(service: &Service, session_id: &str, assistant_id: &str) {
        service
            .publish(NewEvent {
                id: format!("evt_exec_{session_id}_{assistant_id}").into(),
                aggregate_id: session_id.into(),
                created: 1,
                type_: "session.execution.started.1".into(),
                data: parse_json(&format!(r#"{{"sessionID":"{session_id}"}}"#)).unwrap(),
            })
            .await
            .unwrap();
        service
            .publish(NewEvent {
                id: format!("evt_step_{session_id}_{assistant_id}").into(),
                aggregate_id: session_id.into(),
                created: 2,
                type_: "session.step.started.1".into(),
                data: parse_json(&format!(
                    r#"{{"sessionID":"{session_id}","assistantMessageID":"{assistant_id}","agent":"build","model":{{"providerID":"openai","id":"gpt-5.6"}}}}"#
                ))
                .unwrap(),
            })
            .await
            .unwrap();
        service
            .publish(NewEvent {
                id: format!("evt_text_{session_id}_{assistant_id}").into(),
                aggregate_id: session_id.into(),
                created: 3,
                type_: "session.text.started.1".into(),
                data: parse_json(&format!(
                    r#"{{"sessionID":"{session_id}","assistantMessageID":"{assistant_id}","ordinal":0}}"#
                ))
                .unwrap(),
            })
            .await
            .unwrap();
    }

    fn draft_keys(store: &ycoding_store::Store) -> Vec<String> {
        store
            .client()
            .snapshot()
            .unwrap()
            .scan::<KvTable>(Bound::Unbounded, Bound::Unbounded, 256)
            .unwrap()
            .into_iter()
            .filter_map(|row| {
                let name = row.key.to_utf8().ok()?;
                name.starts_with(PREFIX).then_some(name)
            })
            .collect()
    }

    #[compio::test]
    async fn contiguous_reconstruction_stops_at_missing_chunk_or_checksum_mismatch() {
        let store = crate::test_support::store();
        let service = Service::new(store.client());
        seed_open_step(&service, "ses_one", "msg_gap").await;
        seed_open_step(&service, "ses_two", "msg_corrupt").await;

        store
            .submit(|tx| {
                for (session_id, msg_id) in [("ses_one", "msg_gap"), ("ses_two", "msg_corrupt")] {
                    assert_eq!(
                        append_chunk(
                            tx,
                            AppendRequest {
                                session: session_id.into(),
                                assistant: msg_id.into(),
                                ordinal: 0,
                                phase: None,
                                chunk_seq: 0,
                                offset: 0,
                                text: "part-0|".into(),
                                now: 10,
                            },
                        )?,
                        AppendOutcome::Written
                    );
                    assert_eq!(
                        append_chunk(
                            tx,
                            AppendRequest {
                                session: session_id.into(),
                                assistant: msg_id.into(),
                                ordinal: 0,
                                phase: None,
                                chunk_seq: 1,
                                offset: 7,
                                text: "part-1|".into(),
                                now: 20,
                            },
                        )?,
                        AppendOutcome::Written
                    );
                    assert_eq!(
                        append_chunk(
                            tx,
                            AppendRequest {
                                session: session_id.into(),
                                assistant: msg_id.into(),
                                ordinal: 0,
                                phase: None,
                                chunk_seq: 2,
                                offset: 14,
                                text: "part-2".into(),
                                now: 30,
                            },
                        )?,
                        AppendOutcome::Written
                    );
                }
                let gap_key = chunk_key(&"ses_one".into(), &"msg_gap".into(), 0, 1);
                ycoding_store::resources::remove_kv(tx, &gap_key)?;
                let corrupt_key = chunk_key(&"ses_two".into(), &"msg_corrupt".into(), 0, 1);
                let zero_hash = "0".repeat(64);
                let bad = Document::<domain::Json>::new(
                    ObjectEncoder::new()
                        .field("version", &1.0)
                        .field("seq", &1.0)
                        .field("offset", &7.0)
                        .field("len", &7.0)
                        .field("sha256", zero_hash.as_str())
                        .field("text", "TAMPER!")
                        .finish(),
                )?;
                set_kv(tx, &corrupt_key, &bad, 35)?;
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();

        assert_eq!(service.reconcile_interrupted(100).await.unwrap(), 2);

        for msg_id in ["msg_gap", "msg_corrupt"] {
            let (_, session_message::Info::Assistant(assistant)) = service
                .message(&session_message::Id::new(msg_id).unwrap())
                .unwrap()
                .unwrap()
            else {
                panic!("expected assistant message")
            };
            let text = assistant
                .content
                .iter()
                .find_map(|part| match part {
                    session_message::AssistantContent::Text(text) => {
                        Some(text.text.to_utf8().unwrap())
                    }
                    _ => None,
                })
                .unwrap_or_default();
            assert_eq!(
                text, "part-0|",
                "recovery for {msg_id} must stop at the first gap or corrupt chunk"
            );
        }
        assert!(draft_keys(&store).is_empty());
    }

    #[compio::test]
    async fn late_checkpoint_after_deletion_or_finalization_never_resurrects_drafts() {
        let store = crate::test_support::store();
        let service = Service::new(store.client());
        seed_open_step(&service, "ses_one", "msg_fin").await;
        seed_open_step(&service, "ses_two", "msg_del").await;

        service
            .publish(NewEvent {
                id: "evt_text_end".into(),
                aggregate_id: "ses_one".into(),
                created: 10,
                type_: "session.text.ended.1".into(),
                data: parse_json(
                    r#"{"sessionID":"ses_one","assistantMessageID":"msg_fin","ordinal":0,"text":"done"}"#,
                )
                .unwrap(),
            })
            .await
            .unwrap();
        service
            .publish(NewEvent {
                id: "evt_step_end".into(),
                aggregate_id: "ses_one".into(),
                created: 11,
                type_: "session.step.ended.1".into(),
                data: parse_json(
                    r#"{"sessionID":"ses_one","assistantMessageID":"msg_fin","finish":"stop","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}}"#,
                )
                .unwrap(),
            })
            .await
            .unwrap();
        service
            .remove(&session::Id::new("ses_two").unwrap())
            .await
            .unwrap();

        let (fin_outcome, del_outcome) = store
            .submit(|tx| {
                let fin = append_chunk(
                    tx,
                    AppendRequest {
                        session: "ses_one".into(),
                        assistant: "msg_fin".into(),
                        ordinal: 0,
                        phase: None,
                        chunk_seq: 0,
                        offset: 0,
                        text: "late-after-finalize".into(),
                        now: 20,
                    },
                )?;
                let del = append_chunk(
                    tx,
                    AppendRequest {
                        session: "ses_two".into(),
                        assistant: "msg_del".into(),
                        ordinal: 0,
                        phase: None,
                        chunk_seq: 0,
                        offset: 0,
                        text: "late-after-delete".into(),
                        now: 20,
                    },
                )?;
                Ok((fin, del))
            })
            .unwrap()
            .await
            .unwrap();

        assert_eq!(fin_outcome, AppendOutcome::Skipped);
        assert_eq!(del_outcome, AppendOutcome::Skipped);
        assert!(draft_keys(&store).is_empty());
    }

    #[compio::test]
    async fn stale_epoch_draft_is_ignored_and_retired_on_recovery() {
        let store = crate::test_support::store();
        let service = Service::new(store.client());
        seed_open_step(&service, "ses_one", "msg_epoch").await;

        store
            .submit(|tx| {
                let stale_head = Head {
                    session_id: "ses_one".into(),
                    assistant_message_id: "msg_epoch".into(),
                    ordinal: 0,
                    phase: None,
                    step_seq: 999,
                    next_chunk: 1,
                    byte_len: 5,
                };
                let stale_chunk = Chunk::new(0, 0, "stale".into());
                set_kv(
                    tx,
                    &head_key(&"ses_one".into(), &"msg_epoch".into(), 0),
                    &Document::<domain::Json>::new(stale_head.encode())?,
                    10,
                )?;
                set_kv(
                    tx,
                    &chunk_key(&"ses_one".into(), &"msg_epoch".into(), 0, 0),
                    &Document::<domain::Json>::new(stale_chunk.encode())?,
                    10,
                )?;
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();

        assert_eq!(service.reconcile_interrupted(100).await.unwrap(), 1);
        let (_, session_message::Info::Assistant(assistant)) = service
            .message(&session_message::Id::new("msg_epoch").unwrap())
            .unwrap()
            .unwrap()
        else {
            panic!("expected assistant message")
        };
        let text = assistant
            .content
            .iter()
            .find_map(|part| match part {
                session_message::AssistantContent::Text(text) => Some(text.text.to_utf8().unwrap()),
                _ => None,
            })
            .unwrap_or_default();
        assert_eq!(text, "");
        assert!(draft_keys(&store).is_empty());
    }

    #[compio::test]
    async fn interrupted_step_recovers_visible_draft_and_fails_unfinished_tool_without_replay() {
        let store = crate::test_support::store();
        let service = Service::new(store.client());
        seed_open_step(&service, "ses_one", "msg_tool").await;
        service
            .publish(NewEvent {
                id: "evt_tool_start".into(),
                aggregate_id: "ses_one".into(),
                created: 4,
                type_: "session.tool.input.started.1".into(),
                data: parse_json(
                    r#"{"sessionID":"ses_one","assistantMessageID":"msg_tool","callID":"call_1","name":"shell"}"#,
                )
                .unwrap(),
            })
            .await
            .unwrap();
        service
            .publish(NewEvent {
                id: "evt_tool_called".into(),
                aggregate_id: "ses_one".into(),
                created: 5,
                type_: "session.tool.called.1".into(),
                data: parse_json(
                    r#"{"sessionID":"ses_one","assistantMessageID":"msg_tool","callID":"call_1","input":{"command":"echo hi"},"executed":false}"#,
                )
                .unwrap(),
            })
            .await
            .unwrap();

        store
            .submit(|tx| {
                append_chunk(
                    tx,
                    AppendRequest {
                        session: "ses_one".into(),
                        assistant: "msg_tool".into(),
                        ordinal: 0,
                        phase: None,
                        chunk_seq: 0,
                        offset: 0,
                        text: "Recovered visible text".into(),
                        now: 6,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();

        assert_eq!(service.reconcile_interrupted(100).await.unwrap(), 1);
        let (_, session_message::Info::Assistant(assistant)) = service
            .message(&session_message::Id::new("msg_tool").unwrap())
            .unwrap()
            .unwrap()
        else {
            panic!("expected assistant message")
        };
        let text = assistant
            .content
            .iter()
            .find_map(|part| match part {
                session_message::AssistantContent::Text(text) => Some(text.text.to_utf8().unwrap()),
                _ => None,
            })
            .unwrap_or_default();
        assert_eq!(text, "Recovered visible text");
        let tool = assistant
            .content
            .iter()
            .find_map(|part| match part {
                session_message::AssistantContent::Tool(tool) => Some(tool),
                _ => None,
            })
            .expect("tool part exists");
        assert!(
            matches!(tool.state, session_message::ToolState::Error(_)),
            "unfinished tool must be settled as error, never replayed"
        );
        assert!(draft_keys(&store).is_empty());
    }
}
