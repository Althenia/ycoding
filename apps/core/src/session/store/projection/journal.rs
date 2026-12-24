use crate::{session::index::decode_string_key, skip};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    cell::RefCell,
    ops::Bound,
    rc::Rc,
    time::{SystemTime, UNIX_EPOCH},
};
use ycoding_schema::{LosslessString, domain};
use ycoding_store::{
    Client, Error, KeyPart, Metadata, Snapshot, TableDeclaration, TableSpec, Write, analytics,
    resources::{KvTable, SequenceTable, get_kv, remove_kv, set_kv},
    session::Document,
    tuple_key,
};

pub const PARTITIONS: usize = 16;
pub const DEFAULT_MAX_ENTRIES: usize = 65_536;
pub const DEFAULT_MAX_BYTES: usize = 32 * 1024 * 1024;
pub const DEFAULT_BATCH_LIMIT: usize = 128;
pub const JOURNAL_SCHEMA_VERSION: u32 = 1;

const META_KEY: &str = "proj.v1.meta";
const CHANGE_PREFIX: &str = "proj.v1.chg.";
const CHECKPOINT_PREFIX: &str = "proj.v1.chk.";
const CHECKPOINT_PREFIX_END: &str = "proj.v1.chk/";
const FACT_POSITION_KEY: &str = "projection.journal.read";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PartitionDomain {
    Session,
    Project,
    Quota,
    Incident,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JournalLimits {
    pub max_entries: usize,
    pub max_bytes: usize,
}

impl Default for JournalLimits {
    fn default() -> Self {
        Self {
            max_entries: DEFAULT_MAX_ENTRIES,
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeInput {
    pub table: String,
    pub entity_key: Vec<u8>,
    pub owner_key: Vec<u8>,
    pub domain: PartitionDomain,
    pub op: String,
    pub fact_seq: Option<i64>,
    pub views: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalEntry {
    pub offset: u64,
    pub partition: u8,
    pub table: String,
    pub entity_key: Vec<u8>,
    pub owner_key: Vec<u8>,
    pub revision: u64,
    pub generation: u64,
    pub op: String,
    pub fact_seq: Option<i64>,
    pub views: Vec<String>,
    pub bytes: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalMeta {
    pub schema_version: u32,
    pub database_id: String,
    pub database_generation: u64,
    pub head_offset: u64,
    pub retention_floor: u64,
    pub total_entries: usize,
    pub total_bytes: usize,
    pub partition_heads: [u64; PARTITIONS],
    pub partition_floors: [u64; PARTITIONS],
    pub last_fact_seq: i64,
    pub source_gap_floor: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartitionCheckpoint {
    pub consumer: String,
    pub schema_version: u32,
    pub partition: u8,
    pub database_id: String,
    pub database_generation: u64,
    pub build_epoch: u64,
    pub applied_offset: u64,
    pub gap_from: Option<u64>,
    pub rebuild_required: bool,
    pub last_fact_seq: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PublishResult {
    pub published: usize,
    pub truncated: usize,
    pub gap_marked: usize,
    pub head_offset: u64,
    pub retention_floor: u64,
    pub total_entries: usize,
    pub total_bytes: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplayReport {
    pub ingested_facts: usize,
    pub applied: usize,
    pub duplicates_skipped: usize,
    pub rebuilt_partitions: usize,
    pub held_partitions: usize,
    pub build_epoch: u64,
    pub has_more: bool,
    pub rebuild_reason: Option<&'static str>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PartitionLag {
    pub partition: u8,
    pub applied_offset: u64,
    pub head_offset: u64,
    pub floor_offset: u64,
    pub pending: u64,
    pub rebuild_required: bool,
    pub gap_from: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsumerLag {
    pub total_pending: u64,
    pub uningested_facts: i64,
    pub partitions_needing_rebuild: usize,
    pub partitions: Vec<PartitionLag>,
}

#[derive(Clone, Debug)]
pub struct ConsumerPlan {
    pub meta: JournalMeta,
    pub rebuild_partitions: usize,
    pub current_build_epoch: u64,
    pub next_build_epoch: u64,
    pub pending_partitions: Vec<u8>,
    pub rebuild_reason: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BatchOutcome {
    pub applied: usize,
    pub duplicates_skipped: usize,
    pub held: bool,
    pub has_more: bool,
}

thread_local! {
    static WRITE_OBSERVER: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

pub(crate) fn observe_writes<T>(observer: Rc<dyn Fn()>, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<Rc<dyn Fn()>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            WRITE_OBSERVER.set(self.0.take());
        }
    }
    let _restore = Restore(WRITE_OBSERVER.replace(Some(observer)));
    run()
}

pub(crate) const PROGRESS_ROWS: usize = 256;

thread_local! {
    static READ_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn read_rows(rows: usize) {
    let total = READ_ROWS.get() + rows;
    READ_ROWS.set(total % PROGRESS_ROWS);
    if total >= PROGRESS_ROWS {
        wrote();
    }
}

pub fn position(snapshot: &Snapshot) -> Result<i64, Error> {
    Ok(read_meta(snapshot)?.map_or(0, |meta| meta.last_fact_seq))
}

static PROGRESS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn progress() -> u64 {
    PROGRESS.load(std::sync::atomic::Ordering::Relaxed)
}

fn wrote() {
    PROGRESS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Some(observer) = WRITE_OBSERVER.with_borrow(Clone::clone) {
        observer();
    }
}

pub fn supported(client: &Client) -> bool {
    client
        .catalog()
        .tables()
        .contains(&TableDeclaration::of::<KvTable>())
}

fn ensure_kv_supported(client: &Client) -> Result<(), Error> {
    if !supported(client) {
        return Err(Error::UnregisteredTable(KvTable::NAME));
    }
    Ok(())
}

fn facts_supported(client: &Client) -> bool {
    let tables = client.catalog().tables();
    tables.contains(&TableDeclaration::of::<analytics::facts::FactTable>())
        && tables.contains(&TableDeclaration::of::<SequenceTable>())
        && tables.contains(&TableDeclaration::of::<analytics::facts::CursorTable>())
}

pub fn partition_for(domain: PartitionDomain, owner: &[u8]) -> u8 {
    const OFFSET_BASIS: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x100000001b3;
    let mut hash = OFFSET_BASIS;
    for byte in b"ycoding.proj.v1:" {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    let tag = match domain {
        PartitionDomain::Session => 1u8,
        PartitionDomain::Project => 2u8,
        PartitionDomain::Quota => 3u8,
        PartitionDomain::Incident => 4u8,
    };
    hash ^= u64::from(tag);
    hash = hash.wrapping_mul(PRIME);
    for byte in owner {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xff51afd7ed558ccd);
    hash ^= hash >> 33;
    (hash & 0x0f) as u8
}

pub fn route_table_change(table: &str, key: &[u8]) -> (PartitionDomain, Vec<u8>, u8) {
    let domain = match table {
        "project" | "directory" => PartitionDomain::Project,
        "provider_quota_snapshot"
        | "provider_quota_sample"
        | "session_provider_request"
        | "session_usage"
        | "usage_analytics_request" => PartitionDomain::Quota,
        "model_incident"
        | "model_incident_rollup"
        | "model_incident_bucket"
        | "model_incident_point" => PartitionDomain::Incident,
        _ => PartitionDomain::Session,
    };
    let partition = partition_for(domain, key);
    (domain, key.to_vec(), partition)
}

fn kv_key(raw: &str) -> Vec<u8> {
    let text = LosslessString::from(raw);
    tuple_key(&[KeyPart::String(&text)])
}

fn change_key_str(partition: u8, offset: u64) -> String {
    format!("{CHANGE_PREFIX}{partition:02}.{offset:020}")
}

fn change_offset(key: &[u8]) -> Option<u64> {
    decode_string_key(key)?
        .to_utf8()
        .ok()?
        .rsplit('.')
        .next()?
        .parse()
        .ok()
}

fn partition_start_key(partition: u8, after_offset: u64) -> Bound<Vec<u8>> {
    if after_offset == 0 {
        Bound::Included(kv_key(&format!("{CHANGE_PREFIX}{partition:02}.")))
    } else {
        Bound::Excluded(kv_key(&change_key_str(partition, after_offset)))
    }
}

fn partition_end_key(partition: u8) -> Vec<u8> {
    kv_key(&format!("{CHANGE_PREFIX}{partition:02}.:"))
}

fn checkpoint_key_str(consumer: &str, schema_version: u32, partition: u8) -> String {
    format!("{CHECKPOINT_PREFIX}{consumer}.v{schema_version:04}.{partition:02}")
}

fn hex_id(bytes: &[u8; 16]) -> String {
    let mut out = String::with_capacity(32);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn encode_doc<T: Serialize>(value: &T) -> Result<(Document<domain::Json>, usize), Error> {
    let text = serde_json::to_string(value)
        .map_err(|_| Error::Incompatible("failed to encode projection journal record"))?;
    let len = text.len();
    let json = ycoding_schema::parse_json(&text)
        .map_err(|_| Error::Incompatible("invalid projection journal json"))?;
    let doc = Document::new(json)?;
    Ok((doc, len))
}

fn decode_doc<T: DeserializeOwned>(doc: &Document<domain::Json>) -> Result<T, Error> {
    let text = ycoding_schema::stringify_json(doc.value());
    serde_json::from_str(&text)
        .map_err(|_| Error::Incompatible("failed to decode projection journal record"))
}

fn empty_meta(metadata: &Metadata) -> JournalMeta {
    JournalMeta {
        schema_version: JOURNAL_SCHEMA_VERSION,
        database_id: hex_id(&metadata.database_identity),
        database_generation: metadata.generation,
        ..JournalMeta::default()
    }
}

pub fn read_meta(snapshot: &Snapshot) -> Result<Option<JournalMeta>, Error> {
    let Some(doc) = get_kv(snapshot, &LosslessString::from(META_KEY))? else {
        return Ok(None);
    };
    decode_doc(&doc).map(Some)
}

fn read_meta_tx(tx: &mut Write<'_>) -> Result<Option<JournalMeta>, Error> {
    let Some(row) = tx.get::<KvTable>(&kv_key(META_KEY))? else {
        return Ok(None);
    };
    decode_doc(&row.value).map(Some)
}

fn write_meta_tx(tx: &mut Write<'_>, meta: &JournalMeta, now: i64) -> Result<(), Error> {
    let (doc, _) = encode_doc(meta)?;
    set_kv(tx, &LosslessString::from(META_KEY), &doc, now)
}

pub fn read_checkpoint(
    snapshot: &Snapshot,
    consumer: &str,
    schema_version: u32,
    partition: u8,
) -> Result<Option<PartitionCheckpoint>, Error> {
    let key = LosslessString::from(checkpoint_key_str(consumer, schema_version, partition));
    let Some(doc) = get_kv(snapshot, &key)? else {
        return Ok(None);
    };
    decode_doc(&doc).map(Some)
}

fn write_checkpoint_tx(
    tx: &mut Write<'_>,
    checkpoint: &PartitionCheckpoint,
    now: i64,
) -> Result<(), Error> {
    let key = LosslessString::from(checkpoint_key_str(
        &checkpoint.consumer,
        checkpoint.schema_version,
        checkpoint.partition,
    ));
    let (doc, _) = encode_doc(checkpoint)?;
    set_kv(tx, &key, &doc, now)
}

fn oldest_in_partition_tx(
    tx: &mut Write<'_>,
    partition: u8,
    after_offset: u64,
) -> Result<Option<(LosslessString, JournalEntry)>, Error> {
    let start = partition_start_key(partition, after_offset);
    let end = partition_end_key(partition);
    let rows = tx.scan::<KvTable>(
        match &start {
            Bound::Included(bytes) => Bound::Included(bytes.as_slice()),
            Bound::Excluded(bytes) => Bound::Excluded(bytes.as_slice()),
            Bound::Unbounded => Bound::Unbounded,
        },
        Bound::Excluded(end.as_slice()),
        1,
    )?;
    let Some(row) = rows.into_iter().next() else {
        return Ok(None);
    };
    let entry: JournalEntry = decode_doc(&row.value)?;
    Ok(Some((row.key, entry)))
}

fn mark_checkpoint_gaps_tx(
    tx: &mut Write<'_>,
    meta: &JournalMeta,
    affected_partitions: &[Option<u64>; PARTITIONS],
    source_gap_floor: Option<i64>,
    force_all_identity: bool,
    now: i64,
) -> Result<usize, Error> {
    let mut marked = 0usize;
    let prefix = kv_key(CHECKPOINT_PREFIX);
    let end = kv_key(CHECKPOINT_PREFIX_END);
    let mut after: Option<Vec<u8>> = None;
    loop {
        let start_bound = match after.as_deref() {
            Some(prev) => Bound::Excluded(prev),
            None => Bound::Included(prefix.as_slice()),
        };
        let rows = tx.scan::<KvTable>(start_bound, Bound::Excluded(end.as_slice()), 256)?;
        if rows.is_empty() {
            break;
        }
        let batch_len = rows.len();
        after = rows.last().map(KvTable::primary_key);
        for row in rows {
            let mut chk: PartitionCheckpoint = decode_doc(&row.value)?;
            let p = chk.partition as usize;
            let mut gap_offset = None;
            let mut touched_partition = false;
            if p < PARTITIONS && meta.partition_floors[p] > chk.applied_offset {
                gap_offset = Some(chk.applied_offset.saturating_add(1));
                touched_partition = affected_partitions[p].is_some();
            }
            if let Some(floor) = source_gap_floor
                && floor > chk.last_fact_seq
            {
                gap_offset =
                    Some(gap_offset.unwrap_or_else(|| chk.applied_offset.saturating_add(1)));
                touched_partition = true;
            }
            if force_all_identity
                && (chk.database_id != meta.database_id
                    || chk.database_generation != meta.database_generation)
            {
                gap_offset =
                    Some(gap_offset.unwrap_or_else(|| chk.applied_offset.saturating_add(1)));
                touched_partition = true;
            }
            if let Some(offset) = gap_offset {
                let was_marked = chk.rebuild_required;
                chk.rebuild_required = true;
                chk.gap_from = Some(chk.gap_from.map_or(offset, |prev| prev.min(offset)));
                write_checkpoint_tx(tx, &chk, now)?;
                if !was_marked || touched_partition {
                    marked += 1;
                }
            }
        }
        if batch_len < 256 {
            break;
        }
    }
    Ok(marked)
}

fn publish_changes_in_tx(
    tx: &mut Write<'_>,
    changes: Vec<ChangeInput>,
    limits: JournalLimits,
    advance_last_fact_seq: Option<i64>,
    source_gap_floor: Option<i64>,
) -> Result<PublishResult, Error> {
    let now = now_ms();
    let db_id = hex_id(&tx.metadata().database_identity);
    let db_gen = tx.metadata().generation;
    let mut identity_changed = false;
    let mut meta = match read_meta_tx(tx)? {
        Some(mut existing) => {
            if existing.database_id != db_id
                || existing.database_generation != db_gen
                || existing.schema_version != JOURNAL_SCHEMA_VERSION
            {
                existing.database_id = db_id;
                existing.database_generation = db_gen;
                existing.schema_version = JOURNAL_SCHEMA_VERSION;
                identity_changed = true;
            }
            existing
        }
        None => empty_meta(tx.metadata()),
    };

    let mut published = 0usize;
    let mut truncated = 0usize;
    let mut affected_partitions: [Option<u64>; PARTITIONS] = [None; PARTITIONS];

    for change in changes {
        let partition = partition_for(change.domain, &change.owner_key);
        let p = partition as usize;
        let next_rev = meta.head_offset.saturating_add(1);
        let next_offset = meta.partition_heads[p].saturating_add(1);
        let key_str = change_key_str(partition, next_offset);

        let mut entry = JournalEntry {
            offset: next_offset,
            partition,
            table: change.table,
            entity_key: change.entity_key,
            owner_key: change.owner_key,
            revision: next_rev,
            generation: meta.database_generation,
            op: change.op,
            fact_seq: change.fact_seq,
            views: change.views,
            bytes: 0,
        };
        let (_, prelim_len) = encode_doc(&entry)?;
        entry.bytes = key_str.len().saturating_add(prelim_len);
        let (mut doc, final_len) = encode_doc(&entry)?;
        let charge = key_str.len().saturating_add(final_len);
        if charge != entry.bytes {
            entry.bytes = charge;
            let (doc2, len2) = encode_doc(&entry)?;
            let final_charge = key_str.len().saturating_add(len2);
            if final_charge != entry.bytes {
                entry.bytes = final_charge;
                let (doc3, _) = encode_doc(&entry)?;
                doc = doc3;
            } else {
                doc = doc2;
            }
        }

        meta.head_offset = next_rev;
        meta.partition_heads[p] = next_offset;

        if limits.max_entries == 0 || entry.bytes > limits.max_bytes {
            meta.partition_floors[p] = meta.partition_floors[p].max(next_offset);
            meta.retention_floor = meta.retention_floor.max(next_rev);
            affected_partitions[p] =
                Some(affected_partitions[p].map_or(next_offset, |old| old.min(next_offset)));
            truncated += 1;
            continue;
        }

        set_kv(tx, &LosslessString::from(key_str), &doc, now)?;
        meta.total_entries = meta.total_entries.saturating_add(1);
        meta.total_bytes = meta.total_bytes.saturating_add(entry.bytes);
        published += 1;
    }

    if meta.total_entries > limits.max_entries || meta.total_bytes > limits.max_bytes {
        let mut oldest: [Option<(LosslessString, JournalEntry)>; PARTITIONS] =
            std::array::from_fn(|_| None);
        for (p, slot) in oldest.iter_mut().enumerate() {
            if meta.partition_heads[p] > meta.partition_floors[p] {
                *slot = oldest_in_partition_tx(tx, p as u8, 0)?;
            }
        }
        while meta.total_entries > limits.max_entries || meta.total_bytes > limits.max_bytes {
            let Some(best_p) = oldest
                .iter()
                .enumerate()
                .filter_map(|(p, slot)| slot.as_ref().map(|(_, e)| (p, e.revision)))
                .min_by_key(|(_, rev)| *rev)
                .map(|(p, _)| p)
            else {
                meta.total_entries = 0;
                meta.total_bytes = 0;
                break;
            };
            let (evict_key, evicted) = oldest[best_p].take().expect("selected partition has entry");
            remove_kv(tx, &evict_key)?;
            meta.total_entries = meta.total_entries.saturating_sub(1);
            meta.total_bytes = meta.total_bytes.saturating_sub(evicted.bytes);
            meta.partition_floors[best_p] = meta.partition_floors[best_p].max(evicted.offset);
            meta.retention_floor = meta.retention_floor.max(evicted.revision);
            affected_partitions[best_p] = Some(
                affected_partitions[best_p].map_or(evicted.offset, |old| old.min(evicted.offset)),
            );
            truncated += 1;
            oldest[best_p] = oldest_in_partition_tx(tx, best_p as u8, evicted.offset)?;
        }
    }

    if let Some(seq) = advance_last_fact_seq {
        meta.last_fact_seq = meta.last_fact_seq.max(seq);
    }
    if let Some(floor) = source_gap_floor {
        meta.source_gap_floor = meta.source_gap_floor.max(floor);
    }

    let gap_marked = if affected_partitions.iter().any(Option::is_some)
        || source_gap_floor.is_some()
        || identity_changed
    {
        mark_checkpoint_gaps_tx(
            tx,
            &meta,
            &affected_partitions,
            source_gap_floor,
            identity_changed,
            now,
        )?
    } else {
        0
    };

    write_meta_tx(tx, &meta, now)?;

    Ok(PublishResult {
        published,
        truncated,
        gap_marked,
        head_offset: meta.head_offset,
        retention_floor: meta.retention_floor,
        total_entries: meta.total_entries,
        total_bytes: meta.total_bytes,
    })
}

pub fn publish_changes(
    client: &Client,
    changes: Vec<ChangeInput>,
    limits: JournalLimits,
) -> Result<PublishResult, Error> {
    ensure_kv_supported(client)?;
    if changes.is_empty() {
        let snapshot = client.snapshot()?;
        let meta = read_meta(&snapshot)?.unwrap_or_else(|| empty_meta(client.metadata()));
        return Ok(PublishResult {
            published: 0,
            truncated: 0,
            gap_marked: 0,
            head_offset: meta.head_offset,
            retention_floor: meta.retention_floor,
            total_entries: meta.total_entries,
            total_bytes: meta.total_bytes,
        });
    }
    client
        .submit(move |tx| publish_changes_in_tx(tx, changes, limits, None, None))?
        .wait()
}

pub fn ingest_business_facts(
    client: &Client,
    limits: JournalLimits,
) -> Result<(usize, PublishResult, bool), Error> {
    ensure_kv_supported(client)?;
    if !facts_supported(client) {
        return Ok((0, PublishResult::default(), false));
    }
    let (batch, retained_floor, meta_seq, high_water) = {
        let snapshot = client.snapshot()?;
        let meta = read_meta(&snapshot)?;
        let last_seq = meta.as_ref().map_or(0, |m| m.last_fact_seq);
        let floor = analytics::facts::retained_floor(&snapshot)?;
        let facts = analytics::facts::page(&snapshot, last_seq, DEFAULT_BATCH_LIMIT)?;
        let high_water = analytics::facts::position(&snapshot, FACT_POSITION_KEY)?.high_water;
        (facts, floor, last_seq, high_water)
    };
    let has_source_gap = retained_floor > meta_seq;
    if batch.is_empty() && !has_source_gap {
        return Ok((0, PublishResult::default(), false));
    }
    let has_more = batch.len() >= DEFAULT_BATCH_LIMIT;
    let max_seq = batch.last().map_or(meta_seq, |f| f.sequence);
    let source_gap = has_source_gap.then_some(retained_floor);
    let (ingested, published) = client
        .submit(move |tx| {
            let current_seq = read_meta_tx(tx)?.map_or(0, |m| m.last_fact_seq);
            let changes: Vec<ChangeInput> = batch
                .into_iter()
                .filter(|fact| fact.sequence > current_seq)
                .map(|fact| {
                    let table = fact.kind.as_str().unwrap_or_default().to_owned();
                    let (domain, owner_key, _) = route_table_change(&table, &fact.identity);
                    let op = match fact.change {
                        analytics::facts::Change::Put => "put",
                        analytics::facts::Change::Remove => "remove",
                        analytics::facts::Change::Purge => "purge",
                    };
                    ChangeInput {
                        table,
                        entity_key: fact.identity,
                        owner_key,
                        domain,
                        op: op.to_owned(),
                        fact_seq: Some(fact.sequence),
                        views: Vec::new(),
                    }
                })
                .collect();
            let count = changes.len();
            let advance = if has_source_gap {
                high_water.max(retained_floor)
            } else {
                max_seq
            };
            let res = publish_changes_in_tx(tx, changes, limits, Some(advance), source_gap)?;
            Ok((count, res))
        })?
        .wait()?;
    wrote();
    Ok((ingested, published, has_more))
}

pub fn inspect_consumer(
    snapshot: &Snapshot,
    metadata: &Metadata,
    consumer: &str,
    schema_version: u32,
) -> Result<ConsumerPlan, Error> {
    let meta = read_meta(snapshot)?.unwrap_or_else(|| empty_meta(metadata));
    let current_db_id = hex_id(&metadata.database_identity);
    let current_db_gen = metadata.generation;
    let mut rebuild_partitions = 0usize;
    let mut max_epoch = 0u64;
    let mut pending_partitions = Vec::new();
    let mut rebuild_reason = None;
    for p in 0..PARTITIONS {
        let partition = p as u8;
        let head = meta.partition_heads[p];
        let floor = meta.partition_floors[p];
        match read_checkpoint(snapshot, consumer, schema_version, partition)? {
            None => {
                rebuild_partitions += 1;
                rebuild_reason.get_or_insert("no_checkpoint");
            }
            Some(chk) => {
                max_epoch = max_epoch.max(chk.build_epoch);
                let identity_mismatch = chk.database_id != current_db_id
                    || chk.database_generation != current_db_gen
                    || chk.schema_version != schema_version;
                let truncated_past = chk.applied_offset < floor;
                let source_gap = meta.source_gap_floor > chk.last_fact_seq;
                if chk.rebuild_required || identity_mismatch || truncated_past || source_gap {
                    rebuild_partitions += 1;
                    rebuild_reason.get_or_insert(if identity_mismatch {
                        "database_changed"
                    } else if source_gap {
                        "journal_behind_retirement"
                    } else {
                        "journal_entries_dropped"
                    });
                } else if chk.applied_offset < head {
                    pending_partitions.push(partition);
                }
            }
        }
    }
    Ok(ConsumerPlan {
        meta,
        rebuild_partitions,
        current_build_epoch: max_epoch,
        next_build_epoch: max_epoch.saturating_add(1),
        pending_partitions,
        rebuild_reason,
    })
}

pub fn consumer_lag(
    client: &Client,
    consumer: &str,
    schema_version: u32,
) -> Result<ConsumerLag, Error> {
    ensure_kv_supported(client)?;
    let snapshot = client.snapshot()?;
    let meta = read_meta(&snapshot)?.unwrap_or_else(|| empty_meta(client.metadata()));
    let current_db_id = hex_id(&client.metadata().database_identity);
    let current_db_gen = client.metadata().generation;
    let uningested_facts = if facts_supported(client) {
        let high_water = analytics::facts::position(&snapshot, FACT_POSITION_KEY)?.high_water;
        (high_water - meta.last_fact_seq).max(0)
    } else {
        0
    };
    let mut partitions = Vec::with_capacity(PARTITIONS);
    let mut total_pending = 0u64;
    let mut partitions_needing_rebuild = 0usize;
    for p in 0..PARTITIONS {
        let partition = p as u8;
        let head = meta.partition_heads[p];
        let floor = meta.partition_floors[p];
        let (applied, rebuild_required, gap_from) =
            match read_checkpoint(&snapshot, consumer, schema_version, partition)? {
                None => (0, true, None),
                Some(chk) => {
                    let identity_mismatch = chk.database_id != current_db_id
                        || chk.database_generation != current_db_gen
                        || chk.schema_version != schema_version;
                    let truncated_past = chk.applied_offset < floor;
                    let source_gap = meta.source_gap_floor > chk.last_fact_seq;
                    let needs =
                        chk.rebuild_required || identity_mismatch || truncated_past || source_gap;
                    let gap = chk
                        .gap_from
                        .or_else(|| truncated_past.then_some(chk.applied_offset.saturating_add(1)));
                    (chk.applied_offset, needs, gap)
                }
            };
        let pending = head.saturating_sub(applied);
        total_pending = total_pending.saturating_add(pending);
        if rebuild_required {
            partitions_needing_rebuild += 1;
        }
        partitions.push(PartitionLag {
            partition,
            applied_offset: applied,
            head_offset: head,
            floor_offset: floor,
            pending,
            rebuild_required,
            gap_from,
        });
    }
    Ok(ConsumerLag {
        total_pending,
        uningested_facts,
        partitions_needing_rebuild,
        partitions,
    })
}

pub fn record_rebuild_checkpoints(
    client: &Client,
    consumer: &str,
    schema_version: u32,
    build_epoch: u64,
    meta: &JournalMeta,
) -> Result<(), Error> {
    ensure_kv_supported(client)?;
    let consumer = consumer.to_owned();
    let meta = meta.clone();
    let db_id = hex_id(&client.metadata().database_identity);
    let db_gen = client.metadata().generation;
    client
        .submit(move |tx| {
            let now = now_ms();
            for p in 0..PARTITIONS {
                let chk = PartitionCheckpoint {
                    consumer: consumer.clone(),
                    schema_version,
                    partition: p as u8,
                    database_id: db_id.clone(),
                    database_generation: db_gen,
                    build_epoch,
                    applied_offset: meta.partition_heads[p],
                    gap_from: None,
                    rebuild_required: false,
                    last_fact_seq: meta.last_fact_seq,
                };
                write_checkpoint_tx(tx, &chk, now)?;
            }
            if read_meta_tx(tx)?.is_none() {
                write_meta_tx(tx, &meta, now)?;
            }
            Ok(())
        })?
        .wait()?;
    wrote();
    Ok(())
}

#[cfg(test)]
pub fn write_checkpoint_for_test(
    client: &Client,
    checkpoint: &PartitionCheckpoint,
) -> Result<(), Error> {
    ensure_kv_supported(client)?;
    let checkpoint = checkpoint.clone();
    client
        .submit(move |tx| write_checkpoint_tx(tx, &checkpoint, now_ms()))?
        .wait()
}

pub fn apply_partition_batch<F>(
    client: &Client,
    consumer: &str,
    schema_version: u32,
    partition: u8,
    batch_limit: usize,
    mut apply: F,
) -> Result<BatchOutcome, Error>
where
    F: FnMut(&JournalEntry) -> Result<(), Error>,
{
    ensure_kv_supported(client)?;
    let (mut chk, rows) = {
        let snapshot = client.snapshot()?;
        let Some(chk) = read_checkpoint(&snapshot, consumer, schema_version, partition)? else {
            return Ok(BatchOutcome::default());
        };
        let start = partition_start_key(partition, chk.applied_offset);
        let end = partition_end_key(partition);
        let rows = snapshot.scan_each::<KvTable>(
            match &start {
                Bound::Included(bytes) => Bound::Included(bytes.as_slice()),
                Bound::Excluded(bytes) => Bound::Excluded(bytes.as_slice()),
                Bound::Unbounded => Bound::Unbounded,
            },
            Bound::Excluded(end.as_slice()),
            batch_limit,
        )?;
        (chk, rows)
    };
    if rows.is_empty() {
        return Ok(BatchOutcome::default());
    }

    let scanned = rows.len();
    let initial_applied = chk.applied_offset;
    let initial_fact_seq = chk.last_fact_seq;
    let mut applied = 0usize;
    let mut duplicates_skipped = 0usize;
    let mut held = false;

    for (key, row) in rows {
        let Ok(entry) = row.and_then(|row| decode_doc::<JournalEntry>(&row.value)) else {
            skip::report("journal", &skip::item(&key), skip::UNREADABLE);
            if let Some(offset) = change_offset(&key) {
                chk.applied_offset = chk.applied_offset.max(offset);
            }
            continue;
        };
        if entry.offset <= chk.applied_offset {
            duplicates_skipped += 1;
            continue;
        }
        if let Some(seq) = entry.fact_seq
            && seq <= chk.last_fact_seq
        {
            duplicates_skipped += 1;
            chk.applied_offset = entry.offset;
            continue;
        }
        if !entry.views.is_empty() && !entry.views.iter().any(|view| view == consumer) {
            chk.applied_offset = entry.offset;
            continue;
        }
        match apply(&entry) {
            Ok(()) => {
                applied += 1;
                chk.applied_offset = entry.offset;
                if let Some(seq) = entry.fact_seq {
                    chk.last_fact_seq = chk.last_fact_seq.max(seq);
                }
            }
            Err(_) => {
                held = true;
                break;
            }
        }
    }

    if chk.applied_offset > initial_applied || chk.last_fact_seq > initial_fact_seq {
        let updated = chk;
        client
            .submit(move |tx| write_checkpoint_tx(tx, &updated, now_ms()))?
            .wait()?;
        wrote();
    }

    Ok(BatchOutcome {
        applied,
        duplicates_skipped,
        held,
        has_more: !held && scanned >= batch_limit,
    })
}

pub fn apply_pending<F>(
    client: &Client,
    consumer: &str,
    schema_version: u32,
    partitions: &[u8],
    report: &mut ReplayReport,
    mut apply: F,
) -> Result<(), Error>
where
    F: FnMut(&JournalEntry) -> Result<(), Error>,
{
    let share = (DEFAULT_BATCH_LIMIT / partitions.len().max(1)).max(1);
    for &partition in partitions {
        let outcome = apply_partition_batch(
            client,
            consumer,
            schema_version,
            partition,
            share,
            &mut apply,
        )?;
        report.applied = report.applied.saturating_add(outcome.applied);
        report.duplicates_skipped = report
            .duplicates_skipped
            .saturating_add(outcome.duplicates_skipped);
        if outcome.held {
            report.held_partitions = report.held_partitions.saturating_add(1);
        }
        report.has_more |= outcome.has_more;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_store::{Options, Store, native};

    fn owner_in(partition: u8) -> Vec<u8> {
        (0u32..)
            .map(|n| format!("ses_fair_{n}").into_bytes())
            .find(|owner| partition_for(PartitionDomain::Session, owner) == partition)
            .unwrap()
    }

    fn publish(client: &Client, owner: &[u8], count: usize) {
        let changes = (0..count)
            .map(|n| ChangeInput {
                table: "session".into(),
                entity_key: n.to_string().into_bytes(),
                owner_key: owner.to_vec(),
                domain: PartitionDomain::Session,
                op: "put".into(),
                fact_seq: None,
                views: Vec::new(),
            })
            .collect();
        publish_changes(client, changes, JournalLimits::default()).unwrap();
    }

    #[test]
    fn each_committed_write_reports_progress_to_the_thread_that_made_it() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([56; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let writes = Rc::new(std::cell::Cell::new(0));
        let counted = writes.clone();
        let observer: Rc<dyn Fn()> = Rc::new(move || counted.set(counted.get() + 1));

        observe_writes(observer.clone(), || {
            record_rebuild_checkpoints(&client, "beat", 1, 1, &empty_meta(client.metadata()))
        })
        .unwrap();
        assert_eq!(writes.get(), 1);

        publish(&client, &owner_in(0), 1);
        publish(&client, &owner_in(1), 1);
        observe_writes(observer.clone(), || {
            let other = client.clone();
            std::thread::spawn(move || {
                record_rebuild_checkpoints(&other, "other", 1, 1, &empty_meta(other.metadata()))
            })
            .join()
            .unwrap()
            .unwrap();
            assert_eq!(writes.get(), 1, "another thread's write counted");
            let mut report = ReplayReport::default();
            apply_pending(&client, "beat", 1, &[0, 1, 2], &mut report, |_| Ok(()))
        })
        .unwrap();
        assert_eq!(writes.get(), 3, "one report for each checkpoint write");

        record_rebuild_checkpoints(&client, "beat", 1, 2, &empty_meta(client.metadata())).unwrap();
        assert_eq!(writes.get(), 3, "reported after observation ended");
        store.shutdown().unwrap();
    }

    fn garble(client: &Client, partition: u8, offset: u64) {
        let unreadable =
            Document::<domain::Json>::new(ycoding_schema::parse_json("{}").unwrap()).unwrap();
        let key = LosslessString::from(change_key_str(partition, offset).as_str());
        client
            .submit(move |tx| set_kv(tx, &key, &unreadable, 1))
            .unwrap()
            .wait()
            .unwrap();
    }

    #[test]
    fn unreadable_entries_count_toward_the_batch_and_are_passed() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([57; 16], 1),
        )
        .unwrap();
        let client = store.client();
        record_rebuild_checkpoints(&client, "bad", 1, 1, &empty_meta(client.metadata())).unwrap();
        for (partition, unreadable, readable) in
            [(0, vec![1], vec![2, 3]), (1, vec![1, 2], vec![3])]
        {
            publish(&client, &owner_in(partition), 3);
            for offset in unreadable {
                garble(&client, partition, offset);
            }
            let mut applied = Vec::new();
            let mut batch = || {
                apply_partition_batch(&client, "bad", 1, partition, 2, |entry| {
                    applied.push(entry.offset);
                    Ok(())
                })
                .unwrap()
            };

            assert!(batch().has_more);
            assert!(!batch().has_more);

            assert_eq!(applied, readable);
            let checkpoint = read_checkpoint(&client.snapshot().unwrap(), "bad", 1, partition)
                .unwrap()
                .unwrap();
            assert_eq!(checkpoint.applied_offset, 3);
        }
        store.shutdown().unwrap();
    }

    #[test]
    fn pending_drain_is_fair_and_finite_with_a_held_and_a_hot_partition() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([55; 16], 1),
        )
        .unwrap();
        let client = store.client();
        record_rebuild_checkpoints(&client, "fair", 1, 1, &empty_meta(client.metadata())).unwrap();
        let (held, hot, later) = (owner_in(0), owner_in(1), owner_in(2));
        publish(&client, &held, 200);
        publish(&client, &hot, 300);
        publish(&client, &later, 3);

        let mut applied = Vec::<(usize, Vec<u8>)>::new();
        let mut pass = 0;
        loop {
            assert!(pass < 64, "pending drain never parked");
            let mut report = ReplayReport::default();
            apply_pending(&client, "fair", 1, &[0, 1, 2], &mut report, |entry| {
                if entry.owner_key == held {
                    return Err(Error::Rejected("held"));
                }
                applied.push((pass, entry.owner_key.clone()));
                Ok(())
            })
            .unwrap();
            assert_eq!(report.held_partitions, 1);
            assert!(report.applied <= DEFAULT_BATCH_LIMIT);
            if pass < 8 {
                publish(&client, &hot, 20);
            }
            if pass == 3 {
                publish(&client, &later, 1);
            }
            pass += 1;
            if !report.has_more {
                break;
            }
        }

        let count = |at: Option<usize>, owner: &[u8]| {
            applied
                .iter()
                .filter(|(p, o)| at.is_none_or(|at| *p == at) && o == owner)
                .count()
        };
        assert_eq!(
            count(Some(0), &later),
            3,
            "a held or hot partition starved a later one"
        );
        assert_eq!(
            count(Some(4), &later),
            1,
            "sustained hot writes starved a later partition"
        );
        assert_eq!(count(None, &hot), 300 + 8 * 20);
        let snapshot = client.snapshot().unwrap();
        let held_checkpoint = read_checkpoint(&snapshot, "fair", 1, 0).unwrap().unwrap();
        assert_eq!(
            held_checkpoint.applied_offset, 0,
            "a held entry was skipped"
        );
        drop(snapshot);
        store.shutdown().unwrap();
    }
}
