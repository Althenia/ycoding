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
    session::{Message, MessageTable, SessionTable},
    tuple_key,
};

const MAX_LIMIT: usize = 200;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const PAGE: usize = 128;
const FILE_TOOLS: [&str; 4] = ["edit", "write", "patch", "apply_patch"];
const SUBAGENT: &str = "subagent";
const SUBAGENT_CONTROL: &str = "subagent_control";
const CAPTURED_INDEX: &str = "session_message_captured_idx";
const STORED_CAPTURED_TOOLS: [&str; 6] = [
    "edit",
    "patch",
    "apply_patch",
    SUBAGENT,
    SUBAGENT_CONTROL,
    "execute",
];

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
            let exact = tuple_key(&[KeyPart::String(id.as_lossless()), KeyPart::I64(seq)]);
            let at = |index: &'static str| {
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
            };
            let row = match at(CAPTURED_INDEX)? {
                Some(row) => Some(row),
                None => at("session_message_session_seq_idx")?.filter(unstored_write),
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
        if snapshot.get::<SessionTable>(&prefix)?.is_none() {
            return Err(Error::Domain {
                kind: "not_found",
                message: "Session not found",
            });
        }
        let mut result = Attribution::default();
        if let Some((prior, dirty)) = previous {
            result = prior.clone();
            result.refresh(&snapshot, id, dirty, budget)?;
        } else {
            let assistant = LosslessString::from("assistant");
            let sources = [
                (CAPTURED_INDEX, prefix.clone()),
                (
                    "session_message_session_type_seq_idx",
                    tuple_key(&[
                        KeyPart::String(id.as_lossless()),
                        KeyPart::String(&assistant),
                    ]),
                ),
            ];
            for (index, prefix) in sources {
                let mut after = None;
                let mut next_user = Some(i64::MIN);
                loop {
                    let page = crate::skip::index_page::<MessageTable>(
                        &snapshot,
                        index,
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
                    let done = page.next.is_none();
                    after = page.next;
                    for row in page.records {
                        if index != CAPTURED_INDEX && !unstored_write(&row) {
                            continue;
                        }
                        let seq = row.seq;
                        let record = decode(&row)?;
                        if record.kind == InputType::Assistant
                            && next_user.is_some_and(|next| seq >= next)
                        {
                            next_user = result.position(&snapshot, id, seq, budget)?;
                        }
                        result.put(seq, record, budget)?;
                    }
                    if done {
                        break;
                    }
                }
            }
        }
        if let Some((seq, user)) = boundary(&snapshot, id, "user", IndexOrder::Ascending, None)? {
            result.put(seq, user, budget)?;
        }
        result.position = snapshot.projection_position();
        Ok(result)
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

fn unstored_write(row: &Message) -> bool {
    let Some(JsonValue::Array(parts)) = field(&row.data, &["content"]) else {
        return false;
    };
    let names = || {
        parts
            .iter()
            .filter(|part| {
                string(part, &["type"]).is_some_and(|kind| kind.as_str() == Some("tool"))
            })
            .filter_map(|part| string(part, &["name"]))
    };
    row.type_.as_str() == Some("assistant")
        && names().any(|name| name.as_str() == Some("write"))
        && !names().any(|name| {
            name.as_str()
                .is_some_and(|name| STORED_CAPTURED_TOOLS.contains(&name))
        })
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
