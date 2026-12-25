use super::{
    cow_btree::CowBTreeMap,
    key,
    projector::record_error,
    read_json::{field, text},
    store::Service,
};
use std::{collections::BTreeSet, ops::Bound, sync::Arc};
use ycoding_schema::{
    DecodeError, DomainDecode, DomainEncode, JsonValue, LosslessString, ObjectEncoder,
    schema::NonNegativeInt,
    session,
    session_captured_changes::{self, Input, InputType},
    session_message,
};
use ycoding_store::{
    Error, IndexOrder, IndexQuery, KeyPart, Snapshot,
    session::{
        Message, MessageTable, SessionTable,
        captured::{self, Unproven, unstored_write},
    },
    tuple_key,
};

const MAX_LIMIT: usize = 200;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const PAGE: usize = 128;
const FILE_TOOLS: [&str; 4] = ["edit", "write", "patch", "apply_patch"];
const SUBAGENT: &str = "subagent";
const SUBAGENT_CONTROL: &str = "subagent_control";
const CAPTURED_INDEX: &str = "session_message_captured_idx";
const SEQUENCE_INDEX: &str = "session_message_session_seq_idx";

#[derive(Debug)]
pub struct MessageDecodeError {
    pub message_id: LosslessString,
    source: DecodeError,
}

impl std::fmt::Display for MessageDecodeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("failed to decode captured change input")
    }
}

impl std::error::Error for MessageDecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

#[derive(Clone, Default)]
pub struct Attribution {
    pub position: Option<u64>,
    rows: CowBTreeMap<i64, (Arc<Input>, usize)>,
    bytes: usize,
}

impl Attribution {
    pub fn items(&self) -> impl Iterator<Item = &Arc<Input>> {
        self.rows.values().map(|(input, _)| input)
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn same_inputs(&self, prior: &Self) -> bool {
        self.rows.len() == prior.rows.len()
            && self.rows.iter().zip(prior.rows.iter()).all(
                |((seq, (input, _)), (old_seq, (old, _)))| {
                    seq == old_seq && (Arc::ptr_eq(input, old) || input == old)
                },
            )
    }

    fn remove(&mut self, seq: i64) {
        if let Some((_, charge)) = self.rows.remove(&seq) {
            self.bytes -= charge;
        }
    }

    fn put(&mut self, seq: i64, value: Input, budget: usize) -> Result<(), Error> {
        if self.rows.get(&seq).is_some_and(|(old, _)| **old == value) {
            return Ok(());
        }
        self.remove(seq);
        let charge = size_of::<Input>() * 2 + value.encode().heap_bytes();
        self.bytes = self.bytes.saturating_add(charge);
        if self.bytes > budget {
            return Err(Error::Domain {
                kind: "captured_limit",
                message: "Captured change read exceeds byte budget",
            });
        }
        self.rows.insert(seq, (Arc::new(value), charge));
        Ok(())
    }

    fn absorb(
        &mut self,
        snapshot: &Snapshot,
        id: &session::Id,
        row: &Message,
        next_user: &mut Option<i64>,
        budget: usize,
    ) -> Result<(), Error> {
        let record = decode(row)?;
        if record.kind == InputType::Assistant && next_user.is_some_and(|next| row.seq >= next) {
            *next_user = self.position(snapshot, id, row.seq, budget)?;
        }
        self.put(row.seq, record, budget)
    }

    fn position(
        &mut self,
        snapshot: &Snapshot,
        id: &session::Id,
        seq: i64,
        budget: usize,
    ) -> Result<Option<i64>, Error> {
        if let Some((start, user)) =
            boundary(snapshot, id, "user", IndexOrder::Descending, Some(seq))?
        {
            self.put(start, user, budget)?;
        }
        let next =
            boundary(snapshot, id, "user", IndexOrder::Ascending, Some(seq))?.map(|(seq, _)| seq);
        if let Some((end, placement)) =
            boundary(snapshot, id, "assistant", IndexOrder::Descending, next)?
            && end > seq
            && !self.rows.contains_key(&end)
        {
            self.put(end, placement, budget)?;
        }
        Ok(next)
    }

    fn scan_writes(
        &mut self,
        snapshot: &Snapshot,
        id: &session::Id,
        budget: usize,
    ) -> Result<Option<Vec<i64>>, Error> {
        let prefix = tuple_key(&[
            KeyPart::String(id.as_lossless()),
            KeyPart::String(&LosslessString::from("assistant")),
        ]);
        let mut writes = Vec::new();
        let mut complete = true;
        let mut next_user = Some(i64::MIN);
        let mut after = None;
        loop {
            let page = crate::skip::index_page::<MessageTable>(
                snapshot,
                "session_message_session_type_seq_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: after.as_ref(),
                    limit: PAGE,
                },
                STAGE,
            )?;
            complete &= page.skipped == 0;
            for row in page.records.iter().filter(|row| unstored_write(row)) {
                writes.push(row.seq);
                self.absorb(snapshot, id, row, &mut next_user, budget)?;
            }
            after = page.next;
            if after.is_none() {
                return Ok(complete.then_some(writes));
            }
        }
    }

    fn recorded_writes(
        &mut self,
        snapshot: &Snapshot,
        id: &session::Id,
        budget: usize,
    ) -> Result<(), Error> {
        let mut next_user = Some(i64::MIN);
        let mut after = None;
        loop {
            let page = captured::writes(snapshot, id.as_lossless(), after, PAGE)?;
            let Some(&last) = page.last() else {
                return Ok(());
            };
            for seq in page {
                if let Some(row) = exact(snapshot, id, SEQUENCE_INDEX, seq)?.filter(unstored_write)
                {
                    self.absorb(snapshot, id, &row, &mut next_user, budget)?;
                }
            }
            after = Some(last);
        }
    }

    fn refresh(
        &mut self,
        snapshot: &Snapshot,
        id: &session::Id,
        dirty: &BTreeSet<i64>,
        budget: usize,
    ) -> Result<(), Error> {
        let mut ranges = Vec::<(i64, Option<i64>)>::new();
        for &seq in dirty {
            let start = boundary(snapshot, id, "user", IndexOrder::Descending, Some(seq))?
                .map_or(i64::MIN, |(seq, _)| seq);
            let end = boundary(snapshot, id, "user", IndexOrder::Ascending, Some(seq))?
                .map(|(seq, _)| seq);
            if let Some((_, last)) = ranges.last_mut()
                && last.is_none_or(|upper| upper >= start)
            {
                *last = end;
            } else {
                ranges.push((start, end));
            }
        }
        for &(start, end) in &ranges {
            let obsolete = self
                .rows
                .range((
                    Bound::Included(start),
                    end.map_or(Bound::Unbounded, Bound::Excluded),
                ))
                .filter_map(|(&seq, (row, _))| {
                    (row.kind == InputType::User
                        || row.kind == InputType::Assistant && row.content.is_none())
                    .then_some(seq)
                })
                .collect::<Vec<_>>();
            for seq in obsolete {
                self.remove(seq);
            }
        }
        for &seq in dirty {
            let row = match exact(snapshot, id, CAPTURED_INDEX, seq)? {
                Some(row) => Some(row),
                None => exact(snapshot, id, SEQUENCE_INDEX, seq)?.filter(unstored_write),
            };
            if let Some(row) = row {
                self.put(seq, decode(&row)?, budget)?;
            } else {
                self.remove(seq);
            }
        }
        for (start, end) in ranges {
            let mut current = Some(start);
            while let Some(lower) = current {
                let Some(seq) = self
                    .rows
                    .range((
                        Bound::Included(lower),
                        end.map_or(Bound::Unbounded, Bound::Excluded),
                    ))
                    .find_map(|(&seq, (input, _))| {
                        (input.kind == InputType::Assistant).then_some(seq)
                    })
                else {
                    break;
                };
                current = self.position(snapshot, id, seq, budget)?;
                if current == end {
                    break;
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct CursorDigest(ring::digest::Context);

impl CursorDigest {
    pub fn new(owner: &str) -> Self {
        let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
        digest.update(owner.as_bytes());
        digest.update(b"[");
        Self(digest)
    }
    pub fn push(&mut self, json: &str, first: bool) {
        if !first {
            self.0.update(b",");
        }
        self.0.update(json.as_bytes());
    }
    pub fn finish(mut self) -> String {
        self.0.update(b"]");
        self.0
            .finish()
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

impl Service {
    pub fn captured_attribution(
        &self,
        id: &session::Id,
        budget: usize,
        previous: Option<(&Attribution, &BTreeSet<i64>)>,
    ) -> Result<Attribution, Error> {
        let snapshot = self.client.snapshot()?;
        let prefix = key(id.as_lossless());
        let Some(session) = snapshot.get::<SessionTable>(&prefix)? else {
            return Err(Error::Domain {
                kind: "not_found",
                message: "Session not found",
            });
        };
        let mut result = Attribution::default();
        if let Some((prior, dirty)) = previous {
            result = prior.clone();
            result.refresh(&snapshot, id, dirty, budget)?;
        } else {
            let mut next_user = Some(i64::MIN);
            let mut after = None;
            loop {
                let page = crate::skip::index_page::<MessageTable>(
                    &snapshot,
                    CAPTURED_INDEX,
                    IndexQuery {
                        lower: Bound::Unbounded,
                        upper: Bound::Unbounded,
                        prefix: Some(&prefix),
                        order: IndexOrder::Ascending,
                        after: after.as_ref(),
                        limit: PAGE,
                    },
                    STAGE,
                )?;
                for row in page.records {
                    result.absorb(&snapshot, id, &row, &mut next_user, budget)?;
                }
                after = page.next;
                if after.is_none() {
                    break;
                }
            }
            match captured::unproven(&snapshot, id.as_lossless(), session.time_created)? {
                Some(unproven) => {
                    if let Some(writes) = result.scan_writes(&snapshot, id, budget)? {
                        self.fill(unproven, writes);
                    }
                }
                None => result.recorded_writes(&snapshot, id, budget)?,
            }
        }
        if let Some((seq, user)) = boundary(&snapshot, id, "user", IndexOrder::Ascending, None)? {
            result.put(seq, user, budget)?;
        }
        result.position = snapshot.projection_position();
        Ok(result)
    }

    fn fill(&self, unproven: Unproven, writes: Vec<i64>) {
        let client = self.client.clone();
        crate::exec::spawn_blocking(move || {
            let filled = (|| -> Result<(), Error> {
                for batch in writes.chunks(PAGE) {
                    if !unproven.record(&client, batch)? {
                        return Ok(());
                    }
                }
                unproven.prove(&client)?;
                Ok(())
            })();
            if let Err(error) = filled {
                tracing::warn!(%error, "captured write rows could not be recorded");
            }
        })
        .detach();
    }

    pub fn captured_inputs(
        &self,
        id: &session::Id,
        after: Option<i64>,
        limit: usize,
    ) -> Result<session_captured_changes::Page, Error> {
        if !(1..=MAX_LIMIT).contains(&limit)
            || after.is_some_and(|after| !(0..=MAX_SAFE_INTEGER).contains(&after))
        {
            return Err(Error::Rejected("Invalid captured input page"));
        }
        let snapshot = self.client.snapshot()?;
        if snapshot
            .get::<SessionTable>(&key(id.as_lossless()))?
            .is_none()
        {
            return Err(Error::Domain {
                kind: "not_found",
                message: "Session not found",
            });
        }
        let mut rows = Vec::new();
        for kind in ["user", "synthetic", "assistant"] {
            for cursor in typed(&snapshot, id, kind, IndexOrder::Ascending, after, limit + 1)? {
                rows.push((sequence(&cursor.logical_key)?, cursor.primary_key));
            }
        }
        rows.sort_unstable_by_key(|row| row.0);
        let next = (rows.len() > limit).then(|| rows[limit - 1].0);
        let data = rows
            .into_iter()
            .take(limit)
            .filter_map(|(seq, primary)| {
                let row = match snapshot.get::<MessageTable>(&primary) {
                    Ok(row) => row,
                    Err(error) if error.stops_start() => return Some(Err(error)),
                    Err(_) => {
                        report(&primary, crate::skip::UNREADABLE);
                        return None;
                    }
                };
                let Some(row) = row else {
                    return Some(Err(Error::Incompatible("missing captured input")));
                };
                if row.seq != seq
                    || &row.session_id != id.as_lossless()
                    || !matches!(row.type_.as_str(), Some("user" | "assistant" | "synthetic"))
                {
                    return Some(Err(Error::Incompatible("inconsistent captured input")));
                }
                Some(decode(&row))
            })
            .collect::<Result<_, Error>>()?;
        Ok(session_captured_changes::Page {
            data,
            next: next
                .map(NonNegativeInt::new)
                .transpose()
                .map_err(record_error)?,
        })
    }
}

fn exact(
    snapshot: &Snapshot,
    id: &session::Id,
    index: &'static str,
    seq: i64,
) -> Result<Option<Message>, Error> {
    let exact = tuple_key(&[KeyPart::String(id.as_lossless()), KeyPart::I64(seq)]);
    crate::skip::index_page::<MessageTable>(
        snapshot,
        index,
        IndexQuery {
            lower: Bound::Included(&exact),
            upper: Bound::Included(&exact),
            prefix: None,
            order: IndexOrder::Ascending,
            after: None,
            limit: 1,
        },
        STAGE,
    )
    .map(|mut page| page.records.pop())
}

pub fn changed_message(key: &[u8]) -> Option<(LosslessString, i64)> {
    let (owner, _) = key.split_last_chunk::<9>()?;
    Some((super::index::decode_string_key(owner)?, sequence(key).ok()?))
}

fn sequence(key: &[u8]) -> Result<i64, Error> {
    let bytes = key
        .last_chunk::<8>()
        .ok_or(Error::Incompatible("captured message sequence"))?;
    Ok(i64::from_be_bytes(*bytes) ^ i64::MIN)
}

fn typed(
    snapshot: &Snapshot,
    session: &session::Id,
    kind: &str,
    order: IndexOrder,
    exclusive: Option<i64>,
    limit: usize,
) -> Result<Vec<ycoding_store::IndexCursor>, Error> {
    let kind_text = LosslessString::from(kind);
    let owner = KeyPart::String(session.as_lossless());
    let type_ = KeyPart::String(&kind_text);
    let prefix = tuple_key(&[owner, type_]);
    let bound = exclusive.map(|seq| tuple_key(&[owner, type_, KeyPart::I64(seq)]));
    let bound = bound.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
    let (lower, upper) = match order {
        IndexOrder::Ascending => (bound, Bound::Unbounded),
        IndexOrder::Descending => (Bound::Unbounded, bound),
    };
    snapshot.index_cursors::<MessageTable>(
        "session_message_session_type_seq_idx",
        IndexQuery {
            prefix: Some(&prefix),
            lower,
            upper,
            order,
            after: None,
            limit,
        },
    )
}

fn boundary(
    snapshot: &Snapshot,
    session: &session::Id,
    kind: &str,
    order: IndexOrder,
    exclusive: Option<i64>,
) -> Result<Option<(i64, Input)>, Error> {
    let Some(cursor) = typed(snapshot, session, kind, order, exclusive, 1)?.pop() else {
        return Ok(None);
    };
    let seq = sequence(&cursor.logical_key)?;
    let id = super::index::decode_string_key(&cursor.primary_key)
        .ok_or(Error::Incompatible("captured message ID"))?;
    Ok(Some((
        seq,
        Input {
            id: session_message::Id::new(id).map_err(record_error)?,
            kind: if kind == "user" {
                InputType::User
            } else {
                InputType::Assistant
            },
            metadata: None,
            content: None,
        },
    )))
}

fn decode(row: &Message) -> Result<Input, Error> {
    Input::decode(&input(row)).map_err(|source| {
        Error::Record(Box::new(MessageDecodeError {
            message_id: row.id.clone(),
            source,
        }))
    })
}

const STAGE: &str = "captured changes";

fn report(primary: &[u8], reason: &'static str) {
    crate::skip::report(STAGE, &crate::skip::item(primary), reason);
}

fn input(row: &Message) -> JsonValue {
    let encoder = ObjectEncoder::new()
        .field("id", &row.id)
        .field("type", &row.type_);
    match row.type_.as_str() {
        Some("synthetic") => encoder
            .field(
                "metadata",
                &ObjectEncoder::new()
                    .optional("kind", &string(&row.data, &["metadata", "kind"]))
                    .optional(
                        "questionID",
                        &string(&row.data, &["metadata", "questionID"]),
                    )
                    .finish(),
            )
            .finish(),
        Some("assistant") => encoder
            .field(
                "content",
                &JsonValue::Array(match field(&row.data, &["content"]) {
                    Some(JsonValue::Array(parts)) => parts
                        .iter()
                        .flat_map(super::tool_invocation::list)
                        .filter_map(|part| tool(&part))
                        .collect(),
                    _ => Vec::new(),
                }),
            )
            .finish(),
        _ => encoder.finish(),
    }
}

fn tool(part: &JsonValue) -> Option<JsonValue> {
    if string(part, &["type"]).is_none_or(|kind| kind.as_str() != Some("tool")) {
        return None;
    }
    let name = string(part, &["name"])?;
    let name_text = name.as_str()?;
    if !(FILE_TOOLS.contains(&name_text) || name_text == SUBAGENT || name_text == SUBAGENT_CONTROL)
    {
        return None;
    }
    let control = name_text == SUBAGENT_CONTROL;
    let files = FILE_TOOLS
        .contains(&name_text)
        .then(|| field(part, &["state", "structured", "files"]))
        .flatten()
        .and_then(|files| match files {
            JsonValue::Array(files) => Some(JsonValue::Array(
                files.iter().filter_map(file).collect::<Vec<_>>(),
            )),
            _ => None,
        });
    let structured = ObjectEncoder::new()
        .optional("files", &files)
        .optional(
            "sessionID",
            &(name_text == SUBAGENT)
                .then(|| string(part, &["state", "structured", "sessionID"]))
                .flatten(),
        )
        .optional(
            "action",
            &control
                .then(|| string(part, &["state", "structured", "action"]))
                .flatten(),
        )
        .optional(
            "task",
            &control.then(|| {
                ObjectEncoder::new()
                    .optional(
                        "sessionID",
                        &string(part, &["state", "structured", "task", "sessionID"]),
                    )
                    .finish()
            }),
        )
        .finish();
    let status = field(part, &["state", "status"])
        .filter(|status| **status != JsonValue::Null)
        .cloned();
    let id = field(part, &["id"])
        .filter(|id| **id != JsonValue::Null)
        .cloned();
    Some(
        ObjectEncoder::new()
            .field("type", &LosslessString::from("tool"))
            .optional("id", &id)
            .field("name", &name)
            .field(
                "state",
                &ObjectEncoder::new()
                    .optional("status", &status)
                    .optional(
                        "input",
                        &control.then(|| {
                            ObjectEncoder::new()
                                .optional(
                                    "questionID",
                                    &string(part, &["state", "input", "questionID"]),
                                )
                                .finish()
                        }),
                    )
                    .field("structured", &structured)
                    .finish(),
            )
            .finish(),
    )
}

fn file(entry: &JsonValue) -> Option<JsonValue> {
    let patch = string(entry, &["patch"])?;
    Some(
        ObjectEncoder::new()
            .optional("file", &string(entry, &["file"]))
            .field("patch", &patch)
            .optional("status", &string(entry, &["status"]))
            .finish(),
    )
}

fn string(value: &JsonValue, path: &[&str]) -> Option<LosslessString> {
    field(value, path).and_then(text).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_schema::parse_json;
    use ycoding_store::{
        Client, Metadata, Options, Store, native,
        project::{Project, ProjectTable},
        resources::{Kv, KvTable},
        session::{Session, reserve_sequence},
    };

    const WRITE: &str = r#"{"content":[{"type":"tool","id":"call","name":"write","state":{"status":"completed","input":{},"structured":{},"content":[]}}],"time":{"created":1,"completed":1},"agent":"build","model":{"providerID":"p","id":"m"}}"#;
    const PLAIN: &str = r#"{"content":[],"time":{"created":1,"completed":1},"agent":"build","model":{"providerID":"p","id":"m"}}"#;
    const USER: &str = r#"{"text":"ask","time":{"created":1}}"#;
    const BUDGET: usize = 1 << 20;

    fn id() -> session::Id {
        session::Id::new("ses_captured").unwrap()
    }

    fn commit<R: Send + 'static>(
        client: &Client,
        operation: impl FnOnce(&mut ycoding_store::Write<'_>) -> Result<R, Error> + Send + 'static,
    ) -> R {
        client.submit(operation).unwrap().wait().unwrap()
    }

    fn row(seq: i64, type_: &str, data: &str) -> Message {
        Message {
            id: format!("msg_{seq:04}").into(),
            session_id: id().as_lossless().clone(),
            type_: type_.into(),
            seq,
            time_created: seq,
            time_updated: seq,
            data: parse_json(data).unwrap(),
        }
    }

    fn put(store: &Store, seq: i64, type_: &'static str, data: &'static str) {
        commit(&store.client(), move |tx| {
            MessageTable::put(tx, &row(seq, type_, data))?;
            reserve_sequence(tx, id().as_lossless(), seq)
        });
    }

    fn store() -> Store {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([47; 16], 1),
        )
        .unwrap();
        commit(&store.client(), |tx| {
            ProjectTable::insert(
                tx,
                &Project {
                    id: "prj".into(),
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
            SessionTable::insert(
                tx,
                &Session {
                    id: id().as_lossless().clone(),
                    project_id: "prj".into(),
                    workspace_id: None,
                    parent_id: None,
                    fork_session_id: None,
                    fork_message_id: None,
                    fork_seq: None,
                    directory: "/synthetic".into(),
                    path: None,
                    title: "captured".into(),
                    cost: 0.0,
                    tokens_input: 0,
                    tokens_output: 0,
                    tokens_reasoning: 0,
                    tokens_cache_read: 0,
                    tokens_cache_write: 0,
                    revert: None,
                    permission: None,
                    autonomy: None,
                    autonomy_revision: 0,
                    orchestration_revision: 0,
                    agent: None,
                    model: None,
                    profile_binding: None,
                    daybreak: None,
                    time_created: 7,
                    time_updated: 7,
                    time_archived: None,
                    time_removed: None,
                    time_active: None,
                    time_pinned: None,
                    time_suspended: None,
                    usage_pruned_through: None,
                    origin: None,
                    scope: "bound".into(),
                },
            )
        });
        store
    }

    fn listed(client: &Client) -> Vec<String> {
        Service::new(client.clone())
            .captured_attribution(&id(), BUDGET, None)
            .unwrap()
            .items()
            .map(|input| input.id.as_lossless().to_utf8().unwrap())
            .collect()
    }

    fn kv(store: &Store) -> Vec<Kv> {
        store
            .client()
            .snapshot()
            .unwrap()
            .scan::<KvTable>(Bound::Unbounded, Bound::Unbounded, 1_000)
            .unwrap()
    }

    fn replace_kv(store: &Store, rows: Vec<Kv>) {
        let current = kv(store);
        commit(&store.client(), move |tx| {
            for row in current {
                tx.delete::<KvTable>(&tuple_key(&[KeyPart::String(&row.key)]))?;
            }
            for row in rows {
                KvTable::put(tx, &row)?;
            }
            Ok(())
        });
    }

    fn unproven(store: &Store) -> Option<Unproven> {
        let snapshot = store.client().snapshot().unwrap();
        captured::unproven(&snapshot, id().as_lossless(), 7).unwrap()
    }

    fn recorded(store: &Store) -> Vec<i64> {
        let snapshot = store.client().snapshot().unwrap();
        captured::writes(&snapshot, id().as_lossless(), None, 1_000).unwrap()
    }

    fn until_proven(store: &Store) {
        let started = std::time::Instant::now();
        while unproven(store).is_some() {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(10),
                "the background fill never proved the rows"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn turns(store: &Store) {
        put(store, 1, "user", USER);
        put(store, 2, "assistant", WRITE);
        put(store, 3, "user", USER);
        for seq in 4..68 {
            put(store, seq, "assistant", PLAIN);
        }
    }

    #[test]
    fn a_new_session_lists_a_write_under_its_turn_from_few_stored_rows() {
        let store = store();
        turns(&store);
        assert!(unproven(&store).is_none());
        assert_eq!(recorded(&store), [2]);
        let reads = store.client().read_statement(usize::MAX);
        assert_eq!(listed(reads.client()), ["msg_0001", "msg_0002"]);
        assert!(reads.usage().rows < 32, "{}", reads.usage().rows);
    }

    #[test]
    fn a_write_that_leaves_and_returns_at_the_same_sequence_follows_the_message() {
        let store = store();
        put(&store, 1, "user", USER);
        put(&store, 2, "assistant", WRITE);
        let first = Service::new(store.client())
            .captured_attribution(&id(), BUDGET, None)
            .unwrap();
        put(&store, 2, "assistant", PLAIN);
        assert!(recorded(&store).is_empty());
        assert_eq!(listed(&store.client()), ["msg_0001"]);
        let dirty = BTreeSet::from([2]);
        let edited = Service::new(store.client())
            .captured_attribution(&id(), BUDGET, Some((&first, &dirty)))
            .unwrap();
        assert!(!edited.same_inputs(&first));
        put(&store, 2, "assistant", WRITE);
        assert_eq!(recorded(&store), [2]);
        assert_eq!(listed(&store.client()), ["msg_0001", "msg_0002"]);
    }

    #[test]
    fn deleting_messages_and_the_session_leaves_no_rows() {
        let store = store();
        turns(&store);
        commit(&store.client(), |tx| {
            tx.delete::<MessageTable>(&tuple_key(&[KeyPart::String(&"msg_0002".into())]))
                .map(|_| ())
        });
        assert!(recorded(&store).is_empty());
        put(&store, 2, "assistant", WRITE);
        commit(&store.client(), |tx| {
            for seq in 1..68 {
                let name = LosslessString::from(format!("msg_{seq:04}").as_str());
                tx.delete::<MessageTable>(&tuple_key(&[KeyPart::String(&name)]))?;
            }
            tx.delete::<SessionTable>(&key(id().as_lossless()))
                .map(|_| ())
        });
        assert!(kv(&store).is_empty());
    }

    #[test]
    fn a_store_without_rows_answers_completely_and_then_reads_few_rows() {
        let store = store();
        turns(&store);
        replace_kv(&store, Vec::new());
        assert_eq!(listed(&store.client()), ["msg_0001", "msg_0002"]);
        until_proven(&store);
        assert_eq!(recorded(&store), [2]);
        let reads = store.client().read_statement(usize::MAX);
        assert_eq!(listed(reads.client()), ["msg_0001", "msg_0002"]);
        assert!(reads.usage().rows < 32, "{}", reads.usage().rows);
    }

    #[test]
    fn an_edit_by_a_release_without_rows_invalidates_the_proof() {
        let store = store();
        turns(&store);
        let before = kv(&store);
        put(&store, 4, "assistant", WRITE);
        commit(&store.client(), |tx| {
            reserve_sequence(tx, id().as_lossless(), 68)
        });
        replace_kv(&store, before);
        assert!(unproven(&store).is_some());
        assert_eq!(
            listed(&store.client()),
            ["msg_0001", "msg_0002", "msg_0003", "msg_0004", "msg_0067"]
        );
        until_proven(&store);
        assert_eq!(recorded(&store), [2, 4]);
    }

    #[test]
    fn an_interrupted_fill_proves_nothing_and_a_late_one_is_refused() {
        let store = store();
        turns(&store);
        replace_kv(&store, Vec::new());
        let fill = unproven(&store).unwrap();
        assert!(fill.record(&store.client(), &[2]).unwrap());
        assert!(unproven(&store).is_some());
        put(&store, 68, "assistant", PLAIN);
        assert!(!fill.prove(&store.client()).unwrap());
        assert!(!fill.record(&store.client(), &[2]).unwrap());
        assert!(unproven(&store).is_some());
        assert_eq!(listed(&store.client()), ["msg_0001", "msg_0002"]);
    }
}
