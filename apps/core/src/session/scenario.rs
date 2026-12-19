use super::{
    key,
    projector::{append, random_event_id},
    store::Service,
};
use std::ops::Bound;
use ycoding_schema::{
    JsonObject, JsonValue, LosslessString, ObjectEncoder, domain, parse_json, session,
    session_message, stringify_json,
};
use ycoding_store::{
    Error, Write,
    resources::{KvTable, remove_kv_prefix, set_kv},
    session::{Document, Event, MessageTable, NewEvent, SessionTable},
};

pub const MAX_ENTRIES: usize = 24;
pub const MAX_BYTES: usize = 16_384;
pub const MAX_BLOCKS: usize = 256;
const PREFIX: &str = "session-scenario:";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Save,
    Fork,
    Restore,
}

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Self::Save => "save",
            Self::Fork => "fork",
            Self::Restore => "restore",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: LosslessString,
    pub action: LosslessString,
    pub from: Option<LosslessString>,
    pub label: LosslessString,
    pub revision: u64,
    pub content: LosslessString,
    pub created: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub message: LosslessString,
    pub part: u64,
    pub block: LosslessString,
    pub head: u64,
    pub current: Option<LosslessString>,
    pub entries: Vec<Entry>,
}

pub struct Request {
    pub message: session_message::Id,
    pub part: u64,
    pub block: LosslessString,
    pub id: LosslessString,
    pub action: Action,
    pub from: Option<LosslessString>,
    pub label: LosslessString,
    pub revision: u64,
    pub content: Option<LosslessString>,
    pub expected_head: Option<u64>,
}

#[derive(Debug)]
pub enum Outcome {
    Saved {
        entry: Entry,
        head: u64,
        current: Option<LosslessString>,
    },
    MessageNotFound,
    Conflict(String),
    Count,
    Bytes,
    Invalid(&'static str),
}

fn quoted(value: &LosslessString) -> String {
    stringify_json(&JsonValue::String(value.clone()))
}

fn session_prefix(session: &LosslessString) -> LosslessString {
    format!("{PREFIX}{}:", quoted(session)).into()
}

fn message_prefix(session: &LosslessString, message: &LosslessString) -> LosslessString {
    format!("{PREFIX}{}:{}:", quoted(session), quoted(message)).into()
}

fn block_key(
    session: &LosslessString,
    message: &LosslessString,
    part: u64,
    block: &LosslessString,
) -> LosslessString {
    format!(
        "{PREFIX}{}:{}:{part:03}:{}",
        quoted(session),
        quoted(message),
        quoted(block)
    )
    .into()
}

pub(crate) fn retire_session(tx: &mut Write<'_>, session: &LosslessString) -> Result<(), Error> {
    remove_kv_prefix(tx, &session_prefix(session))
}

fn text(object: &JsonObject, name: &str) -> Option<LosslessString> {
    match object.get(&name.into())? {
        JsonValue::String(value) => Some(value.clone()),
        _ => None,
    }
}

fn count(object: &JsonObject, name: &str) -> Option<u64> {
    match object.get(&name.into())? {
        JsonValue::Number(value)
            if *value >= 0.0 && value.fract() == 0.0 && *value <= 9_007_199_254_740_991.0 =>
        {
            Some(*value as u64)
        }
        _ => None,
    }
}

fn entry_from(value: &JsonValue) -> Option<Entry> {
    let JsonValue::Object(object) = value else {
        return None;
    };
    Some(Entry {
        id: text(object, "id")?,
        action: text(object, "action")?,
        from: text(object, "from"),
        label: text(object, "label")?,
        revision: count(object, "revision")?,
        content: text(object, "content")?,
        created: count(object, "created")? as i64,
    })
}

fn entry_json(entry: &Entry) -> JsonValue {
    ObjectEncoder::new()
        .field("id", &entry.id)
        .field("action", &entry.action)
        .optional("from", &entry.from)
        .field("label", &entry.label)
        .field("revision", &(entry.revision as f64))
        .field("content", &entry.content)
        .field("created", &(entry.created as f64))
        .finish()
}

fn block_from(value: &JsonValue) -> Option<Block> {
    let JsonValue::Object(object) = value else {
        return None;
    };
    let JsonValue::Array(entries) = object.get(&"entries".into())? else {
        return None;
    };
    Some(Block {
        message: text(object, "messageID")?,
        part: count(object, "part")?,
        block: text(object, "blockID")?,
        head: count(object, "head")?,
        current: text(object, "current"),
        entries: entries.iter().map(entry_from).collect::<Option<_>>()?,
    })
}

fn block_json(block: &Block) -> JsonValue {
    ObjectEncoder::new()
        .field("messageID", &block.message)
        .field("part", &(block.part as f64))
        .field("blockID", &block.block)
        .field("head", &(block.head as f64))
        .optional("current", &block.current)
        .field(
            "entries",
            &JsonValue::Array(block.entries.iter().map(entry_json).collect()),
        )
        .finish()
}

fn entries_bytes(entries: &[Entry]) -> usize {
    stringify_json(&JsonValue::Array(entries.iter().map(entry_json).collect())).len()
}

fn valid_content(content: &LosslessString) -> bool {
    content.as_str().is_some_and(|text| {
        text.len() <= MAX_BYTES && matches!(parse_json(text), Ok(JsonValue::Object(_)))
    })
}

fn stored(tx: &mut Write<'_>, record: &LosslessString) -> Result<Option<Block>, Error> {
    Ok(tx
        .get::<KvTable>(&key(record))?
        .and_then(|row| block_from(row.value.value())))
}

fn blocks_held(tx: &mut Write<'_>, session: &LosslessString) -> Result<usize, Error> {
    let prefix = session_prefix(session);
    let units: Vec<u16> = prefix.code_units().collect();
    let start = key(&prefix);
    let mut held = 0;
    let mut cursor: Option<Vec<u8>> = None;
    loop {
        let page = tx.scan::<KvTable>(
            cursor
                .as_deref()
                .map_or(Bound::Included(start.as_slice()), Bound::Excluded),
            Bound::Unbounded,
            128,
        )?;
        for row in &page {
            if !row
                .key
                .code_units()
                .take(units.len())
                .eq(units.iter().copied())
            {
                return Ok(held);
            }
            held += 1;
            if held >= MAX_BLOCKS {
                return Ok(held);
            }
        }
        match page.last() {
            Some(last) if page.len() == 128 => {
                cursor = Some(<KvTable as ycoding_store::TableSpec>::primary_key(last));
            }
            _ => return Ok(held),
        }
    }
}

fn same_request(found: &Entry, request: &Request, source: Option<&Entry>) -> bool {
    found.action.as_str() == Some(request.action.name())
        && found.from == request.from
        && found.label == request.label
        && match source {
            Some(source) => found.content == source.content && found.revision == source.revision,
            None => {
                request.content.as_ref() == Some(&found.content)
                    && found.revision == request.revision
            }
        }
}

impl Service {
    pub async fn save_scenario(
        &self,
        session_id: &session::Id,
        request: Request,
        now: i64,
    ) -> Result<Outcome, Error> {
        let session = session_id.as_lossless().clone();
        let event_id = random_event_id()?;
        self.client
            .submit(move |tx| {
                if tx.get::<SessionTable>(&key(&session))?.is_none() {
                    return Err(Error::Domain {
                        kind: "not_found",
                        message: "Session not found",
                    });
                }
                let owned = tx
                    .get::<MessageTable>(&key(request.message.as_lossless()))?
                    .is_some_and(|row| {
                        row.session_id == session && row.type_.as_str() == Some("assistant")
                    });
                if !owned {
                    return Ok(Outcome::MessageNotFound);
                }
                let message = request.message.as_lossless().clone();
                let record = block_key(&session, &message, request.part, &request.block);
                let existing = stored(tx, &record)?;
                if existing.is_none() && blocks_held(tx, &session)? >= MAX_BLOCKS {
                    return Ok(Outcome::Count);
                }
                let mut block = existing.unwrap_or_else(|| Block {
                    message: message.clone(),
                    part: request.part,
                    block: request.block.clone(),
                    head: 0,
                    current: None,
                    entries: Vec::new(),
                });
                let known = request
                    .from
                    .as_ref()
                    .and_then(|from| block.entries.iter().find(|entry| &entry.id == from))
                    .cloned();
                let source = known.clone().filter(|_| request.action != Action::Save);
                if let Some(found) = block.entries.iter().find(|entry| entry.id == request.id) {
                    return Ok(if same_request(found, &request, source.as_ref()) {
                        Outcome::Saved {
                            entry: found.clone(),
                            head: block.head,
                            current: block.current.clone(),
                        }
                    } else {
                        Outcome::Conflict("Scenario ID already holds different content".into())
                    });
                }
                let (content, revision) = match request.action {
                    Action::Save => {
                        if request.from.is_some() && known.is_none() {
                            return Ok(Outcome::Invalid("unknown source scenario"));
                        }
                        let Some(content) = request.content.clone() else {
                            return Ok(Outcome::Invalid("save needs content"));
                        };
                        (content, request.revision)
                    }
                    Action::Fork | Action::Restore => {
                        if request.expected_head.is_none() {
                            return Ok(Outcome::Invalid("fork and restore need expectedHead"));
                        }
                        let Some(source) = &source else {
                            return Ok(Outcome::Invalid("unknown source scenario"));
                        };
                        (source.content.clone(), source.revision)
                    }
                };
                if request.expected_head.is_some_and(|head| head != block.head) {
                    return Ok(Outcome::Conflict(format!(
                        "Scenario head is {}",
                        block.head
                    )));
                }
                if !valid_content(&content) {
                    return Ok(Outcome::Invalid("content is not a bounded JSON object"));
                }
                let entry = Entry {
                    id: request.id.clone(),
                    action: request.action.name().into(),
                    from: request.from.clone(),
                    label: request.label.clone(),
                    revision,
                    content,
                    created: now,
                };
                if block.entries.len() >= MAX_ENTRIES {
                    return Ok(Outcome::Count);
                }
                block.entries.push(entry.clone());
                if entries_bytes(&block.entries) > MAX_BYTES {
                    return Ok(Outcome::Bytes);
                }
                let head = block.head + 1;
                append(
                    tx,
                    &NewEvent {
                        id: event_id.as_lossless().clone(),
                        aggregate_id: session.clone(),
                        created: now,
                        type_: "session.scenario.saved.1".into(),
                        data: ObjectEncoder::new()
                            .field("sessionID", &session)
                            .field("messageID", &message)
                            .field("part", &(request.part as f64))
                            .field("blockID", &request.block)
                            .field("entry", &entry_json(&entry))
                            .field("head", &(head as f64))
                            .field("current", &entry.id)
                            .finish(),
                    },
                )?;
                Ok(Outcome::Saved {
                    current: Some(entry.id.clone()),
                    entry,
                    head,
                })
            })?
            .await
    }

    pub async fn scenarios(
        &self,
        session_id: &session::Id,
        message: Option<&LosslessString>,
        limit: usize,
    ) -> Result<(Vec<Block>, bool), Error> {
        let client = self.client.clone();
        let session = session_id.as_lossless().clone();
        let message = message.cloned();
        crate::exec::spawn_blocking(move || {
            let snapshot = client.snapshot()?;
            if snapshot.get::<SessionTable>(&key(&session))?.is_none() {
                return Err(Error::Domain {
                    kind: "not_found",
                    message: "Session not found",
                });
            }
            read_blocks(&snapshot, &session, message.as_ref(), limit)
        })
        .await
        .map_err(|_| Error::Rejected("scenario read worker unavailable"))?
    }
}

fn read_blocks(
    snapshot: &ycoding_store::Snapshot,
    session: &LosslessString,
    message: Option<&LosslessString>,
    limit: usize,
) -> Result<(Vec<Block>, bool), Error> {
    let prefix = message.map_or_else(
        || session_prefix(session),
        |message| message_prefix(session, message),
    );
    let units: Vec<u16> = prefix.code_units().collect();
    let start = key(&prefix);
    let mut blocks = Vec::new();
    let mut cursor: Option<Vec<u8>> = None;
    loop {
        let page = snapshot.scan::<KvTable>(
            cursor
                .as_deref()
                .map_or(Bound::Included(start.as_slice()), Bound::Excluded),
            Bound::Unbounded,
            128,
        )?;
        let mut last = None;
        for row in &page {
            if !row
                .key
                .code_units()
                .take(units.len())
                .eq(units.iter().copied())
            {
                return Ok((blocks, false));
            }
            if blocks.len() == limit {
                return Ok((blocks, true));
            }
            last = Some(<KvTable as ycoding_store::TableSpec>::primary_key(row));
            blocks.extend(block_from(row.value.value()));
        }
        if page.len() < 128 || last.is_none() {
            return Ok((blocks, false));
        }
        cursor = last;
    }
}

pub(crate) fn apply(tx: &mut Write<'_>, event: &Event) -> Result<(), Error> {
    let rejected = Error::Rejected("invalid scenario event");
    let JsonValue::Object(data) = &event.data else {
        return Err(rejected);
    };
    let (Some(session), Some(message), Some(part), Some(block), Some(head)) = (
        text(data, "sessionID"),
        text(data, "messageID"),
        count(data, "part"),
        text(data, "blockID"),
        count(data, "head"),
    ) else {
        return Err(rejected);
    };
    let Some(entry) = data.get(&"entry".into()).and_then(entry_from) else {
        return Err(rejected);
    };
    let record = block_key(&session, &message, part, &block);
    let mut stored = stored(tx, &record)?.unwrap_or(Block {
        message,
        part,
        block,
        head: 0,
        current: None,
        entries: Vec::new(),
    });
    if stored.entries.iter().any(|known| known.id == entry.id) {
        return Ok(());
    }
    stored.head = head;
    stored.current = text(data, "current");
    stored.entries.push(entry);
    set_kv(
        tx,
        &record,
        &Document::<domain::Json>::new(block_json(&stored))?,
        event.created,
    )
}
