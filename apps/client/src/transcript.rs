use std::{
    collections::{HashMap, HashSet, VecDeque},
    mem::size_of,
    sync::{Arc, Mutex},
};

use ycoding_protocol::{domain_json, limits, transcript::segment_revision};

use crate::{Domain, Error, wire::field};

const CAPACITY: usize = limits::BULK_MESSAGE_BYTES as usize;
const PAGES: usize = 64;
const ROW_CLAIM_BYTES: usize = limits::INLINE_BODY_BYTES as usize - 512 * 68 - 2048;
const INVALID: Error = Error::ResyncRequired("invalid conditional Session transcript");

type Segment = (String, Arc<[u8]>);

#[derive(Clone, Default)]
pub struct Cache(Arc<Mutex<VecDeque<Page>>>);

#[derive(PartialEq, Eq)]
struct Scope {
    origin: String,
    session: String,
    epoch: String,
    before: Option<String>,
}

struct Page {
    scope: Scope,
    rows: Vec<Arc<Row>>,
    bytes: usize,
}

impl Page {
    fn new(scope: Scope, count: usize) -> Self {
        let rows: Vec<Arc<Row>> = Vec::with_capacity(count);
        let bytes = size_of::<Self>()
            + scope.origin.capacity()
            + scope.session.capacity()
            + scope.epoch.capacity()
            + scope.before.as_ref().map_or(0, String::capacity)
            + rows.capacity() * size_of::<Arc<Row>>();
        Self { scope, rows, bytes }
    }

    fn retain(&mut self, bytes: usize, row: impl FnOnce() -> Arc<Row>) {
        if self.bytes > CAPACITY {
            return;
        }
        self.bytes += bytes;
        if self.bytes > CAPACITY {
            self.rows.clear();
        } else {
            self.rows.push(row());
        }
    }
}

struct Row {
    id: String,
    revision: String,
    parts: Vec<Segment>,
    encoded_bytes: usize,
    resident_bytes: usize,
    message: Domain,
}

pub struct Read {
    cache: Cache,
    scope: Scope,
    rows: HashMap<String, Arc<Row>>,
    segments: HashMap<String, Arc<[u8]>>,
}

impl Cache {
    pub fn read(&self, origin: &str, session: &str, epoch: &str, before: Option<&str>) -> Read {
        let mut rows = HashMap::new();
        let mut segments = HashMap::new();
        let mut row_claim_bytes = ROW_CLAIM_BYTES;
        let pages = self.0.lock().unwrap_or_else(|error| error.into_inner());
        let matching = |page: &&Page| {
            page.scope.origin == origin
                && page.scope.session == session
                && page.scope.epoch == epoch
        };
        'pages: for page in pages
            .iter()
            .filter(matching)
            .filter(|page| page.scope.before.as_deref() == before)
            .chain(
                pages
                    .iter()
                    .filter(matching)
                    .filter(|page| page.scope.before.as_deref() != before),
            )
        {
            for row in page.rows.iter().rev() {
                if rows.len() >= 100 && segments.len() >= 512 {
                    break 'pages;
                }
                let cost = row.id.len() + row.revision.len() + 24;
                if rows.len() < 100 && row_claim_bytes >= cost && !rows.contains_key(&row.id) {
                    rows.insert(row.id.clone(), row.clone());
                    row_claim_bytes -= cost;
                }
                for (revision, bytes) in &row.parts {
                    if segments.len() >= 512 {
                        break;
                    }
                    segments
                        .entry(revision.clone())
                        .or_insert_with(|| bytes.clone());
                }
            }
        }
        Read {
            cache: self.clone(),
            scope: Scope {
                origin: origin.into(),
                session: session.into(),
                epoch: epoch.into(),
                before: before.map(str::to_owned),
            },
            rows,
            segments,
        }
    }
}

impl Read {
    pub fn request(&self, mut request: Domain) -> Result<Domain, Error> {
        let Domain::Object(query) = field_mut(&mut request, "query").ok_or(INVALID)? else {
            return Err(INVALID);
        };
        query.push((
            key("transcript"),
            object(vec![
                ("sourceEpoch", text(&self.scope.epoch)),
                (
                    "rows",
                    Domain::List(
                        self.rows
                            .values()
                            .map(|row| {
                                object(vec![
                                    ("messageID", text(&row.id)),
                                    ("revision", text(&row.revision)),
                                    ("encodedBytes", Domain::Number(row.encoded_bytes as f64)),
                                ])
                            })
                            .collect(),
                    ),
                ),
                (
                    "segments",
                    Domain::List(
                        self.segments
                            .keys()
                            .map(|revision| text(revision))
                            .collect(),
                    ),
                ),
            ]),
        ));
        Ok(request)
    }

    pub fn resolve(self, result: Domain) -> Result<Domain, Error> {
        self.resolve_with_status(result).map(|(value, _)| value)
    }

    pub fn resolve_with_status(self, mut result: Domain) -> Result<(Domain, bool), Error> {
        let Some(Domain::Object(data)) = field_mut(&mut result, "data") else {
            return Err(INVALID);
        };
        let Some(index) = data
            .iter()
            .position(|(name, _)| name.iter().copied().eq("transcript".encode_utf16()))
        else {
            return Ok((result, false));
        };
        let (_, transcript) = data.remove(index);
        let mut projection = Domain::Object(std::mem::take(data));
        if text_value(field(&projection, "sourceEpoch")).as_deref() != Some(&self.scope.epoch)
            || text_value(field(&projection, "session").and_then(|session| field(session, "id")))
                .as_deref()
                != Some(&self.scope.session)
            || text_value(
                field(&projection, "watermark")
                    .and_then(|watermark| field(watermark, "aggregateID")),
            )
            .as_deref()
                != Some(&self.scope.session)
            || matches!(
                field(&projection, "headUnchanged"),
                Some(Domain::Bool(true))
            )
        {
            return Err(INVALID);
        }
        let Some(Domain::List(messages)) = field_mut(&mut projection, "messages") else {
            return Err(INVALID);
        };
        if !messages.is_empty() {
            return Err(INVALID);
        }
        let mut transferred = HashMap::<String, Arc<[u8]>>::new();
        for segment in list(field(&transcript, "segments"))? {
            let revision = text_value(field(segment, "revision")).ok_or(INVALID)?;
            let Some(Domain::Bytes(data)) = field(segment, "data") else {
                return Err(INVALID);
            };
            if data.is_empty()
                || segment_revision(data) != revision
                || self.segments.contains_key(&revision)
                || transferred
                    .insert(revision, Arc::from(data.as_slice()))
                    .is_some()
            {
                return Err(INVALID);
            }
        }
        let entries = list(field(&transcript, "rows"))?;
        let mut page = Page::new(self.scope, entries.len());
        let mut used = HashSet::new();
        let mut ids = HashSet::new();
        let mut bytes = 0;
        for entry in entries {
            let claim = field(entry, "row").ok_or(INVALID)?;
            let id = text_value(field(claim, "messageID")).ok_or(INVALID)?;
            let revision = text_value(field(claim, "revision")).ok_or(INVALID)?;
            if !ids.insert(id.clone()) {
                return Err(INVALID);
            }
            let mut validate_bytes = |total| {
                bytes += total;
                if bytes > CAPACITY
                    || total == 0
                    || field(claim, "encodedBytes")
                        .is_some_and(|size| size != &Domain::Number(total as f64))
                {
                    return Err(INVALID);
                }
                Ok(())
            };
            let Some(references) = field(entry, "references") else {
                let row = self
                    .rows
                    .get(&id)
                    .filter(|row| row.revision == revision)
                    .ok_or(INVALID)?;
                validate_bytes(row.encoded_bytes)?;
                messages.push(row.message.clone());
                page.retain(row.resident_bytes, || row.clone());
                continue;
            };
            let references = list(Some(references))?;
            let mut parts = Vec::with_capacity(references.len());
            let mut encoded_bytes = 0;
            for reference in references {
                let hash = text_value(Some(reference)).ok_or(INVALID)?;
                let data = if let Some(data) = transferred.get(&hash) {
                    used.insert(hash.clone());
                    data
                } else {
                    self.segments.get(&hash).ok_or(INVALID)?
                };
                encoded_bytes += data.len();
                parts.push((hash, data.clone()));
            }
            validate_bytes(encoded_bytes)?;
            let mut payload = Vec::with_capacity(encoded_bytes);
            for (_, part) in &parts {
                payload.extend_from_slice(part);
            }
            let message = decode_message(&payload)?;
            if text_value(field(&message, "id")).as_deref() != Some(&id) {
                return Err(INVALID);
            }
            let resident_bytes = size_of::<Row>()
                + 2 * size_of::<usize>()
                + id.capacity()
                + revision.capacity()
                + parts.capacity() * size_of::<Segment>()
                + parts
                    .iter()
                    .map(|(hash, _)| hash.capacity() + 2 * size_of::<usize>())
                    .sum::<usize>()
                + encoded_bytes
                + allocated_bytes(&message);
            page.retain(resident_bytes, || {
                Arc::new(Row {
                    id,
                    revision,
                    parts,
                    encoded_bytes,
                    resident_bytes,
                    message: message.clone(),
                })
            });
            messages.push(message);
        }
        if used.len() != transferred.len() {
            return Err(INVALID);
        }
        *field_mut(&mut result, "data").ok_or(INVALID)? = projection;
        let mut pages = self
            .cache
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        pages.retain(|resident| resident.scope != page.scope);
        if page.bytes <= CAPACITY {
            pages.push_front(page);
        }
        while pages.len() > PAGES || pages.iter().map(|page| page.bytes).sum::<usize>() > CAPACITY {
            pages.pop_back();
        }
        Ok((result, true))
    }
}

fn allocated_bytes(value: &Domain) -> usize {
    match value {
        Domain::Text(text) => text.capacity() * size_of::<u16>(),
        Domain::Bytes(bytes) => bytes.capacity(),
        Domain::List(items) => {
            items.capacity() * size_of::<Domain>()
                + items.iter().map(allocated_bytes).sum::<usize>()
        }
        Domain::Object(fields) => {
            fields.capacity() * size_of::<(Vec<u16>, Domain)>()
                + fields
                    .iter()
                    .map(|(name, value)| {
                        name.capacity() * size_of::<u16>() + allocated_bytes(value)
                    })
                    .sum::<usize>()
        }
        Domain::Null | Domain::Bool(_) | Domain::Number(_) => 0,
    }
}

#[cfg(test)]
std::thread_local! {
    static MESSAGE_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn decode_message(bytes: &[u8]) -> Result<Domain, Error> {
    #[cfg(test)]
    MESSAGE_DECODES.with(|decodes| decodes.set(decodes.get() + 1));
    domain_json::decode("ycoding.v5.Session_Message_Info", bytes).map_err(|_| INVALID)
}

fn key(value: &str) -> Vec<u16> {
    value.encode_utf16().collect()
}

fn text(value: &str) -> Domain {
    Domain::Text(key(value))
}

fn object(fields: Vec<(&str, Domain)>) -> Domain {
    Domain::Object(
        fields
            .into_iter()
            .map(|(name, value)| (key(name), value))
            .collect(),
    )
}

fn text_value(value: Option<&Domain>) -> Option<String> {
    match value? {
        Domain::Text(text) => String::from_utf16(text).ok(),
        _ => None,
    }
}

fn field_mut<'a>(value: &'a mut Domain, key: &str) -> Option<&'a mut Domain> {
    let Domain::Object(fields) = value else {
        return None;
    };
    fields
        .iter_mut()
        .find(|(name, _)| name.iter().copied().eq(key.encode_utf16()))
        .map(|(_, value)| value)
}

fn list(value: Option<&Domain>) -> Result<&[Domain], Error> {
    match value {
        Some(Domain::List(items)) => Ok(items),
        None => Ok(&[]),
        _ => Err(INVALID),
    }
}

pub struct Coverage {
    pub oldest: String,
    pub before: Option<String>,
    pub older_rows: usize,
}

impl Coverage {
    pub async fn refresh<E, Fut>(
        &self,
        head: &mut serde_json::Value,
        mut fetch: impl FnMut(String) -> Fut,
        invalid: impl Fn() -> E,
    ) -> Result<usize, E>
    where
        Fut: std::future::Future<Output = Result<serde_json::Value, E>>,
    {
        let messages =
            |value: &mut serde_json::Value| value["messages"].as_array_mut().map(std::mem::take);
        let upper = head["watermark"]["seq"].as_u64();
        let mut chunk = messages(head).ok_or_else(&invalid)?;
        let mut seen = HashSet::new();
        let mut cursors = HashSet::new();
        let mut chunks = Vec::new();
        let mut older_rows = 0;
        let mut before = head["before"].as_str().map(str::to_owned);
        loop {
            for message in &chunk {
                if !message["id"]
                    .as_str()
                    .is_some_and(|id| seen.insert(id.to_owned()))
                {
                    return Err(invalid());
                }
            }
            let done = seen.contains(&self.oldest)
                || before == self.before
                || older_rows >= self.older_rows.saturating_add(100)
                || chunk.iter().any(|message| {
                    message["type"] == "compaction" && message["status"] == "completed"
                        || message["type"] == "synthetic"
                            && message["metadata"].get("compactionCheckpoint").is_some()
                });
            chunks.push(chunk);
            let Some(cursor) = before.clone().filter(|_| !done) else {
                break;
            };
            if !cursors.insert(cursor.clone()) {
                return Err(invalid());
            }
            let mut older = fetch(cursor.clone()).await?;
            if older["sourceEpoch"] != head["sourceEpoch"]
                || older["session"]["id"] != head["session"]["id"]
                || older["watermark"]["aggregateID"] != head["session"]["id"]
                || older["watermark"]["seq"].as_u64() < upper
                || older["session"]["revert"] != head["session"]["revert"]
                || older["headUnchanged"] == true
                || older["before"] == cursor
            {
                return Err(invalid());
            }
            before = older["before"].as_str().map(str::to_owned);
            chunk = messages(&mut older).ok_or_else(&invalid)?;
            if chunk.is_empty() && before.is_some() {
                return Err(invalid());
            }
            older_rows += chunk.len();
        }
        head["messages"] = serde_json::Value::Array(chunks.into_iter().rev().flatten().collect());
        if let Some(before) = before {
            head["before"] = serde_json::Value::String(before);
        } else if let Some(head) = head.as_object_mut() {
            head.remove("before");
        }
        Ok(older_rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope(transcript: Domain) -> Domain {
        object(vec![(
            "data",
            object(vec![
                ("sourceEpoch", text("epoch")),
                ("session", object(vec![("id", text("ses_test"))])),
                ("watermark", object(vec![("aggregateID", text("ses_test"))])),
                ("messages", Domain::List(vec![])),
                ("transcript", transcript),
            ]),
        )])
    }

    #[test]
    fn cached_rows_are_request_bound_and_reused_without_decoding() {
        let message = object(vec![
            ("id", text("msg_test")),
            ("type", text("synthetic")),
            ("time", object(vec![("created", Domain::Number(1.0))])),
            ("text", text("first")),
        ]);
        let bytes =
            domain_json::encode("ycoding.v5.Session_Message_Info", &message, CAPACITY).unwrap();
        let hash = segment_revision(&bytes);
        let row = object(vec![
            ("messageID", text("msg_test")),
            ("revision", text("version")),
            ("encodedBytes", Domain::Number(bytes.len() as f64)),
        ]);
        let matched = envelope(object(vec![(
            "rows",
            Domain::List(vec![object(vec![("row", row.clone())])]),
        )]));
        let transmitted = |bytes| {
            envelope(object(vec![
                (
                    "rows",
                    Domain::List(vec![object(vec![
                        ("row", row.clone()),
                        ("references", Domain::List(vec![text(&hash)])),
                    ])]),
                ),
                (
                    "segments",
                    Domain::List(vec![object(vec![
                        ("revision", text(&hash)),
                        ("data", Domain::Bytes(bytes)),
                    ])]),
                ),
            ]))
        };
        let cache = Cache::default();
        let read = || cache.read("local", "ses_test", "epoch", None);
        let too_early = read();
        assert!(read().resolve(transmitted(vec![0])).is_err());
        assert!(read().resolve(matched.clone()).is_err());
        let start = MESSAGE_DECODES.get();
        let fresh = read().resolve(transmitted(bytes)).unwrap();
        assert_eq!(MESSAGE_DECODES.get(), start + 1);
        assert!(too_early.resolve(matched.clone()).is_err());
        assert!(
            cache
                .read("other", "ses_test", "epoch", None)
                .resolve(matched.clone())
                .is_err()
        );
        let cached = read().rows["msg_test"].clone();
        assert!(cached.resident_bytes >= cached.encoded_bytes + allocated_bytes(&cached.message));
        let mut false_size = row.clone();
        *field_mut(&mut false_size, "encodedBytes").unwrap() = Domain::Number(1.0);
        let claimed = |row| {
            envelope(object(vec![(
                "rows",
                Domain::List(vec![object(vec![("row", row)])]),
            )]))
        };
        assert!(read().resolve(claimed(false_size)).is_err());
        assert_eq!(read().resolve(matched).unwrap(), fresh);
        assert!(Arc::ptr_eq(&cached, &read().rows["msg_test"]));
        assert_eq!(
            MESSAGE_DECODES.get(),
            start + 1,
            "whole-row hit decoded again"
        );

        let mut next = row;
        *field_mut(&mut next, "revision").unwrap() = text("next");
        let revised = envelope(object(vec![(
            "rows",
            Domain::List(vec![object(vec![
                ("row", next),
                ("references", Domain::List(vec![text(&hash)])),
            ])]),
        )]));
        assert_eq!(read().resolve(revised).unwrap(), fresh);
        assert_eq!(
            MESSAGE_DECODES.get(),
            start + 2,
            "revised row was not decoded"
        );
    }

    #[compio::test]
    async fn revalidation_replaces_old_coverage_from_the_new_cursor_chain() {
        let page = |messages: &[&str], before| {
            serde_json::json!({
                "sourceEpoch":"epoch", "session":{"id":"ses_test"},
                "watermark":{"aggregateID":"ses_test","seq":3},
                "messages":messages.iter().map(|id| serde_json::json!({"id":id})).collect::<Vec<_>>(),
                "before":before,
            })
        };
        let mut head = page(&["msg_new"], "new_cursor");
        let coverage = Coverage {
            oldest: "msg_deleted".into(),
            before: Some("old_boundary".into()),
            older_rows: 2,
        };
        let older = coverage
            .refresh(
                &mut head,
                async |cursor| {
                    assert_eq!(cursor, "new_cursor");
                    Ok(page(&["msg_edited"], "old_boundary"))
                },
                || "invalid",
            )
            .await
            .unwrap();
        assert_eq!(older, 1);
        assert_eq!(head["before"], "old_boundary");
        assert_eq!(
            head["messages"],
            serde_json::json!([{"id":"msg_edited"}, {"id":"msg_new"}])
        );
    }
}
