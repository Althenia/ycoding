use super::{
    Pending, PendingTable, TodoTable,
    codec::{Field, key, table},
};
use crate::{Error, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec, Write, tuple_key};
use std::{any::Any, collections::BTreeMap, ops::Bound};
use ycoding_schema::{JsonValue, LosslessString};

pub const PENDING_ORDER: &str = "session_pending_session_admitted_seq_idx";
const HEADER: i64 = i64::MIN;
const PENDING: i64 = Collection::Pending as i64;
const TODOS: i64 = Collection::Todos as i64;

#[derive(Clone, Copy)]
pub enum Collection {
    Pending,
    Todos,
}

impl Collection {
    pub fn warmable(
        self,
        snapshot: &Snapshot,
        owner: &LosslessString,
        max_bytes: usize,
    ) -> Result<bool, Error> {
        let stats = summary(snapshot, owner, self as i64)?;
        Ok(stats.rows <= 256 && stats.references == 0 && stats.bytes as usize <= max_bytes)
    }
}
const WIDTH: i64 = 64;
const INLINE_BYTES: usize = 96 * 1024;
const BATCH_BYTES: usize = 2 * 1024 * 1024;
const INVALID: Error = Error::Incompatible("invalid session collection page");

#[derive(Clone, Debug, PartialEq)]
pub struct Payload(pub Vec<u8>);

impl Field for Payload {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        i64::try_from(self.0.len())
            .map_err(|_| Error::Rejected("collection payload too large"))?
            .encode(out)?;
        out.extend_from_slice(&self.0);
        Ok(())
    }

    fn decode(input: &mut &[u8]) -> Result<Self, Error> {
        let len = usize::try_from(i64::decode(input)?).map_err(|_| INVALID)?;
        let value = input.split_off(..len).ok_or(INVALID)?.to_vec();
        Ok(Self(value))
    }
}

table!(OverflowTable, Overflow, "session_collection_overflow", {
    owner: LosslessString, kind: i64, position: i64, value: Payload
}, r, overflow_key(&r.owner, r.kind, r.position), &[], index, {
    let _ = (index, r);
    Err(Error::UnregisteredIndex)
}, {
    if !matches!(r.kind, PENDING | TODOS) || r.value.0.is_empty() {
        return Err(INVALID);
    }
    Ok(())
}, tx, { let _ = tx; });

fn overflow_key(owner: &LosslessString, kind: i64, position: i64) -> Vec<u8> {
    tuple_key(&[
        KeyPart::String(owner),
        KeyPart::I64(kind),
        KeyPart::I64(position),
    ])
}

#[derive(Clone, Debug, PartialEq)]
pub struct Todo {
    pub content: LosslessString,
    pub status: LosslessString,
    pub priority: LosslessString,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    position: i64,
    kind: PendingKind,
    value: Vec<u8>,
}

impl Field for Item {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        self.position.encode(out)?;
        out.push(self.kind as u8);
        (self.value.len() as i64).encode(out)?;
        out.extend_from_slice(&self.value);
        Ok(())
    }

    fn decode(input: &mut &[u8]) -> Result<Self, Error> {
        let position = i64::decode(input)?;
        let kind = match input.split_off_first().ok_or(INVALID)? {
            0 => PendingKind::Other,
            1 => PendingKind::Deliverable,
            2 => PendingKind::Compaction,
            _ => return Err(INVALID),
        };
        let len = usize::try_from(i64::decode(input)?).map_err(|_| INVALID)?;
        let value = input.split_off(..len).ok_or(INVALID)?.to_vec();
        Ok(Self {
            position,
            kind,
            value,
        })
    }
}

table!(PageTable, Page, "session_collection_page", {
    owner: LosslessString, kind: i64, bucket: i64, items: Vec<Item>, summary: Option<Summary>
}, r, page_key(&r.owner, r.kind, r.bucket), &[], index, {
    let _ = (index, r);
    Err(Error::UnregisteredIndex)
}, {
    if !matches!(r.kind, PENDING | TODOS) { return Err(INVALID); }
    if let Some(stats) = &r.summary {
        if r.bucket != HEADER || !r.items.is_empty() || stats.rows <= 0 || stats.bytes < 0
            || !(0..=stats.rows).contains(&stats.references)
            || !(0..=stats.rows).contains(&stats.compactions)
            || !(0..=stats.rows - stats.compactions).contains(&stats.deliverable) {
            return Err(INVALID);
        }
    } else if r.items.is_empty() || r.items.len() > WIDTH as usize
        || r.items.iter().any(|item| item.position.div_euclid(WIDTH) != r.bucket)
        || !r.items.windows(2).all(|pair| pair[0].position < pair[1].position) {
        return Err(INVALID);
    }
    Ok(())
}, tx, { let _ = tx; });

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Summary {
    rows: i64,
    bytes: i64,
    references: i64,
    deliverable: i64,
    compactions: i64,
}

impl Field for Summary {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        self.rows.encode(out)?;
        self.bytes.encode(out)?;
        self.references.encode(out)?;
        self.deliverable.encode(out)?;
        self.compactions.encode(out)
    }

    fn decode(input: &mut &[u8]) -> Result<Self, Error> {
        Ok(Self {
            rows: i64::decode(input)?,
            bytes: i64::decode(input)?,
            references: i64::decode(input)?,
            deliverable: i64::decode(input)?,
            compactions: i64::decode(input)?,
        })
    }
}

impl Summary {
    fn account(&mut self, item: &Item, delta: i64) -> Result<(), Error> {
        let bytes = item_bytes(item)?;
        self.rows = self.rows.checked_add(delta).ok_or(INVALID)?;
        self.bytes = self
            .bytes
            .checked_add(delta.checked_mul(bytes).ok_or(INVALID)?)
            .ok_or(INVALID)?;
        if item.value.first() == Some(&REFERENCE) {
            self.references += delta;
        }
        match item.kind {
            PendingKind::Compaction => self.compactions += delta,
            PendingKind::Deliverable => self.deliverable += delta,
            PendingKind::Other => {}
        }
        Ok(())
    }

    fn header(self, owner: LosslessString, kind: i64) -> Page {
        Page {
            owner,
            kind,
            bucket: HEADER,
            items: Vec::new(),
            summary: Some(self),
        }
    }
}

fn item_bytes(item: &Item) -> Result<i64, Error> {
    if item.value.first() == Some(&OVERFLOW) {
        let mut rest = &item.value[1..];
        let len = i64::decode(&mut rest)?;
        if !rest.is_empty() || len <= 0 {
            return Err(INVALID);
        }
        Ok(len)
    } else {
        Ok(item.value.len() as i64)
    }
}

fn overflow_marker(len: usize) -> Result<Vec<u8>, Error> {
    let mut marker = Vec::with_capacity(9);
    marker.push(OVERFLOW);
    i64::try_from(len)
        .map_err(|_| INVALID)?
        .encode(&mut marker)?;
    Ok(marker)
}

fn page_key(owner: &LosslessString, kind: i64, bucket: i64) -> Vec<u8> {
    tuple_key(&[
        KeyPart::String(owner),
        KeyPart::I64(kind),
        KeyPart::I64(bucket),
    ])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PendingKind {
    Other,
    Deliverable,
    Compaction,
}

impl PendingKind {
    pub fn of(row: &Pending) -> Self {
        if row.type_.as_str() == Some("compaction") {
            Self::Compaction
        } else if matches!(
            row.delivery.as_ref().and_then(LosslessString::as_str),
            Some("steer" | "queue")
        ) {
            Self::Deliverable
        } else {
            Self::Other
        }
    }
}

const INLINE: u8 = 1;
const REFERENCE: u8 = 2;
const MALFORMED: u8 = 3;
const OVERFLOW: u8 = 4;

struct Encoded {
    page: Vec<u8>,
    overflow: Option<Vec<u8>>,
    fallback_reference: Vec<u8>,
}

fn pending_value(row: &Pending) -> Result<Encoded, Error> {
    if row.info().is_err() {
        return Ok(Encoded {
            page: vec![MALFORMED],
            overflow: None,
            fallback_reference: Vec::new(),
        });
    }
    let mut bytes = vec![INLINE];
    row.id.encode(&mut bytes)?;
    let identity = bytes.len();
    row.type_.encode(&mut bytes)?;
    row.delivery.encode(&mut bytes)?;
    row.time_created.encode(&mut bytes)?;
    row.data.encode(&mut bytes)?;
    if bytes.len() <= INLINE_BYTES {
        return Ok(Encoded {
            page: bytes,
            overflow: None,
            fallback_reference: Vec::new(),
        });
    }
    let mut fallback_reference = bytes[..identity].to_vec();
    fallback_reference[0] = REFERENCE;
    let marker = overflow_marker(bytes.len())?;
    Ok(Encoded {
        page: marker,
        overflow: Some(bytes),
        fallback_reference,
    })
}

fn todo_value(row: &super::Todo) -> Result<Encoded, Error> {
    let mut bytes = vec![INLINE];
    row.content.encode(&mut bytes)?;
    row.status.encode(&mut bytes)?;
    row.priority.encode(&mut bytes)?;
    if bytes.len() <= INLINE_BYTES {
        return Ok(Encoded {
            page: bytes,
            overflow: None,
            fallback_reference: Vec::new(),
        });
    }
    let marker = overflow_marker(bytes.len())?;
    Ok(Encoded {
        page: marker,
        overflow: Some(bytes),
        fallback_reference: vec![REFERENCE],
    })
}

struct Edit {
    item: Item,
    overflow: Option<Vec<u8>>,
    fallback_reference: Vec<u8>,
}

type Buckets = BTreeMap<i64, BTreeMap<i64, Option<Edit>>>;

#[derive(Default)]
pub(crate) struct Changes {
    edits: BTreeMap<(LosslessString, i64), Buckets>,
    bytes: usize,
}

impl Changes {
    pub(crate) fn observe(&mut self, row: &dyn Any, deleted: bool) -> Result<(), Error> {
        let (owner, kind, position, flags, encoded) =
            if let Some(row) = row.downcast_ref::<Pending>() {
                (
                    &row.session_id,
                    PENDING,
                    row.admitted_seq,
                    PendingKind::of(row),
                    (!deleted).then(|| pending_value(row)).transpose()?,
                )
            } else if let Some(row) = row.downcast_ref::<super::Todo>() {
                (
                    &row.session_id,
                    TODOS,
                    row.position,
                    PendingKind::Other,
                    (!deleted).then(|| todo_value(row)).transpose()?,
                )
            } else {
                return Err(INVALID);
            };
        let encoded_bytes = encoded.as_ref().map_or(0, |encoded| {
            encoded.page.capacity()
                + encoded.overflow.as_ref().map_or(0, Vec::capacity)
                + encoded.fallback_reference.capacity()
        });
        self.bytes += owner.heap_bytes() + 64 + encoded_bytes;
        let edit = encoded.map(|encoded| Edit {
            item: Item {
                position,
                kind: flags,
                value: encoded.page,
            },
            overflow: encoded.overflow,
            fallback_reference: encoded.fallback_reference,
        });
        self.edits
            .entry((owner.clone(), kind))
            .or_default()
            .entry(position.div_euclid(WIDTH))
            .or_default()
            .insert(position, edit);
        Ok(())
    }

    pub(crate) fn full(&self) -> bool {
        self.bytes >= BATCH_BYTES
    }

    pub(crate) fn flush(self, tx: &mut Write<'_>) -> Result<(), Error> {
        let has_overflow = tx.registered::<OverflowTable>();
        for ((owner, kind), buckets) in self.edits {
            let header = page_key(&owner, kind, HEADER);
            let mut stats = tx
                .get::<PageTable>(&header)?
                .and_then(|page| page.summary)
                .unwrap_or_default();
            for (bucket, edits) in buckets {
                let key = page_key(&owner, kind, bucket);
                let mut page = tx.get::<PageTable>(&key)?.unwrap_or_else(|| Page {
                    owner: owner.clone(),
                    kind,
                    bucket,
                    items: Vec::new(),
                    summary: None,
                });
                for (position, edit) in edits {
                    let (index, had_overflow) = match page
                        .items
                        .binary_search_by_key(&position, |item| item.position)
                    {
                        Ok(i) => {
                            let removed = page.items.remove(i);
                            let was_overflow = removed.value.first() == Some(&OVERFLOW);
                            stats.account(&removed, -1)?;
                            (i, was_overflow)
                        }
                        Err(i) => (i, false),
                    };
                    if let Some(mut edit) = edit {
                        if let Some(overflow_bytes) = edit.overflow {
                            if has_overflow {
                                OverflowTable::put(
                                    tx,
                                    &Overflow {
                                        owner: owner.clone(),
                                        kind,
                                        position,
                                        value: Payload(overflow_bytes),
                                    },
                                )?;
                            } else {
                                edit.item.value = edit.fallback_reference;
                            }
                        } else if has_overflow && had_overflow {
                            tx.delete::<OverflowTable>(&overflow_key(&owner, kind, position))?;
                        }
                        stats.account(&edit.item, 1)?;
                        page.items.insert(index, edit.item);
                    } else if has_overflow && had_overflow {
                        tx.delete::<OverflowTable>(&overflow_key(&owner, kind, position))?;
                    }
                }
                if page.items.is_empty() {
                    tx.delete::<PageTable>(&key)?;
                } else {
                    PageTable::put(tx, &page)?;
                }
            }
            if stats == Summary::default() {
                tx.delete::<PageTable>(&header)?;
            } else {
                PageTable::put(tx, &stats.header(owner, kind))?;
            }
        }
        Ok(())
    }
}

fn summary(snapshot: &Snapshot, owner: &LosslessString, kind: i64) -> Result<Summary, Error> {
    if let Some(header) = snapshot.get::<PageTable>(&page_key(owner, kind, HEADER))? {
        return header.summary.ok_or(INVALID);
    }
    let prefix = key(owner);
    let empty = if kind == PENDING {
        snapshot
            .index_cursors::<PendingTable>(
                PENDING_ORDER,
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: None,
                    limit: 1,
                },
            )?
            .is_empty()
    } else {
        let end = tuple_key(&[KeyPart::String(owner), KeyPart::I64(i64::MAX)]);
        snapshot
            .scan::<TodoTable>(Bound::Included(&prefix), Bound::Included(&end), 1)?
            .is_empty()
    };
    if !empty {
        return Err(INVALID);
    }
    Ok(Summary::default())
}

pub fn pending_kind(
    snapshot: &Snapshot,
    owner: &LosslessString,
) -> Result<Option<PendingKind>, Error> {
    let stats = summary(snapshot, owner, PENDING)?;
    Ok(if stats.compactions > 0 {
        Some(PendingKind::Compaction)
    } else if stats.deliverable > 0 {
        Some(PendingKind::Deliverable)
    } else if stats.rows > 0 {
        Some(PendingKind::Other)
    } else {
        None
    })
}

fn read<T>(
    snapshot: &Snapshot,
    owner: &LosslessString,
    kind: i64,
    mut decode: impl FnMut(i64, u8, &mut &[u8]) -> Result<T, Error>,
) -> Result<Vec<T>, Error> {
    let expected = summary(snapshot, owner, kind)?;
    let mut after = page_key(owner, kind, HEADER);
    let end = page_key(owner, kind, i64::MAX);
    let mut result = Vec::new();
    let mut actual = Summary::default();
    while let Some(page) = snapshot
        .scan::<PageTable>(Bound::Excluded(&after), Bound::Included(&end), 1)?
        .pop()
    {
        after = PageTable::primary_key(&page);
        result.reserve(page.items.len());
        for item in page.items {
            actual.account(&item, 1)?;
            let (&tag, mut input) = item.value.split_first().ok_or(INVALID)?;
            if tag == OVERFLOW {
                let expected_len =
                    usize::try_from(i64::decode(&mut input)?).map_err(|_| INVALID)?;
                if !input.is_empty() || expected_len == 0 {
                    return Err(INVALID);
                }
                let overflow = snapshot
                    .get::<OverflowTable>(&overflow_key(owner, kind, item.position))?
                    .ok_or(INVALID)?;
                if overflow.value.0.len() != expected_len {
                    return Err(INVALID);
                }
                let (&inner_tag, mut inner_input) =
                    overflow.value.0.split_first().ok_or(INVALID)?;
                if inner_tag != INLINE {
                    return Err(INVALID);
                }
                result.push(decode(item.position, INLINE, &mut inner_input)?);
                if !inner_input.is_empty() {
                    return Err(INVALID);
                }
            } else {
                result.push(decode(item.position, tag, &mut input)?);
                if !input.is_empty() {
                    return Err(INVALID);
                }
            }
        }
    }
    if expected != actual {
        return Err(INVALID);
    }
    Ok(result)
}

pub(crate) fn replay<T: redb::ReadableTable<&'static [u8], &'static [u8]>>(
    open: impl Fn(&'static str) -> Result<T, redb::TableError>,
    mut visit: impl FnMut(usize, &[u8], &[u8]) -> Result<(), Error>,
) -> Result<(u64, u64), Error> {
    type ReplayVisit<'a> = &'a mut dyn FnMut(usize, &[u8], &[u8]) -> Result<(), Error>;
    let mut page: Option<Page> = None;
    let mut stats = Summary::default();
    let mut page_count = 0;
    let mut overflow_count = 0;
    let mut publish = |page: Page, visit: ReplayVisit<'_>| -> Result<(), Error> {
        page_count += 1;
        visit(
            0,
            &PageTable::primary_key(&page),
            &PageTable::encode(&page)?,
        )
    };
    let mut append = |owner: LosslessString,
                      kind,
                      position: i64,
                      flags,
                      encoded: Encoded|
     -> Result<(), Error> {
        let bucket = position.div_euclid(WIDTH);
        if page
            .as_ref()
            .is_some_and(|p| p.owner != owner || p.kind != kind || p.bucket != bucket)
        {
            let completed = page.take().expect("completed collection page");
            if completed.owner != owner || completed.kind != kind {
                publish(
                    std::mem::take(&mut stats).header(completed.owner.clone(), completed.kind),
                    &mut visit,
                )?;
            }
            publish(completed, &mut visit)?;
        }
        if let Some(overflow_bytes) = encoded.overflow {
            let overflow = Overflow {
                owner: owner.clone(),
                kind,
                position,
                value: Payload(overflow_bytes),
            };
            visit(
                1,
                &OverflowTable::primary_key(&overflow),
                &OverflowTable::encode(&overflow)?,
            )?;
            overflow_count += 1;
        }
        let item = Item {
            position,
            kind: flags,
            value: encoded.page,
        };
        stats.account(&item, 1)?;
        page.get_or_insert_with(|| Page {
            owner,
            kind,
            bucket,
            items: Vec::new(),
            summary: None,
        })
        .items
        .push(item);
        Ok(())
    };
    let pending = open(PendingTable::NAME)?;
    let order = PendingTable::INDEXES
        .iter()
        .find(|index| index.name == PENDING_ORDER)
        .ok_or(Error::UnregisteredIndex)?;
    let index = open(order.name)?;
    if index.len()? != pending.len()? {
        return Err(INVALID);
    }
    for item in index.iter()? {
        let (logical, primary) = item?;
        let row = PendingTable::decode(pending.get(primary.value())?.ok_or(INVALID)?.value())?;
        if PendingTable::primary_key(&row) != primary.value()
            || PendingTable::index_key(order, &row)?.as_deref() != Some(logical.value())
        {
            return Err(INVALID);
        }
        let value = pending_value(&row)?;
        let flags = PendingKind::of(&row);
        append(row.session_id, PENDING, row.admitted_seq, flags, value)?;
    }
    for item in open(TodoTable::NAME)?.iter()? {
        let (primary, value) = item?;
        let row = TodoTable::decode(value.value())?;
        if TodoTable::primary_key(&row) != primary.value() {
            return Err(INVALID);
        }
        let value = todo_value(&row)?;
        append(
            row.session_id,
            TODOS,
            row.position,
            PendingKind::Other,
            value,
        )?;
    }
    if let Some(page) = page {
        publish(stats.header(page.owner.clone(), page.kind), &mut visit)?;
        publish(page, &mut visit)?;
    }
    Ok((page_count, overflow_count))
}

pub fn pending(snapshot: &Snapshot, owner: &LosslessString) -> Result<Vec<Pending>, Error> {
    read(snapshot, owner, PENDING, |admitted_seq, tag, input| {
        if tag == MALFORMED {
            return Err(Error::Rejected("invalid pending input"));
        }
        let id = LosslessString::decode(input)?;
        match tag {
            INLINE => Ok(Pending {
                id,
                session_id: owner.clone(),
                admitted_seq,
                type_: LosslessString::decode(input)?,
                delivery: Option::decode(input)?,
                time_created: i64::decode(input)?,
                data: JsonValue::decode(input)?,
            }),
            REFERENCE => snapshot
                .get::<PendingTable>(&key(&id))?
                .filter(|row| row.session_id == *owner && row.admitted_seq == admitted_seq)
                .ok_or(INVALID),
            _ => Err(INVALID),
        }
    })
}

pub fn todos(snapshot: &Snapshot, owner: &LosslessString) -> Result<Vec<Todo>, Error> {
    read(snapshot, owner, TODOS, |position, tag, input| match tag {
        INLINE => Ok(Todo {
            content: LosslessString::decode(input)?,
            status: LosslessString::decode(input)?,
            priority: LosslessString::decode(input)?,
        }),
        REFERENCE => {
            let key = tuple_key(&[KeyPart::String(owner), KeyPart::I64(position)]);
            let row = snapshot.get::<TodoTable>(&key)?.ok_or(INVALID)?;
            Ok(Todo {
                content: row.content,
                status: row.status,
                priority: row.priority,
            })
        }
        _ => Err(INVALID),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Metadata, Options, Store, native, project,
        session::{Session, SessionTable},
    };
    use ycoding_schema::parse_json;

    fn s(value: &str) -> LosslessString {
        value.into()
    }

    fn seed_session(store: &Store, id: &str) {
        let session_id = s(id);
        store
            .submit(move |tx| {
                project::ProjectTable::insert(
                    tx,
                    &project::Project {
                        id: s("prj_overflow"),
                        worktree: s("/synthetic"),
                        vcs: None,
                        name: None,
                        icon_url: None,
                        icon_url_override: None,
                        icon_color: None,
                        commands: None,
                        time_created: 1,
                        time_updated: 1,
                        time_initialized: None,
                        sandboxes: Vec::new(),
                    },
                )?;
                SessionTable::insert(
                    tx,
                    &Session {
                        id: session_id.clone(),
                        project_id: s("prj_overflow"),
                        workspace_id: None,
                        parent_id: None,
                        fork_session_id: None,
                        fork_message_id: None,
                        fork_seq: None,
                        directory: s("/synthetic"),
                        path: None,
                        title: session_id,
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
                        agent: Some(s("build")),
                        model: None,
                        profile_binding: None,
                        daybreak: None,
                        time_created: 1,
                        time_updated: 1,
                        time_archived: None,
                        time_removed: None,
                        time_active: None,
                        time_pinned: None,
                        time_suspended: None,
                        usage_pruned_through: None,
                        origin: None,
                        scope: s("bound"),
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
    }

    #[test]
    fn large_pending_and_todo_use_overflow_table_without_touching_source_tables() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([11; 16], 1),
        )
        .unwrap();
        seed_session(&store, "ses_overflow");
        let large_text = "x".repeat(INLINE_BYTES + 2_048);
        let large_pending = Pending {
            id: s("msg_large"),
            session_id: s("ses_overflow"),
            admitted_seq: 1,
            type_: s("user"),
            delivery: Some(s("steer")),
            time_created: 10,
            data: parse_json(&format!(r#"{{"text":"{large_text}"}}"#)).unwrap(),
        };
        let large_todo = super::super::Todo {
            session_id: s("ses_overflow"),
            content: s(&large_text),
            status: s("pending"),
            priority: s("high"),
            position: 0,
            time_created: 10,
            time_updated: 10,
        };
        let p = large_pending.clone();
        let t = large_todo.clone();
        store
            .submit(move |tx| {
                PendingTable::insert(tx, &p)?;
                TodoTable::insert(tx, &t)
            })
            .unwrap()
            .wait()
            .unwrap();

        let stmt = store.client().read_statement(64);
        let snap = stmt.client().snapshot().unwrap();
        let got_pending = pending(&snap, &s("ses_overflow")).unwrap();
        let got_todos = todos(&snap, &s("ses_overflow")).unwrap();
        assert_eq!(got_pending, vec![large_pending.clone()]);
        assert_eq!(got_todos.len(), 1);
        assert_eq!(got_todos[0].content, large_todo.content);
        let usage = stmt.usage();
        assert!(!usage.tables.contains_key(PendingTable::NAME));
        assert!(!usage.tables.contains_key(TodoTable::NAME));
        assert!(usage.tables.contains_key(PageTable::NAME));
        assert!(usage.tables.contains_key(OverflowTable::NAME));
        assert!(
            !Collection::Pending
                .warmable(&snap, &s("ses_overflow"), INLINE_BYTES)
                .unwrap()
        );
        assert!(
            Collection::Pending
                .warmable(&snap, &s("ses_overflow"), INLINE_BYTES * 4)
                .unwrap()
        );
        drop(snap);

        let mut shrunk = large_pending;
        shrunk.data = parse_json(r#"{"text":"small"}"#).unwrap();
        let s_row = shrunk.clone();
        store
            .submit(move |tx| {
                PendingTable::put(tx, &s_row)?;
                tx.delete::<TodoTable>(&tuple_key(&[
                    KeyPart::String(&s("ses_overflow")),
                    KeyPart::I64(0),
                ]))?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        let snap = store.snapshot().unwrap();
        assert_eq!(pending(&snap, &s("ses_overflow")).unwrap(), vec![shrunk]);
        assert!(todos(&snap, &s("ses_overflow")).unwrap().is_empty());
        assert!(
            snap.scan::<OverflowTable>(Bound::Unbounded, Bound::Unbounded, 10)
                .unwrap()
                .is_empty()
        );
        drop(snap);
        store.shutdown().unwrap();
    }
}
