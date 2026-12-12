use super::{
    history_pruning::{Floor, checkpoint_message, retained_floor},
    info, key,
    model_history::Plan,
    store::Service,
};
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    borrow::Borrow,
    collections::{BTreeSet, HashMap, HashSet},
    ops::Bound,
    sync::Arc,
};
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, model, session,
    session_cache_diagnostics::{GenerationLive, GenerationSpeed, GenerationSpeedHistory},
    session_message,
};
use ycoding_store::{
    Error, IndexCursor, IndexEntry, IndexOrder, IndexQuery, KeyPart, Snapshot,
    analytics::operations::{Metric, Outcome, record},
    session::{self as tables, EventTable, Message, MessageTable, SessionTable},
    tuple_key,
};

const OBSERVATION_PAGE: usize = 100;
const OBSERVATION_SOURCES: usize = 3;
pub(super) const SNAPSHOT_WINDOW: usize = 100;

#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub messages: Vec<session_message::Info>,
    pub before: Option<String>,
    pub cursors: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub seq: i64,
    pub message: session_message::Info,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionSnapshot {
    pub session: session::Info,
    pub messages: Vec<session_message::Info>,
    pub before: Option<String>,
    pub cursors: Vec<String>,
    pub watermark: Option<i64>,
    pub generation_speed: Option<GenerationSpeedHistory>,
}

impl SessionSnapshot {
    pub fn retain_newest(&mut self, limit: usize) {
        let start = self.messages.len().saturating_sub(limit);
        if start > 0 && limit > 0 {
            self.before = Some(self.cursors[start].clone());
            self.messages.drain(..start);
            self.cursors.drain(..start);
        }
    }
}

pub struct SnapshotHeadRequest<'a> {
    pub known: &'a LosslessString,
    pub source_epoch: &'a str,
}

pub struct SnapshotHead {
    pub token: String,
    pub unchanged: bool,
}

struct WindowEntries<T> {
    entries: Vec<T>,
    before: Option<String>,
    cursors: Vec<String>,
}

#[derive(Clone)]
struct StagedEntry {
    entry: Arc<Entry>,
    bytes: usize,
    notice: bool,
}

impl Borrow<Entry> for StagedEntry {
    fn borrow(&self) -> &Entry {
        &self.entry
    }
}

impl From<Entry> for StagedEntry {
    fn from(entry: Entry) -> Self {
        let bytes = match &entry.message {
            session_message::Info::System(notice) => {
                text_bytes(&notice.text) + notice.metadata.as_ref().map_or(0, object_heap_bytes)
            }
            session_message::Info::Synthetic(notice) => {
                text_bytes(&notice.text)
                    + notice.description.as_ref().map_or(0, text_bytes)
                    + notice.metadata.as_ref().map_or(0, object_heap_bytes)
            }
            _ => 0,
        } + text_bytes(entry.message.id().as_lossless());
        Self {
            entry: Arc::new(entry),
            bytes: bytes + ENTRY_ALLOCATION_BYTES,
            notice: true,
        }
    }
}

const ENTRY_ALLOCATION_BYTES: usize = size_of::<Entry>() + 2 * size_of::<usize>();

pub(super) struct StagedSessionSnapshot {
    session: session::Info,
    window: WindowEntries<StagedEntry>,
    rows: HashMap<Vec<u8>, StagedEntry>,
    watermark: Option<i64>,
    generation_speed: Option<GenerationSpeedHistory>,
    selected_speed: Option<GenerationSpeedHistory>,
    retained_bytes: usize,
    head_nonce: Option<[u8; 32]>,
}

impl StagedSessionSnapshot {
    pub(super) fn load(
        snapshot: &Snapshot,
        id: &session::Id,
        previous: Option<&Self>,
        changed: &HashSet<Vec<u8>>,
    ) -> Result<Self, Error> {
        let mut decoded = 0;
        let result = (|| {
            let header = snapshot_session(snapshot, id)?;
            let session = info::from_row(&header)?;
            let previous = previous.filter(|view| view.session.id == *id);
            let floor = retained_floor(snapshot, id)?;
            let mut cursors = tables::message_cursors(
                snapshot,
                id.as_lossless(),
                floor.lower,
                Bound::Unbounded,
                IndexOrder::Descending,
                None,
                SNAPSHOT_WINDOW + 1,
            )?;
            let has_older = cursors.len() > SNAPSHOT_WINDOW;
            cursors.truncate(SNAPSHOT_WINDOW);
            let payloads = snapshot.read_statement(2 * cursors.len());
            let mut rows = HashMap::with_capacity(cursors.len());
            let mut entries = Vec::with_capacity(cursors.len());
            for cursor in cursors.into_iter().rev() {
                let primary = cursor.primary_key;
                let entry = if let Some(entry) = previous
                    .filter(|_| !changed.contains(&primary))
                    .and_then(|view| view.rows.get(&primary))
                {
                    entry.clone()
                } else {
                    let row = payloads
                        .get::<MessageTable>(&primary)?
                        .ok_or(Error::Incompatible("dangling index entry"))?;
                    if row.session_id != *id.as_lossless()
                        || tuple_key(&[KeyPart::String(&row.session_id), KeyPart::I64(row.seq)])
                            != cursor.logical_key
                    {
                        return Err(Error::Incompatible("stale or inconsistent index entry"));
                    }
                    let message = row.info()?;
                    decoded += 1;
                    let bytes = ENTRY_ALLOCATION_BYTES
                        + text_bytes(&row.id)
                        + 2 * json_heap_bytes(&row.data)
                        + match &message {
                            session_message::Info::Assistant(assistant) => {
                                size_of::<session_message::Assistant>()
                                    + assistant.content.capacity()
                                        * size_of::<session_message::AssistantContent>()
                            }
                            _ => 0,
                        };
                    StagedEntry {
                        entry: Arc::new(Entry {
                            seq: row.seq,
                            message,
                        }),
                        bytes,
                        notice: false,
                    }
                };
                entries.push(entry.clone());
                rows.insert(primary, entry);
            }
            let window = finish_window(
                snapshot,
                id,
                SNAPSHOT_WINDOW,
                None,
                &floor,
                entries,
                has_older,
            )?;
            let watermark = snapshot_watermark(snapshot, id)?;
            let boundary = session.revert.as_ref().map(|revert| &revert.message_id);
            let measured = super::diagnostics::measured_assistant(
                window.entries.iter().map(|entry| &entry.entry.message),
                boundary,
            );
            let generation_speed = match (measured, boundary) {
                (Some(_), Some(_)) => super::diagnostics::generation_speed_in(
                    snapshot,
                    id,
                    boundary,
                    session.model.as_ref(),
                )?,
                (Some(assistant), None) => speed_for_model(
                    snapshot,
                    id,
                    session.model.as_ref().unwrap_or(&assistant.model),
                )?,
                (None, _) => None,
            };
            let selected_speed = match session.model.as_ref().filter(|_| boundary.is_none()) {
                Some(model)
                    if generation_speed
                        .as_ref()
                        .and_then(|speed| speed.model.as_ref())
                        != Some(model) =>
                {
                    speed_for_model(snapshot, id, model)?
                }
                _ => None,
            };
            let retained_bytes = size_of::<Self>()
                + header_heap_bytes(&header)
                + generation_speed.as_ref().map_or(0, speed_heap_bytes)
                + selected_speed.as_ref().map_or(0, speed_heap_bytes)
                + rows.capacity()
                    * (size_of::<Vec<u8>>() + size_of::<StagedEntry>() + size_of::<usize>())
                + rows
                    .iter()
                    .map(|(key, row)| key.capacity() + row.bytes)
                    .sum::<usize>()
                + window.entries.capacity() * size_of::<StagedEntry>()
                + window
                    .entries
                    .iter()
                    .filter(|entry| entry.notice)
                    .map(|entry| entry.bytes)
                    .sum::<usize>()
                + window.cursors.capacity() * size_of::<String>()
                + window.cursors.iter().map(String::capacity).sum::<usize>()
                + window.before.as_ref().map_or(0, String::capacity);
            Ok(Self {
                session,
                window,
                rows,
                watermark,
                generation_speed,
                selected_speed,
                retained_bytes,
                head_nonce: {
                    let mut nonce = [0; 32];
                    SystemRandom::new().fill(&mut nonce).ok().map(|()| nonce)
                },
            })
        })();
        record(
            Metric::TranscriptRowsDecoded,
            decoded,
            if result.is_ok() {
                Outcome::Ok
            } else {
                Outcome::Failed
            },
        );
        result
    }

    /// Estimated resident bytes for decoded rows and presentation metadata, not allocator or RSS usage.
    pub(super) fn retained_bytes(&self) -> usize {
        self.retained_bytes
    }

    fn head(&self, limit: usize, request: SnapshotHeadRequest<'_>) -> Option<SnapshotHead> {
        let nonce = self.head_nonce.as_ref()?;
        let source_epoch = request.source_epoch.into();
        let binding = tuple_key(&[
            KeyPart::String(&source_epoch),
            KeyPart::String(self.session.id.as_lossless()),
            KeyPart::U64(limit as u64),
        ]);
        let key = hmac::Key::new(hmac::HMAC_SHA256, nonce);
        let token = encode_base64(hmac::sign(&key, &binding).as_ref());
        Some(SnapshotHead {
            unchanged: request.known.as_str() == Some(token.as_str()),
            token,
        })
    }

    fn present(
        &self,
        id: &session::Id,
        limit: usize,
        activity: &crate::generation_activity::Service,
        include_messages: bool,
    ) -> Result<SessionSnapshot, Error> {
        if limit == 0 {
            return Err(invalid_cursor());
        }
        let start = self.window.entries.len().saturating_sub(limit);
        let entries = &self.window.entries[start..];
        let boundary = self
            .session
            .revert
            .as_ref()
            .map(|revert| &revert.message_id);
        let generation_speed = if boundary.is_none()
            && let Some((model, live)) = activity.current(id)
        {
            let mut speed = self
                .selected_speed
                .as_ref()
                .or(self.generation_speed.as_ref())
                .filter(|speed| speed.model.as_ref() == Some(&model))
                .cloned()
                .unwrap_or_else(|| GenerationSpeedHistory {
                    live: None,
                    model: Some(model),
                    unreported_reason: None,
                    latest: None,
                    recent: Vec::new(),
                });
            speed.live =
                Some(GenerationLive::decode(&live).map_err(super::projector::record_error)?);
            Some(speed)
        } else if super::diagnostics::measured_assistant(
            entries.iter().map(|entry| &entry.entry.message),
            boundary,
        )
        .is_some()
        {
            self.generation_speed.clone()
        } else {
            None
        };
        let mut snapshot = SessionSnapshot {
            session: self.session.clone(),
            messages: Vec::new(),
            before: None,
            cursors: Vec::new(),
            watermark: self.watermark,
            generation_speed,
        };
        if include_messages {
            snapshot.messages = entries
                .iter()
                .map(|entry| entry.entry.message.clone())
                .collect();
            snapshot.cursors = self.window.cursors[start..].to_vec();
            snapshot.before = if start == 0 {
                self.window.before.clone()
            } else {
                snapshot.cursors.first().cloned()
            };
        }
        Ok(snapshot)
    }
}

fn text_bytes(text: &LosslessString) -> usize {
    text.as_str().map_or_else(|| 2 * text.len(), str::len)
}

fn json_heap_bytes(value: &JsonValue) -> usize {
    match value {
        JsonValue::String(text) => text_bytes(text),
        JsonValue::Array(values) => {
            values.capacity() * size_of::<JsonValue>()
                + values.iter().map(json_heap_bytes).sum::<usize>()
        }
        JsonValue::Object(fields) => object_heap_bytes(fields),
        _ => 0,
    }
}

fn object_heap_bytes(fields: &ycoding_schema::JsonObject) -> usize {
    fields
        .iter()
        .map(|(key, value)| {
            size_of::<(LosslessString, JsonValue)>() + text_bytes(key) + json_heap_bytes(value)
        })
        .sum()
}

fn header_heap_bytes(row: &tables::Session) -> usize {
    [
        Some(&row.id),
        Some(&row.project_id),
        Some(&row.directory),
        Some(&row.title),
        Some(&row.scope),
        row.workspace_id.as_ref(),
        row.parent_id.as_ref(),
        row.fork_session_id.as_ref(),
        row.fork_message_id.as_ref(),
        row.path.as_ref(),
        row.agent.as_ref(),
        row.daybreak.as_ref(),
        row.origin.as_ref(),
    ]
    .into_iter()
    .flatten()
    .map(text_bytes)
    .sum::<usize>()
        + 2 * [
            row.model.as_ref().map(|value| value.value()),
            row.revert.as_ref().map(|value| value.value()),
            row.permission.as_ref().map(|value| value.value()),
        ]
        .into_iter()
        .flatten()
        .map(json_heap_bytes)
        .sum::<usize>()
}

fn speed_heap_bytes(speed: &GenerationSpeedHistory) -> usize {
    let model_bytes = |model: &model::Ref| {
        text_bytes(&model.id)
            + text_bytes(&model.provider_id.0)
            + model.variant.as_ref().map_or(0, text_bytes)
            + model.profile.as_ref().map_or(0, |name| text_bytes(&name.0))
    };
    speed.model.as_ref().map_or(0, &model_bytes)
        + speed.unreported_reason.as_ref().map_or(0, text_bytes)
        + speed.recent.capacity() * size_of::<GenerationSpeed>()
        + speed
            .recent
            .iter()
            .chain(speed.latest.iter())
            .map(|speed| model_bytes(&speed.model))
            .sum::<usize>()
}

fn speed_for_model(
    snapshot: &Snapshot,
    id: &session::Id,
    model: &model::Ref,
) -> Result<Option<GenerationSpeedHistory>, Error> {
    let mut records = super::provider_request::recent_steps_in(snapshot, id, Some(model), None)?;
    records.push((model.clone(), None));
    Ok(super::diagnostics::generation_speed(&records))
}

fn snapshot_session(snapshot: &Snapshot, id: &session::Id) -> Result<tables::Session, Error> {
    snapshot
        .get::<SessionTable>(&key(id.as_lossless()))?
        .ok_or(Error::Domain {
            kind: "not_found",
            message: "Session not found",
        })
}

fn snapshot_watermark(snapshot: &Snapshot, id: &session::Id) -> Result<Option<i64>, Error> {
    let sequence = tables::latest_sequence(snapshot, id.as_lossless())?;
    Ok((sequence >= 0).then_some(sequence))
}

impl Service {
    pub fn snapshot(
        &self,
        id: &session::Id,
        limit: usize,
        before: Option<&str>,
        activity: &crate::generation_activity::Service,
    ) -> Result<SessionSnapshot, Error> {
        Self::snapshot_in(&self.client.snapshot()?, id, limit, before, Some(activity))
    }

    pub async fn snapshot_staged_async(
        &self,
        id: &session::Id,
        limit: usize,
        before: Option<&str>,
        activity: &crate::generation_activity::Service,
    ) -> Result<SessionSnapshot, Error> {
        self.snapshot_conditional_async(id, limit, before, activity, None)
            .await
            .map(|(snapshot, _)| snapshot)
    }

    pub async fn snapshot_conditional_async(
        &self,
        id: &session::Id,
        limit: usize,
        before: Option<&str>,
        activity: &crate::generation_activity::Service,
        request: Option<SnapshotHeadRequest<'_>>,
    ) -> Result<(SessionSnapshot, Option<SnapshotHead>), Error> {
        if before.is_some() || limit > SNAPSHOT_WINDOW {
            let (store, id, before, activity) = (
                self.clone(),
                id.clone(),
                before.map(str::to_owned),
                activity.clone(),
            );
            return crate::exec::spawn_read_blocking(move || {
                store.snapshot(&id, limit, before.as_deref(), &activity)
            })
            .await
            .map_err(|_| Error::Closed)?
            .map(|snapshot| (snapshot, None));
        }
        let staged = self.pipeline.snapshot(id).await?;
        let head = request
            .filter(|_| self.pipeline.is_resident_snapshot(id, &staged))
            .and_then(|request| staged.head(limit, request));
        let include_messages = !head.as_ref().is_some_and(|head| head.unchanged);
        let snapshot = staged.present(id, limit, activity, include_messages)?;
        if let Some(head) = &head {
            record(
                Metric::TranscriptConditionalMatch,
                u64::from(head.unchanged),
                Outcome::Ok,
            );
        }
        Ok((snapshot, head))
    }

    fn snapshot_in(
        snapshot: &Snapshot,
        id: &session::Id,
        limit: usize,
        before: Option<&str>,
        activity: Option<&crate::generation_activity::Service>,
    ) -> Result<SessionSnapshot, Error> {
        let row = snapshot_session(snapshot, id)?;
        let window = window(
            snapshot,
            id,
            limit,
            before.map(|value| cursor(id, value)).transpose()?,
        )?;
        let watermark = snapshot_watermark(snapshot, id)?;
        let session = info::from_row(&row)?;
        let boundary = session.revert.as_ref().map(|revert| &revert.message_id);
        let mut generation_speed =
            if let Some(activity) = activity.filter(|_| before.is_none() && boundary.is_none()) {
                super::diagnostics::active_speed_for_session(snapshot, id, activity)?
            } else {
                None
            };
        if generation_speed.is_none()
            && super::diagnostics::measured_assistant(window.messages.iter(), boundary).is_some()
        {
            generation_speed = super::diagnostics::generation_speed_in(
                snapshot,
                id,
                boundary,
                session.model.as_ref(),
            )?;
        }
        Ok(SessionSnapshot {
            generation_speed,
            session,
            messages: window.messages,
            before: window.before,
            cursors: window.cursors,
            watermark,
        })
    }

    pub fn context(&self, id: &session::Id) -> Result<Vec<session_message::Info>, Error> {
        load(&self.client.snapshot()?, id)
    }

    pub fn transcript(&self, id: &session::Id) -> Result<Vec<session_message::Info>, Error> {
        transcript(&self.client.snapshot()?, id)
    }

    pub fn latest(
        &self,
        id: &session::Id,
        type_: &str,
    ) -> Result<Option<session_message::Info>, Error> {
        latest(&self.client.snapshot()?, id, type_)
    }

    pub fn recent(
        &self,
        id: &session::Id,
        limit: usize,
    ) -> Result<Vec<session_message::Info>, Error> {
        recent(&self.client.snapshot()?, id, limit)
    }

    pub fn unsettled_tool_messages(
        &self,
        id: &session::Id,
    ) -> Result<Vec<session_message::Info>, Error> {
        unsettled_tool_messages(&self.client.snapshot()?, id)
    }

    pub fn observation_state(&self, id: &session::Id) -> Result<ObservationState, Error> {
        observation_state(&self.client.snapshot()?, id)
    }
}

pub fn latest_compaction(snapshot: &Snapshot, id: &session::Id) -> Result<Option<i64>, Error> {
    let prefix = tuple_key(&[
        KeyPart::String(id.as_lossless()),
        KeyPart::String(&"compaction".into()),
    ]);
    let mut after = None;
    loop {
        let rows = snapshot.index_range::<MessageTable>(
            "session_message_session_type_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        if let Some(row) = rows.iter().find(|row| matches!(&row.record.data, JsonValue::Object(data) if data.get(&"status".into()) == Some(&JsonValue::String("completed".into())) && matches!(data.get(&"reason".into()), Some(JsonValue::String(_))) && matches!(data.get(&"summary".into()), Some(JsonValue::String(_))))) { return Ok(Some(row.record.seq)) }
        if rows.is_empty() {
            return Ok(None);
        }
        after = rows.last().map(|row| row.cursor.clone());
    }
}

pub fn load(snapshot: &Snapshot, id: &session::Id) -> Result<Vec<session_message::Info>, Error> {
    let floor = retained_floor(snapshot, id)?;
    let mut entries = entries(snapshot, id)?;
    if let Some(checkpoint) = floor.checkpoint {
        entries.insert(0, checkpoint_message(&checkpoint)?);
    }
    Ok(entries.into_iter().map(|entry| entry.message).collect())
}

pub fn entries(snapshot: &Snapshot, id: &session::Id) -> Result<Vec<Entry>, Error> {
    entries_after(snapshot, id, None)
}

/// Reads only rows with a sequence above `after`, so covered payloads stay undecoded.
pub(crate) fn entries_after(
    snapshot: &Snapshot,
    id: &session::Id,
    after: Option<i64>,
) -> Result<Vec<Entry>, Error> {
    let lower = lower_bound(snapshot, id, after)?;
    let mut after = None;
    let mut messages = Vec::new();
    loop {
        let rows = tables::messages(
            snapshot,
            id.as_lossless(),
            lower,
            Bound::Unbounded,
            IndexOrder::Ascending,
            after.as_ref(),
            128,
        )?;
        if rows.is_empty() {
            return Ok(messages);
        }
        after = rows.last().map(|row| row.cursor.clone());
        messages.extend(
            rows.iter()
                .map(|row| {
                    Ok(Entry {
                        seq: row.record.seq,
                        message: row.record.info()?,
                    })
                })
                .collect::<Result<Vec<_>, Error>>()?,
        );
    }
}

pub(crate) fn latest_seq(snapshot: &Snapshot, id: &session::Id) -> Result<Option<i64>, Error> {
    Ok(tables::messages(
        snapshot,
        id.as_lossless(),
        Bound::Unbounded,
        Bound::Unbounded,
        IndexOrder::Descending,
        None,
        1,
    )?
    .first()
    .map(|row| row.record.seq))
}

pub fn transcript(
    snapshot: &Snapshot,
    id: &session::Id,
) -> Result<Vec<session_message::Info>, Error> {
    let floor = retained_floor(snapshot, id)?;
    let mut entries = Vec::new();
    let mut after = None;
    loop {
        let rows = tables::messages(
            snapshot,
            id.as_lossless(),
            floor.lower,
            Bound::Unbounded,
            IndexOrder::Ascending,
            after.as_ref(),
            128,
        )?;
        let Some(last) = rows.last() else {
            break;
        };
        after = Some(last.cursor.clone());
        for row in rows {
            entries.push(Entry {
                seq: row.record.seq,
                message: row.record.info()?,
            });
        }
    }
    Ok(merge(
        entries,
        retained_notices(snapshot, id, &floor, floor.lower, None)?,
    )
    .into_iter()
    .map(|entry| entry.message)
    .collect())
}

fn retained_notices(
    snapshot: &Snapshot,
    id: &session::Id,
    floor: &Floor,
    lower: Bound<i64>,
    before: Option<i64>,
) -> Result<Vec<Entry>, Error> {
    let mut notices = floor
        .checkpoint
        .as_ref()
        .map(checkpoint_message)
        .transpose()?
        .into_iter()
        .collect::<Vec<_>>();
    notices.extend(super::instruction_state::notices(
        snapshot, id, lower, before,
    )?);
    Ok(notices)
}

fn merge<T: Borrow<Entry> + From<Entry>>(mut entries: Vec<T>, notices: Vec<Entry>) -> Vec<T> {
    let ids = entries
        .iter()
        .map(|entry| entry.borrow().message.id().clone())
        .collect::<BTreeSet<_>>();
    for notice in notices {
        if !ids.contains(notice.message.id()) {
            entries.push(notice.into());
        }
    }
    entries.sort_by_key(|entry| entry.borrow().seq);
    entries
}

pub fn window(
    snapshot: &Snapshot,
    id: &session::Id,
    limit: usize,
    before: Option<i64>,
) -> Result<Window, Error> {
    if !(1..=200).contains(&limit) {
        return Err(invalid_cursor());
    }
    let floor = retained_floor(snapshot, id)?;
    let upper = before.map_or(Bound::Unbounded, Bound::Excluded);
    let rows = tables::messages(
        snapshot,
        id.as_lossless(),
        floor.lower,
        upper,
        IndexOrder::Descending,
        None,
        limit,
    )?;
    let has_older = rows.len() == limit
        && !tables::message_cursors(
            snapshot,
            id.as_lossless(),
            floor.lower,
            upper,
            IndexOrder::Descending,
            rows.last().map(|row| &row.cursor),
            1,
        )?
        .is_empty();
    let entries = rows
        .into_iter()
        .rev()
        .map(|row| {
            Ok(Entry {
                seq: row.record.seq,
                message: row.record.info()?,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let window = finish_window(snapshot, id, limit, before, &floor, entries, has_older)?;
    Ok(Window {
        messages: window
            .entries
            .into_iter()
            .map(|entry| entry.message)
            .collect(),
        before: window.before,
        cursors: window.cursors,
    })
}

fn finish_window<T: Borrow<Entry> + From<Entry>>(
    snapshot: &Snapshot,
    id: &session::Id,
    limit: usize,
    before: Option<i64>,
    floor: &Floor,
    entries: Vec<T>,
    has_older: bool,
) -> Result<WindowEntries<T>, Error> {
    let oldest = entries.first().map(|entry| entry.borrow().seq);
    let lower = if has_older {
        oldest.map_or(floor.lower, Bound::Included)
    } else {
        floor.lower
    };
    let notices = retained_notices(snapshot, id, floor, lower, before)?
        .into_iter()
        .filter(|notice| {
            before.is_none_or(|before| notice.seq < before)
                && oldest.is_none_or(|oldest| notice.seq >= oldest || !has_older)
        })
        .collect();
    let mut entries = merge(entries, notices);
    let start = entries.len().saturating_sub(limit);
    if start > 0 {
        entries = entries.split_off(start);
    }
    let owner = owner(id);
    let cursors: Vec<_> = entries
        .iter()
        .map(|entry| encode_owner_cursor(&owner, entry.borrow().seq))
        .collect();
    Ok(WindowEntries {
        entries,
        before: (has_older || start > 0).then(|| cursors[0].clone()),
        cursors,
    })
}

fn owner(id: &session::Id) -> String {
    let utf8 = String::from_utf16_lossy(&id.as_lossless().code_units().collect::<Vec<_>>());
    ring::digest::digest(&ring::digest::SHA256, utf8.as_bytes()).as_ref()[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn encode_cursor(id: &session::Id, sequence: i64) -> String {
    encode_owner_cursor(&owner(id), sequence)
}

fn encode_owner_cursor(owner: &str, sequence: i64) -> String {
    encode_base64(format!("{owner}:{sequence}").as_bytes())
}

pub fn cursor(id: &session::Id, value: &str) -> Result<i64, Error> {
    if value.is_empty()
        || value.len() > 256
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(invalid_cursor());
    }
    let mut accumulator = 0u32;
    let mut bits = 0;
    let mut bytes = Vec::new();
    for byte in value.bytes() {
        let index = ALPHABET
            .iter()
            .position(|item| *item == byte)
            .ok_or_else(invalid_cursor)? as u32;
        accumulator = (accumulator << 6) | index;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((accumulator >> bits) as u8);
        }
    }
    if encode_base64(&bytes) != value {
        return Err(invalid_cursor());
    }
    let decoded = std::str::from_utf8(&bytes).map_err(|_| invalid_cursor())?;
    let (expected_owner, sequence) = decoded.split_once(':').ok_or_else(invalid_cursor)?;
    if expected_owner != owner(id)
        || sequence.is_empty()
        || (sequence.len() > 1 && sequence.starts_with('0'))
        || !sequence.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(invalid_cursor());
    }
    let sequence: i64 = sequence.parse().map_err(|_| invalid_cursor())?;
    if sequence > 9_007_199_254_740_991 {
        return Err(invalid_cursor());
    }
    Ok(sequence)
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode_base64(bytes: &[u8]) -> String {
    let mut output = String::new();
    let mut accumulator = 0u32;
    let mut bits = 0;
    for byte in bytes {
        accumulator = (accumulator << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 6 {
            bits -= 6;
            output.push(ALPHABET[((accumulator >> bits) & 63) as usize] as char);
        }
    }
    if bits > 0 {
        output.push(ALPHABET[((accumulator << (6 - bits)) & 63) as usize] as char);
    }
    output
}

fn invalid_cursor() -> Error {
    Error::Domain {
        kind: "invalid_cursor",
        message: "invalid Session history cursor or window limit",
    }
}

/// First sequence a read may touch: the completed legacy checkpoint, or just past `after`.
pub(crate) fn lower_bound(
    snapshot: &Snapshot,
    id: &session::Id,
    after: Option<i64>,
) -> Result<Bound<i64>, Error> {
    let checkpoint = super::history_pruning::checkpoint(snapshot, id)?;
    let floor = match checkpoint {
        Some(checkpoint) => Some(checkpoint.through.saturating_add(1)),
        None => latest_compaction(snapshot, id)?,
    };
    Ok(floor
        .into_iter()
        .chain(after.map(|after| after + 1))
        .max()
        .map_or(Bound::Unbounded, Bound::Included))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn type_rows(
    snapshot: &Snapshot,
    id: &session::Id,
    type_: &str,
    lower: Bound<i64>,
    upper: Bound<i64>,
    order: IndexOrder,
    after: Option<&IndexCursor>,
    limit: usize,
) -> Result<Vec<IndexEntry<Message>>, Error> {
    let type_ = LosslessString::from(type_);
    let prefix = tuple_key(&[KeyPart::String(id.as_lossless()), KeyPart::String(&type_)]);
    let bound = |bound: Bound<i64>| {
        bound.map(|seq| {
            tuple_key(&[
                KeyPart::String(id.as_lossless()),
                KeyPart::String(&type_),
                KeyPart::I64(seq),
            ])
        })
    };
    let (lower, upper) = (bound(lower), bound(upper));
    snapshot.index_range::<MessageTable>(
        "session_message_session_type_seq_idx",
        IndexQuery {
            lower: lower.as_ref().map(Vec::as_slice),
            upper: upper.as_ref().map(Vec::as_slice),
            prefix: Some(&prefix),
            order,
            after,
            limit,
        },
    )
}

pub fn latest(
    snapshot: &Snapshot,
    id: &session::Id,
    type_: &str,
) -> Result<Option<session_message::Info>, Error> {
    let lower = retained_floor(snapshot, id)?.lower;
    type_rows(
        snapshot,
        id,
        type_,
        lower,
        Bound::Unbounded,
        IndexOrder::Descending,
        None,
        1,
    )?
    .first()
    .map(|row| row.record.info())
    .transpose()
}

pub fn recent(
    snapshot: &Snapshot,
    id: &session::Id,
    limit: usize,
) -> Result<Vec<session_message::Info>, Error> {
    let lower = retained_floor(snapshot, id)?.lower;
    tables::messages(
        snapshot,
        id.as_lossless(),
        lower,
        Bound::Unbounded,
        IndexOrder::Descending,
        None,
        limit,
    )?
    .iter()
    .rev()
    .map(|row| row.record.info())
    .collect()
}

pub fn unsettled_tool_messages(
    snapshot: &Snapshot,
    id: &session::Id,
) -> Result<Vec<session_message::Info>, Error> {
    let lower = retained_floor(snapshot, id)?.lower;
    let mut after = None;
    let mut unsettled = Vec::new();
    loop {
        let rows = type_rows(
            snapshot,
            id,
            "assistant",
            lower,
            Bound::Unbounded,
            IndexOrder::Ascending,
            after.as_ref(),
            128,
        )?;
        if rows.is_empty() {
            return Ok(unsettled);
        }
        after = rows.last().map(|row| row.cursor.clone());
        for row in rows
            .iter()
            .filter(|row| has_unsettled_tool(&row.record.data))
        {
            unsettled.push(row.record.info()?);
        }
    }
}

fn has_unsettled_tool(data: &JsonValue) -> bool {
    let JsonValue::Object(data) = data else {
        return false;
    };
    let Some(JsonValue::Array(content)) = data.get(&"content".into()) else {
        return false;
    };
    content.iter().any(|part| {
        let JsonValue::Object(part) = part else {
            return false;
        };
        part.get(&"type".into()) == Some(&JsonValue::String("tool".into()))
            && matches!(
                part.get(&"state".into()),
                Some(JsonValue::Object(state))
                    if matches!(state.get(&"status".into()), Some(JsonValue::String(status))
                        if matches!(status.as_str(), Some("streaming" | "running")))
            )
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    SessionState,
    TeamView,
    StepLimit,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SessionState => "session-state",
            Self::TeamView => "team-view",
            Self::StepLimit => "step-limit",
        }
    }

    fn parse(value: &JsonValue) -> Option<Self> {
        match value {
            JsonValue::String(value) => match value.as_str()? {
                "session-state" => Some(Self::SessionState),
                "team-view" => Some(Self::TeamView),
                "step-limit" => Some(Self::StepLimit),
                _ => None,
            },
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObservationState {
    pub latest: Vec<(Source, LosslessString)>,
    pub present: Vec<Source>,
}

impl ObservationState {
    pub fn text(&self, source: Source) -> Option<&LosslessString> {
        self.latest
            .iter()
            .find(|(candidate, _)| *candidate == source)
            .map(|(_, text)| text)
    }

    pub fn has(&self, source: Source) -> bool {
        self.present.contains(&source)
    }
}

/// Newest trusted text per observation source, found by paging observation-bearing
/// rows newest-first through the model-visible window instead of loading history.
pub fn observation_state(snapshot: &Snapshot, id: &session::Id) -> Result<ObservationState, Error> {
    let plan = Plan::read(snapshot, id)?;
    let lower = lower_bound(snapshot, id, plan.floor())?;
    let mut state = ObservationState::default();
    let mut before = None;
    while state.latest.len() < OBSERVATION_SOURCES {
        let upper = before.map_or(Bound::Unbounded, Bound::Excluded);
        let mut rows = Vec::new();
        let mut full = false;
        for type_ in ["system", "synthetic"] {
            let page = type_rows(
                snapshot,
                id,
                type_,
                lower,
                upper,
                IndexOrder::Descending,
                None,
                OBSERVATION_PAGE,
            )?;
            full |= page.len() == OBSERVATION_PAGE;
            rows.extend(page.into_iter().map(|row| row.record));
        }
        rows.sort_by_key(|row| std::cmp::Reverse(row.seq));
        let exhausted = !full && rows.len() <= OBSERVATION_PAGE;
        rows.truncate(OBSERVATION_PAGE);
        before = rows.last().map(|row| row.seq);
        let selected = rows
            .iter()
            .filter(|row| observation_source(&row.data).is_some())
            .map(|row| {
                Ok(Entry {
                    seq: row.seq,
                    message: row.info()?,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let mut visible = plan.visible(selected);
        visible.sort_by_key(|entry| std::cmp::Reverse(entry.seq));
        for entry in &visible {
            let Some((source, id_, text)) = candidate(&entry.message) else {
                continue;
            };
            if !state.present.contains(&source) {
                state.present.push(source);
            }
            if state.text(source).is_none() && trusted(snapshot, id, id_, source, text)? {
                state.latest.push((source, text.clone()));
            }
        }
        if exhausted {
            break;
        }
    }
    Ok(state)
}

fn observation_source(data: &JsonValue) -> Option<Source> {
    let JsonValue::Object(data) = data else {
        return None;
    };
    let Some(JsonValue::Object(metadata)) = data.get(&"metadata".into()) else {
        return None;
    };
    Source::parse(metadata.get(&"contextSource".into())?)
}

fn candidate(
    message: &session_message::Info,
) -> Option<(Source, &session_message::Id, &LosslessString)> {
    let (metadata, id, text, description) = match message {
        session_message::Info::System(message) => {
            (&message.metadata, &message.id, &message.text, None)
        }
        session_message::Info::Synthetic(message) => (
            &message.metadata,
            &message.id,
            &message.text,
            message.description.as_ref(),
        ),
        _ => return None,
    };
    let source = Source::parse(metadata.as_ref()?.get(&"contextSource".into())?)?;
    let team = source == Source::TeamView;
    let is_synthetic = matches!(message, session_message::Info::Synthetic(_));
    if team != is_synthetic {
        return None;
    }
    if team && description.and_then(|value| value.as_str()) != Some("TeamView update") {
        return None;
    }
    Some((source, id, text))
}

fn trusted(
    snapshot: &Snapshot,
    session: &session::Id,
    message: &session_message::Id,
    source: Source,
    text: &LosslessString,
) -> Result<bool, Error> {
    let Some(suffix) = message
        .as_lossless()
        .to_utf8()
        .ok()
        .and_then(|id| id.strip_prefix("msg_").map(str::to_owned))
    else {
        return Ok(false);
    };
    let Some(event) = snapshot.get::<EventTable>(&key(&format!("evt_{suffix}").into()))? else {
        return Ok(false);
    };
    let JsonValue::Object(data) = &event.data else {
        return Ok(false);
    };
    Ok(event.aggregate_id == *session.as_lossless()
        && event.type_.as_str() == Some("session.context.observed.1")
        && data.get(&"source".into()) == Some(&JsonValue::String(source.as_str().into()))
        && data.get(&"text".into()) == Some(&JsonValue::String(text.clone())))
}
