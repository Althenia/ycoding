use super::{
    Arc, BTreeMap, Bound, CONTEXT_OBSERVED, ContextStateTable, DAY, EVENT_BATCH, Error, Event,
    EventTable, IndexCursor, IndexOrder, IndexQuery, JsonValue, KeyPart, LATEST_TYPES,
    LosslessString, MESSAGE_EVENT_TYPES, ManifestTable, Message, MessageTable, Pruned, ReadStore,
    Service, SessionTable, Snapshot, TableSpec, Write, compacting, field, key, session,
    session_message, tuple_key,
};
use crate::session::message_updater;
use ycoding_store::{
    IndexEntry,
    coordination::MemberTable,
    resources::{RequestTable, set_kv},
    session::{Document, FileChangeTable, PendingTable, equal_json, request_position_key},
};

pub const SETTLE_GRACE_MS: i64 = 60_000;
pub const TERMINALS: [&str; 3] = [
    "session.execution.succeeded.1",
    "session.execution.failed.1",
    "session.execution.interrupted.1",
];
const PROGRESS: &str = "session.tool.progress.1";

const IMAGE_SCAN_PAGE: usize = 64;

fn latest<R: ReadStore + ?Sized>(
    store: &mut R,
    session: &LosslessString,
    kind: &str,
) -> Result<Option<Event>, Error> {
    let prefix = tuple_key(&[KeyPart::String(session), KeyPart::String(&kind.into())]);
    Ok(store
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
        .pop()
        .map(|r| r.record))
}

fn terminal<R: ReadStore + ?Sized>(
    store: &mut R,
    session: &LosslessString,
) -> Result<Option<Event>, Error> {
    let mut newest: Option<Event> = None;
    for kind in TERMINALS {
        if let Some(row) = latest(store, session, kind)?
            && newest.as_ref().is_none_or(|old| row.seq > old.seq)
        {
            newest = Some(row);
        }
    }
    Ok(newest)
}

fn boundary<R: ReadStore + ?Sized>(
    store: &mut R,
    id: &session::Id,
    end: &Event,
    now: i64,
    active: &[session::Id],
) -> Result<Option<i64>, Error> {
    let session = id.as_lossless();
    if active.contains(id)
        || end.created > now.saturating_sub(SETTLE_GRACE_MS)
        || latest(store, session, "session.execution.started.1")?.is_none_or(|e| e.seq >= end.seq)
        || store
            .get::<SessionTable>(&key(session))?
            .is_none_or(|row| row.revert.is_some())
        || compacting(store, "pending", session)?
        || compacting(store, "running", session)?
    {
        return Ok(None);
    }
    let state = store.get::<ContextStateTable>(&key(session))?;
    if let Some(state) = state.filter(|s| s.status.as_str() == Some("active")) {
        if let Some(digest) = &state.manifest_digest
            && store
                .get::<ManifestTable>(&key(digest))?
                .is_none_or(|blob| field(blob.content.value(), "remote").is_some())
        {
            return Ok(None);
        }
        return Ok(Some(state.covered_through_seq.unwrap_or(-1)));
    }
    Ok(Some(-1))
}

#[derive(Default)]
struct Batch {
    events: usize,
    images: usize,
    next: Option<IndexCursor>,
    configure: Option<LosslessString>,
}

#[derive(Clone, Copy, PartialEq)]
enum Pass {
    Progress,
    Events,
    Images,
}

enum Probe {
    Done,
    Skip(IndexCursor),
    Submit {
        after: Option<IndexCursor>,
        directory: Option<LosslessString>,
    },
}

impl Service {
    pub async fn prune_settled<F, L>(
        &self,
        id: &session::Id,
        now: i64,
        active: F,
        limit: L,
    ) -> Result<Pruned, Error>
    where
        F: Fn() -> Vec<session::Id> + Clone + Send + 'static,
        L: Fn(&LosslessString) -> Result<usize, Error> + Clone + Send + 'static,
    {
        let client = self.client.clone();
        let owner = id.clone();
        let Some(end) = crate::exec::spawn_blocking(move || {
            let mut snapshot = client.snapshot()?;
            terminal(&mut snapshot, owner.as_lossless())
        })
        .await
        .map_err(|_| Error::WriterPanicked)??
        else {
            return Ok(Pruned::default());
        };
        let mut result = Pruned::default();
        let mut configured = None;
        for pass in [Pass::Progress, Pass::Events, Pass::Images] {
            if pass == Pass::Events
                && end.type_.as_str() == Some("session.execution.succeeded.1")
                && end.created <= now.saturating_sub(SETTLE_GRACE_MS)
            {
                let client = self.client.clone();
                let session = id.clone();
                let seq = end.seq;
                if crate::exec::spawn_blocking(move || {
                    crate::session::completion::unchecked_declaration(
                        &client.snapshot()?,
                        &session,
                        seq,
                    )
                })
                .await
                .map_err(|_| Error::WriterPanicked)??
                {
                    break;
                }
            }
            if pass == Pass::Images && end.created > now.saturating_sub(DAY) {
                break;
            }
            let shells =
                if pass == Pass::Events && end.created <= now.saturating_sub(SETTLE_GRACE_MS) {
                    let client = self.client.clone();
                    let session = id.as_lossless().clone();
                    Arc::new(
                        crate::exec::spawn_blocking(move || {
                            let snapshot = client.snapshot()?;
                            let mut result = BTreeMap::new();
                            let mut after = None;
                            let prefix = tuple_key(&[
                                KeyPart::String(&session),
                                KeyPart::String(&"shell".into()),
                            ]);
                            loop {
                                let rows = snapshot.index_range::<MessageTable>(
                                    "session_message_session_type_seq_idx",
                                    IndexQuery {
                                        lower: Bound::Unbounded,
                                        upper: Bound::Unbounded,
                                        prefix: Some(&prefix),
                                        order: IndexOrder::Ascending,
                                        after: after.as_ref(),
                                        limit: 32,
                                    },
                                )?;
                                let Some(last) = rows.last() else {
                                    return Ok::<_, Error>(result);
                                };
                                after = Some(last.cursor.clone());
                                for row in rows {
                                    if let Some(JsonValue::String(id)) =
                                        field(&row.record.data, "shellID")
                                    {
                                        result.insert(id.clone(), row.record.id);
                                    }
                                }
                            }
                        })
                        .await
                        .map_err(|_| Error::WriterPanicked)??,
                    )
                } else {
                    Arc::default()
                };
            let mut after = None;
            loop {
                let probe = {
                    let client = self.client.clone();
                    let owner = id.clone();
                    let active = active.clone();
                    let end = end.clone();
                    let cursor = after.clone();
                    let shells = shells.clone();
                    crate::exec::spawn_blocking(move || {
                        let mut snapshot = client.snapshot()?;
                        if terminal(&mut snapshot, owner.as_lossless())?.is_none_or(|row| {
                            row.id != end.id || row.seq != end.seq || row.created != end.created
                        }) {
                            return Ok::<_, Error>(Probe::Done);
                        }
                        if pass == Pass::Progress {
                            return probe_event_batch(
                                &mut snapshot,
                                &end,
                                pass,
                                false,
                                cursor.as_ref(),
                                &shells,
                            );
                        }
                        let Some(floor) = boundary(&mut snapshot, &owner, &end, now, &active())?
                        else {
                            return Ok(Probe::Done);
                        };
                        match pass {
                            Pass::Images => {
                                probe_image_batch(&mut snapshot, &end, floor, cursor.as_ref())
                            }
                            _ => probe_event_batch(
                                &mut snapshot,
                                &end,
                                pass,
                                end.created <= now.saturating_sub(DAY),
                                cursor.as_ref(),
                                &shells,
                            ),
                        }
                    })
                    .await
                    .map_err(|_| Error::WriterPanicked)??
                };
                let submit_after = match probe {
                    Probe::Done => break,
                    Probe::Skip(next) => {
                        after = Some(next);
                        crate::exec::yield_now().await;
                        continue;
                    }
                    Probe::Submit {
                        after: submit_after,
                        directory,
                    } => {
                        if let Some(directory) = directory
                            && !configured
                                .as_ref()
                                .is_some_and(|(current, _)| *current == directory)
                        {
                            let limit = limit.clone();
                            configured = Some(
                                crate::exec::spawn_blocking(move || {
                                    limit(&directory).map(|bytes| (directory, bytes))
                                })
                                .await
                                .map_err(|_| Error::WriterPanicked)??,
                            );
                        }
                        if !self.prepare_history_pruning(now).await? {
                            return Ok(result);
                        }
                        submit_after
                    }
                };
                let shells = shells.clone();
                let (owner, active, end, cursor) = (
                    id.clone(),
                    active.clone(),
                    end.clone(),
                    submit_after.clone(),
                );
                let configured_at: Option<(LosslessString, usize)> = configured.clone();
                let batch = self
                    .client
                    .submit_background(move |tx| {
                        if terminal(tx, owner.as_lossless())?.is_none_or(|row| {
                            row.id != end.id || row.seq != end.seq || row.created != end.created
                        }) {
                            return Ok(Batch::default());
                        }
                        if pass == Pass::Progress {
                            return event_batch(tx, &end, pass, false, cursor.as_ref(), &shells);
                        }
                        let Some(floor) = boundary(tx, &owner, &end, now, &active())? else {
                            return Ok(Batch::default());
                        };
                        match pass {
                            Pass::Images => image_batch(
                                tx,
                                &end,
                                floor,
                                configured_at.as_ref(),
                                cursor.as_ref(),
                            ),
                            _ => event_batch(
                                tx,
                                &end,
                                pass,
                                end.created <= now.saturating_sub(DAY),
                                cursor.as_ref(),
                                &shells,
                            ),
                        }
                    })?
                    .await?;
                if let Some(directory) = batch.configure {
                    let limit = limit.clone();
                    configured = Some(
                        crate::exec::spawn_blocking(move || {
                            limit(&directory).map(|bytes| (directory, bytes))
                        })
                        .await
                        .map_err(|_| Error::WriterPanicked)??,
                    );
                    after = submit_after;
                    continue;
                }
                result.events += batch.events;
                result.messages += batch.images;
                let Some(next) = batch.next else { break };
                after = Some(next);
                crate::exec::yield_now().await;
            }
        }
        Ok(result)
    }
}

fn probe_event_batch(
    snapshot: &mut Snapshot,
    end: &Event,
    pass: Pass,
    idle: bool,
    after: Option<&IndexCursor>,
    shells: &BTreeMap<LosslessString, LosslessString>,
) -> Result<Probe, Error> {
    let session = &end.aggregate_id;
    let mut parts = vec![KeyPart::String(session)];
    let progress = PROGRESS.into();
    if pass == Pass::Progress {
        parts.push(KeyPart::String(&progress));
    }
    let prefix = tuple_key(&parts);
    parts.push(KeyPart::I64(end.seq));
    let upper = tuple_key(&parts);
    let index = if pass == Pass::Progress {
        "event_aggregate_type_seq_idx"
    } else {
        "event_aggregate_seq_idx"
    };
    let member = pass == Pass::Events
        && !snapshot
            .index::<MemberTable>("coordination_member_session_idx", &key(session), None, 1)?
            .is_empty();
    let admission = if member {
        snapshot
            .index_range::<PendingTable>(
                "session_pending_session_admitted_seq_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&key(session)),
                    order: IndexOrder::Ascending,
                    after: None,
                    limit: 1,
                },
            )?
            .first()
            .map(|row| row.record.admitted_seq)
    } else {
        None
    };
    let mut cursor = after.cloned();
    let mut bytes = 0usize;
    for _ in 0..EVENT_BATCH {
        let Some(IndexEntry {
            record,
            cursor: row_cursor,
            ..
        }) = snapshot
            .index_range::<EventTable>(
                index,
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Included(&upper),
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: cursor.as_ref(),
                    limit: 1,
                },
            )?
            .pop()
        else {
            return Ok(Probe::Done);
        };
        bytes = bytes.saturating_add(EventTable::encode(&record)?.len());
        if pass == Pass::Progress
            || is_dispensable(
                snapshot,
                &record,
                idle,
                admission.is_some_and(|seq| record.seq > seq),
                shells,
            )?
        {
            return Ok(Probe::Submit {
                after: after.cloned(),
                directory: None,
            });
        }
        cursor = Some(row_cursor);
        if bytes >= 2 * 1024 * 1024 {
            break;
        }
    }
    Ok(cursor.map_or(Probe::Done, Probe::Skip))
}

fn event_batch(
    tx: &mut Write<'_>,
    end: &Event,
    pass: Pass,
    idle: bool,
    after: Option<&IndexCursor>,
    shells: &BTreeMap<LosslessString, LosslessString>,
) -> Result<Batch, Error> {
    let session = &end.aggregate_id;
    let mut parts = vec![KeyPart::String(session)];
    let progress = PROGRESS.into();
    if pass == Pass::Progress {
        parts.push(KeyPart::String(&progress));
    }
    let prefix = tuple_key(&parts);
    parts.push(KeyPart::I64(end.seq));
    let upper = tuple_key(&parts);
    let index = if pass == Pass::Progress {
        "event_aggregate_type_seq_idx"
    } else {
        "event_aggregate_seq_idx"
    };
    let member = pass == Pass::Events
        && !tx
            .index::<MemberTable>("coordination_member_session_idx", &key(session), None, 1)?
            .is_empty();
    let admission = if member {
        tx.index_range::<PendingTable>(
            "session_pending_session_admitted_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&key(session)),
                order: IndexOrder::Ascending,
                after: None,
                limit: 1,
            },
        )?
        .first()
        .map(|row| row.record.admitted_seq)
    } else {
        None
    };
    let mut batch = Batch {
        next: after.cloned(),
        ..Default::default()
    };
    let mut bytes = 0usize;
    for _ in 0..EVENT_BATCH {
        let Some(IndexEntry { record, cursor, .. }) = tx
            .index_range::<EventTable>(
                index,
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Included(&upper),
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: batch.next.as_ref(),
                    limit: 1,
                },
            )?
            .pop()
        else {
            batch.next = None;
            break;
        };
        bytes = bytes.saturating_add(EventTable::encode(&record)?.len());
        if pass == Pass::Progress
            || dispensable(
                tx,
                &record,
                idle,
                admission.is_some_and(|seq| record.seq > seq),
                shells,
            )?
        {
            tx.delete::<EventTable>(&EventTable::primary_key(&record))?;
            batch.events += 1;
        }
        batch.next = Some(cursor);
        if bytes >= 2 * 1024 * 1024 {
            break;
        }
    }
    Ok(batch)
}

fn dispensable(
    tx: &mut Write<'_>,
    event: &Event,
    idle: bool,
    delivery: bool,
    shells: &BTreeMap<LosslessString, LosslessString>,
) -> Result<bool, Error> {
    if !is_dispensable(tx, event, idle, delivery, shells)? {
        return Ok(false);
    }
    let session = &event.aggregate_id;
    if matches!(
        event.type_.as_str(),
        Some("session.provider.request.recorded.1" | "session.provider.request.recorded.2")
    ) {
        let Some(JsonValue::String(id)) = field(&event.data, "id") else {
            return Ok(false);
        };
        let Some(request) = tx
            .get::<RequestTable>(&key(id))?
            .filter(|r| &r.session_id == session)
        else {
            return Ok(false);
        };
        if tx
            .index_range::<RequestTable>(
                "session_provider_request_session_request_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&key(session)),
                    order: IndexOrder::Descending,
                    after: None,
                    limit: 1,
                },
            )?
            .first()
            .is_some_and(|r| r.record.request == request.request)
        {
            set_kv(
                tx,
                &request_position_key(session),
                &Document::new(
                    ycoding_schema::ObjectEncoder::new()
                        .field("id", id)
                        .field("seq", event.seq.to_string().as_str())
                        .finish(),
                )?,
                event.created,
            )?;
        }
    }
    Ok(true)
}

fn is_dispensable<R: ReadStore + ?Sized>(
    store: &mut R,
    event: &Event,
    idle: bool,
    delivery: bool,
    shells: &BTreeMap<LosslessString, LosslessString>,
) -> Result<bool, Error> {
    let session = &event.aggregate_id;
    let kind = event.type_.as_str().unwrap_or_default();
    if kind == CONTEXT_OBSERVED || kind == PROGRESS {
        return Ok(false);
    }
    if LATEST_TYPES.contains(&kind) {
        if delivery || latest(store, session, kind)?.is_none_or(|row| row.seq <= event.seq) {
            return Ok(false);
        }
        if kind.starts_with("session.execution.") {
            return Ok(true);
        }
    }
    if matches!(
        kind,
        "session.provider.request.recorded.1" | "session.provider.request.recorded.2"
    ) {
        let Some(JsonValue::String(id)) = field(&event.data, "id") else {
            return Ok(false);
        };
        return Ok(store
            .get::<RequestTable>(&key(id))?
            .is_some_and(|r| &r.session_id == session));
    }
    if kind == "session.file-change.recorded.1" {
        let Some(JsonValue::String(path)) =
            field(&event.data, "change").and_then(|v| field(v, "path"))
        else {
            return Ok(false);
        };
        return Ok(store
            .get::<FileChangeTable>(&tuple_key(&[
                KeyPart::String(session),
                KeyPart::String(path),
            ]))?
            .is_some_and(|r| r.latest_seq >= event.seq));
    }
    if kind == "session.input.consumed.1" {
        let Some(JsonValue::Array(ids)) = field(&event.data, "inputIDs") else {
            return Ok(false);
        };
        if delivery {
            return Ok(false);
        }
        for id in ids {
            let JsonValue::String(id) = id else {
                return Ok(false);
            };
            if store
                .get::<MessageTable>(&key(id))?
                .is_none_or(|r| &r.session_id != session)
            {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    if !MESSAGE_EVENT_TYPES.contains(&kind)
        && !matches!(
            kind,
            "session.tool.invocation-settled.1" | "session.step.failed.1" | "session.tool.failed.1"
        )
    {
        return Ok(false);
    }
    if !idle && kind == "session.tool.success.1" && image_payload(&event.data) {
        return Ok(false);
    }
    if kind == "session.shell.ended.1" {
        let Some(JsonValue::String(shell_id)) =
            field(&event.data, "shell").and_then(|s| field(s, "id"))
        else {
            return Ok(false);
        };
        let Some(message) = shells.get(shell_id) else {
            return Ok(false);
        };
        return Ok(store
            .get::<MessageTable>(&key(message))?
            .is_some_and(|row| {
                row.session_id == *session
                    && row.seq <= event.seq
                    && row.type_.as_str() == Some("shell")
                    && field(&row.data, "shellID") == Some(&JsonValue::String(shell_id.clone()))
                    && field(&row.data, "output")
                        .zip(field(&event.data, "output"))
                        .is_some_and(|(a, b)| equal_json(a, b))
            }));
    }
    let derived;
    let id = match field(&event.data, "assistantMessageID")
        .or_else(|| field(&event.data, "activationMessageID"))
    {
        Some(JsonValue::String(id)) => id,
        _ => {
            let Some(suffix) = event.id.as_str().and_then(|s| s.strip_prefix("evt_")) else {
                return Ok(false);
            };
            derived = format!("msg_{suffix}").into();
            &derived
        }
    };
    let Some(row) = store
        .get::<MessageTable>(&key(id))?
        .filter(|r| &r.session_id == session && r.seq <= event.seq)
    else {
        return Ok(false);
    };
    if kind.starts_with("session.tool.")
        || kind.starts_with("session.reasoning.")
        || kind.starts_with("session.text.")
    {
        let Some(JsonValue::Array(parts)) = field(&row.data, "content") else {
            return Ok(false);
        };
        return Ok(parts
            .iter()
            .any(|part| part_projects_event(part, event, kind)));
    }
    Ok(true)
}

fn part_projects_event(part: &JsonValue, event: &Event, kind: &str) -> bool {
    let Some(JsonValue::String(tag)) = field(part, "type") else {
        return false;
    };
    if !kind.starts_with("session.tool.") {
        return tag.as_str()
            == Some(if kind.starts_with("session.reasoning.") {
                "reasoning"
            } else {
                "text"
            })
            && (!kind.ends_with("ended.1") || field(part, "text") == field(&event.data, "text"));
    }
    if tag.as_str() != Some("tool")
        || field(part, "id").is_none()
        || field(part, "id") != field(&event.data, "callID")
    {
        return false;
    }
    let Some(state) = field(part, "state") else {
        return false;
    };
    let status = match field(state, "status") {
        Some(JsonValue::String(s)) => s.as_str(),
        _ => None,
    };
    let same = |name| {
        field(state, name)
            .zip(field(&event.data, name))
            .is_some_and(|(a, b)| equal_json(a, b))
    };
    match kind {
        "session.tool.failed.1" => status == Some("error") && same("error"),
        "session.tool.success.1" => {
            status == Some("completed")
                && same("content")
                && (same("result")
                    || (field(state, "result").is_none() && field(&event.data, "result").is_none()))
                && (same("structured")
                    || matches!((field(part,"name"),field(state,"structured"),field(&event.data,"structured")),(Some(JsonValue::String(name)),Some(JsonValue::Object(projected)),Some(JsonValue::Object(written))) if name.as_str()==Some("execute") && equal_json(&JsonValue::Object(crate::session::tool_invocation::merge_structured(projected,written)),&JsonValue::Object(projected.clone()))))
        }
        "session.tool.input.started.1" => field(part, "name") == field(&event.data, "name"),
        "session.tool.called.1" => same("input"),
        "session.tool.invocation-settled.1" => {
            matches!(field(state,"structured").and_then(|v|field(v,"toolCalls")),Some(JsonValue::Array(calls)) if field(&event.data,"invocation").is_some_and(|v|calls.iter().any(|call|equal_json(v,call))))
        }
        "session.tool.input.ended.1" => true,
        _ => false,
    }
}

fn image_payload(value: &JsonValue) -> bool {
    match value {
        JsonValue::Array(a) => a.iter().any(image_payload),
        JsonValue::Object(o) => {
            image_text(value).is_some() || o.iter().any(|(_, v)| image_payload(v))
        }
        _ => false,
    }
}

fn image_text(value: &JsonValue) -> Option<JsonValue> {
    let string = |name| match field(value, name)? {
        JsonValue::String(s) => s.as_str(),
        _ => None,
    };
    if string("type")? != "file" {
        return None;
    }
    let mime = string("mime")?;
    if !mime.starts_with("image/") {
        return None;
    }
    let (_, data) = string("uri")?
        .strip_prefix("data:")?
        .split_once(";base64,")?;
    if !data
        .trim_end_matches('=')
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
    {
        return None;
    }
    let bytes = data.trim_end_matches('=').len().saturating_mul(3) / 4;
    Some(
        ycoding_schema::ObjectEncoder::new()
            .field("type", "text")
            .field(
                "text",
                format!(
                    "[Image removed from stored history: {mime}, {} KiB]",
                    bytes.div_ceil(1024)
                )
                .as_str(),
            )
            .finish(),
    )
}

fn replace_images(value: &mut JsonValue) -> bool {
    if let Some(text) = image_text(value) {
        *value = text;
        return true;
    }
    match value {
        JsonValue::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= replace_images(item);
            }
            changed
        }
        JsonValue::Object(o) => {
            let changed: Vec<_> = o
                .iter()
                .filter_map(|(k, v)| {
                    if !image_payload(v) {
                        return None;
                    }
                    let mut v = v.clone();
                    replace_images(&mut v);
                    Some((k.clone(), v))
                })
                .collect();
            let any = !changed.is_empty();
            for (k, v) in changed {
                o.insert(k, v);
            }
            any
        }
        _ => false,
    }
}

fn assistant_has_prunable_image(record: &Message) -> Result<bool, Error> {
    if !image_payload(&record.data) {
        return Ok(false);
    }
    let session_message::Info::Assistant(message) = record.info()? else {
        return Ok(false);
    };
    use ycoding_schema::DomainEncode;
    for part in &message.content {
        let session_message::AssistantContent::Tool(tool) = part else {
            continue;
        };
        let session_message::ToolState::Completed(state) = &tool.state else {
            continue;
        };
        if state
            .content
            .iter()
            .any(|content| image_text(&content.encode()).is_some())
            || state.result.as_ref().is_some_and(image_payload)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn probe_image_batch(
    snapshot: &mut Snapshot,
    end: &Event,
    floor: i64,
    after: Option<&IndexCursor>,
) -> Result<Probe, Error> {
    let assistant = "assistant".into();
    let parts = [
        KeyPart::String(&end.aggregate_id),
        KeyPart::String(&assistant),
    ];
    let prefix = tuple_key(&parts);
    let bound = |seq| {
        tuple_key(&[
            KeyPart::String(&end.aggregate_id),
            KeyPart::String(&assistant),
            KeyPart::I64(seq),
        ])
    };
    let lower = bound(floor);
    let upper = bound(end.seq);
    let mut prev = after.cloned();
    loop {
        let rows = snapshot.index_range::<MessageTable>(
            "session_message_session_type_seq_idx",
            IndexQuery {
                lower: Bound::Excluded(&lower),
                upper: Bound::Included(&upper),
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: prev.as_ref(),
                limit: IMAGE_SCAN_PAGE,
            },
        )?;
        let count = rows.len();
        for row in rows {
            if assistant_has_prunable_image(&row.record)? {
                let Some(session_row) = snapshot.get::<SessionTable>(&key(&end.aggregate_id))?
                else {
                    return Ok(Probe::Done);
                };
                return Ok(Probe::Submit {
                    after: prev,
                    directory: Some(session_row.directory),
                });
            }
            prev = Some(row.cursor);
        }
        if count < IMAGE_SCAN_PAGE {
            return Ok(Probe::Done);
        }
    }
}

fn image_batch(
    tx: &mut Write<'_>,
    end: &Event,
    floor: i64,
    configured: Option<&(LosslessString, usize)>,
    after: Option<&IndexCursor>,
) -> Result<Batch, Error> {
    let assistant = "assistant".into();
    let parts = [
        KeyPart::String(&end.aggregate_id),
        KeyPart::String(&assistant),
    ];
    let prefix = tuple_key(&parts);
    let bound = |seq| {
        tuple_key(&[
            KeyPart::String(&end.aggregate_id),
            KeyPart::String(&assistant),
            KeyPart::I64(seq),
        ])
    };
    let Some(row) = tx
        .index_range::<MessageTable>(
            "session_message_session_type_seq_idx",
            IndexQuery {
                lower: Bound::Excluded(&bound(floor)),
                upper: Bound::Included(&bound(end.seq)),
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after,
                limit: 1,
            },
        )?
        .pop()
    else {
        return Ok(Batch::default());
    };
    let mut batch = Batch {
        next: Some(row.cursor),
        ..Default::default()
    };
    if !image_payload(&row.record.data) {
        return Ok(batch);
    }
    let Some(session_row) = tx.get::<SessionTable>(&key(&end.aggregate_id))? else {
        return Ok(batch);
    };
    let Some((_, limit)) = configured.filter(|(directory, _)| *directory == session_row.directory)
    else {
        batch.configure = Some(session_row.directory);
        return Ok(batch);
    };
    let session_message::Info::Assistant(mut message) = row.record.info()? else {
        return Ok(batch);
    };
    let mut changed = false;
    for part in &mut message.content {
        let session_message::AssistantContent::Tool(tool) = part else {
            continue;
        };
        let session_message::ToolState::Completed(state) = &mut tool.state else {
            continue;
        };
        use ycoding_schema::{DomainDecode, DomainEncode};
        let mut replaced = false;
        for content in &mut state.content {
            if let Some(text) = image_text(&content.encode()) {
                *content = ycoding_schema::llm::ToolContent::decode(&text)
                    .map_err(|e| Error::Record(Box::new(e)))?;
                replaced = true;
            }
        }
        replaced |= state.result.as_mut().is_some_and(replace_images);
        if replaced {
            let metadata = JsonValue::Object(state.structured.clone());
            if let Some(JsonValue::Object(bounded)) = scrub(&metadata, *limit) {
                state.structured = bounded;
            }
            changed = true;
        }
    }
    if changed {
        message_updater::update_message(
            tx,
            &row.record,
            &session_message::Info::Assistant(message),
        )?;
        batch.images = 1;
    }
    Ok(batch)
}

fn scrub(value: &JsonValue, limit: usize) -> Option<JsonValue> {
    match value {
        JsonValue::String(s) => {
            let text = s.as_str()?;
            (text.len() > limit
                && text
                    .trim_end_matches('=')
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
                && !text.trim_end_matches('=').is_empty()
                && text.len() - text.trim_end_matches('=').len() <= 2)
                .then(|| {
                    JsonValue::String(
                        format!("[{} bytes of base64 data omitted]", text.len()).into(),
                    )
                })
        }
        JsonValue::Array(a) => {
            let mut result = None;
            for (i, v) in a.iter().enumerate() {
                if let Some(new) = scrub(v, limit) {
                    result.get_or_insert_with(|| a.clone())[i] = new;
                }
            }
            result.map(JsonValue::Array)
        }
        JsonValue::Object(o) => {
            let mut result = None;
            for (k, v) in o.iter() {
                if let Some(new) = scrub(v, limit) {
                    result
                        .get_or_insert_with(|| o.clone())
                        .insert(k.clone(), new);
                }
            }
            result.map(JsonValue::Object)
        }
        _ => None,
    }
}
